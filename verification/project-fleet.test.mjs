import test from 'node:test'
import assert from 'node:assert/strict'
import { execFileSync, spawnSync, spawn } from 'node:child_process'
import { copyFileSync, existsSync, mkdirSync, renameSync, statSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { once } from 'node:events'
import { body, cli, client, connect, database, run, refused } from './mcp-fixture.mjs'
import { cycle } from '../scripts/worker.mjs'

const names = ['alpha', 'beta']
const seconds = () => Math.floor(Date.now() / 1000)
function pair(t) {
  const dir = dirname(database(t))
  return names.map((project) => {
    const repo = 'demo/' + project
    mkdirSync(join(dir, project), { mode: 0o700 })
    const db = join(dir, project, 'project.coord.sqlite')
    const invoke = (cmd, input, at) => run(cli, [db, cmd, ...(at ? [String(at)] : [])], input)
    const dispatch = (data, at) => invoke('dispatch', data, at)
    const reject = (cmd, input) =>
      assert.equal(spawnSync(cli, [db, cmd], { input: JSON.stringify(input) }).status, 1)
    const binding = { kind: 'bind', project, members: names, repositories: [repo] }
    dispatch(binding)
    const text = 'Measure the ' + project + ' preview.'
    invoke('capture', { source: 'owner/a', id: 'same', position: 1, text })
    invoke('resolve', {
      actor: 'owner',
      receipt: 1,
      change_id: 'confirm',
      expected_version: 0,
      parts: [{ kind: 'new', passage: text, title: project, deliverables: ['Report'] }]
    })
    const work = {
      actor: 'owner',
      kind: 'import',
      id: 'W1',
      repo,
      subject: 'v1',
      request: 1,
      revision: 1,
      note: 'Test preview',
      deliverable: 'Report',
      check_at: 100
    }
    reject('track', { ...work, repo: 'demo/other' })
    invoke('track', work)
    invoke('track', { actor: 'owner', kind: 'confirm', id: 'W1', repo, prs: [] })
    invoke('track', { actor: 'owner', kind: 'approve', id: 'W1', subject: 'v1', revision: 1 })
    dispatch({ kind: 'enqueue', id: 'W1', memory_mb: 256, cpu: 25 })
    const status = () => dispatch({ kind: 'status' })
    const sample = (slots = 1, free_mb = 4096, cpu_idle = 99) =>
      dispatch({ kind: 'host', host: 'worker-host', observed_at: seconds(), slots, free_mb, cpu_idle })
    const claim = (worker = project, action = 'same') => ({ kind: 'claim', worker, host: 'worker-host', action })
    return { project, db, claim, invoke, dispatch, status, sample, reject, binding }
  })
}

async function race(p) {
  const child = spawn(cli, [p.db, 'dispatch'])
  let output = ''
  child.stdout.on('data', (chunk) => (output += chunk))
  child.stdin.end(JSON.stringify(p.claim()))
  const [code] = await once(child, 'close')
  assert.equal(code, 0, output)
  return JSON.parse(output).assignment
}

test('the last slot survives competing processes, a missed pickup and delayed reconciliation in another project', async (t) => {
  const projects = pair(t)
  projects[0].sample()
  const results = await Promise.all(projects.map(race))
  assert.equal(results.filter(Boolean).length, 1)
  const winner = results.findIndex(Boolean)
  const grant = results[winner]
  const a = projects[winner]
  const b = projects[1 - winner]
  assert.equal(grant.project, a.project)
  assert.equal(b.status().hosts[0].reserved, 1)
  assert.equal(b.status().queue[0].state, 'queued')
  assert.equal(a.dispatch({ kind: 'status' }, grant.deadline + 1).queue[0].state, 'held')
  const report = (outcome) => ({
    kind: 'reconcile',
    action: outcome,
    outcome,
    text: 'Confirmed via runtime',
    attempt: 1,
    generation: 1
  })
  a.dispatch(report('unknown'))
  assert.equal(b.dispatch(b.claim()).assignment, null)
  a.dispatch(report('absent'))
  assert.equal(b.dispatch(b.claim()).assignment.project, b.project)
  assert.equal(a.status().hosts[0].reserved, 1)
  assert.equal(a.status().queue[0].state, 'queued')
  a.reject('dispatch', { kind: 'ack', action: 'late', worker: a.project, attempt: 1, generation: 1 })
})

for (const [limit, free, cpu, same] of [
  ['memory', 900, 96, false],
  ['CPU', 4096, 54, false],
  ['worker identity', 4096, 99, true]
]) {
  test('two projects share ' + limit + ' even with spare slots', (t) => {
    const [a, b] = pair(t)
    a.sample(2, free, cpu)
    assert.equal(a.dispatch(a.claim()).assignment.id, 'W1')
    assert.equal(b.dispatch(b.claim(same ? 'alpha' : 'beta')).assignment, null)
    const h = b.status().hosts[0]
    assert.deepEqual([h.slots, h.reserved, h.reserved_mb, h.reserved_cpu], [2, 1, 256, 25])
  })
}

test('unreadable membership blocks grants, preserves local work and cannot be silently dropped', (t) => {
  const [a, b] = pair(t)
  a.sample()
  a.reject('dispatch', { ...a.binding, members: ['alpha'] })
  a.reject('dispatch', { ...a.binding, project: 'beta' })
  a.reject('dispatch', { ...a.binding, members: ['../x', 'alpha'] })
  renameSync(b.db, b.db + '.absent')
  b.reject('capture', { source: 'owner/a', id: 'lost', position: 2, text: 'Do not reset history' })
  b.reject('dispatch', { kind: 'status' })
  assert.equal(existsSync(b.db), false)
  a.reject('dispatch', a.claim())
  const snapshot = a.invoke('board')
  assert.equal(snapshot.dispatch.fleet_unavailable, true)
  assert.equal(snapshot.requests[0].title, 'alpha')
  renameSync(b.db + '.absent', b.db)
  assert.equal(a.dispatch(a.claim()).assignment.id, 'W1')
})

test('matching local IDs do not share a coordinator, receipt, grant or worker profile', async (t) => {
  const [a, b] = pair(t)
  const clients = []
  for (const p of [a, b]) {
    p.invoke('admin', { kind: 'nominate', session: 'same-id', expected: 0 })
    const m = await connect(t, p.db, '--coordinator', 'same-id', '1')
    const page = body(await m.call('coord_read', { workflow: 'resume' }))
    assert.equal(page.project, p.project)
    assert.equal(page.sections.requests.items[0].title, p.project)
    clients.push({ m, page })
  }
  const [{ page: other }, { m, page }] = clients
  refused(await m.call('coord_write', { workflow: 'ready', input: { checkpoint: other.checkpoint } }))
  body(await m.call('coord_write', { workflow: 'ready', input: { checkpoint: page.checkpoint } }))
  assert.equal(a.invoke('rotation').active, null)
  await assert.rejects(
    cycle({ project: 'alpha', db: b.db, host: 'worker-host', worker: 'test', slots: 1, jobs: [] }, () => ({
      kind: 'host',
      observed_at: seconds(),
      cpu_idle: 99,
      free_mb: 4096
    })),
    /Wrong project/
  )
  assert.equal(b.status().hosts.length, 0)
})

test('a paused backup imports existing messages and remains frozen after workspace restart', (t) => {
  const source = database(t)
  const root = dirname(source)
  const dir = join(root, 'alpha')
  const db = join(dir, 'project.coord.sqlite')
  const config = join(root, 'workspace.json')
  run(cli, [source, 'capture'], { source: 'owner/legacy', id: 'first', position: 1, text: 'Keep this request.' })
  execFileSync(process.execPath, ['scripts/backup', source, dir], { stdio: 'pipe' })
  const wal = statSync(join(dir, 'coord.sqlite-wal'), { throwIfNoEntry: false })
  assert.equal(wal?.size ?? 0, 0)
  const standalone = join(root, 'standalone.sqlite')
  copyFileSync(join(dir, 'coord.sqlite'), standalone)
  assert.equal(run(cli, [standalone, 'dispatch'], { kind: 'status' }).paused, true)
  renameSync(join(dir, 'coord.sqlite'), db)
  writeFileSync(
    config,
    JSON.stringify({ projects: [{ id: 'alpha', name: 'Alpha', repositories: [{ repo: 'demo/alpha' }] }] }),
    { mode: 0o600 }
  )
  for (let i = 0; i < 2; i++) {
    execFileSync(process.execPath, ['scripts/workspace', config, '--once'], { stdio: 'pipe', timeout: 25000 })
    const board = run(cli, [db, 'board'])
    assert.equal(board.dispatch.paused, true)
    assert.equal(board.dispatch.project, 'alpha')
    assert.deepEqual(
      board.messages.map((m) => m.text),
      ['Keep this request.']
    )
  }
})

test('the restricted SSH bridge rejects a different project even with the right attempt and worker', async (t) => {
  const [a, b] = pair(t)
  const host = 'worker-host'
  const worker = 'shared-worker'
  const call = (payload) =>
    run(process.execPath, ['scripts/host-gateway.mjs', a.db, host, worker, '1'], {
      ...payload,
      project: 'alpha'
    })
  call({ kind: 'host', observed_at: seconds(), cpu_idle: 99, free_mb: 4096 })
  const { attempt, generation } = call({ kind: 'claim', id: 'W1', action: 'start-alpha' }).assignment
  const args = ['scripts/worker-mcp.mjs', a.db, host, worker]
  const env = (suffix) => ({
    ...process.env,
    COORD_BIN: cli,
    SSH_ORIGINAL_COMMAND: `coord-attempt ${attempt} ${generation}${suffix}`
  })
  for (const wrong of ['', ' beta']) {
    assert.equal(spawnSync(process.execPath, args, { env: env(wrong), timeout: 5000 }).status, 1)
  }
  const mcp = await client(t, spawn(process.execPath, args, { env: env(' alpha') }))
  assert.equal(body(await mcp.call('coord_read', { workflow: 'assignment' })).project, 'alpha')
  assert.equal(body(await mcp.call('coord_write', { workflow: 'pickup', input: { action: 'start' } })).state, 'running')
  assert.equal(b.status().queue[0].state, 'queued')
  assert.equal(b.status().hosts[0].reserved, 1)
})
