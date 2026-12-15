import { execFileSync } from 'node:child_process'
import { fileURLToPath, pathToFileURL } from 'node:url'

const cli = process.env.COORD_BIN ?? fileURLToPath(new URL('../target/debug/coord', import.meta.url))
const identity = /^[a-zA-Z0-9_.-]{1,80}$/
export function gateway({ db, host, worker, slots }, { project: expected, ...input }) {
  if (
    typeof host !== 'string' ||
    typeof worker !== 'string' ||
    !identity.test(host) ||
    !identity.test(worker) ||
    !Number.isInteger(slots) ||
    slots < 0 ||
    slots > 1024
  )
    throw Error('Invalid trusted binding')
  const send = (body) =>
    JSON.parse(
      execFileSync(cli, [db, 'dispatch'], {
        input: JSON.stringify(body),
        timeout: 8000,
        maxBuffer: 8 * 1024 * 1024,
        stdio: 'pipe',
        env: { ...process.env, COORD_CRASH: '' }
      })
    )
  if (send({ kind: 'status' }).project !== expected) throw Error('Wrong project for worker')
  switch (input.kind) {
    case 'host': {
      const { observed_at, cpu_idle, free_mb } = input
      send({ kind: 'host', host, slots, observed_at, cpu_idle, free_mb })
      const { queue, hosts, project, fleet_unavailable } = send({ kind: 'status' })
      if (fleet_unavailable) throw Error('Project ledgers unavailable')
      const capacity = hosts.find((row) => row.host === host)
      const active = queue.find(
        (row) => row.worker === worker && row.host === host && ['running', 'claimed', 'held'].includes(row.state)
      )
      return {
        capacity,
        project,
        active: active
          ? {
              id: active.id,
              attempt: active.attempt,
              generation: active.generation,
              state: active.state,
              action: active.action
            }
          : null,
        queued: queue.some((row) => row.state === 'queued' && (!row.allowed_host || row.allowed_host === host))
      }
    }
    case 'claim':
      if (Array.isArray(input.supported) && input.id === undefined)
        return send({ kind: 'claim', supported: input.supported, action: input.action, host, worker })
      if (typeof input.id !== 'string' || !input.id) throw Error('Expected a specific job')
      return send({ kind: 'claim', id: input.id, action: input.action, host, worker })
    case 'decline':
    case 'ack':
    case 'progress':
    case 'result':
      return send({ ...input, worker, host })
    default:
      throw Error('Unrecognized host operation')
  }
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  process.umask(0o077)
  try {
    const [db, host, worker, count] = process.argv.slice(2)
    let message = ''
    process.stdin.setEncoding('utf8')
    for await (const chunk of process.stdin) {
      message += chunk
      if (message.length > 16384) throw Error('Input too large')
    }
    if (!db || !host || !worker || !count) throw Error('Missing binding')
    process.stdout.write(
      JSON.stringify(gateway({ db, host, worker, slots: Number(count) }, JSON.parse(message))) + '\n'
    )
  } catch {
    process.stderr.write('Worker operation refused or unavailable.\n')
    process.exitCode = 1
  }
}
