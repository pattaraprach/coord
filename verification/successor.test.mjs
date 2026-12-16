import assert from 'node:assert/strict'
import { writeFileSync } from 'node:fs'
import test from 'node:test'
import { body, cli, connect, database, run } from './mcp-fixture.mjs'
import {
  policyFor,
  requestReplacement,
  runContinuity,
  continuityView,
  confirmPass,
  transitionPending
} from '../scripts/continuity.mjs'
import { projectRuntime } from '../adapters/paseo/continuity.mjs'

const now = Date.UTC(2026, 0, 1, 12, 3)
const minute = 60000
function harness(t) {
  const db = database(t)
  const policy = { minutes: 20, offset: 5, label: 'Local simulation' }
  writeFileSync(db + '.continuity.json', JSON.stringify(policy), { mode: 0o600 })
  const input = { generation: 1, policy: policyFor(db).fingerprint }
  const previous = 'local/first'
  const successor = 'local/second'
  const old = { generation: 1, session: previous }
  const next = { generation: 2, session: successor }
  const rotation = { latest: 1, active: old, candidate: null }
  const notices = []
  const created = new Set()
  let retired = false
  const runtime = {
    idle: async () => true,
    create: async (key) => {
      created.add(key)
      return successor
    },
    select: async () => Object.assign(rotation, { latest: 2, candidate: next }),
    retire: async () => {
      retired = true
    },
    exclusive: async () => retired,
    wake: async (session, event) => notices.push({ session, ...event })
  }
  const request = () => requestReplacement(db, rotation, input, now)
  const poll = (at = now) => runContinuity(db, () => rotation, runtime, at)
  const accept = () => Object.assign(rotation, { active: next, candidate: null })
  return {
    db,
    policy,
    input,
    previous,
    successor,
    rotation,
    next,
    old,
    notices,
    created,
    runtime,
    request,
    poll,
    accept
  }
}

test('a simulated second runtime uses real Coord checkpoints, carries the outstanding ask, and fences the old writer', async (t) => {
  const { db, input, previous, successor, runtime, notices } = harness(t)
  const rotation = () => run(cli, [db, 'rotation'])
  const nominate = (session, expected) => run(cli, [db, 'admin'], { kind: 'nominate', session, expected })
  const attach = (session, generation) => connect(t, db, '--coordinator', session, String(generation))
  const overview = async (agent) => body(await agent.call('coord_read', { workflow: 'resume' }))
  const ready = (agent, checkpoint) => agent.call('coord_write', { workflow: 'ready', input: { checkpoint } })
  nominate(previous, 0)
  const old = await attach(previous, 1)
  body(await ready(old, (await overview(old)).checkpoint))
  run(cli, [db, 'capture'], {
    source: 'owner/alpha',
    id: 'a',
    position: 1,
    text: 'Benchmark the open search changes'
  })
  requestReplacement(db, rotation(), input, now)
  runtime.select = async (row) => nominate(row.successor, row.generation)
  await runContinuity(db, rotation, runtime, now)
  assert.equal(rotation().active.session, previous)
  assert.equal(notices.length, 1)
  assert.equal(notices[0].kind, 'resume')
  assert.equal(notices[0].session, successor)
  const fresh = await attach(successor, 2)
  const view = await overview(fresh)
  assert.equal(view.sections.pending.total, 1)
  run(cli, [db, 'capture'], { source: 'owner/alpha', id: 'b', position: 2, text: 'Include the mobile result' })
  const stale = await ready(fresh, view.checkpoint)
  assert.ok(stale.error || stale.result?.isError)
  await runContinuity(db, rotation, runtime, now)
  assert.equal(notices.length, 1)
  const updated = await overview(fresh)
  assert.equal(updated.sections.pending.total, 2)
  body(await ready(fresh, updated.checkpoint))
  await runContinuity(db, rotation, runtime, now)
  assert.equal(rotation().active.session, successor)
  assert.equal(notices[1].kind, 'pass')
  const denied = await old.call('coord_read', { workflow: 'resume' })
  assert.ok(denied.error || denied.result?.isError)
})

test('restart after lost creation receipt, duplicate requests and overlapping monitors use one identity', async (t) => {
  const h = harness(t)
  h.request()
  h.request()
  assert.throws(() => requestReplacement(h.db, h.rotation, { ...h.input, session: 'guess' }))
  const create = h.runtime.create
  h.runtime.create = async (key) => {
    await create(key)
    throw Error('Lost reply')
  }
  await h.poll()
  assert.equal(h.notices.length, 0)
  h.runtime.create = create
  await Promise.all([h.poll(), h.poll()])
  assert.equal(h.created.size, 1)
  assert.equal(h.notices.length, 1)
  assert.equal(transitionPending(h.db), true)
  h.accept()
  await Promise.all([h.poll(), h.poll()])
  assert.equal(transitionPending(h.db), false)
  const ticket = h.notices[1].key
  assert.throws(() => confirmPass(h.db, h.old, ticket))
  assert.throws(() => confirmPass(h.db, h.next, 'wrong'))
  confirmPass(h.db, h.next, ticket, now + 5000)
  confirmPass(h.db, h.next, ticket, now + 15000)
  assert.equal(continuityView(h.db, now).pass.confirmed, now + 5000)
  await h.poll(now + minute)
  assert.equal(h.notices.length, 2)
  h.runtime.idle = async () => false
  await h.poll(now + 2 * minute)
  assert.equal(h.notices.length, 2)
  h.runtime.idle = async () => true
  await h.poll(now + 44 * minute)
  assert.equal(h.notices.length, 3)
  assert.throws(() => confirmPass(h.db, h.next, ticket))
  assert.equal(continuityView(h.db, now + 50 * minute).problem, 'Pass unconfirmed')
})

