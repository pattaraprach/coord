import { recoverBases } from './merge-evidence.mjs'
import { changeScope, evidence } from './change-scope.mjs'
import { branchParents, readPlan, releasePlan, workKind } from './release-plan.mjs'
import { DatabaseSync } from 'node:sqlite'
import { statSync } from 'node:fs'
import { referencePattern, taskIdPattern, waitingPr } from './identifiers.mjs'

function parseTimestamp(value) {
  if (typeof value === 'number' && Number.isSafeInteger(value) && value > 0) return value
  if (typeof value === 'string' && /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?(?:Z|[+-]\d\d:?\d\d)$/.test(value)) {
    const parsed = Date.parse(value)
    if (Number.isFinite(parsed) && parsed > 0) return parsed
  }
  return null
}

function isExpired(timestamp, now) {
  const seconds = Number(process.env.COORD_TRACKER_MAX_AGE ?? 1800)
  return (
    !Number.isFinite(timestamp) ||
    timestamp <= 0 ||
    !Number.isSafeInteger(seconds) ||
    seconds < 1 ||
    timestamp > now + 60000 ||
    now - timestamp > seconds * 1000
  )
}

export function readFreshness(db, path, now = Date.now(), project = process.env.COORD_TRACKER_REPO) {
  let rows
  try {
    rows = db
      .prepare('SELECT project, last_success_at, last_attempt_at, last_status, last_error FROM sync_state')
      .all()
  } catch {
    const modified = Math.max(
      ...[path, path + '-wal'].map((file) => statSync(file, { throwIfNoEntry: false })?.mtimeMs ?? 0)
    )
    return {
      modified,
      freshness: {
        source: 'mtime',
        project: typeof project === 'string' && project.trim() ? project.trim() : null,
        state: isExpired(modified, now) ? 'stale' : 'fresh',
        status: 'mtime',
        lastSuccessAt: modified > 0 ? modified : null,
        lastAttemptAt: null,
        error: null
      }
    }
  }
  const normalizedProject = typeof project === 'string' && project.trim() ? project.trim() : null
  const row = normalizedProject
    ? rows.find((entry) => entry.project === normalizedProject)
    : rows.length === 1
      ? rows[0]
      : null
  const lastSuccessAt = parseTimestamp(row?.last_success_at)
  const lastAttemptAt = parseTimestamp(row?.last_attempt_at)
  const status = row?.last_status ?? (rows.length ? (normalizedProject ? 'wrong-project' : 'ambiguous') : 'never')
  const error =
    typeof row?.last_error === 'string' && row.last_error.trim() ? row.last_error.trim().slice(0, 200) : null
  const modified = lastSuccessAt ?? 0
  const stale = isExpired(modified, now)
  const state = stale ? 'stale' : status === 'failed' ? 'degraded' : 'fresh'
  return {
    modified,
    freshness: {
      source: 'sync_state',
      project: row?.project ?? normalizedProject,
      state,
      status,
      lastSuccessAt,
      lastAttemptAt,
      error
    }
  }
}

function prState(pr) {
  if (pr.state === 'merged') {
    if (pr.live && /^[a-f0-9]{7,64}$/i.test(pr.live)) return 'deployed'
    if (!pr.base) return 'unknown base'
    return pr.base === 'main' ? 'merged on main' : 'merged on branch'
  }
  if (pr.state !== 'open') return pr.state
  if (pr.merge === 'DIRTY') return 'conflict'
  if (pr.checks === 'failure') return 'failed checks'
  if (pr.draft) return 'draft'
  if (pr.base !== 'main') return 'dependent PR'
  return pr.checks === 'success' ? 'checks passed' : 'checks unconfirmed'
}

function readTask(task, prs, now, parents, plan) {
  const changes = prs.map((pr) => ({
    n: pr.n,
    base: pr.base,
    recoveredMerge: pr.recoveredMerge,
    live: pr.live,
    state: prState(pr),
    rawState: pr.state ?? 'unknown',
    title: pr.title,
    branch: pr.branch,
    checks: pr.checks || null,
    draft: !!pr.draft,
    merge: pr.merge,
    pushed: pr.pushed,
    mergedAt: pr.merged_at,
    mergedSha: /^[a-f0-9]{40}$/i.test(pr.merged_sha) ? pr.merged_sha.toLowerCase() : undefined,
    evidence: evidence(pr),
    parent: parents.get(pr.n),
    ...workKind(task, pr, plan)
  }))
  const last = Math.max(
    Date.parse(task.touched) || 0,
    ...prs.filter((p) => p.state === 'open').map((p) => Date.parse(p.pushed) || 0)
  )
  const quiet =
    !['waiting', 'waiting-owner', 'dropped', 'live', 'done', 'parked', 'merged'].includes(task.state) &&
    last > 0 &&
    now - last > 12 * 3600000
  return { ...task, quiet, prs: changes, scope: changeScope(changes) }
}

