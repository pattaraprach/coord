// Permission payloads include commands and project details. Return only the count.
export const healthProbe = `
python3 -c '
import json,os,shutil,subprocess
disk=shutil.disk_usage(os.path.expanduser("~")).free//1048576
permits=None
if shutil.which("paseo"):
    try:
        p=subprocess.run(["paseo","permit","ls","--json"],capture_output=True,timeout=3,check=True)
        items=json.loads(p.stdout)
        if isinstance(items,list): permits=len(items)
    except (ValueError,subprocess.SubprocessError,OSError): pass
print(json.dumps([disk,permits]))' || echo unknown`

export function diskLimits(raw, hosts) {
  const limits = JSON.parse(raw ?? '{}')
  if (
    !limits ||
    typeof limits !== 'object' ||
    Array.isArray(limits) ||
    Object.entries(limits).some(
      ([host, value]) => !hosts.includes(host) || !Number.isSafeInteger(value) || value < 1 || value > 1048576
    )
  )
    throw Error('Use a positive disk floor in GiB per configured host')
  return limits
}

export function hostHealth(raw, freeMb, cpuIdle, floor) {
  let diskMiB = null,
    permits = null
  try {
    const sample = JSON.parse(raw)
    if (Array.isArray(sample) && sample.length === 2) {
      if (Number.isSafeInteger(sample[0]) && sample[0] >= 0) diskMiB = sample[0]
      if (Number.isSafeInteger(sample[1]) && sample[1] >= 0) permits = sample[1]
    }
  } catch {
    return { diskMiB: null, permits: null, freeMb, cpuIdle, floorGiB: floor, lowDisk: false }
  }
  return {
    diskMiB,
    permits,
    freeMb,
    cpuIdle,
    floorGiB: floor,
    lowDisk: diskMiB !== null && floor !== undefined && diskMiB < floor * 1024
  }
}

export function hostChecks(rows) {
  return rows.flatMap(({ host, status, health, agents = [], placement }) => {
    const flags = []
    if (status === 'stale' || status === 'unknown') flags.push('Inventory unknown')
    const checks = []
    if (status === 'ok' && placement?.active > placement?.cap)
      checks.push({id:'capacity/' + host, reason:'Over worker cap',
        action: placement.active + ' active, limit ' + placement.cap + '. Hold new launches. No permission needed.'})
    if (health?.lowDisk) flags.push('Low disk')
    if (health?.diskMiB === null) flags.push('Disk unknown')
    if (status === 'ok' && health?.permits === null) flags.push('Permissions unknown')
    if (status === 'ok' && health?.permits > 0)
      checks.push({id:'permit/' + host, reason:'Paseo permission request',
        action: health.permits + ' pending at last scan. Recheck permit ls on this host. Only act on a current request.'})
    if (agents.some((a) => !['running', 'idle'].includes(a.status))) flags.push('Worker needs attention')
    if (flags.length) checks.unshift({
            id: 'host/' + host,
            reason: flags.join(' · '),
            action: 'Check fleet before assigning work. ' + (health?.lowDisk ? 'Disk is below ' + health.floorGiB + ' GiB. ' : '') +
              'No automatic approval or restart.'
    })
    return checks
  })
}

export function fleetSummary(rows) {
  if (!rows.length) throw Error('No worker inventory. Check the monitor.')
  return Object.fromEntries(
    rows.map(({ host, status, health, agents = [], placement }) => {
      const entry = { status }
      if (placement) {
        entry.cap = placement.cap
        entry.active = placement.active
        entry.blockedBy = placement.reasons
      }
      if (health) {
        const gib = (n) => (n === null ? null : Math.floor((n / 1024) * 10) / 10)
        Object.assign(entry, {
          diskGiB: gib(health.diskMiB),
          memoryGiB: gib(health.freeMb),
          cpuIdle: health.cpuIdle
        })
        if (health.lowDisk) entry.lowDisk = true
      }
      if (status === 'ok') {
        entry.running = agents.filter((a) => a.status === 'running').length
        entry.permits = health?.permits ?? null
        const attention = agents.filter((a) => !['running', 'idle'].includes(a.status))
        if (attention.length) entry.attention = attention.map((a) => a.id.slice(0, 8) + ' ' + a.status)
      }
      return [host, entry]
    })
  )
}
