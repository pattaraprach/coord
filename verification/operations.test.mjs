import test from 'node:test'
import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { writeFileSync, readFileSync, realpathSync, readdirSync, utimesSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { body, cli, connect, database, refused, run, client as rpc } from './mcp-fixture.mjs'
import { cycle } from '../scripts/worker.mjs'
import { gateway } from '../scripts/host-gateway.mjs'
import { operations } from '../scripts/operations.mjs'

const now = () => Math.floor(Date.now() / 1000)
const call = (file, args, data, env = {}) =>
  spawnSync(process.execPath, ['scripts/' + file, ...args], {
    input: JSON.stringify(data),
    encoding: 'utf8',
    timeout: 15000,
    env: { ...process.env, COORD_BIN: cli, ...env }
  })
function good(out) {
  assert.equal(out.status, 0, out.stderr || out.stdout)
  return JSON.parse(out.stdout)
}
function setup(t, { links = false, assign = true } = {}) {
  const db = database(t)
  const dir = realpathSync(dirname(db))
  const command = (cmd, input) => run(cli, [db, cmd], input)
  const dispatch = (input) => command('dispatch', input)
  const text = 'Measure SHA256 throughput for the sample.'
  const source = 'owner/test'
  command('capture', { source, id: 'a', position: 1, text })
  const work = {
    request: 1,
    revision: 1,
    id: 'trial:1',
    subject: 'fixed-input-v1',
    deliverable: 'Throughput report',
    repo: 'sample/project',
    note: links ? 'After #51 and #53' : 'Run locally',
    check_at: 100
  }
  command('resolve', {
    actor: 'owner',
    receipt: 1,
    expected_version: 0,
    change_id: 'confirm',
    parts: [{ kind: 'new', passage: text, title: 'Throughput', deliverables: [work.deliverable] }]
  })
  const host = 'lab'
  const manifest = {
    work,
    prs: links ? [51, 53] : [],
    budget: { memory_mb: 256, cpu: 50, host },
    approve: work.subject
  }
  if (assign) good(call('assign.mjs', [db], manifest))
  const input = join(dir, 'sample.txt')
  writeFileSync(input, text)
  const sha256 = createHash('sha256').update(text).digest('hex')
  const config = {
    db,
    host,
    worker: 'worker-a',
    slots: 1,
    proofs: dir,
    jobs: [{ ...work, input, sha256, operation: 'benchmark' }]
  }
  const sample = () => ({ kind: 'host', observed_at: now(), free_mb: 4096, cpu_idle: 92 })
  const status = () => dispatch({ kind: 'status' })
  const board = () => command('board')
  return { db, dir, work, manifest, config, command, dispatch, sample, status, board }
}

test('a ready job with no pickup remains overdue for a day, then a bound worker returns proof across handoff', async (t) => {
  const { db, dispatch, config, sample, board, command, status, work } = setup(t)
  for (const tick of ['101', '86501']) assert.equal(run(cli, [db, 'tick', tick]).due[0].id, work.id)
  const { host, worker } = config
  const {
    candidate: { generation: term }
  } = command('admin', { kind: 'nominate', session: 'session-one', expected: 0 })
  const coordinator = await connect(t, db, '--coordinator', 'session-one', String(term))
  const before = body(await coordinator.call('coord_read', { workflow: 'resume' }))
  assert.equal(before.sections.assignments.total, 1)
  dispatch({ ...sample(), host, slots: 1 })
  const { attempt, generation } = dispatch({ kind: 'claim', action: 'first', worker, host }).assignment
  refused(await coordinator.call('coord_write', { workflow: 'ready', input: { checkpoint: before.checkpoint } }))
  const fresh = body(await coordinator.call('coord_read', { workflow: 'resume' }))
  body(await coordinator.call('coord_write', { workflow: 'ready', input: { checkpoint: fresh.checkpoint } }))
  const wrong = await connect(t, db, '--attempt', 'wrong', String(attempt), String(generation))
  refused(await wrong.call('coord_read', { workflow: 'assignment' }))
  refused(await wrong.call('coord_write', { workflow: 'pickup', input: { action: 'pickup' } }))
  const client = await connect(t, db, '--attempt', worker, String(attempt), String(generation))
  assert.deepEqual(client.names, ['coord_read', 'coord_write'])
  assert.equal(body(await client.call('coord_read', { workflow: 'assignment' })).id, work.id)
  refused(await client.call('coord_write', { workflow: 'pickup', input: { action: 'take', attempt: 50 } }))
  assert.equal(body(await client.call('coord_write', { workflow: 'pickup', input: { action: 'take' } })).state, 'running')
  const progress = { action: 'partial', text: 'Loaded sample' }
  body(await client.call('coord_write', { workflow: 'progress', input: progress }))
  refused(await client.call('coord_write', { workflow: 'progress', input: { ...progress, action: 'heartbeat' } }))
  coordinator.child.kill()
  const successor = command('admin', { kind: 'nominate', session: 'session-two', expected: term })
  const next = await connect(t, db, '--coordinator', 'session-two', String(successor.candidate.generation))
  const current = body(await next.call('coord_read', { workflow: 'resume' }))
  assert.equal(current.sections.assignments.items[0].text, progress.text)
  body(await next.call('coord_write', { workflow: 'ready', input: { checkpoint: current.checkpoint } }))
  const proof = { action: 'submit', text: 'Result attached', sha256: 'a'.repeat(64), environment: 'lab' }
  const result = body(await client.call('coord_write', { workflow: 'result', input: proof }))
  assert.equal(result.state, 'result')
  refused(await client.call('coord_read', { workflow: 'assignment' }))
  assert.deepEqual(body(await client.call('coord_write', { workflow: 'result', input: proof })), result)
  refused(await client.call('coord_write', { workflow: 'result', input: { ...proof, sha256: 'b'.repeat(64) } }))
  assert.equal(status().hosts[0].reserved, 0)
  assert.equal(board().requests[0].status, 'open')
  assert.equal(run(cli, [db, 'dispatch', String(result.deadline + 1)], { kind: 'status' }).queue[0].due, true)
  const review = {
    kind: 'accept',
    actor: 'owner',
    request: 1,
    revision: 1,
    deliverable: work.deliverable,
    sha256: proof.sha256,
    environment: 'lab',
    criteria: [],
    submission: { attempt, generation }
  }
  const reject = (change) =>
    assert.equal(spawnSync(cli, [db, 'review'], { input: JSON.stringify(change) }).status, 1)
  reject({ ...review, submission: { attempt, generation: 2 } })
  reject({ ...review, sha256: 'b'.repeat(64) })
  command('track', { actor: 'owner', kind: 'revoke', revision: 1, id: work.id, subject: work.subject })
  reject(review)
  assert.equal(board().requests[0].status, 'open')
})

test('watch uses only confirmed PRs from a fresh trusted repository and keeps proof pending', (t) => {
  const { dir, db, status, manifest, work } = setup(t, { links: true })
  good(call('assign.mjs', [db], manifest))
  const file = join(dir, 'tracker.db')
  const sqlite = new DatabaseSync(file)
  sqlite.exec(
    "CREATE TABLE tasks(id,title,state,who,next,waits,eta,touched); CREATE TABLE prs(n,state,task,branch); INSERT INTO prs VALUES(51,'merged','W7',NULL),(53,'merged','W7',NULL)"
  )
  sqlite.close()
  const scan = (repo) =>
    call('watch', [db, '--board', '--workboard', file, '--once'], undefined, { COORD_TRACKER_REPO: repo })
  good(scan('unrelated/project'))
  assert.equal(status().queue[0].state, 'blocked')
  utimesSync(file, 1, 1)
  assert.equal(scan(work.repo).status, 1)
  assert.equal(status().queue[0].state, 'blocked')
  utimesSync(file, now(), now())
  assert.equal(good(scan(work.repo)).observations.saved, 2)
  assert.equal(status().queue[0].state, 'queued')
  assert.equal(good(scan(work.repo)).observations.saved, 0)
  const view = JSON.parse(
    readFileSync(join(dir, 'Coord.html'), 'utf8')
      .split('<script id="snapshot" type="application/json">')[1]
      .split('</script>')[0]
  )
  assert.ok(view.operations.alerts.some((row) => row.id === work.id))
  assert.equal(view.requests[0].status, 'open')
})

test('worker vetoes a load spike, keeps queue age and then executes a real file benchmark once', async (t) => {
  const { db, dir, config, sample, status, board } = setup(t)
  const queued = status().queue[0].queued_at
  const metrics = sample()
  let count = 0
  const decline = await cycle(config, () => (++count === 1 ? metrics : { ...metrics, cpu_idle: 1 }))
  assert.equal(decline.state, 'absent')
  assert.equal(status().hosts[0].reserved, 0)
  assert.equal(status().queue[0].queued_at, queued)
  const result = await cycle(config, () => metrics)
  assert.equal(result.state, 'result')
  assert.equal(result.generation, 2)
  const queue = status().queue[0]
  const file = join(dir, queue.action + '.json')
  const evidence = JSON.parse(readFileSync(file, 'utf8'))
  assert.equal(evidence.rounds, 8)
  assert.equal(evidence.digest, config.jobs[0].sha256)
  assert.equal((await cycle(config, () => metrics)).state, 'idle')
  assert.equal(readdirSync(dir).filter((f) => f.endsWith('.json')).length, 1)
  assert.equal(board().requests[0].status, 'open')
  const verified = good(call('verify-result.mjs', [db, String(queue.attempt), file]))
  assert.equal(verified.accepted, false)
  assert.equal(
    good(
      call('verify-result.mjs', [
        db,
        String(queue.attempt),
        file,
        '--accept',
        '--sha256',
        verified.sha256,
        '--criteria',
        '[]'
      ])
    ).accepted,
    true
  )
  assert.equal(board().requests[0].status, 'fulfilled')
})

test('a lost submission recovers the persisted proof without repeating the measured work', async (t) => {
  const { config, status, sample } = setup(t)
  const metrics = sample()
  await assert.rejects(
    cycle(
      config,
      () => metrics,
      (msg) => {
        if (msg.kind === 'result') throw Error('transport disconnected')
        return gateway(config, msg)
      }
    ),
    /transport disconnected/
  )
  assert.equal(status().hosts[0].reserved, 1)
  const original = status().queue[0].action
  const restored = await cycle(config, () => metrics)
  assert.equal(restored.state, 'result')
  assert.equal(status().queue[0].action, original)
  assert.equal(status().hosts[0].reserved, 0)
})

test('restore fences uncertain work and old updates without pausing the live source', async (t) => {
  const { dir, config, sample, db, dispatch, status } = setup(t)
  const { host, worker } = config
  dispatch({ ...sample(), host, slots: 1 })
  const { attempt, generation } = dispatch({ kind: 'claim', host, worker, action: 'recover' }).assignment
  const session = 'old-main'
  run(cli, [db, 'admin'], { kind: 'nominate', session, expected: 0 })
  const main = await connect(t, db, '--coordinator', session, '1')
  const { checkpoint } = body(await main.call('coord_read', { workflow: 'resume' }))
  body(await main.call('coord_write', { workflow: 'ready', input: { checkpoint } }))
  const target = join(dir, 'backup')
  assert.equal(call('backup', [db, target]).status, 0)
  assert.equal(status().paused, false)
  const copy = join(target, 'coord.sqlite')
  const onCopy = (data) => run(cli, [copy, 'dispatch'], data)
  assert.equal(body(await main.call('coord_read', { workflow: 'resume' })).state, 'active')
  const old = await connect(t, copy, '--coordinator', session, '1')
  refused(await old.call('coord_read', { workflow: 'resume' }))
  assert.equal(
    run(cli, [copy, 'admin'], { kind: 'nominate', session: 'fresh', expected: 1 }).candidate.generation,
    2
  )
  const restored = onCopy({ kind: 'status' })
  assert.equal(restored.paused, true)
  assert.equal(restored.queue[0].state, 'held')
  assert.equal(restored.hosts[0].reserved, 1)
  for (const input of [{ kind: 'resume' }, { kind: 'ack', worker, action: 'ack', attempt, generation }])
    assert.equal(spawnSync(cli, [copy, 'dispatch'], { input: JSON.stringify(input) }).status, 1)
  onCopy({
    kind: 'reconcile',
    attempt,
    generation,
    action: 'manual',
    outcome: 'absent',
    text: 'Confirmed stopped'
  })
  assert.equal(onCopy({ kind: 'resume' }).paused, false)
  assert.equal(onCopy({ kind: 'status' }).hosts[0].slots, 0)
})

test('missing deliverables are visible without an imported wait; the gateway cannot grant itself authority', (t) => {
  const { board, config } = setup(t, { assign: false })
  const view = operations(null, board(), null, [])
  assert.equal(view.alerts.find((a) => a.kind === 'unassigned deliverables').detail, 'Throughput report')
  for (const kind of ['reconcile', 'resume', 'enqueue', 'review', 'status'])
    assert.throws(() => gateway(config, { kind }), /Unrecognized/)
})

test('an existing session receives one restricted worker profile and a missing pickup remains visible', async (t) => {
  const { config, sample, status, db, work } = setup(t)
  const metrics = sample()
  config.jobs[0].operation = 'session'
  const claim = await cycle(config, () => metrics)
  assert.equal(claim.state, 'claimed')
  const profile = JSON.parse(readFileSync(claim.profile, 'utf8')).mcpServers.coord
  const worker = await rpc(t, spawn(profile.command, profile.args))
  assert.equal(body(await worker.call('coord_read', { workflow: 'assignment' })).id, work.id)
  const bound = await cycle(config, () => metrics)
  assert.equal(bound.attempt, claim.attempt)
  const expiry = status().queue[0].deadline
  const missed = run(cli, [db, 'tick', String(expiry + 1)])
  assert.equal(missed.due[0].id, work.id)
  const held = run(cli, [db, 'dispatch', String(expiry + 1)], { kind: 'status' })
  assert.equal(held.hosts[0].reserved, 1)
  assert.equal(held.queue[0].state, 'held')
})

test('forced gateway caps slots even when a host requests more', (t) => {
  const { db, config, sample, work } = setup(t)
  const { host, worker } = config
  const command = (name, payload, slots = 1) =>
    call('host-gateway.mjs', [db, name, worker, String(slots)], payload)
  const metrics = sample()
  assert.equal(good(command(host, { ...metrics, slots: 5, host: 'other' }, 0)).capacity.slots, 0)
  assert.equal(good(command(host, { kind: 'claim', action: 'full', id: work.id })).assignment, null)
})
test('the session transport rejects forged bindings and passes MCP through to the attempt', async (t) => {
  const { db, config, sample, work } = setup(t)
  const { host, worker } = config
  const command = (name, payload) => call('host-gateway.mjs', [db, name, worker, '1'], payload)
  good(command(host, sample()))
  const { attempt, generation } = good(command(host, { kind: 'claim', id: work.id, action: 'manual' })).assignment
  assert.equal(command('other', { kind: 'ack', action: 'fake', host, attempt, generation }).status, 1)
  const env = {
    ...process.env,
    COORD_BIN: cli,
    SSH_ORIGINAL_COMMAND: 'coord-attempt ' + attempt + ' ' + generation
  }
  for (const cmd of [env.SSH_ORIGINAL_COMMAND + ' extra', 'coord-attempt 2 9', 'status']) {
    assert.equal(call('worker-mcp.mjs', [db, host, worker], undefined, { SSH_ORIGINAL_COMMAND: cmd }).status, 1)
  }
  const client = await rpc(t, spawn(process.execPath, ['scripts/worker-mcp.mjs', db, host, worker], { env }))
  assert.equal(body(await client.call('coord_read', { workflow: 'assignment' })).id, work.id)
  assert.equal(body(await client.call('coord_write', { workflow: 'pickup', input: { action: 'start' } })).state, 'running')
})
test('changed input is declined before pickup and a replayed acknowledgement cannot repeat effects', async (t) => {
  const { config, sample, status, dir } = setup(t)
  const metrics = sample()
  const job = config.jobs[0]
  const original = job.sha256
  job.sha256 = '0'.repeat(64)
  assert.equal((await cycle(config, () => metrics)).state, 'absent')
  job.sha256 = original
  await assert.rejects(
    cycle(
      config,
      () => metrics,
      (msg) => {
        const result = gateway(config, msg)
        return msg.kind === 'ack' ? gateway(config, msg) : result
      }
    ),
    /current authority/
  )
  assert.equal(status().hosts[0].reserved, 1)
  assert.equal((await cycle(config, () => metrics)).state, 'reconcile')
  assert.equal(readdirSync(dir).filter((f) => f.endsWith('.json')).length, 0)
})

test('owner sees an overdue pickup, a stopped monitor and a fully drafted but unconfirmed ask', (t) => {
  const { db, board, command, work } = setup(t)
  command('capture', { source: 'test', id: 'more', position: 1, text: 'Review the benchmark.' })
  good(call('watch', [db, '--once', '--board']))
  writeFileSync(db + '.monitor.json', JSON.stringify({ at: 1 }))
  const view = operations(db, board(), null, [])
  assert.ok(view.alerts.some((row) => row.kind === 'monitor'))
  assert.ok(view.alerts.some((row) => row.kind === 'suggested requests'))
  assert.deepEqual(
    view.alerts.filter((row) => row.id === work.id).map((row) => row.kind),
    ['overdue pickup']
  )
})

test('a pre-dispatch board keeps the coordinator and receipt across the first upgraded scan', (t) => {
  const db = database(t)
  const text = 'Review the previous benchmark'
  run(cli, [db, 'capture'], { source: 'owner/legacy', id: 'legacy', position: 1, text })
  run(cli, [db, 'admin'], { kind: 'nominate', session: 'prior-main', expected: 0 })
  const fixture = new DatabaseSync(db)
  try {
    fixture.exec(`
      DROP TABLE dispatch_actions;
      DROP TABLE dispatch_attempts;
      DROP TABLE dispatch_queue;
      DROP TABLE dispatch_hosts;
      DROP TABLE dispatch_control;
      DROP TABLE independent_work;
      ALTER TABLE coordinator_terms DROP COLUMN retired;
      DELETE FROM _sqlx_migrations WHERE version=7;
      PRAGMA user_version=6;
    `)
  } finally {
    fixture.close()
  }
  const before = run(cli, [db, 'board'])
  assert.equal(before.messages[0].text, text)
  assert.equal(before.rotation.candidate.session, 'prior-main')
  assert.equal(good(call('watch', [db, '--board', '--once'])).intake.saved, 1)
  const after = run(cli, [db, 'board'])
  assert.deepEqual(after.messages, before.messages)
  assert.deepEqual(after.rotation, before.rotation)
  assert.equal(after.dispatch.paused, false)
})

for (const phase of ['claim', 'ack']) {
  test('process death after ' + phase + ' commit resumes the same grant under a one-slot budget', async (t) => {
    const { config, status, board, dir } = setup(t)
    const metrics = { kind: 'host', observed_at: now(), cpu_idle: 60, free_mb: 768 }
    const child = spawnSync(process.execPath, ['--input-type=module', '-e', `
      import { cycle } from './scripts/worker.mjs'
      import { gateway } from './scripts/host-gateway.mjs'
      const config = JSON.parse(process.env.CONFIG)
      await cycle(config, () => JSON.parse(process.env.METRICS), (msg) => {
        const reply = gateway(config, msg)
        if (msg.kind === process.env.PHASE) process.kill(process.pid, 'SIGKILL')
        return reply
      })`], { env: { ...process.env, COORD_BIN: cli, PHASE: phase, CONFIG: JSON.stringify(config), METRICS: JSON.stringify(metrics) } })
    assert.equal(child.signal, 'SIGKILL', child.stderr.toString())
    const before = status()
    assert.equal(before.hosts[0].reserved, 1)
    const result = await cycle(config, () => metrics)
    assert.equal(result.state, 'result')
    assert.equal(result.generation, 1)
    assert.equal(result.attempt, before.queue[0].attempt)
    assert.equal(status().hosts[0].reserved, 0)
    assert.equal((await cycle(config, () => metrics)).state, 'idle')
    assert.equal(readdirSync(dir).filter((f) => f.endsWith('.json')).length, 1)
    assert.equal(board().requests[0].status, 'open')
  })
}

test('recovery waits under load, refuses a changed job and never takes a held slot', async (t) => {
  const { config, sample, status, dispatch, dir } = setup(t)
  const metrics = sample()
  await assert.rejects(cycle(config, () => metrics, (msg) => {
    const reply = gateway(config, msg)
    if (msg.kind === 'ack') throw Error('lost pickup')
    return reply
  }), /lost pickup/)
  let n = 0
  assert.equal((await cycle(config, () => ++n === 1 ? metrics : { ...metrics, free_mb: 600 })).state, 'reconcile')
  const different = { ...config, jobs: [{ ...config.jobs[0], operation: 'digest' }] }
  assert.equal((await cycle(different, () => metrics)).state, 'reconcile')
  dispatch({ kind: 'freeze' })
  const frozen = status().hosts[0]
  assert.equal((await cycle({ ...config, slots: 0 }, () => ({
    ...metrics, observed_at: frozen.observed_at
  }))).state, 'reconcile')
  assert.equal(status().hosts[0].reserved, 1)
  assert.equal(readdirSync(dir).filter((f) => f.endsWith('.json')).length, 0)
})

test('two overlapping polls cannot start the same local worker', async (t) => {
  const { config, sample, status } = setup(t)
  const metrics = sample()
  const first = cycle(config, () => metrics)
  await assert.rejects(cycle(config, () => metrics), /locked/)
  assert.equal((await first).state, 'result')
  assert.equal(status().queue[0].generation, 1)
})

test('only verified prerequisites unblock a job, then capacity and a lost response gate execution', async (t) => {
  const { config, sample, status, dir, db, work } = setup(t, { links: true })
  const file = join(dir, 'workboard.sqlite')
  const tracker = new DatabaseSync(file)
  t.after(() => tracker.close())
  tracker.exec("CREATE TABLE prs(n,state); INSERT INTO prs VALUES (51,'merged'),(53,'open')")
  const scan = () => good(call('watch', [db, '--workboard', file, '--board', '--once'], undefined, {
    COORD_TRACKER_REPO: work.repo
  }))
  tracker.exec('CREATE TABLE tasks(id,title,state,who,next,waits,eta,touched); ALTER TABLE prs ADD COLUMN task; ALTER TABLE prs ADD COLUMN branch')
  assert.equal(scan().observations.saved, 2)
  assert.equal(status().queue[0].state, 'blocked')
  tracker.exec("UPDATE prs SET state='merged' WHERE n=53")
  assert.equal(scan().observations.saved, 1)
  const metrics = sample()
  const full = { ...config, slots: 0 }
  assert.equal((await cycle(full, () => ({ ...metrics, observed_at: metrics.observed_at - 1 }))).state, 'idle')
  assert.equal(status().queue[0].state, 'queued')
  await assert.rejects(cycle(config, () => metrics, (input) => {
    const response = gateway(config, input)
    if (input.kind === 'claim') throw Error('lost reply')
    return response
  }), /lost reply/)
  assert.equal((await cycle(config, () => metrics)).state, 'result')
  assert.equal(status().queue[0].generation, 1)
})

test('an interrupted session claim creates exactly one profile and never sends pickup for the agent', async (t) => {
  const { config, sample, status, dir } = setup(t)
  const metrics = sample()
  config.jobs[0].operation = 'session'
  await assert.rejects(cycle(config, () => metrics, (msg) => {
    const reply = gateway(config, msg)
    if (msg.kind === 'claim') throw Error('lost response')
    return reply
  }), /lost response/)
  const recovered = await cycle(config, () => metrics)
  assert.equal(recovered.state, 'claimed')
  assert.ok(recovered.profile)
  assert.equal((await cycle(config, () => metrics)).profile, undefined)
  assert.equal(readdirSync(dir).filter((name) => name.endsWith('.mcp.json')).length, 1)
  assert.equal(status().queue[0].state, 'claimed')
  assert.equal(status().hosts[0].reserved, 1)
})
