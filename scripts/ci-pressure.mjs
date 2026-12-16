import { readFileSync } from 'node:fs'

const probe = readFileSync(new URL('./ci-probe.py', import.meta.url), 'utf8')
const mib = (n) => Number.isSafeInteger(n) && n >= 0 && n < 2 ** 40
const suite = /^(?:[A-Za-z0-9_.-]{1,105}\.Tests|testhost)$/

export function ciConfig(raw) {
  const config = JSON.parse(raw ?? '{}')
  if (!config || Array.isArray(config) || typeof config !== 'object' || Object.keys(config).length > 12)
    throw Error('Invalid CI hosts')
  for (const [host, group] of Object.entries(config)) {
    if (!/^[a-zA-Z0-9][\w.-]{0,62}$/.test(host) || (group !== null &&
        (typeof group !== 'string' || !/^[\w-]+\.slice(?:\/[\w-]+\.slice)*$/.test(group))))
      throw Error('Invalid CI host or slice')
  }
  return config
}

export function ciCommand(group) {
  return "\npython3 - " + (group ?? '') + " <<'COORD_PROBE' || echo unknown\n" + probe + "\nCOORD_PROBE\n"
}

export function ciSample(raw, free, group) {
  try {
    const { total, tests, unreadable, slice } = JSON.parse(raw)
    if (!mib(total) || !total || !mib(free) || free > total || !mib(unreadable) ||
        !Array.isArray(tests) || tests.length > 256 || !!group !== !!slice) return null
    if (slice && (!/^[0-9a-f]{16}$/.test(slice.epoch) || !mib(slice.limit) || !slice.limit ||
        !mib(slice.anon) || !mib(slice.kills))) return null
    const suites = tests.map(([name, count, anon, locations]) => {
      if (typeof name !== 'string' || !suite.test(name) || !mib(count) || !count ||
          !mib(anon) || !mib(locations) || locations > count) throw Error('Invalid suite')
      return { name, count, anon, locations }
    })
    return { total, free, unreadable, suites, ...(slice && { slice: {
      epoch: slice.epoch, limit: slice.limit, anon: slice.anon, kills: slice.kills
    } }) }
  } catch {
    return null
  }
}

function summarize(sample, prior, at) {
  const baseline = prior?.baseline
  if (!sample) return { at, baseline, killAt: prior?.killAt, flags: ['CI readings unavailable'], state: 'unknown' }
  const { total, free, suites, unreadable, slice } = sample
  const flags = []
  const active = suites.reduce((n, s) => n + s.anon, 0)
  if (free < Math.max(2048, total * 0.1)) flags.push('Low available memory')
  if (slice && slice.anon >= slice.limit * 0.85) flags.push('CI memory near limit')
  if (unreadable) flags.push('Test inventory incomplete')
  if (active >= 12288) flags.push('High total test memory')
  for (const s of suites) {
    if (s.count > 1 && s.anon >= 4096) flags.push('Heavy test overlap')
    else if (s.anon >= 8192) flags.push('Heavy test process')
  }
  const killed = slice && baseline?.epoch === slice.epoch && slice.kills > baseline.kills
  const killAt = killed ? at : prior?.killAt
  if (killAt && at - killAt < 1800) flags.push('CI out-of-memory kill')
  return {
    at, ...sample, flags: [...new Set(flags)], state: flags.length || active >= 4096 ? 'defer-heavy' : 'clear',
    baseline: slice && { epoch: slice.epoch, kills: slice.kills }, killAt,
    ...(killed && { newKills: slice.kills - baseline.kills })
  }
}

export function ciState(samples, prior, at) {
  const hosts = {}
  const history = [...(prior?.history ?? [])]
  for (const [host, sample] of Object.entries(samples).sort(([a], [b]) => a.localeCompare(b))) {
    const previous = prior?.hosts?.[host]
    const row = summarize(sample, previous, at)
    hosts[host] = row
    if (row.flags.length && (row.newKills || JSON.stringify(row.flags) !== JSON.stringify(previous?.flags))) {
      history.unshift({ at, host, flags: row.flags, free: row.free, testsMiB: row.suites?.reduce((n, s) => n + s.anon, 0),
        newKills: row.newKills, suites: row.suites?.filter((s) => s.anon >= 4096).slice(0, 6) })
    }
  }
  return { at, hosts, history: history.slice(0, 32) }
}

export function ciView(ci, host, now = Math.floor(Date.now() / 1000)) {
  if (!ci?.hosts || (host && !Object.hasOwn(ci.hosts, host))) throw Error('CI readings unavailable')
  const entries = Object.entries(ci.hosts).filter(([name]) => !host || host === name)
  const hosts = Object.fromEntries(entries.map(([name, row]) => {
    if (now < row.at || now - row.at >= 180) return [name, { state: 'unknown', flags: ['Stale CI reading'] }]
    const { baseline, killAt, ...publicRow } = row
    return [name, publicRow]
  }))
  return { units: 'MiB', hosts, recent: ci.history.filter((r) => !host || r.host === host).slice(0, 6) }
}

export function ciChecks(ci, now = Math.floor(Date.now() / 1000)) {
  if (!ci) return []
  const checks = []
  for (const [host, row] of Object.entries(ciView(ci, undefined, now).hosts)) {
    const flags = new Set(row.flags)
    for (const item of ci.history) {
      if (item.host !== host || item.at > now || now - item.at >= 35 * 60) continue
      for (const flag of item.flags) {
        if (!['CI readings unavailable', 'Test inventory incomplete'].includes(flag)) flags.add(flag)
      }
    }
    if (!flags.size) continue
    checks.push({
      id: 'ci/' + host,
      reason: 'Recent CI · ' + [...flags].sort().join(' · '),
      action: 'Check coord-feedback ci ' + host + ' for current state and recent incidents. Defer heavy runs while busy or unknown. Compare commits and test scope before retrying. Keep required checks.'
    })
  }
  return checks
}
