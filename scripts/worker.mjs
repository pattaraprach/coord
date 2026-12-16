import { execFileSync } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import { cpus, freemem, availableParallelism } from 'node:os'
import {
  writeFileSync,
  linkSync,
  unlinkSync,
  lstatSync,
  realpathSync,
  openSync,
  closeSync,
  readSync,
  constants,
  fstatSync
} from 'node:fs'
import { isAbsolute, join } from 'node:path'
import { setTimeout as sleep } from 'node:timers/promises'
import { pathToFileURL, fileURLToPath } from 'node:url'
import { withPickup } from './worker-journal.mjs'
import { gateway } from './host-gateway.mjs'

const now = () => Math.floor(Date.now() / 1000)
const sha = (data) => createHash('sha256').update(data).digest('hex')
const mb = 1024 * 1024
const maxInput = 8 * mb

function ticks() {
  const sample = cpus()
  return {
    count: sample.length,
    idle: sample.reduce((n, cpu) => n + cpu.times.idle, 0),
    total: sample.reduce((n, cpu) => n + Object.values(cpu.times).reduce((a, b) => a + b, 0), 0)
  }
}

export async function observe() {
  const before = ticks()
  await sleep(300)
  const after = ticks()
  const idle = after.idle - before.idle
  const total = after.total - before.total
  const valid = after.count === before.count && after.count > 0 && total > 0 && idle >= 0 && idle <= total
  return {
    kind: 'host',
    observed_at: now(),
    free_mb: Math.floor(freemem() / mb),
    cpu_idle: valid ? Math.floor((100 * idle) / total) : 0
  }
}

function localFile(path, limit) {
  if (!isAbsolute(path) || realpathSync(path) !== path) throw Error('Use an absolute canonical path')
  const fd = openSync(path, constants.O_NOFOLLOW | constants.O_RDONLY | constants.O_NONBLOCK)
  try {
    const info = fstatSync(fd)
    if (!info.isFile() || info.size > limit || !info.size) throw Error('Expected a bounded regular file')
    const data = Buffer.alloc(info.size)
    if (readSync(fd, data) !== data.length || fstatSync(fd).size !== info.size)
      throw Error('File changed while reading')
    return data
  } finally {
    closeSync(fd)
  }
}

function capacityFor(capacity, sample, job, reserved) {
  return (
    capacity.fresh &&
    capacity.slots > 0 &&
    capacity.reserved + (reserved ? 0 : 1) <= capacity.slots &&
    sample.free_mb >= 512 + capacity.reserved_mb + (reserved ? 0 : job.memory_mb) &&
    sample.cpu_idle >= 10 + capacity.reserved_cpu + (reserved ? 0 : job.cpu) &&
    job.memory_mb >= 128 &&
    job.cpu >= Math.ceil(100 / (sample.cores ?? availableParallelism()))
  )
}

function matches(job, binding) {
  return (
    ['id', 'request', 'revision', 'subject', 'deliverable', 'repo'].every((key) => job[key] === binding[key]) &&
    ['digest', 'benchmark', 'session'].includes(job.operation)
  )
}

function sendTo(config, message) {
  const input = { ...message, project: config.project }
  if (!config.via) return gateway(config, input)
  if (config.db || typeof config.via !== 'string' || !/^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,126}$/.test(config.via))
    throw Error('Invalid SSH alias')
  return JSON.parse(
    execFileSync(
      'ssh',
      [
        '-T',
        '-oBatchMode=yes',
        '-oStrictHostKeyChecking=yes',
        '-oConnectTimeout=4',
        '-oClearAllForwardings=yes',
        config.via
      ],
      { input: JSON.stringify(input), stdio: 'pipe', timeout: 12000, killSignal: 'SIGKILL' }
    )
  )
}

function receiptPath(folder, action) {
  if (!/^[a-f0-9-]{36}$/.test(action)) throw Error('Not a local runner action')
  return join(folder, action + '.json')
}

function submission(assignment, proof) {
  const name = assignment.action + '.json'
  return {
    kind: 'result',
    action: 'proof-' + assignment.action,
    attempt: assignment.attempt,
    generation: assignment.generation,
    sha256: sha(proof),
    environment: assignment.host,
    text: 'Private evidence file ' + name
  }
}

