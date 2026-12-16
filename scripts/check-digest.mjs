import { DatabaseSync } from 'node:sqlite'
import { randomUUID } from 'node:crypto'

const minute = 60000
function withDigest(path, fn) {
  const db = new DatabaseSync(path, { timeout: 1500 })
  try {
    db.exec(`CREATE TABLE IF NOT EXISTS check_digest (
      id INTEGER PRIMARY KEY CHECK(id=1), version TEXT, target TEXT, observed INTEGER,
      body TEXT, seen INTEGER, attempted INTEGER, delivery TEXT) STRICT;
      BEGIN IMMEDIATE`)
    const current = db.prepare('SELECT * FROM check_digest WHERE id=1').get()
    const value = fn(current, db)
    db.exec('COMMIT')
    return value
  } finally {
    if (db.isTransaction) db.exec('ROLLBACK')
    db.close()
  }
}

export function publishChecks(path, target, briefing) {
  const observed = briefing.latest?.readAt
  const checks = briefing.latest?.coordinatorChecks
  if (!target || !Number.isSafeInteger(observed)) return
  if (!checks) {
    withDigest(path, (_row, db) =>
      db.prepare('UPDATE check_digest SET observed=-? WHERE abs(observed)<=?').run(observed, observed)
    )
    return
  }
  const byId = new Map(briefing.tasks.map((t) => [t.id, t]))
  const items = checks
    .map(({ id, reason, dueAt, action }) => {
      const { who, state, title, next, waits, agent } = byId.get(id)
      return { id, reason, dueAt, action, who, state, title, next, waits, agent }
    })
    .sort((a, b) => a.dueAt - b.dueAt || a.id.localeCompare(b.id))
  const body = JSON.stringify(items)
  withDigest(path, (prior, db) => {
    if (prior && Math.abs(prior.observed) >= observed) return
    if (prior?.body === body && prior.target === target) {
      db.prepare('UPDATE check_digest SET observed=?').run(observed)
      return
    }
    const same = prior?.target === target
    const attempted = same ? prior.attempted : null
    const known = new Set(same ? JSON.parse(prior.body).map((item) => JSON.stringify(item)) : [])
    const subset = items.length > 0 && items.every((item) => known.has(JSON.stringify(item)))
    db.prepare('INSERT OR REPLACE INTO check_digest VALUES(1,?,?,?,?,?,?,?)').run(
      randomUUID(),
      target,
      observed,
      body,
      subset ? prior.seen : null,
      attempted,
      subset ? prior.delivery : items.length ? 'pending' : 'clear'
    )
  })
}

function fresh(row, now) {
  return !!row && row.observed > 0 && row.observed <= now && now - row.observed < 3 * minute
}

export function checkStatus(path, target, now = Date.now()) {
  return withDigest(path, (row) => {
    if (!fresh(row, now) || row.target !== target) return 'unavailable'
    return row.seen ? 'seen' : row.delivery
  })
}

export function checkList(path, { seen, task, now = Date.now() } = {}) {
  return withDigest(path, (row, db) => {
    if (!fresh(row, now)) throw Error('Checks unavailable or stale. Keep prior checks until the next fresh scan.')
    if (seen) {
      if (seen !== row.version) throw Error('Checks changed. Read the latest version.')
      db.prepare('UPDATE check_digest SET seen=COALESCE(seen,?)').run(now)
      return { seen }
    }
    const items = JSON.parse(row.body)
    if (task) {
      const item = items.find((x) => x.id === task)
      if (!item) throw Error('No current check for this task.')
      return item
    }
    const groups = {}
    for (const { reason, id } of items) (groups[reason] ??= []).push(id)
    return {
      version: row.version,
      observed: row.observed,
      total: items.length,
      seen: !!row.seen,
      delivery: row.delivery,
      groups
    }
  })
}

export async function notifyChecks(path, target, send, now = Date.now()) {
  const claim = withDigest(path, (row, db) => {
    if (!fresh(row, now) || row.target !== target || row.seen || row.delivery !== 'pending') return
    if (row.attempted && now - row.attempted < 30 * minute) return
    db.prepare("UPDATE check_digest SET delivery='uncertain',attempted=?").run(now)
    return row
  })
  if (!claim) return
  const items = JSON.parse(claim.body)
  const message = [
    '[Coord alpha] ' + items.length + ' overdue workboard checks. Read ~/Applications/coord-feedback checks.',
    'Use checks TASK for details and seen VERSION for receipt. No new authority. Flag friction.'
  ].join(' ')
  let delivery = 'sent'
  try {
    await send(target, message)
  } catch (error) {
    if (!['ENOENT', 'EACCES'].includes(error.code)) throw error
    delivery = 'pending'
  }
  withDigest(path, (_row, db) => {
    db.prepare('UPDATE check_digest SET delivery=?, attempted=? WHERE version=?').run(
      delivery,
      delivery === 'sent' ? now : null,
      claim.version
    )
  })
}
