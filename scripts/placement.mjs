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

const namedCapacity = /^capacity ([A-Z][A-Z0-9_-]{1,31}[a-z]?)(?: on ([\w.-]+))?$/
const openCapacity = /^(?:(?:launch|host)\s+)?capacity(?: on ([\w.-]+))?(?:\s*:\s*\S.*)?$/i
const capacityClause = /^(?:(?:launch|host)\s+)?capacity(?:\b|$)/i

function matchesHost(row, target) {
  return !target || target === row.host || target === row.placement?.name
}

export function capacityWaits(tasks, rows) {
  const candidates = rows.filter(r => r.placement && r.status === 'ok')
  const fresh = !rows.some(r => ['stale', 'unknown'].includes(r.status))
  const waits = []
  for (const t of tasks ?? []) {
    if (!['waiting', 'waiting-worker', 'building', 'review'].includes(t.state)) continue
    const clauses = (t.waits ?? '').split(';').map(part => part.trim()).filter(part => capacityClause.test(part))
    if (clauses.length !== 1) continue
    const named = namedCapacity.exec(clauses[0])
    const open = named ? null : openCapacity.exec(clauses[0])
    if (!named && !open) continue
    const title = named ? named[1] : null
    const target = named ? named[2] : open[1]
    const found = !!title && candidates.some(r => r.agents.some(a => a.label === title))
    const hosts = fresh
      ? candidates
          .filter(r => matchesHost(r, target) && !r.placement.reasons.length)
          .map(r => r.placement.name ?? r.host)
          .sort()
      : []
    const fits = hosts.length > 0
    const state = found ? 'check existing worker' : fits ? 'capacity available' : 'waiting for capacity'
    waits.push({ id: 'capacity/' + t.id, title, state, target, lane: t.lane, ...(hosts.length && { hosts }) })
  }
  return waits
}

export function placementChecks(waits, rows = []) {
  const checks = waits.filter(w => w.state !== 'waiting for capacity').map(({ id, title, state, hosts }) => ({
    id,
    reason: (title ? title : 'Launch') + ' ' + state,
    action:
      (state === 'capacity available' && hosts?.length ? 'Open hosts: ' + hosts.join(', ') + '. ' : '') +
      'Check the existing session and current work before using launch-worker. Capacity grants no approval.'
  }))
  const waiting = waits.filter(w => w.state === 'waiting for capacity')
  if (waiting.length && rows.length) {
    for (const row of rows) {
      if (
        row.status !== 'ok' ||
        row.placement?.reasons?.length !== 1 ||
        row.placement.reasons[0] !== 'CI pressure or unknown'
      )
        continue
      if (!waiting.some(w => matchesHost(row, w.target))) continue
      const alias = row.placement.name ?? row.host
      checks.push({
        id: 'capacity/' + row.host,
        reason: 'Host blocked only by admit',
        action:
          'Check coord-feedback ci ' +
          row.host +
          ' and admit ' +
          alias +
          '. Open worker slots while launches wait. Capacity grants no approval.'
      })
    }
  }
  return checks
}
