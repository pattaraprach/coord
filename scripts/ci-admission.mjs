import { ciState, ciView } from './ci-pressure.mjs'
import { probeCi } from './host-observer.mjs'
import { roster } from './worker-roster.mjs'

export function ciCandidates(health, at = Math.floor(Date.now() / 1000)) {
  const rows = roster(health, at)
  const pressure = health.ci?.hosts ? ciView(health.ci, undefined, at).hosts : {}
  return rows
    .filter(
      (row) =>
        row.status === 'ok' &&
        row.placement?.name &&
        Number.isSafeInteger(pressure[row.host]?.at) &&
        pressure[row.host]?.state === 'clear'
    )
    .map((row) => row.placement.name)
}

export async function checkAdmission(health, alias, probe = probeCi, now = () => Math.floor(Date.now() / 1000)) {
  const hold = (reason) => ({ allowed: false, reason })
  const at = now()
  const rows = roster(health, at).filter((row) => row.placement?.name === alias)
  if (!alias || rows.length !== 1 || rows[0].status !== 'ok') return hold('No fresh worker inventory')
  const { host, placement } = rows[0]
  const previous = health.ci?.hosts?.[host]
  if (!previous || !Number.isSafeInteger(previous.at) || ciView(health.ci, host, at).hosts[host].state !== 'clear')
    return hold('CI pressure or missing reading')
  if (previous.slice && !placement.group) return hold('CI budget unavailable')
  let fresh
  try {
    fresh = await probe(host, placement.group ?? null, placement.jump ? { [host]: placement.jump } : {})
  } catch {
    return hold('Host check failed')
  }
  const checked = now()
  if (checked < at || checked - at > 15 || checked - rows[0].at >= 120 || checked - previous.at >= 180)
    return hold('Reading expired during preflight')
  if (!fresh || !!previous.slice !== !!fresh.slice) return hold('Incomplete CI check')
  const result = ciState({ [host]: fresh }, health.ci, checked).hosts[host]
  if (result.state !== 'clear') return hold(result.flags[0] ?? 'Heavy tests running')
  if (fresh.free < 14 * 1024) return hold('RAM below 14 GiB')
  return { allowed: true, host, checked }
}
