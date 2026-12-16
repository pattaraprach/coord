import assert from 'node:assert/strict'
import { writeFileSync } from 'node:fs'
import test from 'node:test'
import { body, cli, connect, database, run } from './mcp-fixture.mjs'
import {
  policyFor,
  outgoingFeed,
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

test('account switch accepts only the pinned predecessor and keeps the requested provider for the successor', async (t) => {
  const { db } = harness(t)
  const old = '12345678-1234-1234-1234-123456789def'
  const id = '12345678-1234-1234-1234-123456789abc'
  const profile = { workspaceId: 'w', cwd: '/demo', model: 'm', status: 'idle', currentModeId: 'default' }
  const policy = {
    adapter: 'paseo',
    legacy: { id: 'clock', name: 'Main', cron: '5 * * * *', timezone: 'UTC' },
    provider: 'claude-m',
    modeId: 'bypassPermissions',
    model: 'm',
    workspace: 'w',
    cwd: '/demo',
    previous: { id: old, provider: 'old', model: 'm' }
  }
  for (const overrides of [{ provider: 'demo' }, { modeId: 'typo' }]) {
    assert.throws(
      () =>
        projectRuntime({
          db,
          policy: { ...policy, ...overrides },
          config: { server: 'srv_demo', path: db + '.id' },
          port: 1,
          sender: old,
          connect: () => assert.fail()
        }),
      /permission mode/
    )
  }
  const agents = new Map([[old, { ...profile, id: old, provider: 'old' }]])
  const connect = () => ({
    connect: async () => {},
    close: async () => {},
    listHosts: async () => ({ self: { serverId: 'srv_demo' } }),
    fetchAgent: async (key) => ({ agent: agents.get(key) }),
    createAgent: async (opts) =>
      agents.set(opts.agentId, {
        ...profile,
        id: opts.agentId,
        labels: opts.labels,
        provider: opts.config.provider,
        currentModeId: opts.config.modeId
      })
  })
  const rt = projectRuntime({
    db,
    policy,
    config: { server: 'srv_demo', path: db + '.id' },
    port: 1,
    sender: old,
    connect
  })
  const prefix = 'paseo/srv_demo/'
  assert.equal(await rt.idle(prefix + old), true)
  agents.get(old).status = 'running'
  assert.equal(await rt.idle(prefix + old), false)
  agents.get(old).provider = 'wrong'
  await assert.rejects(rt.idle(prefix + old))
  assert.equal(await rt.create(id), prefix + id)
  assert.equal(agents.get(id).provider, 'claude-m')
  assert.equal(agents.get(id).currentModeId, 'bypassPermissions')
  agents.get(id).currentModeId = 'default'
  await assert.rejects(rt.create(id), /permission mode/)
  await assert.rejects(
    rt.select({ generation: 1, previous: prefix + old, successor: prefix + id, operation: id }),
    /permission mode/
  )
  agents.get(id).currentModeId = 'bypassPermissions'
  agents.get(id).provider = 'old'
  await assert.rejects(rt.idle(prefix + id))
  await assert.rejects(rt.create(id))
})

test('the outgoing feed drains across restart, then leaves the monitor without changing selection', async (t) => {
  const h = harness(t)
  const feed = { source: h.previous, observed_at: now / 1000 }
  const previous = (at = now) => outgoingFeed(h.db, h.successor, [feed], at)
  h.request()
  assert.equal(previous(), undefined)
  await h.poll()
  assert.equal(previous(), h.previous)
  assert.equal(outgoingFeed(h.db, 'unrelated', [feed], now), undefined)
  h.accept()
  await h.poll()
  assert.equal(previous(now + 10 * minute), h.previous)
  feed.observed_at += 125
  assert.equal(previous(now + 11 * minute), undefined)
  feed.backlog = true
  assert.equal(previous(now + 12 * minute), h.previous)
  assert.equal(previous(now + 31 * minute), undefined)
  assert.equal(h.rotation.active.session, h.successor)
})

test('recurring rotation needs owner consent, a confirmed pass, a due signal and an idle coordinator', async (t) => {
  const h = harness(t)
  const { setAutomatic } = await import('../scripts/continuity.mjs')
  h.request()
  await h.poll()
  h.accept()
  h.next.since = now / 1000
  h.next.rotate_at = now / 1000 + 8 * 3600
  h.next.expires_at = now / 1000 + 86400
  const later = now + 8 * 3600000
  await h.poll()
  const prefs = { generation: 2, policy: h.input.policy, enabled: true }
  assert.throws(() => setAutomatic(h.db, h.rotation, { ...prefs, policy: 'mismatch' }))
  assert.throws(() => setAutomatic(h.db, h.rotation, { ...prefs, provider: 'other' }))
  const iterations = []
  h.runtime.create = async (id) => {
    iterations.push(id)
    return 'local/third'
  }
  h.runtime.select = async (row) =>
    Object.assign(h.rotation, { latest: 3, candidate: { session: row.successor, generation: 3 } })
  h.next.reason = 'age'
  await h.poll(later)
  assert.equal(iterations.length, 0)
  setAutomatic(h.db, h.rotation, prefs)
  await h.poll(later)
  assert.equal(iterations.length, 0)
  confirmPass(h.db, h.next, h.notices.at(-1).key, later)
  h.runtime.idle = async () => false
  await h.poll(later)
  assert.equal(iterations.length, 0)
  h.runtime.idle = async () => true
  setAutomatic(h.db, h.rotation, { ...prefs, enabled: false })
  await h.poll(later)
  assert.equal(iterations.length, 0)
  setAutomatic(h.db, h.rotation, prefs)
  await Promise.all([h.poll(later), h.poll(later)])
  assert.equal(iterations.length, 1)
  assert.equal(h.rotation.candidate.session, 'local/third')
  assert.equal(h.notices.at(-1).kind, 'resume')
  Object.assign(h.rotation, { active: h.rotation.candidate, candidate: null })
  await h.poll(later + minute)
  assert.equal(continuityView(h.db, later + minute).automatic, true)
  assert.throws(() => setAutomatic(h.db, h.rotation, prefs))
})

test('only a verified compaction signal or due age may trigger a standing replacement', async (t) => {
  const { rotationDue } = await import('../scripts/continuity.mjs')
  const a = { since: 1, rotate_at: 28801, expires_at: 86401 }
  for (const reason of ['unresponsive', 'review', 'milestone', 'owner', 'expired', null, 'age'])
    assert.equal(rotationDue({ ...a, reason }, 3600000), false)
  assert.equal(rotationDue({ ...a, reason: 'age' }, 28801000), true)
  assert.equal(rotationDue({ ...a, reason: 'compaction' }, 1000), false)
  assert.equal(rotationDue({ ...a, reason: 'compaction' }, 3600000), true)
  assert.equal(rotationDue({ ...a, reason: 'compaction' }, 86401000), false)
})
