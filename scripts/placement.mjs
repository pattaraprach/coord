import { cycle } from './worker.mjs'
import { roster } from './worker-roster.mjs'
import { ciConfig, ciView } from './ci-pressure.mjs'

const now = () => Math.floor(Date.now() / 1000)

export async function observePlacement(health, launcher, aliases, at = now()) {
  if (!launcher) return
  const rows = roster(health, at)
  const map = JSON.parse(aliases)
  if (!map || typeof map !== 'object' || Array.isArray(map)) throw Error('Invalid placement routes')
  const bindings = Object.entries(map)
  if (!bindings.length || new Set(Object.values(map)).size !== bindings.length ||
      bindings.some(([host, name]) => !rows.some(r => r.host === host) || typeof name !== 'string' || !/^[a-zA-Z0-9][\w.-]{0,62}$/.test(name)))
    throw Error('Invalid placement routes')
  const { placement } = await import('../adapters/paseo/placement.mjs')
  const report = await placement(launcher)
  const groups = ciConfig(process.env.COORD_CI_HOSTS)
  const jumps = JSON.parse(process.env.COORD_OBSERVER_JUMPS ?? '{}')
  const pressure = health.ci ? ciView(health.ci, undefined, at).hosts : {}
  for (const [host, name] of bindings) {
    const row = rows.find(r => r.host === host)
    const sample = Object.hasOwn(report, name) ? report[name] : { reasons: ['capacity unknown'] }
    const reasons = new Set(sample.reasons)
    if (row.status !== 'ok' || row.health?.diskMiB == null || !row.health.floorGiB) reasons.add('inventory unknown')
    if (row.health?.lowDisk) reasons.add('low disk')
    if (pressure[host]?.state !== 'clear') reasons.add('CI pressure or unknown')
    if (sample.active >= sample.cap) reasons.add('worker cap')
    if (sample.heavy >= sample.slots) reasons.add('heavy slots busy')
    row.placement = { ...sample, name, ...(groups[host] && {group:groups[host]}),
      ...(jumps[host] && {jump:jumps[host]}), reasons: [...reasons] }
  }
}

export async function pickSession(db, health, queue, launcher, path) {
  if (!path || !queue?.some(q => q.state === 'queued')) return
  const { sessionPolicy, startSession } = await import('../adapters/paseo/placement.mjs')
  const policy = sessionPolicy(path)
  const inventory = roster(health)
  if (inventory.some(r => r.status === 'stale')) return { state: 'unknown' }
  const rows = inventory.filter(r => r.placement)
  if (!rows.length || rows.some(r => r.status !== 'ok')) return { state: 'unknown' }
  const titles = new Set(rows.flatMap(r => r.agents.map(a => a.label)))
  const allowed = policy.jobs.filter(j => !titles.has(j.title) && queue.some(q =>
    q.state === 'queued' && ['id', 'request', 'revision', 'subject', 'deliverable', 'repo'].every(k => q[k] === j[k])))
  const jobs = queue.filter(q => q.state === 'queued' && allowed.some(j => j.id === q.id))
  const checked = new Set()
  for (const job of jobs) {
    for (const row of rows) {
      const { host, placement, at, health: sample } = row
      if (checked.has(host) || placement.reasons.length || (job.allowed_host && job.allowed_host !== host)) continue
      if (!health.ci?.hosts?.[host] || ciView(health.ci,host,now()).hosts[host].state !== 'clear') continue
      checked.add(host)
      const config = { ...policy, jobs: allowed, db, host, worker: 'placement-' + host, slots: 1,
        start: (j, assignment, pickup) => startSession(launcher, placement.name, policy.proofs, j, assignment, pickup) }
      const reply = await cycle(config, () => ({ kind: 'host', observed_at: at, cores: placement.cores,
        free_mb: sample.freeMb, cpu_idle: sample.cpuIdle }))
      if (!['idle', 'waiting'].includes(reply.state) && !(reply.state === 'running' && !reply.deadline)) return reply
    }
  }
  return { state: 'waiting' }
}

export function capacityWaits(tasks, rows) {
  const candidates = rows.filter(r => r.placement && r.status === 'ok')
  const waits = []
  for (const t of tasks ?? []) {
    if (!['waiting', 'waiting-worker', 'building', 'review'].includes(t.state)) continue
    const clauses = (t.waits ?? '').split(';').map(part => part.trim()).filter(part => part.startsWith('capacity '))
    if (clauses.length !== 1) continue
    const match = /^capacity ([A-Z][A-Z0-9_-]{1,31}[a-z]?)(?: on ([\w.-]+))?$/.exec(clauses[0])
    if (!match) continue
    const [, title, target] = match
    const found = candidates.some(r => r.agents.some(a => a.label === title))
    const fits = !rows.some(r => ['stale', 'unknown'].includes(r.status)) && candidates.some(r => (!target || target === r.host) && !r.placement.reasons.length)
    const state = found ? 'check existing worker' : fits ? 'capacity available' : 'waiting for capacity'
    waits.push({ id: 'capacity/' + t.id, title, state, target, lane: t.lane })
  }
  return waits
}

export function placementChecks(waits) {
  return waits.filter(w => w.state !== 'waiting for capacity').map(({ id, title, state }) => ({
    id, reason: title + ' ' + state,
    action: 'Check the existing session and current work before using launch-worker. Capacity grants no approval.'
  }))
}