function restoreResult(folder, active, send) {
  if (active.state !== 'running') return { state: 'reconcile', attempt: active.attempt }
  try {
    const proof = localFile(receiptPath(folder, active.action), 16384)
    const stored = JSON.parse(proof)
    if (!['attempt', 'generation', 'action', 'project'].every((k) => active[k] === stored[k])) throw Error('Binding changed')
    return send(submission(stored, proof))
  } catch {
    return { state: 'reconcile', attempt: active.attempt }
  }
}

function sessionProfile(config, assignment) {
  const { worker, host, attempt, generation, action } = assignment
  const pair = [String(attempt), String(generation)]
  let profile
  if (config.via) {
    if (typeof config.agentVia !== 'string' || !/^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,126}$/.test(config.agentVia))
      throw Error('Missing restricted session transport')
    profile = {
      command: 'ssh',
      args: [
        '-T',
        '-oBatchMode=yes',
        '-oStrictHostKeyChecking=yes',
        '-oClearAllForwardings=yes',
        config.agentVia,
        'coord-attempt',
        ...pair,
        ...(config.project ? [config.project] : [])
      ]
    }
  } else {
    if (host !== config.host || worker !== config.worker) throw Error('Unexpected assignment')
    const command = process.env.COORD_BIN ?? fileURLToPath(new URL('../target/debug/coord', import.meta.url))
    profile = { command, args: [config.db, 'mcp', '--attempt', worker, ...pair] }
  }
  const path = join(config.proofs, action + '.mcp.json')
  writeFileSync(path, JSON.stringify({ mcpServers: { coord: { type: 'stdio', ...profile } } }) + '\n', {
    mode: 0o600,
    flag: 'wx',
    flush: true
  })
  return { state: 'claimed', attempt, generation, profile: path }
}

async function launchOnce(start, job, assignment, update) {
  const { attempt } = assignment
  try {
    let accepted = false
    const result = await start(job, assignment, () => {
      const ack = update('ack')
      accepted = !ack.replayed && ack.state === 'running' && ack.deadline > now()
      return accepted
    })
    if (!accepted && result.refused) return update('decline', 'Launcher refused before starting a session.')
    if (!accepted || !result.session) return { state: 'reconcile', attempt }
    return update('progress', 'Session ' + result.session + ' on ' + assignment.host)
  } catch {
    return { state: 'reconcile', attempt }
  }
}

async function execute(assignment, capacity, config, send, sample, journal, active) {
  const job = config.jobs.find((item) => item.id === assignment.id)
  const running = active?.state === 'running'
  const { attempt, generation, action, host } = assignment
  const folder = config.proofs
  const update = (kind, text) => send({ kind, action: kind + '-' + action, attempt, generation, text })
  let input
  try {
    if (config.project !== assignment.project || !matches(job, assignment)) throw Error('Wrong subject')
    if (!capacityFor(capacity, await sample(), assignment, !!active)) throw Error('Local pressure')
    if (job.operation === 'session') {
      if (running) return { state: 'reconcile', attempt }
      journal.save('profile', assignment)
      if (typeof config.start === 'function') return launchOnce(config.start, job, assignment, update)
      return sessionProfile(config, assignment)
    }
    input = localFile(job.input, maxInput)
    if (sha(input) !== job.sha256) throw Error('Unexpected input')
  } catch {
    if (running) return { state: 'reconcile', attempt }
    return update('decline', 'Local preflight refused the scope, input or resource budget before pickup.')
  }
  journal.save('pickup', assignment)
  const ack = update('ack')
  if (!!ack.replayed !== running || ack.state !== 'running' || ack.deadline <= now()) {
    journal.save('uncertain', assignment)
    throw Error('No current authority')
  }
  const rounds = job.operation === 'benchmark' ? 8 : 1
  const start = performance.now()
  let digest
  for (let i = 0; i < rounds; i++) digest = sha(input)
  const elapsed = performance.now() - start
  const proof = Buffer.from(
    JSON.stringify({
      attempt,
      generation,
      action,
      host,
      id: assignment.id,
      project: assignment.project,
      request: assignment.request,
      revision: assignment.revision,
      subject: assignment.subject,
      deliverable: assignment.deliverable,
      operation: job.operation,
      bytes: input.length,
      rounds,
      digest,
      elapsed_ms: elapsed
    }) + '\n'
  )
  const path = receiptPath(folder, action)
  const temp = path + '.' + randomUUID()
  writeFileSync(temp, proof, { flag: 'wx', mode: 0o600, flush: true })
  try {
    linkSync(temp, path)
  } finally {
    unlinkSync(temp)
  }
  return send(submission(assignment, proof))
}

