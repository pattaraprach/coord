import { DatabaseSync } from 'node:sqlite'
import { existsSync } from 'node:fs'
import { randomUUID } from 'node:crypto'

const minute = 60000
const escalationDelay = 60 * minute

function compareKey(item) {
  if (!item?.id?.startsWith('message/')) return JSON.stringify(item)
  const normalized = { ...item }
  if (typeof normalized.action === 'string') {
    normalized.action = normalized.action.replace(
      /( is marked )(?:done|merged|live)(\. Check for a new request\.)/g,
      '$1closed$2'
    )
  }
  if (Array.isArray(normalized.results)) {
    normalized.results = normalized.results
      .map((r) => ({
        key:
          r.stableFingerprint ??
          (typeof r.reference === 'string'
            ? r.reference.replace(/\b(?:merged|live) [0-9a-f]{7,64}\b/gi, 'landed')
            : r.digest),
        outstanding: r.outstanding
      }))
      .sort((a, b) => String(a.key).localeCompare(String(b.key)))
  }
  return JSON.stringify(normalized)
}
function withDigest(path, fn) {
  const db = new DatabaseSync(path, { timeout: 1500 })
  try {
    db.exec(`CREATE TABLE IF NOT EXISTS check_digest (
      id INTEGER PRIMARY KEY CHECK(id=1), version TEXT, target TEXT, observed INTEGER,
      body TEXT, seen INTEGER, attempted INTEGER, delivery TEXT) STRICT;
      CREATE TABLE IF NOT EXISTS check_receipt (
        id INTEGER PRIMARY KEY CHECK(id=1), target TEXT NOT NULL, body TEXT NOT NULL) STRICT;
      CREATE TABLE IF NOT EXISTS check_followup (
        id TEXT PRIMARY KEY, original TEXT NOT NULL, acknowledged INTEGER, first_seen INTEGER) STRICT;
      BEGIN IMMEDIATE`)
    if (!db.prepare("SELECT 1 FROM pragma_table_info('check_followup') WHERE name='first_seen'").get())
      db.exec('ALTER TABLE check_followup ADD COLUMN first_seen INTEGER')
    const current = db.prepare('SELECT * FROM check_digest WHERE id=1').get()
    const value = fn(current, db)
    db.exec('COMMIT')
    return value
  } finally {
    if (db.isTransaction) db.exec('ROLLBACK')
    db.close()
  }
}

function baselineProgress(db, row, prior, items) {
  const initial = new Map(items.filter(item => item.progress && prior.get(item.id)?.first_seen == null)
    .map(item => [item.id, item.progress]))
  if (!initial.size) return
  const upgrade = item => initial.has(item.id) ? { ...item, progress: initial.get(item.id) } : item
  for (const id of initial.keys()) {
    const saved = prior.get(id)
    if (!saved) continue
    saved.original = JSON.stringify(upgrade(JSON.parse(saved.original)))
    db.prepare('UPDATE check_followup SET original=? WHERE id=?').run(saved.original, id)
  }
  row.body = JSON.stringify(JSON.parse(row.body).map(upgrade))
  db.prepare('UPDATE check_digest SET body=? WHERE id=1').run(row.body)
  const receipt = db.prepare('SELECT body FROM check_receipt WHERE id=1').get()
  if (receipt) db.prepare('UPDATE check_receipt SET body=? WHERE id=1').run(JSON.stringify(JSON.parse(receipt.body).map(upgrade)))
}

