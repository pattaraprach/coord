import { execFile } from 'node:child_process'
import { promisify } from 'node:util'

const exec = promisify(execFile)
const command = 'head -1 /proc/stat && sleep 0.3 && head -1 /proc/stat && grep "^MemAvailable:" /proc/meminfo'

async function sample(host) {
  const { stdout } = await exec(
    'ssh',
    ['-T', '-o', 'BatchMode=yes', '-o', 'StrictHostKeyChecking=yes', '-o', 'ConnectTimeout=4', host, command],
    { timeout: 6500, maxBuffer: 4096 }
  )
  return stdout
}

function cpu(line) {
  const [label, ...values] = line.trim().split(/\s+/)
  const ticks = values.slice(0, 8).map(Number)
  if (label !== 'cpu' || ticks.length !== 8 || !ticks.every((n) => Number.isSafeInteger(n) && n >= 0))
    throw Error('Invalid CPU sample')
  return { idle: ticks[3], total: ticks.reduce((a, b) => a + b) }
}

export async function observeHosts(aliases, record, read = sample) {
  const hosts = [...new Set(aliases.split(',').map((x) => x.trim()))]
  if (hosts.length > 12 || hosts.some((h) => !/^[a-zA-Z0-9][\w.-]{0,62}$/.test(h)))
    throw Error('Invalid worker aliases')
  const failed = []
  await Promise.all(
    hosts.map(async (host) => {
      try {
        const [first, second, mem, ...extra] = (await read(host)).trim().split('\n')
        const before = cpu(first),
          after = cpu(second)
        const memory = /^MemAvailable:\s+(\d+)\s+kB$/.exec(mem)
        const free_mb = Math.floor(Number(memory?.[1]) / 1024)
        const total = after.total - before.total,
          idle = after.idle - before.idle
        if (extra.length || !Number.isSafeInteger(free_mb) || total <= 0 || idle < 0 || idle > total)
          throw Error('Invalid capacity reading')
        record({
          kind: 'host',
          host: 'observed-' + host,
          observed_at: Math.floor(Date.now() / 1000),
          slots: 0,
          free_mb,
          cpu_idle: Math.floor((100 * idle) / total)
        })
      } catch {
        failed.push(host)
      }
    })
  )
  return { configured: hosts.length, failed: failed.sort() }
}
