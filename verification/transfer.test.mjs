import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { mkdirSync, readFileSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import test from 'node:test'
import { prepareHandoff } from '../scripts/handoff.mjs'
import { operations, readHealth } from '../scripts/operations.mjs'
import { database, cli, run } from './mcp-fixture.mjs'

const old = '11111111-0000-0000-0000-000000000001'
const next = '22222222-0000-0000-0000-000000000002'
function fixture(t) {
  const db = database(t)
  const home = dirname(db)
  const config = { server: 'srv_lab', path: db + '.id', pinned: [] }
  const prepare = () => prepareHandoff(db, config, cli)
  const schedules = join(home, '.paseo/schedules')
  mkdirSync(schedules, { recursive: true })
  writeFileSync(join(home, '.paseo/server-id'), 'srv_lab')
  writeFileSync(config.path, old)
  assert.equal(prepare().state, 'candidate')
  function feedback(agent, ...args) {
    return spawnSync(process.execPath, ['scripts/answer-feedback.mjs', db + '.answers.sqlite', ...args], {
      env: { ...process.env, HOME: home, PASEO_AGENT_ID: agent },
      encoding: 'utf8',
      timeout: 10000
    })
  }
  function read(agent, ...args) {
    const r = feedback(agent, ...args)
    assert.equal(r.status, 0, r.stderr)
    return JSON.parse(r.stdout)
  }
  const activate = (agent) => read(agent, 'ready', read(agent, 'resume').checkpoint)
  activate(old)
  return { db, home, read, feedback, prepare, activate, config, schedules }
}

test('operator switch retries a lost mirror write without taking over, duplicating or accepting stale selections', (t) => {
  const { db, home, read, feedback, prepare, activate, config } = fixture(t)
  const remote = join(home, 'coord-run')
  mkdirSync(remote)
  writeFileSync(join(remote, 'coord-id'), old)
  const stub = (name, code) => writeFileSync(join(home, name), '#!/bin/sh\nset -eu\n' + code, { mode: 0o700 })
  stub('paseo', 'cat "$HOME/session"')
  stub('ssh', 'shift 5; if [ "$6" = 1 ] && [ "$FAIL" = yes ]; then exit 2; fi; exec "$@"')
  const agent = (archived) =>
    writeFileSync(
      join(home, 'session'),
      JSON.stringify({
        Id: next,
        Archived: archived,
        ArchivedAt: null,
        Cwd: home,
        CreatedAt: new Date().toISOString()
      })
    )
  const transfer = (apply, fail = false, generation = 1) =>
    spawnSync(
      'python3',
      [
        'scripts/transfer.py',
        db,
        String(generation),
        old,
        next,
        '--workspace',
        home,
        '--mirror',
        'fake',
        ...(apply ? ['--apply'] : [])
      ],
      {
        env: { HOME: home, PATH: home + ':' + process.env.PATH, FAIL: fail ? 'yes' : 'no' },
        encoding: 'utf8',
        timeout: 10000
      }
    )
  agent(true)
  assert.match(transfer(true).stderr, /unarchived/)
  agent(false)
  assert.match(transfer(true, false, 4).stderr, /Stale transfer/)
  const dry = transfer(false)
  assert.equal(dry.status, 0, dry.stderr)
  assert.equal(readFileSync(config.path, 'utf8'), old)
  assert.deepEqual(read(next, 'handoff'), { state: 'not-selected', selectedHere: false })
  assert.match(feedback(next, 'resume').stderr, /Wait for trusted selection/)
  assert.equal(transfer(true, true).status, 1)
  assert.equal(read(next, 'handoff').state, 'awaiting-monitor')
  assert.equal(readFileSync(join(remote, 'coord-id'), 'utf8'), old)
  assert.equal(prepare().generation, 2)
  const retry = transfer(true)
  assert.equal(retry.status, 0, retry.stderr)
  assert.equal(readFileSync(join(remote, 'coord-id'), 'utf8').trim(), next)
  assert.equal(run(cli, [db, 'rotation']).active.generation, 1)
  assert.deepEqual(read(next, 'handoff'), { state: 'candidate', generation: 2, selectedHere: true })
  assert.equal(feedback(old, 'resume').status, 1)
  activate(next)
  assert.equal(transfer(true).status, 0)
  assert.deepEqual(read(next, 'handoff'), { state: 'active', generation: 2, selectedHere: true })
})

test('heartbeat evidence belongs to the active term and distinguishes scheduling from execution', (t) => {
  const { db, schedules, read, home, config } = fixture(t)
  const name = 'Main pass'
  const cron = '5,25,45 * * * *'
  const timezone = 'UTC'
  writeFileSync(db + '.heartbeat.json', JSON.stringify({ name, cron, timezone }))
  const status = () => read(old, 'handoff').heartbeat
  const job = {
    id: 'a',
    status: 'active',
    target: { type: 'agent', agentId: old },
    name: name + ' (old)',
    cadence: { type: 'cron', expression: cron, timezone },
    nextRunAt: new Date(Date.now() + 120000).toISOString(),
    runs: []
  }
  const save = (data = job, file = 'a') => writeFileSync(join(schedules, file + '.json'), JSON.stringify(data))
  assert.equal(status().state, 'missing')
  save({ ...job, target: { type: 'agent', agentId: next } })
  assert.equal(status().state, 'wrong-session')
  save({ ...job, cadence: {} })
  assert.equal(status().state, 'wrong-cadence')
  save()
  assert.equal(status().state, 'scheduled')
  const last = { scheduledFor: new Date(Date.now() - 60000).toISOString(), status: 'succeeded', agentId: old }
  job.runs.push(last)
  save()
  assert.equal(status().state, 'scheduled')
  Object.assign(last, {
    scheduledFor: new Date().toISOString(),
    status: 'failed',
    error: 'Agent already has an active run'
  })
  save()
  const busy = status()
  assert.equal(busy.state, 'busy')
  assert.equal(read(old, 'resume').heartbeat.state, 'busy')
  const scan = spawnSync(process.execPath,
    ['scripts/watch', db, '--board', '--once', '--port', '1', '--coordinator-file', config.path,
      '--coordinator-server', config.server],
    { env: { PATH: process.env.PATH, HOME: home, COORD_HANDOFF_AUTO: '1', COORD_BIN: cli }, encoding: 'utf8' })
  assert.equal(scan.status, 1, scan.stderr)
  assert.equal(readHealth(db).handoff.heartbeat.state, 'busy')
  assert.ok(operations(db, run(cli, [db, 'board'])).alerts.some((a) => a.id === 'heartbeat'))
  Object.assign(last, { status: 'succeeded', endedAt: new Date().toISOString(), agentId: next })
  save()
  assert.equal(status().state, 'unconfirmed')
  last.agentId = old
  save()
  assert.equal(status().state, 'succeeded')
  save({ ...job, nextRunAt: null })
  assert.equal(status().state, 'overdue')
  save()
  save({ ...job, id: 'b' }, 'b')
  assert.equal(status().state, 'duplicate')
})