export function reconcile(path, items, now, window) {
  const plan = readPlan(path)
  const required = new Set(plan.roots.flatMap((root) => [root.id, ...root.entries.map((e) => e.task)]))
  const ids = new Set(items.flatMap((item) => item.related))
  const references = new Set(items.flatMap((item) => item.references ?? []))
  const releaseItems = Array.isArray(window?.items) ? window.items.slice(0, 40) : []
  const gates = Array.isArray(window?.gates) ? window.gates.slice(0, 10) : []
  for (const item of releaseItems) {
    if (typeof item?.id === 'string') required.add(item.id.trim())
  }
  for (const entry of [...releaseItems, ...gates]) {
    if (Number.isSafeInteger(entry?.pr)) references.add('#' + entry.pr)
  }
  const db = new DatabaseSync(path, { readOnly: true, timeout: 3000 })
  try {
    db.exec('PRAGMA query_only=ON; BEGIN')
    const columns = new Set(db.prepare("SELECT name FROM pragma_table_info('tasks')").all().map(row => row.name))
    const optional = ['created', 'lane'].filter(name => columns.has(name)).map(name => ',' + name).join('')
    const rows = db
      .prepare(`SELECT id,title,state,who,"next",waits,eta,touched${optional} FROM tasks ORDER BY touched DESC,id`)
      .all()
    for (const task of rows) {
      if (references.size) {
        const title = (task.title ?? '').replace(/https?:\/\/\S+/gi, '').toUpperCase()
        const matches = title.match(referencePattern()) ?? []
        if (matches.some(ref => !ref.startsWith('#') && references.has(ref))) required.add(task.id)
      }
      const pr = waitingPr(task)
      if (pr) references.add(pr)
      else if (task.state === 'waiting' && task.waits?.trim()) required.add(task.waits.trim())
    }
    const dropped = rows.filter(task => task.state === 'dropped').map(task => task.id)
    const droppedNotes = new Map()
    if (dropped.length && db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='notes'").get()) {
      const notes = db.prepare(`SELECT task,text FROM (
        SELECT task,text,row_number() OVER (PARTITION BY task ORDER BY at DESC) AS latest FROM notes
        WHERE task IN (SELECT value FROM json_each(?))) WHERE latest=1`)
      for (const {task,text} of notes.iterate(JSON.stringify(dropped))) droppedNotes.set(task, text)
    }
    const prs = db.prepare('SELECT * FROM prs ORDER BY n').all()
    recoverBases(prs, process.env.COORD_RELEASE_CHECKOUT, process.env.COORD_TRACKER_REPO)
    const parents = branchParents(prs)
    const ancestors = new Set(parents.values())
    const perTask = new Map()
    for (const pr of prs) {
      if (!perTask.has(pr.task)) perTask.set(pr.task, [])
      perTask.get(pr.task).push(pr)
      if (ancestors.has(pr.n) || pr.state === 'open' || references.has('#' + pr.n)) required.add(pr.task)
    }
    const tasks = []
    const remaining = new Set(ids)
    for (const task of rows) {
      const referenced = remaining.delete(task.id)
      const closed = ['merged', 'live', 'done', 'dropped', 'parked'].includes(task.state)
      if (!referenced && !required.has(task.id) && closed && !(Date.parse(task.touched) >= now - 86400000))
        continue
      const id = task.id
      if (task.state === 'dropped') task.note = droppedNotes.get(id) ?? null
      const row = readTask(task, perTask.get(id) ?? [], now, parents, plan)
      if (row.state === 'waiting-owner') {
        const sha = /^MERGED ([a-f0-9]{8,64})\. Waits owner release answer\b/i.exec(row.next ?? '')?.[1].toLowerCase()
        if (sha) {
          const matches = prs.filter(p => p.state === 'merged' && p.base === 'main' && p.merged_sha?.startsWith(sha))
          if (matches.length === 1) row.releasePr = matches[0].n
        }
      }
      tasks.push(row)
    }
    const { modified, freshness } = readFreshness(db, path, now)
    db.exec('COMMIT')
    return {
      tasks,
      presentIds: new Set(rows.map(row => row.id)),
      releasePlan: releasePlan(tasks, plan),
      missing: [...remaining].sort(),
      modified,
      freshness,
      readAt: now,
      coverage: 'active'
    }
  } finally {
    db.close()
  }
}

export function fileReferences(path) {
  if (!path) return {}
  const db = new DatabaseSync(path, { readOnly: true, timeout: 500 })
  try {
    if (!db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='notes'").get()) return {}
    const refs = new Map()
    const query = db.prepare('SELECT task, substr(text,1,8192) AS body FROM notes ORDER BY at DESC LIMIT 10000')
    for (const { task, body } of query.iterate()) {
      if (!taskIdPattern().test(task)) continue
      for (const ref of body.toUpperCase().match(referencePattern({ legacy: true })) ?? []) {
        if (ref.startsWith('#') || ref.startsWith('ADR')) continue
        if (!refs.has(task)) refs.set(task, new Set())
        if (refs.get(task).size < 64) refs.get(task).add(ref)
      }
    }
    return Object.fromEntries([...refs].map(([task, ids]) => [task, [...ids]]))
  } finally {
    db.close()
  }
}