test('a competing role, a busy predecessor and a changed local policy stop new creation', async (t) => {
  const h = harness(t)
  h.request()
  h.runtime.idle = async () => false
  await h.poll()
  assert.equal(h.created.size, 0)
  h.runtime.idle = async () => true
  h.rotation.candidate = { generation: 2, session: 'other' }
  await h.poll()
  assert.equal(h.created.size, 0)
  h.rotation.candidate = null
  writeFileSync(h.db + '.continuity.json', JSON.stringify({ ...h.policy, minutes: 30 }))
  await h.poll()
  assert.equal(h.created.size, 0)
  assert.equal(continuityView(h.db).problem, 'Policy changed')
})

test('a legacy clock or uncertain delivery never causes a second wake for the same slot', async (t) => {
  const h = harness(t)
  h.request()
  await h.poll()
  h.accept()
  h.runtime.retire = async () => {
    throw Error('Timer refused')
  }
  await h.poll()
  assert.equal(h.notices.length, 1)
  h.runtime.retire = async () => {}
  await h.poll()
  assert.equal(h.notices.length, 1)
  h.runtime.exclusive = async () => true
  const wake = h.runtime.wake
  h.runtime.wake = async (...args) => {
    await wake(...args)
    throw Error('Ambiguous')
  }
  await h.poll()
  await h.poll()
  assert.equal(h.notices.length, 2)
  assert.equal(continuityView(h.db, now).pass.state, 'uncertain')
})

test('adapter uses its reserved session, asks for default permissions, and pauses only the exact prior clock', async (t) => {
  const { db } = harness(t)
  const agent = '12345678-1234-1234-1234-123456789abc'
  const old = '12345678-1234-1234-1234-123456789def'
  const prefix = 'paseo/srv_demo/'
  const legacy = { id: 'clock', name: 'Main pass', cron: '5,25,45 * * * *', timezone: 'UTC' }
  const policy = { adapter: 'paseo', legacy, workspace: 'w', cwd: '/private', provider: 'demo', model: 'model' }
  const schedules = [
    {
      status: 'active',
      id: 'clock',
      name: 'Main pass',
      target: { type: 'agent', agentId: agent },
      cadence: { expression: legacy.cron, timezone: legacy.timezone }
    }
  ]
  let fresh,
    creates = 0,
    pauses = 0
  const connect = () => ({
    connect: async () => {},
    close: async () => {},
    listHosts: async () => ({ self: { serverId: 'srv_demo' } }),
    scheduleList: async () => ({ schedules }),
    schedulePause: async ({ id }) => {
      pauses++
      assert.equal(id, 'clock')
      schedules[0].status = 'paused'
      return {}
    },
    fetchAgent: async () => ({ agent: fresh }),
    createAgent: async (opts) => {
      creates++
      assert.equal(opts.initialPrompt, undefined)
      assert.equal(opts.config.modeId, 'default')
      assert.equal(opts.agentId, agent)
      fresh = {
        id: opts.agentId,
        labels: opts.labels,
        workspaceId: 'w',
        status: 'idle',
        currentModeId: 'default',
        ...opts.config
      }
    }
  })
  const rt = projectRuntime({
    db,
    policy,
    config: { server: 'srv_demo', path: db + '.id' },
    port: 1,
    sender: old,
    connect
  })
  assert.equal(await rt.create(agent), prefix + agent)
  assert.equal(await rt.create(agent), prefix + agent)
  assert.equal(creates, 1)
  fresh.labels = {}
  await assert.rejects(rt.create(agent))
  await assert.rejects(rt.retire(prefix + old))
  assert.equal(pauses, 0)
  schedules[0].target.agentId = old
  await rt.retire(prefix + old)
  await rt.retire(prefix + old)
  assert.equal(pauses, 1)
})

test('no activation in a dry run, no automatic retry after an ambiguous bootstrap, and no pass to a displaced session', async (t) => {
  const h = harness(t)
  await h.poll()
  assert.equal(h.created.size, 0)
  h.request()
  const wake = h.runtime.wake
  h.runtime.wake = async (...args) => {
    await wake(...args)
    throw Error('Reply lost')
  }
  await h.poll()
  await h.poll(now + minute)
  assert.equal(h.notices.length, 1)
  assert.equal(continuityView(h.db).problem, 'Delivery uncertain')
  h.accept()
  h.runtime.exclusive = async () => {
    h.rotation.active = { ...h.next, session: 'other' }
    return true
  }
  await h.poll(now + minute)
  assert.equal(h.notices.length, 1)
})

test('queues wait for a free session and expired approvals need a new owner request', async (t) => {
  const h = harness(t)
  h.request()
  await h.poll(now + 31 * minute)
  assert.equal(h.created.size, 0)
  assert.equal(continuityView(h.db).problem, 'Request expired')
  requestReplacement(h.db, h.rotation, h.input, now + 32 * minute)
  await h.poll(now + 33 * minute)
  assert.equal(h.notices.length, 1)
})
