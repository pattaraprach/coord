import { tracking } from './reconciliation.mjs'
import { staleTracker } from './operations.mjs'
import { reportedWindow } from '../adapters/release-feed.mjs'
import { releaseWindow } from '../adapters/release-window.mjs'
import { topicReports } from './topic-reports.mjs'
import { assignedAgent } from './worker-roster.mjs'
import { statusClocks } from './status-age.mjs'
import { reconcileDecisions } from './decision-reconciliation.mjs'
import { issueLinks } from '../adapters/issue-links.mjs'
import { displayWork } from '../adapters/work-title.mjs'
import { DatabaseSync } from 'node:sqlite'
import { reconcile } from '../adapters/workboard.mjs'
import { releaseJourneys } from './release-history.mjs'

const hour = 3600000
const hours = [9, 12, 15, 18]
export function schedule(now) {
  const bangkok = new Date(now + 7 * hour)
  const day = Date.UTC(bangkok.getUTCFullYear(), bangkok.getUTCMonth(), bangkok.getUTCDate()) - 7 * hour
  const times = [hours.at(-1) - 24, ...hours, hours[0] + 24].map(n => day + n * hour)
  const next = times.findIndex(time => time > now)
  return { slot: times[next - 1], next: times[next] }
}

function interval(current, prior) {
  const { tasks, missing } = current
  if (prior?.coverage !== current.coverage) prior = null
  const old = new Map(prior?.tasks.map(task => [task.id, task]))
  const comparable = task => JSON.stringify(task, (k, v) => k === 'created' ? undefined : v)
  const changed = prior ? tasks.filter(task => comparable(task) !== comparable(old.get(task.id)))
    .map(task => ({ id: task.id, before: old.get(task.id)?.state ?? 'new to view', state: task.state })) : []
  const currentIds = new Set(tasks.map(task => task.id))
  for (const task of prior?.tasks ?? []) {
    if (!currentIds.has(task.id)) changed.push({ id: task.id, before: task.state,
      state: missing.includes(task.id) ? 'missing from workboard' : 'left view' })
  }
  return { comparedAt: prior?.readAt ?? null, changed }
}

function summarize(current, prior, requests) {
  const { tasks, missing, readAt, modified } = current
  const currentIds = new Set(tasks.map(task => task.id))
  const prs = tasks.flatMap(task => task.prs)
  const byState = state => prs.filter(pr => pr.state === state).map(pr => pr.n)
  const needsAttention = tasks.filter(task => task.quiet || ['waiting-owner','untriaged'].includes(task.state)
    || task.prs.some(p => ['failed checks','conflict'].includes(p.state))).map(task => task.id)
  const nextSteps = tasks.filter(t => !['merged', 'live', 'dropped', 'done', 'parked'].includes(t.state))
    .sort((a,b) => Number(b.state === 'untriaged') - Number(a.state === 'untriaged')
      || (b.touched ?? '').localeCompare(a.touched ?? '') || a.id.localeCompare(b.id))
    .map(({ id, title, next, who, waits, state, quiet, decisionReview }) =>
      ({ id, title, next, who, waits, state, quiet, decisionReview }))
  return {
    readAt, modified, missing, dropped: tasks.filter(t => t.state === 'dropped').map(({id, title, note}) => ({id, title, note})), ...interval(current, prior), needsAttention, nextSteps,
    coverage: current.coverage, total: tasks.length, counts: Object.fromEntries([...new Set(nextSteps.map(t => t.state))].sort()
      .map(state => [state, nextSteps.filter(t => t.state === state).length])),
    unmatched: requests.filter(s => s.kind === 'request' && !s.related.some(id => currentIds.has(id) && !missing.includes(id))).length,
    merged: byState('merged on main'), dependent: byState('merged on branch'),
    deployed: byState('deployed'), blockers: [...byState('failed checks'), ...byState('conflict')],
    drafts: byState('draft'), unknownBase: byState('unknown base'), openChecksPassed: byState('checks passed')
  }
}

