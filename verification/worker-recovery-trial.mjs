// From the repository root, run node verification/worker-recovery-trial.mjs [new-private-evidence.json].
import assert from 'node:assert/strict'
import { execFileSync, spawn } from 'node:child_process'
import { createHash } from 'node:crypto'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, unlinkSync, writeFileSync } from 'node:fs'
import { availableParallelism, tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { setTimeout as sleep } from 'node:timers/promises'

process.umask(0o077)
const binary = realpathSync(process.env.COORD_BIN ?? 'target/debug/coord')
const env = { ...process.env, COORD_BIN: binary, COORD_CRASH: '' }
const dir = realpathSync(mkdtempSync(join(tmpdir(), 'coord-worker-recovery-')))
const db = join(dir, 'trial.sqlite')
const digest = bytes => createHash('sha256').update(bytes).digest('hex')
const host = 'single-slot'
const budget = { host, memory_mb: 256, cpu: Math.ceil(100 / availableParallelism()) }
const started = new Date().toISOString()
const checks = []

function call(command, args, data) {
  return JSON.parse(execFileSync(command, args, {
    input: JSON.stringify(data), env, timeout: 20000, stdio: 'pipe'
  }))
}
const command = (verb, body) => call(binary, [db, verb], body)
const status = () => command('dispatch', { kind: 'status' })
const poll = config => call(process.execPath, ['scripts/worker.mjs', config, '--once'])

function prepare(request, worker, operation) {
  const title = 'Measure ' + operation + ' for local trial input ' + request
  const work = {
    id: 'trial:' + request, request, revision: 1, subject: 'trial-input-' + request,
    deliverable: operation + ' report', repo: 'sample/project', note: 'Local only',
    check_at: Math.floor(Date.now() / 1000) + 600
  }
  command('capture', { source: 'owner/test', id: work.id, position: request, text: title })
  command('resolve', {
    actor: 'owner', receipt: request, expected_version: 0, change_id: 'confirm-' + request,
    parts: [{ kind: 'new', passage: title, title, deliverables: [work.deliverable] }]
  })
  const grant = call(process.execPath, ['scripts/assign.mjs', db], { work, prs: [], budget, approve: work.subject })
  assert.equal(grant.authorized, true)
  const bytes = Buffer.alloc(1024 * 1024, request)
  const input = join(dir, worker + '.input')
  const job = { ...work, input, sha256: digest(bytes), operation }
  const path = join(dir, worker + '.config')
  writeFileSync(input, bytes)
  writeFileSync(path, JSON.stringify({ db, host, worker, slots: 1, proofs: dir, jobs: [job] }))
  return { path, job }
}

function inspect(step, reserved, expected) {
  const { hosts, queue } = status()
  const sample = hosts.find(h => h.host === host)
  assert.equal(sample.fresh, true)
  assert.equal(sample.slots, 1)
  assert.equal(sample.reserved, reserved)
  assert.ok(sample.free_mb >= budget.memory_mb + 512, 'Host too low on memory to isolate slot contention')
  assert.ok(sample.cpu_idle >= budget.cpu + 10, 'Host too busy to isolate slot contention')
  const items = queue.map(({id, state, attempt, generation, action, worker}) =>
    ({id, state, attempt, generation, action, worker})).sort((a,b) => a.id.localeCompare(b.id))
  assert.deepEqual(items.map(j => j.state), expected)
  checks.push({ step, at: new Date().toISOString(), sample, items })
  return items
}

// Block at the real gateway boundary until the parent kills this process. No dispatch response is fabricated.
const fault = `
  import { readFileSync, writeSync } from 'node:fs'
  import { cycle, observe } from './scripts/worker.mjs'
  import { gateway } from './scripts/host-gateway.mjs'
  const config = JSON.parse(readFileSync(process.argv[1]))
  const pause = () => {
    writeSync(1, 'ready')
    Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 15000)
    throw Error('Timed out waiting for interruption')
  }
  const outcome = await cycle(config, observe, message => {
    if (process.argv[2] === 'proof' && message.kind === 'result') pause()
    const reply = gateway(config, message)
    if (process.argv[2] === 'pickup' && message.kind === 'ack' && reply.state === 'running') pause()
    return reply
  })
  throw Error('Did not reach crash boundary: ' + outcome.state)
`

async function interrupt(path, phase, beforeKill) {
  const child = spawn(process.execPath, ['--input-type=module', '-e', fault, path, phase],
    { env, stdio: ['ignore', 'pipe', 'inherit'], timeout: 30000, killSignal: 'SIGKILL' })
  const exit = once(child, 'exit')
  try {
    const ready = await Promise.race([once(child.stdout, 'data'), exit])
    assert.equal(ready[0]?.toString(), 'ready', 'Worker exited before ' + phase)
    await beforeKill()
    assert.ok(child.kill('SIGKILL'))
    const [code, signal] = await exit
    assert.equal(code, null)
    assert.equal(signal, 'SIGKILL')
    checks.push({ phase, pid: child.pid, signal, at: new Date().toISOString() })
  } finally {
    if (child.exitCode === null && child.signalCode === null) child.kill('SIGKILL')
    await exit
  }
}

function verify(job, row) {
  const file = join(dir, row.action + '.json')
  const content = readFileSync(file)
  const proof = JSON.parse(content)
  assert.equal(proof.id, job.id)
  assert.equal(proof.generation, 1)
  assert.equal(proof.attempt, row.attempt)
  assert.equal(proof.operation, job.operation)
  assert.equal(proof.rounds, job.operation === 'benchmark' ? 8 : 1)
  assert.equal(proof.digest, job.sha256)
  assert.equal(proof.action, row.action)
  const review = call(process.execPath, ['scripts/verify-result.mjs', db, String(row.attempt), file])
  assert.ok(review.matched && !review.accepted)
  assert.equal(review.sha256, digest(content))
  return { proof, review }
}

async function trial() {
  const a = prepare(1, 'worker-a', 'benchmark')
  const b = prepare(2, 'worker-b', 'digest')
  const busy = ['running', 'queued']
  const denied = step => {
    const reading = status().hosts[0].observed_at
    assert.equal(poll(b.path).state, 'idle')
    inspect(step, 1, busy)
    assert.ok(checks.at(-1).sample.observed_at > reading, 'Competing worker did not publish a fresh sample')
  }
  await interrupt(a.path, 'pickup', async () => {
    inspect('A acknowledged', 1, busy)
    // Host readings have second precision. Avoid two different readings under one timestamp.
    await sleep(1100)
    denied('B denied while A is alive')
  })
  const [first] = inspect('A killed at pickup', 1, busy)
  await sleep(1100)
  await interrupt(a.path, 'proof', () => {
    assert.deepEqual(inspect('A restarted before proof submission', 1, busy)[0], first)
  })
  const receipt = join(dir, first.action + '.json')
  const original = readFileSync(receipt)
  unlinkSync(a.job.input)
  await sleep(1100)
  denied('B denied after second crash')
  await sleep(1100)
  const recovered = poll(a.path)
  assert.equal(recovered.state, 'result')
  assert.equal(recovered.attempt, first.attempt)
  assert.equal(recovered.generation, 1)
  assert.deepEqual(readFileSync(receipt), original)
  inspect('A submitted stored proof without input', 0, ['result', 'queued'])
  await sleep(1100)
  assert.equal(poll(b.path).state, 'result')
  await sleep(1100)
  assert.equal(poll(a.path).state, 'idle')
  const [one, two] = inspect('Fresh process found no repeat pickup', 0, ['result', 'result'])
  assert.equal(one.action, first.action)
  assert.equal(two.worker, 'worker-b')
  assert.equal(readdirSync(dir).filter(f => f.endsWith('.json')).length, 2)
  const ledger = new DatabaseSync(db, { readOnly: true })
  try {
    const count = table => ledger.prepare('SELECT COUNT(*) AS n FROM ' + table).get().n
    const attempts = count('dispatch_attempts')
    const actions = Object.fromEntries(ledger.prepare(
      "SELECT json_extract(body,'$.kind') AS kind, count(*) AS n FROM dispatch_actions GROUP BY kind"
    ).all().map(({kind, n}) => [kind, n]))
    assert.equal(attempts, 2)
    assert.equal(actions.claim, 2)
    assert.equal(actions.ack, 2)
    assert.equal(actions.result, 2)
    assert.equal(count('accepted_results'), 0)
    const results = [verify(a.job, one), verify(b.job, two)]
    return {
      started, ended: new Date().toISOString(), platform: process.platform, node: process.version,
      binarySha256: digest(readFileSync(binary)), budget, checks, attempts, actions, results
    }
  } finally {
    ledger.close()
  }
}

try {
  const output = JSON.stringify(await trial(), null, 2) + '\n'
  if (process.argv[2]) writeFileSync(process.argv[2], output, { flag: 'wx', flush: true, mode: 0o600 })
  else process.stdout.write(output)
} finally {
  rmSync(dir, { recursive: true, force: true })
}
