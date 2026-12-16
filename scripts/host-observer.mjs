import { ciCommand, ciConfig, ciSample } from './ci-pressure.mjs'
import { diskLimits, healthProbe, hostHealth } from './host-health.mjs'
import { listing, parseRoster } from './worker-roster.mjs'
import { execFile } from 'node:child_process'
import { setTimeout as pause } from 'node:timers/promises'
import { promisify } from 'node:util'

const exec = promisify(execFile)
const alias = /^[a-zA-Z0-9][\w.-]{0,62}$/
const command = 'head -1 /proc/stat && sleep 0.3 && head -1 /proc/stat && grep "^MemAvailable:" /proc/meminfo'

async function readHost(host, jump, group, ciOnly) {
  const route = jump
    ? ['-o', 'ProxyCommand=ssh -o StrictHostKeyChecking=yes -o BatchMode=yes -o ConnectTimeout=4 -W %h:%p ' + jump]
    : []
  const { stdout } = await exec(
    'ssh',
    [
      '-T',
      '-o',
      'BatchMode=yes',
      '-o',
      'StrictHostKeyChecking=yes',
      '-o',
      'ConnectTimeout=4',
      ...route,
      host,
      command + ' || exit 1\n' + (ciOnly ? 'echo unavailable\necho unknown' : listing + healthProbe) +
        (group === undefined ? '' : ciCommand(group))
    ],
    { timeout: 12500, maxBuffer: 256 * 1024 }
  )
  return stdout
}

export async function sample(host, routes, read = readHost) {
  if (!alias.test(host)) throw Error('Invalid host')
  const jump = routes && Object.hasOwn(routes, host) ? routes[host] : undefined
  if (jump !== undefined && (typeof jump !== 'string' || !alias.test(jump) || jump === host))
    throw Error('Invalid observer route')
  try {
    return await read(host)
  } catch (error) {
    if (
      error.code !== 255 ||
      !/connection (reset|closed|timed out|refused)|no route to host|network is unreachable/i.test(error.stderr)
    )
      throw error
    if (jump) return read(host, jump)
    await pause(700)
    return read(host)
  }
}

function cpu(line) {
  const [label, ...values] = line.trim().split(/\s+/)
  const ticks = values.slice(0, 8).map(Number)
  if (label !== 'cpu' || ticks.length !== 8 || !ticks.every((n) => Number.isSafeInteger(n) && n >= 0))
    throw Error('Invalid CPU sample')
  return { idle: ticks[3], total: ticks.reduce((a, b) => a + b) }
}

export async function observeHosts(aliases, record, read) {
  const routes = JSON.parse(process.env.COORD_OBSERVER_JUMPS ?? '{}')
  const hosts = [...new Set(aliases.split(',').map((x) => x.trim()))]
  if (hosts.length > 12 || hosts.some((h) => !alias.test(h))) throw Error('Invalid worker aliases')
  const limits = diskLimits(process.env.COORD_DISK_MIN_GIB, hosts)
  const config = ciConfig(process.env.COORD_CI_HOSTS)
  const ci = Object.fromEntries(Object.keys(config).map((h) => [h, null]))
  const collect = read ?? ((host) => sample(host, routes, (h, jump) =>
    readHost(h, jump, Object.hasOwn(config, h) ? config[h] : undefined, !hosts.includes(h))))
  const failed = []
  const workers = []
  await Promise.all(
    [...new Set([...hosts, ...Object.keys(config)])].map(async (host) => {
      try {
        const [first, second, mem, sessions, health, ...extra] = (await collect(host)).trim().split('\n')
        const ciRaw = Object.hasOwn(config, host) ? extra.shift() : undefined
        const before = cpu(first),
          after = cpu(second)
        const memory = /^MemAvailable:\s+(\d+)\s+kB$/.exec(mem)
        const free_mb = Math.floor(Number(memory?.[1]) / 1024)
        const total = after.total - before.total,
          idle = after.idle - before.idle
        if (extra.length || !Number.isSafeInteger(free_mb) || total <= 0 || idle < 0 || idle > total)
          throw Error('Invalid capacity reading')
        const observed_at = Math.floor(Date.now() / 1000)
        const cpuIdle = Math.floor((100 * idle) / total)
        if (Object.hasOwn(config, host)) ci[host] = ciSample(ciRaw, free_mb, config[host])
        if (!hosts.includes(host)) return
        record({
          kind: 'host',
          host: 'observed-' + host,
          observed_at,
          slots: 0,
          free_mb,
          cpu_idle: cpuIdle
        })
        const row = parseRoster(host, sessions, observed_at)
        row.health = hostHealth(health, free_mb, cpuIdle, Object.hasOwn(limits, host) ? limits[host] : undefined)
        workers.push(row)
      } catch {
        if (!hosts.includes(host)) return
        workers.push({ host, at: Math.floor(Date.now() / 1000), status: 'unknown' })
        failed.push(host)
      }
    })
  )
  return {
    ...(Object.keys(ci).length && { ci }),
    configured: hosts.length,
    failed: failed.sort(),
    workers: workers.sort((a, b) => a.host.localeCompare(b.host))
  }
}

export async function probeCi(host, group, routes, read = readHost) {
  ciConfig(JSON.stringify({ [host]: group }))
  const result = await sample(host, routes, (name, jump) => read(name, jump, group, true))
  const [, , memory, , , raw, ...extra] = result.trim().split('\n')
  const free = Number(/^MemAvailable:\s+(\d+)\s+kB$/.exec(memory)?.[1])
  if (extra.length || !raw || !Number.isSafeInteger(free)) return null
  return ciSample(raw, Math.floor(free / 1024), group)
}