export function briefings(dbPath, workboard, suggestions, now = Date.now(), workers = [], snapshot) {
  const db = new DatabaseSync(dbPath, { timeout: 3000 })
  try {
    db.exec('CREATE TABLE IF NOT EXISTS briefings (slot INTEGER PRIMARY KEY, snapshot TEXT NOT NULL, summary TEXT NOT NULL)')
    const { slot, next } = schedule(now)
    const window = reportedWindow(releaseWindow(workboard), now, process.env.COORD_RELEASE_LEDGER,
      process.env.COORD_RELEASE_CHECKOUT)
    let current
    try {
      current = reconcile(workboard, suggestions, now, window)
      for(const task of current.tasks) {
        if(['building','waiting-worker','review'].includes(task.state)) task.agent=assignedAgent(task.who, workers)
      }
    } catch {
      current = null
    }
    const reports = topicReports(db, suggestions, current && !staleTracker(current.modified, now) ? current.tasks : undefined)
    const pending = suggestions.filter(s => !reports.some(r =>
      r.source === s.source && r.key === s.key && r.revision === s.revision))
    if (current) reconcileDecisions(dbPath, current, window?.reported ? window.decisionRef : undefined)
    const clocks = current && statusClocks(db, current)
    if (current && !clocks) for (const task of current.tasks) delete task.decisionReview
    let latest = null
    let sinceSaved
    const journeys = current ? releaseJourneys(db, current) : {}
    if (current) {
      delete current.presentIds
      const prior = db.prepare('SELECT slot FROM briefings ORDER BY slot DESC LIMIT 1').get()
      const baseline = db.prepare('SELECT snapshot FROM briefings WHERE slot < ? ORDER BY slot DESC LIMIT 1').get(slot)
      const linked = new Set(snapshot && !staleTracker(current.modified, now)
        ? tracking(snapshot, current.tasks, reports).filter(t => t.automatic).map(t => JSON.stringify([t.source, t.key]))
        : [])
      latest = summarize(current, baseline && JSON.parse(baseline.snapshot),
        pending.filter(item => !linked.has(JSON.stringify([item.source, item.key]))))
      if (clocks) latest.coordinatorChecks = [...clocks]
        .filter(([, clock]) => clock.check?.actor !== 'owner' && clock.check?.dueAt <= now)
        .sort((a, b) => a[1].check.dueAt - b[1].check.dueAt)
        .map(([id, { check }]) => ({ id, ...check }))
      if (!prior || prior.slot < slot) {
        db.exec('BEGIN IMMEDIATE')
        db.prepare('INSERT INTO briefings SELECT ?,?,? WHERE NOT EXISTS (SELECT 1 FROM briefings WHERE slot>=?)')
          .run(slot, JSON.stringify(current), JSON.stringify(latest), slot)
        db.prepare('DELETE FROM briefings WHERE slot < ?').run(slot - 14 * 24 * hour)
        db.exec('COMMIT')
      }
      const saved = db.prepare('SELECT snapshot FROM briefings WHERE slot = ?').get(slot)
      if (saved) sinceSaved = interval(current, JSON.parse(saved.snapshot))
    }
    const history = db.prepare('SELECT slot,summary FROM briefings ORDER BY slot DESC LIMIT 8').all()
      .map(row => ({ slot: row.slot, ...JSON.parse(row.summary) }))
    const lookup = issueLinks()
    const tasks = (current?.tasks ?? []).map(task => ({
      ...task, display: displayWork(task), issues: lookup(task), clock: clocks?.get(task.id)
    }))
    const releasePlan = current?.releasePlan
    for (const train of releasePlan?.trains ?? []) {
      for (const stage of train.stages) {
        if (!stage.issue) continue
        const match = lookup({ title: stage.issue }).find(i => i.identifier === stage.issue)
        if (match) stage.issueUrl = match.url
      }
    }
    return {
      hours, next, latest, sinceSaved, unavailable: !current, history, journeys, releasePlan, reports, releaseWindow: current ? window : undefined,
      tasks, modified: current?.modified ?? null, freshness: current?.freshness ?? null
    }
  } finally {
    db.close()
  }
}
