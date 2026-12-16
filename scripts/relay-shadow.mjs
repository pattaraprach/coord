import { DatabaseSync } from 'node:sqlite'
import { fingerprint, ledgerRow, previews } from '../adapters/ledger.mjs'

export const day = 86400000
export const grace = 300000

function initialize(db) {
  db.exec(`CREATE TABLE IF NOT EXISTS trial (
    id INTEGER PRIMARY KEY CHECK(id=1), start INTEGER, sources TEXT, last INTEGER, high INTEGER, target TEXT
  ) STRICT;
  CREATE TABLE IF NOT EXISTS monitors (
    host TEXT PRIMARY KEY, hash TEXT, last INTEGER, gap INTEGER, errors INTEGER, stale INTEGER
  ) STRICT;
  CREATE TABLE IF NOT EXISTS baseline (hash TEXT PRIMARY KEY) STRICT;
  CREATE TABLE IF NOT EXISTS events (
    hash TEXT PRIMARY KEY, line TEXT, posted INTEGER, observed INTEGER, kind TEXT, action TEXT,
    expected INTEGER, target TEXT
  ) STRICT;
  CREATE TABLE IF NOT EXISTS sightings (
    hash TEXT, host TEXT, observed INTEGER, PRIMARY KEY(hash,host)
  ) STRICT;
  CREATE TABLE IF NOT EXISTS received (
    source TEXT, receipt INTEGER, part INTEGER, observed INTEGER, preview TEXT,
    PRIMARY KEY(source,receipt,part)
  ) STRICT;`)
}

function recordRows(db, { body, host }, target, at, start, baseline, initial) {
  const remember = db.prepare('INSERT OR IGNORE INTO baseline VALUES(?)')
  const event = db.prepare('INSERT OR IGNORE INTO events VALUES(?,?,?,?,?,?,?,?)')
  const seen = db.prepare('INSERT OR IGNORE INTO sightings VALUES(?,?,?)')
  const agent = target?.split('/').at(-1)
  for (const line of body.split(/\r?\n/)) {
    if (!line || !line.includes('->')) continue
    const row = ledgerRow(line, agent)
    if (!row) continue
    const key = fingerprint(line)
    if (baseline.has(key)) continue
    if (initial && (row.time === null || row.time < start)) {
      remember.run(key)
      baseline.add(key)
      continue
    }
    if (row.time !== null && row.time >= start + day) continue
    event.run(key, line, row.time, at, row.kind, row.action, Number(row.expected), target)
    seen.run(key, host, at)
  }
}

function recordDeliveries(db, messages, target, at, prior, start) {
  const insert = db.prepare('INSERT OR IGNORE INTO received VALUES(?,?,?,?,?)')
  const former = new Map(db.prepare(`
    SELECT target, COALESCE((SELECT MAX(receipt) FROM received WHERE source = target), 0) AS high
    FROM (SELECT DISTINCT target FROM events WHERE target != ?)
  `).all(target).map((row) => [row.target, row.high]))
  const floor = prior?.target === target ? prior.high : 0
  let high = floor
  for (const { id, source, text } of messages) {
    if (source === target) {
      if (id <= floor) continue
      high = Math.max(id, high)
    } else if (!former.has(source) || id <= former.get(source)) continue
    if (!text.includes('[ledger] ')) continue
    for (const [part, preview] of previews(text).entries()) {
      const time = Date.parse(preview.split('\t', 1)[0])
      if (time < start || ((source !== target || prior?.target !== target) && !Number.isFinite(time))) continue
      if (time >= start + day) continue
      insert.run(source, id, part, at, preview)
    }
  }
  return high
}

export function recordTrial(path, { start, at, samples, target, messages, healthy }) {
  if (!Number.isSafeInteger(start) || !Number.isSafeInteger(at) || at < start) throw Error('Invalid trial time')
  const db = new DatabaseSync(path, { timeout: 1500 })
  try {
    initialize(db)
    db.exec('BEGIN IMMEDIATE')
    const prior = db.prepare('SELECT * FROM trial').get()
    const names = samples.map((s) => s.host).sort()
    const sources = JSON.stringify(names)
    if (!names.includes('local') || names.length < 2 || new Set(names).size !== names.length ||
        names.includes('main-feed') || (prior && (prior.start !== start || prior.sources !== sources)))
      throw Error('Relay trial scope changed')
    if (prior && at < prior.last) throw Error('Relay clock moved backwards')
    if (prior && (prior.last === at || prior.last >= start + day + grace)) return
    const read = db.prepare('SELECT * FROM monitors WHERE host=?')
    const write = db.prepare('INSERT OR REPLACE INTO monitors VALUES(?,?,?,?,?,?)')
    let baseline
    const initial = !db.prepare('SELECT 1 FROM monitors WHERE hash IS NOT NULL LIMIT 1').get()
    for (const sample of [...samples, { host: 'main-feed', failed: !target || !healthy }]) {
      const previous = read.get(sample.host)
      const last = previous?.last ?? start
      const gap = Math.max(previous?.gap ?? 0, at - last)
      const failed = !!sample.failed
      const changed = !failed && sample.body && (sample.hash !== previous?.hash || target !== prior?.target)
      if (changed) {
        baseline ??= new Set(db.prepare('SELECT hash FROM baseline').all().map((row) => row.hash))
        recordRows(db, sample, target, at, start, baseline, initial)
      }
      write.run(sample.host, failed ? previous?.hash ?? null : sample.hash ?? null,
        failed ? last : at, gap, (previous?.errors ?? 0) + Number(failed), Number(failed))
    }
    const high = target ? recordDeliveries(db, messages, target, at, prior, start) : prior?.high ?? 0
    db.prepare('INSERT OR REPLACE INTO trial VALUES(1,?,?,?,?,?)')
      .run(start, sources, at, high, target ?? prior?.target ?? null)
    db.exec('COMMIT')
  } finally {
    if (db.isTransaction) db.exec('ROLLBACK')
    db.close()
  }
}