function followUp(db, items, tracked, eligible, observed, row) {
  const sameRecipient = !!row
  const prior = new Map(db.prepare('SELECT * FROM check_followup').all().map((r) => [r.id, r]))
  if (row) baselineProgress(db, row, prior, items)
  const drop = db.prepare('DELETE FROM check_followup WHERE id=?')
  const remember = db.prepare('INSERT OR REPLACE INTO check_followup VALUES(?,?,?,?)')
  const receipts = sameRecipient && db.prepare('SELECT body FROM check_receipt WHERE id=1').get()
  const known = new Set(receipts ? JSON.parse(receipts.body).map(compareKey) : [])
  const seen = row?.seen
  for (const item of items) {
    if (!tracked.has(item.id)) continue
    const original = compareKey(item)
    const saved = prior.get(item.id)
    prior.delete(item.id)
    if (!sameRecipient || saved?.original !== original) {
      remember.run(item.id, original, !saved && known.has(original) ? seen : null, observed)
    } else if (eligible.has(item.id) && saved.acknowledged && observed - saved.acknowledged >= 30 * minute) {
      item.reason = 'Still blocked · ' + item.reason
      item.action = 'Record progress or name the blocker and next check. ' + item.action
    }
  }
  for (const id of prior.keys()) drop.run(id)
  db.prepare('UPDATE check_followup SET first_seen=COALESCE(acknowledged,?) WHERE first_seen IS NULL').run(observed)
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

export function excludedLanes() {
  return (process.env.COORD_OTHER_LANES ?? '').split(',').map(lane => lane.trim()).filter(Boolean)
}

export function mainChecks(briefing, excluded) {
  const byId = new Map(briefing.tasks.map((t) => [t.id, t]))
  return briefing.latest.coordinatorChecks
    .filter(({ id }) => {
      const lane = byId.get(id)?.lane
      return !lane || lane === '-' || !excluded.includes(lane)
    })
    .map(({ id, reason, dueAt, action }) => {
      const { who, state, title, next, waits, agent, lane, prs } = byId.get(id)
      const progress = prs?.length ? prs.map(p => [p.n, p.pushed, p.rawState, p.mergedAt]).sort((a,b) => a[0]-b[0]) : undefined
      return { id, reason, dueAt, action, who, state, title, next, waits, agent, lane, progress }
    })
    .sort((a, b) => a.dueAt - b.dueAt || a.id.localeCompare(b.id))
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
  const items = mainChecks(briefing, excluded)
  items.push(...extraChecks.map((item) => ({ ...item })))
  if (handoff?.state === 'candidate' && handoff.session?.split('/').at(-1) === target) {
    items.push({
      id: 'handoff/' + handoff.generation,
      reason: 'Handoff pending',
      action: 'Use resume to read the briefing before ready.'
    })
  }
  const tracked = new Set(checks.map(c => c.id))
  for (const item of extraChecks) if (/^(message|attempt)\//.test(item.id)) tracked.add(item.id)
  const eligible = new Set(checks.filter((c) => c.recheck).map((c) => c.id))
  for (const item of extraChecks) if (item.id.startsWith('attempt/')) eligible.add(item.id)
  withDigest(path, (prior, db) => {
    if (prior && Math.abs(prior.observed) >= observed) return
    followUp(db, items, tracked, eligible, observed, prior?.target === target ? prior : null)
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
    const known = new Set(same ? JSON.parse(prior.body).map(compareKey) : [])
    const opportunity = items.some(item =>
      (item.id.startsWith('capacity/') || /^gate\/\d+$/.test(item.id)) && !known.has(compareKey(item)))
    const attempted = same && !opportunity ? prior.attempted : null
    const subset = items.length > 0 && items.every((item) => known.has(compareKey(item)))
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

function changes(row, db, items, all = false) {
  const last = db.prepare('SELECT body FROM check_receipt WHERE id=1 AND target=?').get(row.target)
  const baseline = new Map((last ? JSON.parse(last.body) : []).map((item) => [item.id, compareKey(item)]))
  const changed = items.filter((item) => baseline.get(item.id) !== compareKey(item))
  const groups = {}
  for (const { reason, id } of all ? items : changed) (groups[reason] ??= []).push(id)
  const open = new Set(items.map((item) => item.id))
  const cleared = [...baseline.keys()].filter((id) => !open.has(id))
  return { changed, groups, cleared }
}

function checkNotice(row, db) {
  const items = JSON.parse(row.body)
  const handoff = items.some((item) => item.id.startsWith('handoff/'))
  const { changed, groups, cleared } = changes(row, db, items)
  if (!changed.length && !handoff) return null
  const lines = Object.entries(groups).map(([reason, ids]) => reason + '  ' + ids.join(' '))
  if (cleared.length) lines.push('Cleared  ' + cleared.join(' '))
  const summary = lines.join('\n')
  const command = '~/Applications/coord-feedback'
  const intro = '[Coord alpha] ' + items.length + ' work and host checks.'
  const isSafeItem = ({ id, reason }) =>
    /^(W[0-9]+|(attempt|handoff|message)\/[0-9]+|(host|ci|capacity|gate|permit)\/[a-zA-Z0-9_.-]+)$/.test(id) &&
    /^[a-zA-Z0-9 .#·_-]{1,96}$/.test(reason)
  const safe = changed.every(isSafeItem) && cleared.every((id) => /^[a-zA-Z0-9_./-]{1,80}$/.test(id))
  if (handoff) return intro + ' ' + command + ' resume, list, checks, then ready CHECKPOINT after review. Confirm active and check the pass timer with handoff. No new authority.'
  if (!safe || summary.length > 420) {
    const urgent = changed.filter(({ id }) => id.startsWith('capacity/') || /^gate\/\d+$/.test(id))
    if (urgent.length && urgent.every(isSafeItem)) {
      const urgentGroups = {}
      for (const { reason, id } of urgent) (urgentGroups[reason] ??= []).push(id)
      const urgentSummary = Object.entries(urgentGroups).map(([reason, ids]) => reason + '  ' + ids.join(' ')).join('\n')
      if (urgentSummary.length <= 420) {
        return [
          intro + ' Urgent changes only. No new authority.',
          urgentSummary,
          command + ' checks for all changes. After review run seen ' + row.version
        ].join('\n')
      }
    }
    return intro + ' ' + command + ' checks. Inspect checks ID, then seen VERSION. No new authority.'
  }
  return [
    intro + ' Changes only. No new authority.',
    summary,
    command + ' checks ID for detail. After review run seen ' + row.version
  ].join('\n')
}

function attention(db, row, current) {
  const clocks = new Map()
  for (const { id, first_seen, acknowledged, original } of db.prepare(
    'SELECT * FROM check_followup WHERE first_seen<=?'
  ).iterate(row.observed - escalationDelay)) {
    if (!current || current.get(id) === original) clocks.set(id, { since: first_seen, seen: acknowledged })
  }
  return JSON.parse(row.body).flatMap(({ id, reason, action }) => clocks.has(id)
    ? [{ id, ...clocks.get(id), reason, action }] : [])
}

function readAttention(path, target, now, current) {
  if (!existsSync(path)) return
  const db = new DatabaseSync(path, { readOnly: true, timeout: 1500 })
  try {
    db.exec('BEGIN')
    if (!db.prepare("SELECT 1 FROM pragma_table_info('check_followup') WHERE name='first_seen'").get()) return
    const row = db.prepare('SELECT * FROM check_digest WHERE id=1').get()
    if (!fresh(row, now) || (target && row.target !== target)) return
    const originals = current && new Map(current.map(item => [item.id, compareKey(item)]))
    return { observed: row.observed, items: attention(db, row, originals) }
  } finally {
    db.close()
  }
}

export function checkAttention(path, target, now = Date.now(), current) {
  if (!target) return []
  const report = readAttention(path, target, now, current)
  return report?.items.map(item => ({ ...item, observed: report.observed })) ?? []
}

export function checkList(path, { seen, task, all = false, stalled = false, now = Date.now() } = {}) {
  if (stalled) {
    const report = readAttention(path, null, now)
    if (!report) throw Error('Checks unavailable or stale. Keep prior checks until the next fresh scan.')
    const items = report.items.map(({ action, ...item }) => item)
    return { observed: report.observed, total: items.length, items }
  }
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
    const escalated = attention(db, row)
    if (task) {
      const item = items.find((x) => x.id === task)
      if (!item) throw Error('No current check for this task.')
      const clock = db.prepare('SELECT first_seen AS since,acknowledged AS seen FROM check_followup WHERE id=?').get(task)
      return clock ? { ...item, ...clock, escalated: escalated.some(c => c.id === task) } : item
    }
    const { changed, groups, cleared } = changes(row, db, items, all)
    return {
      version: row.version,
      observed: row.observed,
      total: items.length,
      escalated: escalated.length,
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
    const message = checkNotice(row, db)
    if (!message) {
      db.prepare("UPDATE check_digest SET delivery='clear'").run()
      return
    }
    db.prepare("UPDATE check_digest SET delivery='uncertain',attempted=?").run(now)
    return { version: row.version, message }
  })
  if (!claim) return
  let delivery = 'sent'
  try {
    await send(target, claim.message, ['checks', claim.version])
  } catch (error) {
    if (!['ENOENT', 'EACCES', 'COORD_NOT_SENT'].includes(error.code)) throw error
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
