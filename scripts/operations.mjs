import { continuityView } from './continuity.mjs'
import { gateChecks } from '../adapters/merge-train.mjs'
import { capacityWaits, placementChecks } from './placement.mjs'
import { auditChecks } from './ci-audit.mjs'
import { ciChecks } from './ci-pressure.mjs'
import { hostChecks } from './host-health.mjs'
import { roster } from './worker-roster.mjs'
import { gapChecks, reconciliation } from './reconciliation.mjs'
import { readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { randomUUID } from 'node:crypto'

export function publishHealth(db, health) {
  const path = db + '.monitor.json'
  const temp = path + '.' + randomUUID()
  try {
    writeFileSync(temp, JSON.stringify(health), { mode: 0o600, flag: 'wx' })
    renameSync(temp, path)
  } finally {
    rmSync(temp, { force: true })
  }
}

export function readHealth(db) {
  if (!db) return {}
  try {
    return JSON.parse(readFileSync(db + '.monitor.json', 'utf8'))
  } catch (err) {
    return err.code === 'ENOENT' ? {} : { failed: true }
  }
}

export function staleTracker(modified, now = Date.now()) {
  const seconds = Number(process.env.COORD_TRACKER_MAX_AGE ?? 1800)
  return (
    !Number.isFinite(modified) ||
    modified <= 0 ||
    !Number.isSafeInteger(seconds) ||
    seconds < 1 ||
    modified > now + 60000 ||
    now - modified > seconds * 1000
  )
}

export function operations(db, snapshot, briefing, links) {
  const health = readHealth(db)
  const alerts = []
  const add = (kind, id, actor, action, detail = '') => alerts.push({ kind, id, actor, action, detail })
  const { queue = [], hosts = [] } = snapshot.dispatch ?? {}
  const { work = [], requests = [] } = snapshot
  const queued = new Set(queue.map((item) => item.id))
  if (snapshot.dispatch?.fleet_unavailable)
    add('fleet unavailable', 'fleet', 'operator', 'Check the project ledgers. New grants are blocked.')
  if (snapshot.dispatch?.paused)
    add('dispatch paused', 'restore', 'owner', 'Reconcile outstanding work and hosts before resuming.')
  if (health.failed || (health.at != null && Math.abs(Date.now() / 1000 - health.at) > 180))
    add('monitor', 'scan', 'operator', 'Check the last scan and retry.')
  if (health.intake?.failed) add('monitor', 'intake', 'operator', 'Refresh the tracker and retry pending intake.')
  if (health.observations?.failed)
    add('monitor', 'pr', 'operator', 'Reconcile missing or conflicting PR evidence.')
  if (health.handoff?.state === 'candidate')
    add('handoff', 'candidate', 'coordinator', 'Read the current briefing and accept the handoff.')
  let continuity
  try {
    continuity = continuityView(db)
  } catch {
    add('handoff', 'settings', 'operator', 'Check private coordinator settings.')
  }
  if (continuity?.problem && continuity.problem !== 'Waiting for current pass')
    add('handoff', 'transfer', 'operator', continuity.problem, continuity.phase)
  const heartbeat = health.handoff?.heartbeat
  if (heartbeat && heartbeat.source !== 'Coord' && !['scheduled', 'running', 'succeeded'].includes(heartbeat.state))
    add('handoff', 'heartbeat', 'operator', heartbeat.state === 'busy'
      ? 'Main was busy at the scheduled time. Confirm coverage before retrying.'
      : 'Check the pass timer and its target before starting another.', heartbeat.state)
  if (briefing?.unavailable || (briefing && staleTracker(briefing.modified))) {
    const syncDetail =
      briefing?.freshness?.source === 'sync_state'
        ? briefing.freshness.error || briefing.freshness.status
        : ''
    add('stale source', 'tracker', 'operator', 'Restore the workboard feed. Treat task rows as historical.', syncDetail)
  } else {
    if (briefing?.freshness?.state === 'degraded') {
      add(
        'sync degraded',
        'tracker',
        'operator',
        'Last workboard sync failed; using prior snapshot until expiry.',
        briefing.freshness.error || 'Sync failed'
      )
    }
    if (briefing?.latest?.coordinatorChecks) {
      for (const check of briefing.latest.coordinatorChecks)
        add('coordinator check', check.id, 'coordinator', check.action, check.reason)
    } else if (briefing?.latest) {
      add('timing unavailable', 'tracker', 'operator', 'Retry the tracker scan before assessing waits.')
    }
  }
  for (const check of gateChecks(health.gates, briefing?.tasks))
    add('gate review', check.id, 'coordinator', check.action, check.reason)
  for (const check of auditChecks(health.audit)) add('CI review', check.id, 'coordinator', check.action, check.reason)
  for (const check of ciChecks(health.ci)) add('CI pressure', check.id, 'coordinator', check.action, check.reason)
  const workers = roster(health)
  if (health.placementFailed)
    add('placement unavailable', 'placement', 'operator', 'Inspect the launcher before assigning more work.')
  if (health.pickup?.state === 'reconcile')
    add('check session', 'attempt/' + health.pickup.attempt, 'operator', 'Confirm the original session before retrying.')
  if (briefing && !briefing.unavailable && !staleTracker(briefing.modified)) {
    const waits = capacityWaits(briefing.tasks, workers)
    for (const wait of waits)
      add(
        wait.state,
        wait.id,
        'coordinator',
        wait.hosts?.length
          ? 'Open hosts: ' + wait.hosts.join(', ') + '. Confirm pickup through the launcher.'
          : 'Confirm pickup through the launcher.',
        wait.title ?? 'launch capacity'
      )
    for (const check of placementChecks(waits, workers)) {
      if (check.reason === 'Host blocked only by admit') add('capacity admit', check.id, 'coordinator', check.action, check.reason)
    }
  }
  for (const check of hostChecks(workers)) {
    if (!health.observers.failed?.includes(check.id.slice(5))) add('host check',check.id,'coordinator',check.action,check.reason)
  }
  for (const host of health.observers?.failed ?? []) {
    add(
      'host unavailable',
      host,
      'operator',
      'Capacity unknown. Keep new work off this host until the next reading.'
    )
  }
  for (const host of hosts) {
    if (!host.fresh)
      add(
        'stale host',
        host.host,
        'operator',
        'Restore capacity readings before admitting work.',
        host.reserved + ' reserved'
      )
  }
  for (const item of queue) {
    if (item.eligibility === 'satisfied' && !item.due && item.state !== 'held') continue
    if (item.state === 'result') {
      add(
        item.due ? 'overdue evidence' : 'submitted evidence',
        item.id,
        'owner',
        'Check the evidence in Requests.',
        [
          item.deliverable,
          'attempt ' + item.attempt + ' / generation ' + item.generation,
          item.environment,
          item.sha256,
          item.text
        ]
          .filter(Boolean)
          .join(' · ')
      )
    } else if (item.state === 'held' || (item.due && ['claimed', 'running'].includes(item.state))) {
      add(
        'recovery',
        item.id,
        'operator',
        item.next_action,
        [item.host, item.worker, item.text].filter(Boolean).join(' · ')
      )
    } else if (item.state === 'queued' && item.eligibility === 'eligible') {
      add(
        item.due ? 'overdue pickup' : 'awaiting pickup',
        item.id,
        'execution',
        item.next_action,
        [item.deliverable, item.text].filter(Boolean).join(' · ')
      )
    }
  }
  const assigned = new Set()
  for (const item of work) {
    if (!['cancelled', 'satisfied', 'scope_changed'].includes(item.status))
      assigned.add(JSON.stringify([item.request, item.deliverable]))
    if (queued.has(item.id) && item.status === 'eligible') continue
    if (item.due || item.status === 'eligible')
      add(
        item.due ? 'overdue work' : 'awaiting assignment',
        item.id,
        item.next_actor,
        item.next_action,
        item.deliverable
      )
  }
  for (const request of requests) {
    if (['cancelled', 'fulfilled'].includes(request.status)) continue
    for (const [i, name] of (request.missing ?? []).entries()) {
      if (!assigned.has(JSON.stringify([request.id, name])))
        add(
          'unassigned deliverables',
          request.id + '.' + request.revision + '.' + i,
          'owner',
          'Set the next action or verify existing proof.',
          name
        )
    }
  }
  const intake = reconciliation(snapshot, briefing, links, briefing && staleTracker(briefing.modified))
  for (const row of intake.remaining)
    add('message review', '#' + row.receipt, 'coordinator', row.action, [row.label, ...row.related].join(' · '))
  for (const [receipt, check] of gapChecks(intake))
    add('suggested requests', '#' + receipt, 'coordinator', check.action, check.reason)
  for (const task of briefing?.tasks ?? []) {
    if (briefing.latest?.coordinatorChecks?.some((check) => check.id === task.id)) continue
    if (
      task.state === 'dropped' ||
      (!task.clock?.check && (task.quiet || (task.state === 'waiting' && !task.waits)))
    ) {
      add(
        'tracker follow-up',
        task.id,
        task.who || 'coordinator',
        task.state === 'dropped'
          ? 'Confirm the reason for dropping this work.'
          : task.quiet
            ? 'Check progress with the assigned worker.'
            : 'Identify the missing prerequisite.',
        task.title
      )
    }
  }
  return {
    handoff: health.handoff,
    continuity,
    checkDelivery: health.checkDelivery,
    workers,
    alerts,
    intake
  }
}
