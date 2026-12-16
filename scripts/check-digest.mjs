import { DatabaseSync } from 'node:sqlite'
import { randomUUID } from 'node:crypto'

const minute = 60000
function withDigest(path, fn) {
  const db = new DatabaseSync(path, { timeout: 1500 })
  try {
    db.exec(`CREATE TABLE IF NOT EXISTS check_digest (
      id INTEGER PRIMARY KEY CHECK(id=1), version TEXT, target TEXT, observed INTEGER,
      body TEXT, seen INTEGER, attempted INTEGER, delivery TEXT) STRICT;
      CREATE TABLE IF NOT EXISTS check_receipt (
        id INTEGER PRIMARY KEY CHECK(id=1), target TEXT NOT NULL, body TEXT NOT NULL) STRICT;
      CREATE TABLE IF NOT EXISTS check_followup (
        id TEXT PRIMARY KEY, original TEXT NOT NULL, acknowledged INTEGER) STRICT;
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

function followUp(db, items, eligible, observed, sameRecipient) {
  const prior = new Map(db.prepare('SELECT * FROM check_followup').all().map((r) => [r.id, r]))
  const drop = db.prepare('DELETE FROM check_followup WHERE id=?')
  const remember = db.prepare('INSERT OR REPLACE INTO check_followup VALUES(?,?,NULL)')
  for (const item of items) {
    if (!eligible.has(item.id)) continue
    const original = JSON.stringify(item)
    const saved = prior.get(item.id)
    prior.delete(item.id)
    if (!sameRecipient || saved?.original !== original) {
      remember.run(item.id, original)
    } else if (saved.acknowledged && observed - saved.acknowledged >= 30 * minute) {
      item.reason = 'Still blocked · ' + item.reason
      item.action = 'Record progress or name the blocker and next check. ' + item.action
    }
  }
  for (const id of prior.keys()) drop.run(id)
}

export function recoveryChecks(dispatch) {
  return (dispatch?.queue ?? [])
    .filter((row) => row.state === 'held')
    .map((row) => ({
      id: 'attempt/' + row.attempt,
      reason: 'Pickup or progress interrupted',
      action: 'Check the original worker and evidence. Keep the slot reserved until the outcome is confirmed.',
      work: row.id,
      host: row.host,
      worker: row.worker,
      generation: row.generation,
      dueAt: row.deadline * 1000
    }))
}

export function publishChecks(path, target, briefing, extraChecks = [], handoff, excluded = []) {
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
    .filter(({ id }) => {
      const lane = byId.get(id)?.lane
      return !lane || lane === '-' || !excluded.includes(lane)
    })
    .map(({ id, reason, dueAt, action }) => {
      const { who, state, title, next, waits, agent, lane } = byId.get(id)
      return { id, reason, dueAt, action, who, state, title, next, waits, agent, lane }
    })
    .sort((a, b) => a.dueAt - b.dueAt || a.id.localeCompare(b.id))
  items.push(...extraChecks.map((item) => ({ ...item })))
  if (handoff?.state === 'candidate' && handoff.session?.split('/').at(-1) === target) {
    items.push({
      id: 'handoff/' + handoff.generation,
      reason: 'Handoff pending',
      action: 'Use resume to read the briefing before ready.'
    })
  }
  const eligible = new Set(checks.filter((c) => c.recheck).map((c) => c.id))
  for (const item of extraChecks) if (item.id.startsWith('attempt/')) eligible.add(item.id)
  withDigest(path, (prior, db) => {
    if (prior && Math.abs(prior.observed) >= observed) return
    followUp(db, items, eligible, observed, prior?.target === target)
    const body = JSON.stringify(items)
    if (prior?.body === body && prior.target === target) {
      db.prepare('UPDATE check_digest SET observed=?').run(observed)
      return
    }
    const same = prior?.target === target
    if (!same) db.exec('DELETE FROM check_receipt')
    else {
      const receipt = db.prepare('SELECT body FROM check_receipt WHERE id=1').get()
      if (receipt) {
        const open = new Set(items.map((item) => item.id))
        // Retain cleared IDs, but a later recurrence needs a new receipt.
        const baseline = JSON.parse(receipt.body).map((item) => (open.has(item.id) ? item : { id: item.id }))
        db.prepare('UPDATE check_receipt SET body=? WHERE id=1').run(JSON.stringify(baseline))
      }
    }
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

export function checkList(path, { seen, task, all = false, now = Date.now() } = {}) {
  return withDigest(path, (row, db) => {
    if (!fresh(row, now)) throw Error('Checks unavailable or stale. Keep prior checks until the next fresh scan.')
    if (seen) {
      if (seen !== row.version) throw Error('Checks changed. Read the latest version.')
      db.prepare('UPDATE check_digest SET seen=COALESCE(seen,?)').run(now)
      db.prepare('UPDATE check_followup SET acknowledged=COALESCE(acknowledged,?)').run(now)
      db.prepare('INSERT OR REPLACE INTO check_receipt VALUES(1,?,?)').run(row.target, row.body)
      return { seen }
    }
    const items = JSON.parse(row.body)
    if (task) {
      const item = items.find((x) => x.id === task)
      if (!item) throw Error('No current check for this task.')
      return item
    }
    const last = db.prepare('SELECT body FROM check_receipt WHERE id=1 AND target=?').get(row.target)
    const baseline = new Map((last ? JSON.parse(last.body) : []).map((item) => [item.id, JSON.stringify(item)]))
    const changed = items.filter((item) => baseline.get(item.id) !== JSON.stringify(item))
    const groups = {}
    for (const { reason, id } of all ? items : changed) (groups[reason] ??= []).push(id)
    const open = new Set(items.map((item) => item.id))
    const cleared = [...baseline.keys()].filter((id) => !open.has(id))
    return {
      version: row.version,
      observed: row.observed,
      total: items.length,
      changed: changed.length,
      cleared,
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
  const stalled = items.filter((item) => item.reason?.startsWith('Still blocked · ') || item.id.startsWith('attempt/'))
  const message = [
    '[Coord alpha] ' + items.length + ' work and host checks. Read ~/Applications/coord-feedback checks.',
    ...(stalled.length ? [stalled.length + ' unresolved after pickup or review. Check existing work before retrying.'] : []),
    items.some((item) => item.id.startsWith('handoff/'))
      ? 'New coordinator: run resume, list and checks, then ready CHECKPOINT after reviewing the handoff. No new authority.'
      : 'Use checks TASK for details and seen VERSION for receipt. No new authority.'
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
