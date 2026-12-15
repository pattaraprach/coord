import { execFileSync } from 'node:child_process'
import { createHash, randomUUID } from 'node:crypto'
import { cpus, freemem, availableParallelism } from 'node:os'
import {
  writeFileSync,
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

function capacityFor(capacity, sample, job) {
  return (
    capacity.fresh &&
    capacity.slots > 0 &&
    sample.free_mb >= 512 + capacity.reserved_mb + job.memory_mb &&
    sample.cpu_idle >= 10 + capacity.reserved_cpu + job.cpu &&
    job.memory_mb >= 128 &&
    job.cpu >= Math.ceil(100 / availableParallelism())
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

async function execute(job, assignment, capacity, config, send, sample) {
  const { attempt, generation, action, host } = assignment
  const folder = config.proofs
  const update = (kind, text) => send({ kind, action: kind + '-' + action, attempt, generation, text })
  let input
  try {
    if (config.project !== assignment.project || !matches(job, assignment)) throw Error('Wrong subject')
    if (!capacityFor(capacity, await sample(), assignment)) throw Error('Local pressure')
    if (job.operation === 'session') return sessionProfile(config, assignment)
    input = localFile(job.input, maxInput)
    if (sha(input) !== job.sha256) throw Error('Unexpected input')
  } catch {
    return update('decline', 'Local preflight refused the scope, input or resource budget before pickup.')
  }
  const ack = update('ack')
  if (ack.replayed || ack.state !== 'running' || ack.deadline <= now()) throw Error('No current authority')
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
  writeFileSync(receiptPath(folder, action), proof, { flag: 'wx', mode: 0o600, flush: true })
  return send(submission(assignment, proof))
}

export async function cycle(config, sample = observe, send = (input) => sendTo(config, input)) {
  const { capacity, queued, active, project } = send(await sample())
  if (project !== config.project) throw Error('Wrong project for worker')
  const folder = config.proofs
  if (active) {
    if (active.state === 'held') return { state: 'reconcile', attempt: active.attempt }
    if (config.jobs.some((job) => job.id === active.id && job.operation === 'session'))
      return { state: active.state, attempt: active.attempt, generation: active.generation }
    return restoreResult(folder, { ...active, project }, send)
  }
  if (!config.jobs.length || !queued || !capacity.fresh || capacity.reserved >= capacity.slots)
    return { state: 'idle' }
  const supported = config.jobs.map((job) => job.id)
  const response = send({ kind: 'claim', action: randomUUID(), supported })
  if (!response.assignment) return { state: 'waiting' }
  if (response.replayed) return { state: 'reconcile', attempt: response.assignment.attempt }
  const job = config.jobs.find((item) => item.id === response.assignment.id)
  const reply = await execute(job, response.assignment, capacity, config, send, sample)
  return reply.state === 'absent' ? { ...reply, declined: response.assignment.id } : reply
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
      if (declined && config.jobs.length > 1) config.jobs = config.jobs.filter((job) => job.id !== declined)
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