export async function cycle(config, sample = observe, send = (input) => sendTo(config, input)) {
  if (!config.jobs.length) return poll(config, sample, send)
  return withPickup(config, (journal) => poll(config, sample, send, journal))
}

async function poll(config, sample, send, journal) {
  const { capacity, queued, active, project } = send(await sample())
  if (project !== config.project) throw Error('Wrong project for worker')
  let supported = config.jobs.map((job) => job.id)
  if (config.declined && supported.length > 1) supported = supported.filter((id) => id !== config.declined)
  const reconcile = { state: 'reconcile', attempt: active?.attempt }
  if (active) {
    if (!journal || active.state === 'held') return reconcile
    const saved = journal.read(active)
    if (active.state === 'running') {
      if (config.jobs.some((job) => job.id === active.id && job.operation === 'session'))
        return { state: active.state, attempt: active.attempt, generation: active.generation }
      if (lstatSync(receiptPath(config.proofs, active.action), { throwIfNoEntry: false }))
        return restoreResult(config.proofs, { ...active, project }, send)
      if (saved?.stage !== 'pickup') return reconcile
      return execute(saved.assignment, capacity, config, send, sample, journal, active)
    }
    if (active.state !== 'claimed') return reconcile
    if (saved?.stage === 'profile' && typeof config.start === 'function') return reconcile
    if (saved?.stage === 'profile')
      return { state: active.state, attempt: active.attempt, generation: active.generation }
    if (!['claim', 'pickup'].includes(saved?.stage)) return reconcile
    supported = saved.supported
  } else if (!supported.length || !queued || !capacity.fresh || capacity.reserved >= capacity.slots) {
    return { state: 'idle' }
  }
  const action = active?.action ?? randomUUID()
  if (!active) journal.begin(action, supported)
  const { assignment, replayed } = send({ kind: 'claim', action, supported })
  if (!assignment) return active ? reconcile : { state: 'waiting' }
  if (
    !!replayed !== !!active ||
    assignment.action !== action ||
    (active && !['attempt', 'generation', 'id'].every((k) => active[k] === assignment[k]))
  )
    return { state: 'reconcile', attempt: assignment.attempt }
  const reply = await execute(assignment, capacity, config, send, sample, journal, active)
  return reply.state === 'absent' ? { ...reply, declined: assignment.id } : reply
}

function loadConfig(path) {
  const f = lstatSync(path)
  if (!f.isFile() || f.uid !== process.getuid() || f.mode & 0o077) throw Error('Use a private worker config')
  const config = JSON.parse(localFile(path, 128 * 1024))
  const folder = lstatSync(config.proofs)
  if (
    !folder.isDirectory() ||
    folder.uid !== process.getuid() ||
    folder.mode & 0o077 ||
    realpathSync(config.proofs) !== config.proofs
  )
    throw Error('Use a private proof directory')
  if (!Array.isArray(config.jobs) || config.jobs.length > 64 || !!config.via === !!config.db)
    throw Error('Invalid worker configuration')
  return config
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  process.umask(0o077)
  const [path, flag] = process.argv.slice(2)
  if (!path || (flag && flag !== '--once')) throw Error('worker.mjs <absolute-private-config> [--once]')
  let declined
  do {
    try {
      const config = loadConfig(path)
      config.declined = declined
      const reply = await cycle(config)
      declined = reply.declined
      process.stdout.write(JSON.stringify(reply) + '\n')
      if (flag && reply.state === 'reconcile') process.exitCode = 1
    } catch {
      process.stderr.write('Worker cycle failed. Reconcile active attempts before retrying.\n')
      if (flag) process.exitCode = 1
    }
    if (!flag) await sleep(60000)
  } while (!flag)
}
