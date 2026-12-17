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

function recordRows(db, samples, target, at, start, initial) {
  if (!samples.length) return
  const baseline = new Set(db.prepare('SELECT hash FROM baseline').all().map(row => row.hash))
  const known = Map.groupBy(db.prepare('SELECT hash,host FROM sightings').all(), r => r.hash)
  const agent = target?.split('/').at(-1)
  const remember = []
  const events = []
  const seen = []
  for (const [body, copies] of Map.groupBy(samples, s => s.body)) {
    for (const line of body.split(/\r?\n/)) {
      if (!line || !line.includes('->')) continue
      const key = fingerprint(line)
      if (baseline.has(key)) continue
      let hosts = known.get(key)
      if (!hosts) {
        const row = ledgerRow(line, agent)
        if (!row) continue
        if (initial && (row.time === null || row.time < start)) {
          remember.push(key)
          baseline.add(key)
          continue
        }
        if (row.time !== null && row.time >= start + day) continue
        events.push([key, line, row.time, row.kind, row.action, Number(row.expected)])
        hosts = []
        known.set(key, hosts)
      }
      for (const {host} of copies) {
        if (hosts.some(h => h.host === host)) continue
        hosts.push({host})
        seen.push([key,host])
      }
    }
  }
  if (remember.length) db.prepare('INSERT OR IGNORE INTO baseline SELECT value FROM json_each(?)')
    .run(JSON.stringify(remember))
  if (events.length) db.prepare(`INSERT OR IGNORE INTO events
    SELECT value->>0,value->>1,value->>2,?,value->>3,value->>4,value->>5,? FROM json_each(?)`)
    .run(at, target, JSON.stringify(events))
  if (seen.length) db.prepare(`INSERT OR IGNORE INTO sightings
    SELECT value->>0,value->>1,? FROM json_each(?)`).run(at, JSON.stringify(seen))
}

function recordDeliveries(db, messages, target, at, prior, start) {
  const parts = []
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
      parts.push([source, id, part, preview])
    }
  }
  if (parts.length) db.prepare(`INSERT OR IGNORE INTO received
    SELECT value->>0,value->>1,value->>2,?,value->>3 FROM json_each(?)`).run(at, JSON.stringify(parts))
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
    const changedSamples = []
    const initial = !db.prepare('SELECT 1 FROM monitors WHERE hash IS NOT NULL LIMIT 1').get()
    for (const sample of [...samples, { host: 'main-feed', failed: !target || !healthy }]) {
      const previous = read.get(sample.host)
      const last = previous?.last ?? start
      const gap = Math.max(previous?.gap ?? 0, at - last)
      const failed = !!sample.failed
      const changed = !failed && sample.body && (sample.hash !== previous?.hash || target !== prior?.target)
      if (changed) changedSamples.push(sample)
      write.run(sample.host, failed ? previous?.hash ?? null : sample.hash ?? null,
        failed ? last : at, gap, (previous?.errors ?? 0) + Number(failed), Number(failed))
    }
    recordRows(db, changedSamples, target, at, start, initial)
    const high = target ? recordDeliveries(db, messages, target, at, prior, start) : prior?.high ?? 0
    db.prepare('INSERT OR REPLACE INTO trial VALUES(1,?,?,?,?,?)')
      .run(start, sources, at, high, target ?? prior?.target ?? null)
    db.exec('COMMIT')
  } finally {
    if (db.isTransaction) db.exec('ROLLBACK')
    db.close()
  }
}
