import { staleTracker } from './operations.mjs'
import { check, thresholds } from './check-policy.mjs'

const ended = new Set(['merged', 'live', 'done', 'dropped', 'parked'])

function restoreMissing(scan, prior) {
  if (!scan.presentIds) return
  for (const [id, old] of prior.clocks) {
    if (!old.open || scan.presentIds.has(id)) continue
    scan.tasks.push({
      ...old.open,
      id,
      state: 'missing',
      prs: [],
      quiet: false,
      waits: null,
      eta: null,
      next: 'Check the source for a move, deletion or sync error before reassigning.',
      missingSince: old.open.missingSince ?? scan.readAt
    })
    if (!scan.missing.includes(id)) scan.missing.push(id)
  }
}

function observe(before, { tasks, readAt }, previousAt) {
  const limits = thresholds(JSON.parse(process.env.COORD_STATUS_THRESHOLDS ?? '{}'))
  const index = { tasks: new Map(), prs: new Map() }
  for (const task of tasks) {
    index.tasks.set(task.id, task)
    for (const pr of task.prs ?? []) index.prs.set('#' + pr.n, pr)
  }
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
    clock.reviews = Object.fromEntries(
      (task.prs ?? [])
        .filter(
          (pr) =>
            pr.rawState === 'open' &&
            pr.draft &&
            pr.evidence?.approved &&
            !['waiting-owner', 'done', 'live', 'merged', 'parked', 'dropped'].includes(task.state)
        )
        .map((pr) => {
          const last = prior?.reviews?.[pr.n]
          return [pr.n, last?.head === pr.evidence.head ? last : { head: pr.evidence.head, since: readAt }]
        })
    )
    if (!ended.has(task.state)) {
      clock.open = { title: task.title, who: task.who, missingSince: task.missingSince }
    }
    clock.check = check(task, clock, index, prior, readAt, limits)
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
    restoreMissing(scan, prior)
    const clocks = observe(prior.clocks, scan, prior.previousAt)
    const body = JSON.stringify([...clocks])
    if (row?.observed === scan.readAt && row.body !== body) {
      db.exec('ROLLBACK')
      return null
    }
    if (row?.body === body) db.prepare('UPDATE status_clocks SET observed=?').run(scan.readAt)
    else db.prepare('INSERT OR REPLACE INTO status_clocks VALUES(1,?,?)').run(scan.readAt, body)
    db.exec('COMMIT')
    for (const clock of clocks.values()) {
      delete clock.open
      delete clock.activity
    }
    return clocks
  } catch (error) {
    if (db.isTransaction) db.exec('ROLLBACK')
    if (error.errcode === 5) return null
    throw error
  }
}
