import test from 'node:test'
import assert from 'node:assert/strict'
import { existsSync, unlinkSync, realpathSync, writeFileSync, readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import { spawnSync } from 'node:child_process'
import { cli, database, run } from './mcp-fixture.mjs'
import { capacityWaits, observePlacement, pickSession, placementChecks } from '../scripts/placement.mjs'
import { sessionSubject } from '../adapters/paseo/placement.mjs'
import { fleetSummary, hostChecks } from '../scripts/host-health.mjs'

const now = () => Math.floor(Date.now() / 1000)
const session = '17c68b49-b4c2-42fe-92fd-44d8a22f4851'
function setup(t, mode = 'ok') {
  const db = database(t)
  const dir = realpathSync(dirname(db))
  const path = name => join(dir, name)
  const launcher = path('launcher')
  const file = path('sessions.json')
  const log = path('runs')
  const command = (name, data) => run(cli, [db, name], data)
  const status = () => command('dispatch', { kind: 'status' })
  const text = 'Prepare the examples.'
  const job = { id: 'sample', revision: 1, request: 1, repo: 'demo/test', deliverable: 'Examples',
    title: 'WT1', brief: path('brief'), model: 'gpt-6.2-sol', thinking: 'high' }
  job.subject = sessionSubject(job, text)
  writeFileSync(job.brief, text, { mode: 0o600 })
  writeFileSync(file, JSON.stringify({ proofs: dir, jobs: [job] }), { mode: 0o600 })
  command('capture', { source: 'owner/demo', id: 'a', position: 1, text })
  command('resolve', { actor: 'owner', receipt: 1, expected_version: 0, change_id: 'confirm',
    parts: [{ kind: 'new', passage: text, title: 'Example', deliverables: [job.deliverable] }] })
  const { title, brief, model, thinking, ...work } = job
  const result = spawnSync(process.execPath, ['scripts/assign.mjs', db], {
    input: JSON.stringify({ work: { ...work, note: 'Approved examples', check_at: 100 },
      prs: [], budget: { memory_mb: 512, cpu: 25 }, approve: work.subject }),
    env: { ...process.env, COORD_BIN: cli }
  })
  assert.equal(result.status, 0, result.stderr.toString())
  writeFileSync(launcher, `#!/bin/sh
set -eu
cd "$(dirname "$0")"
if [ "$1" = --capacity-json ]; then
  cat sample
  exit 0
fi
test "$1" = --coord-pickup
test "$4" = host1
test "$6" = WT1
cmp "$8" brief
if [ -f refuse ]; then echo COORD_REFUSED_BEFORE_PICKUP; exit 3; fi
echo COORD_READY
read -r permit
test "$permit" = START
echo accepted >> runs
${mode === 'lost' ? 'exit 3' : 'echo ' + session + ' host1 codex-m'}
`, { mode: 0o700 })
  const health = { observers: { workers: [{ host: 'alpha', status: 'ok', at: now(), agents: [],
    health: { cpuIdle: 95, freeMb: 32000, floorGiB: 40, diskMiB: 50000, permits: 0 } }] },
    ci: { hosts: { alpha: { at: now(), state: 'clear' } }, history: [] } }
  const check = async (active = 0) => {
    writeFileSync(path('sample'), JSON.stringify({ host1: { cores: 8, active, cap: 1, heavy: 0, slots: 1, reasons: [] } }))
    await observePlacement(health, launcher, '{"alpha":"host1"}')
  }
  const pickup = () => pickSession(db, health, status().queue, launcher, file)
  return { check, pickup, job, health, status, path, log, command, db, launcher, file }
}

test('the real queue retains its age while full, declines a refusal, and starts once after capacity returns', async t => {
  const { check, pickup, status, path, health, log } = setup(t)
  const queued = status().queue[0].queued_at
  await check(2)
  assert.equal((await pickup()).state, 'waiting')
  assert.equal(status().queue[0].attempt, null)
  assert.equal(fleetSummary(health.observers.workers).alpha.cap, 1)
  assert.equal(hostChecks(health.observers.workers)[0].reason, 'Over worker cap')
  await check()
  writeFileSync(path('refuse'), '')
  assert.equal((await pickup()).state, 'absent')
  assert.equal(status().queue[0].queued_at, queued)
  assert.equal(status().hosts[0].reserved, 0)
  unlinkSync(path('refuse'))
  const result = await pickup()
  assert.equal(result.state, 'running')
  assert.ok(status().queue[0].text.includes(session))
  await pickup()
  assert.equal(readFileSync(log, 'utf8'), 'accepted\n')
})

test('lost launch reply keeps the reservation through another poll, even with a stale list of queued work', async t => {
  const { check, pickup, status, health, log, db, launcher, file } = setup(t, 'lost')
  await check()
  const before = status().queue
  assert.equal((await pickup()).state, 'reconcile')
  assert.equal(status().hosts[0].reserved, 1)
  await pickSession(db, health, before, launcher, file)
  assert.equal(readFileSync(log, 'utf8'), 'accepted\n')
})

test('stale, busy, missing disk, existing sessions and changed brief cannot launch', async t => {
  const { check, pickup, health, job, log } = setup(t)
  const row = health.observers.workers[0]
  await check()
  row.at -= 121
  assert.equal((await pickup()).state, 'unknown')
  row.at = now()
  health.ci.hosts.alpha.state = 'defer-heavy'
  await check()
  assert.equal((await pickup()).state, 'waiting')
  health.ci.hosts.alpha.state = 'clear'
  row.health.diskMiB = null
  await check()
  assert.equal((await pickup()).state, 'waiting')
  row.health.diskMiB = 50000
  await check()
  row.agents.push({ label: 'WT1', status: 'idle' })
  assert.equal((await pickup()).state, 'waiting')
  row.agents = []
  writeFileSync(job.brief, 'A different task')
  assert.equal((await pickup()).state, 'reconcile')
  assert.ok(!existsSync(log))
})

test('an external wait can only signal a matching opportunity or existing worker', async t => {
  const { check, health, status, log } = setup(t)
  const external = { id: 'W5', state: 'waiting', waits: 'capacity WT1 on alpha' }
  const changes = () => placementChecks(capacityWaits([external], health.observers.workers))
  await check(1)
  assert.deepEqual(changes(), [])
  await check()
  assert.equal(changes()[0].reason, 'WT1 capacity available')
  health.observers.workers[0].agents.push({ label: 'WT1' })
  assert.equal(changes()[0].reason, 'WT1 check existing worker')
  external.state = 'done'
  assert.deepEqual(changes(), [])
  assert.equal(status().queue[0].attempt, null)
  assert.ok(!existsSync(log))
})

test('a paused queue, revoked approval and unavailable CI cannot launch', async t => {
  const { check, pickup, status, health, command, job, log } = setup(t)
  const saved = health.ci
  delete health.ci
  await check()
  assert.equal((await pickup()).state, 'waiting')
  health.ci = saved
  await check()
  command('dispatch', { kind: 'freeze' })
  await pickup()
  assert.equal(status().queue[0].attempt, null)
  command('dispatch', { kind: 'resume' })
  command('track', { actor: 'owner', kind: 'revoke', id: job.id, revision: 1, subject: job.subject })
  await pickup()
  assert.ok(!existsSync(log))
})

test('one reviewer can wait for capacity while another is already reviewing', () => {
  const host = { host: 'alpha', status: 'ok', placement: { reasons: ['worker cap'] },
    agents: [{ label: 'R5A', status: 'running' }] }
  const item = { id: 'W5', state: 'review', who: 'R5A active', waits: 'capacity R5B', lane: 'main' }
  const waits = () => capacityWaits([item], [host])
  assert.deepEqual(waits().map(w => [w.id, w.title, w.state]), [['capacity/W5', 'R5B', 'waiting for capacity']])
  assert.deepEqual(placementChecks(waits()), [])
  host.placement.reasons = []
  assert.equal(placementChecks(waits())[0].reason, 'R5B capacity available')
  host.agents.push({ label: 'R5B', status: 'running' })
  assert.equal(placementChecks(waits())[0].reason, 'R5B check existing worker')
  for (const state of ['done', 'merged', 'parked', 'dropped', 'live', 'waiting-owner', 'missing', 'unknown']) {
    item.state = state
    assert.deepEqual(waits(), [])
  }
  item.state = 'review'
  item.waits = ''
  assert.deepEqual(waits(), [])
})

test('a parallel capacity clause preserves other blockers and rejects ambiguous instructions', () => {
  const task = { id: 'W7', state: 'building', waits: 'Pending witness; capacity V7' }
  assert.equal(capacityWaits([task], [])[0].title, 'V7')
  assert.equal(task.waits, 'Pending witness; capacity V7')
  for (const waits of ['No capacity V7', 'capacity V7; capacity V8', 'pending; capacity V7 if needed']) {
    assert.deepEqual(capacityWaits([{ ...task, waits }], []), [])
  }
})

test('pressure after initial placement prevents even a reserved launch attempt', async t => {
  const {check,health,pickup,status,log}=setup(t)
  await check()
  health.ci.hosts.alpha.state='defer-heavy'
  assert.equal((await pickup()).state,'waiting')
  assert.equal(status().queue[0].attempt,null)
  assert.ok(!existsSync(log))
})

test('unlabeled launch capacity waits match launcher aliases and name open hosts', () => {
  const rows = [
    { host: 'pat-dev-ts', status: 'ok', agents: [], placement: { name: 'pat-dev', active: 4, cap: 4, reasons: ['worker cap'] } },
    { host: 'pat-dev2-ts', status: 'ok', agents: [], placement: { name: 'pat-dev2', active: 1, cap: 2, reasons: ['RAM below 14'] } },
    { host: 'pat-dev3-ts', status: 'ok', agents: [], placement: { name: 'pat-dev3', active: 1, cap: 5, reasons: [] } }
  ]
  const tasks = [
    { id: 'W1385', state: 'waiting', lane: 'main', waits: 'launch capacity: worker to run SQL gate on #2920' },
    { id: 'W1393', state: 'waiting', lane: 'main', waits: 'Pending #2926; capacity on pat-dev3' },
    { id: 'W1394', state: 'waiting', lane: 'main', waits: 'capacity on pat-dev' },
    { id: 'W1024', state: 'review', lane: 'pp', waits: 'host capacity or main W1482' },
    { id: 'W1395', state: 'waiting', lane: 'main', waits: 'launch capacity: a; capacity V8' }
  ]
  const waits = capacityWaits(tasks, rows)
  assert.deepEqual(
    waits.map(w => [w.id, w.title, w.state, w.hosts ?? []]),
    [
      ['capacity/W1385', null, 'capacity available', ['pat-dev3']],
      ['capacity/W1393', null, 'capacity available', ['pat-dev3']],
      ['capacity/W1394', null, 'waiting for capacity', []]
    ]
  )
  const checks = placementChecks(waits, rows)
  assert.deepEqual(checks.map(c => [c.id, c.reason]), [
    ['capacity/W1385', 'Launch capacity available'],
    ['capacity/W1393', 'Launch capacity available']
  ])
  assert.match(checks[0].action, /Open hosts: pat-dev3\./)
})

test('a host refused only by admit surfaces in checks only while a matching launch waits', () => {
  const admitBlocked = {
    host: 'pat-dev3-ts', status: 'ok', agents: [],
    placement: { name: 'pat-dev3', active: 1, cap: 5, reasons: ['CI pressure or unknown'] }
  }
  const alsoCapped = {
    host: 'pat-dev-ts', status: 'ok', agents: [],
    placement: { name: 'pat-dev', active: 4, cap: 4, reasons: ['CI pressure or unknown', 'worker cap'] }
  }
  const rows = [admitBlocked, alsoCapped]
  const wait = { id: 'W1385', state: 'waiting', lane: 'main', waits: 'launch capacity: run SQL gate' }
  assert.deepEqual(placementChecks(capacityWaits([], rows), rows), [])
  const checks = placementChecks(capacityWaits([wait], rows), rows)
  assert.deepEqual(checks.map(c => [c.id, c.reason]), [['capacity/pat-dev3-ts', 'Host blocked only by admit']])
  assert.match(checks[0].action, /coord-feedback ci pat-dev3-ts and admit pat-dev3/)
  const otherTarget = { id: 'W1394', state: 'waiting', lane: 'main', waits: 'capacity on pat-dev' }
  assert.deepEqual(placementChecks(capacityWaits([otherTarget], rows), rows), [])
  admitBlocked.placement.reasons = []
  assert.deepEqual(
    placementChecks(capacityWaits([wait], rows), rows).map(c => [c.id, c.reason]),
    [['capacity/W1385', 'Launch capacity available']]
  )
})
