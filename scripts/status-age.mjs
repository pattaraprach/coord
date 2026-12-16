import { staleTracker } from './operations.mjs'

const followUp = 3 * 3600000
const ownerHold = (task) => task?.state === 'waiting' && /^owner\s*:/i.test(task.waits?.trim() ?? '')

function check(task, clock, index, previous, now) {
  const { state, waits } = task
  const draft = clock.drafts[0]
  const name = draft && 'Draft #' + draft.n
  const dependency = state === 'waiting' && index.get(waits?.trim())
  const immediate = (reason, action) => ({
    reason,
    action,
    dueAt: Math.min(previous?.reason === reason ? previous.dueAt : now, draft ? draft.since + followUp : now)
  })
  if (ownerHold(task))
    return immediate(
      'Unrouted decision',
      'Resolve within scope or move one question and recommendation to Needs you.'
    )
  if (dependency && ['done', 'merged', 'live'].includes(dependency.state))
    return immediate(
      dependency.id + ' marked ' + dependency.state,
      'Verify the prerequisite and advance or name the remaining blocker.'
    )
  if (draft && dependency && ownerHold(dependency))
    return immediate(
      name + ' · decision on ' + dependency.id,
      'Check the linked hold and resolve the decision once for both tasks.'
    )
  if (draft && state === 'waiting' && !waits?.trim())
    return immediate(name + ' · no recorded hold', 'Verify review and scope. Advance or record the exact hold.')
  if (draft)
    return {
      reason: name,
      dueAt: draft.since + followUp,
      action: 'Verify review and hold. Advance within scope or name the blocker, next actor and recheck time.'
    }
  if (state === 'review' || state === 'untriaged')
    return {
      reason: state === 'review' ? 'Review' : 'Triage',
      dueAt: clock.since + followUp,
      action: 'Check the next action and assign a responsible person.'
    }
}

function observe(before, { tasks, readAt }, previousAt) {
  const index = new Map(tasks.map((t) => [t.id, t]))
  const after = new Map()
  for (const task of tasks) {
    const prior = before.get(task.id)
    const unchanged = prior?.state === task.state
    const clock = {
      state: task.state,
      since: unchanged ? prior.since : readAt,
      history: !prior
        ? []
        : unchanged
          ? prior.history
          : [{ state: prior.state, since: prior.since, until: previousAt }, ...prior.history.slice(0, 5)],
      drafts: []
    }
    if (['waiting', 'review', 'ready'].includes(task.state)) {
      for (const pr of task.prs ?? []) {
        if (pr.state !== 'draft' && !(pr.rawState === 'open' && pr.draft)) continue
        const existing = prior?.drafts.find((d) => d.n === pr.n)
        clock.drafts.push(existing ?? { n: pr.n, since: readAt })
      }
      clock.drafts.sort((a, b) => a.since - b.since || a.n - b.n)
    }
    clock.check = check(task, clock, index, prior?.check, readAt)
    after.set(task.id, clock)
  }
  return after
}

function backfill(db, now) {
  let clocks = new Map()
  let previousAt
  for (const { snapshot } of db.prepare('SELECT snapshot FROM briefings ORDER BY slot').iterate()) {
    const scan = JSON.parse(snapshot)
    if (
      !Number.isSafeInteger(scan.readAt) ||
      scan.readAt >= now ||
      scan.readAt <= previousAt ||
      !Array.isArray(scan.tasks) ||
      staleTracker(scan.modified, scan.readAt)
    )
      continue
    clocks = observe(clocks, scan, previousAt)
    previousAt = scan.readAt
  }
  return { clocks, previousAt }
}

export function statusClocks(db, scan) {
  if (staleTracker(scan.modified, scan.readAt)) return null
  db.exec(`CREATE TABLE IF NOT EXISTS status_clocks (
    singleton INTEGER PRIMARY KEY CHECK(singleton=1), observed INTEGER NOT NULL, body TEXT NOT NULL)`)
  try {
    db.exec('BEGIN IMMEDIATE')
    const row = db.prepare('SELECT observed,body FROM status_clocks').get()
    if (row && scan.readAt < row.observed) {
      db.exec('ROLLBACK')
      return null
    }
    const prior = row
      ? { clocks: new Map(JSON.parse(row.body)), previousAt: row.observed }
      : backfill(db, scan.readAt)
    const clocks = observe(prior.clocks, scan, prior.previousAt)
    const body = JSON.stringify([...clocks])
    if (row?.observed === scan.readAt && row.body !== body) {
      db.exec('ROLLBACK')
      return null
    }
    if (row?.body === body) db.prepare('UPDATE status_clocks SET observed=?').run(scan.readAt)
    else db.prepare('INSERT OR REPLACE INTO status_clocks VALUES(1,?,?)').run(scan.readAt, body)
    db.exec('COMMIT')
    return clocks
  } catch (error) {
    if (db.isTransaction) db.exec('ROLLBACK')
    if (error.errcode === 5) return null
    throw error
  }
}
