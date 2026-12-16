import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import test from 'node:test'
import { createHash } from 'node:crypto'
import { messageId, nativeSender, resolveSender } from '../adapters/paseo/signal.mjs'
import { normalize } from '../adapters/paseo/page.mjs'

test('signal identity survives process loss and distinguishes recipients, projects and delivery stages', () => {
  const sender = randomUUID()
  const target = randomUUID()
  const batch = randomUUID()
  const id = messageId('srv_test', sender, target, ['decisions', batch])
  const child = spawnSync(process.execPath, ['--input-type=module', '-e',
    "import {messageId} from './adapters/paseo/signal.mjs'; console.log(messageId(...JSON.parse(process.argv[1])))",
    JSON.stringify(['srv_test', sender, target, ['decisions', batch]])
  ], { encoding: 'utf8' })
  assert.equal(child.status, 0, child.stderr)
  assert.equal(child.stdout.trim(), id)
  assert.notEqual(messageId('srv_test', sender, target, ['notice', batch, 'reminder']), id)
  assert.notEqual(messageId('srv_test', sender, randomUUID(), ['decisions', batch]), id)
  assert.notEqual(messageId('srv_test', randomUUID(), target, ['decisions', batch]), id)
  assert.notEqual(messageId('srv_other', sender, target, ['decisions', batch]), id)
})

test('an invalid endpoint or self-addressed signal cannot send', async () => {
  const sender = randomUUID()
  const send = nativeSender({ sender, port: 0 })
  for (const target of [sender, randomUUID(), 'no-agent']) {
    await assert.rejects(send(target, 'Check', ['checks', randomUUID()]), { code: 'COORD_NOT_SENT' })
  }
  assert.throws(() => nativeSender({ sender: '' }), /Invalid Coord sender/)
})

test('a native signal advances the cursor while identical owner text remains a request', () => {
  const text = 'Check W10'
  const page = {
    epoch: 'test', agentId: 'main', hasNewer: false,
    startCursor: { epoch: 'test', seq: 1 }, endCursor: { epoch: 'test', seq: 2 },
    entries: [
      { seqStart: 1, item: { type: 'tool_call', name: 'agent_message', detail: { text } } },
      { seqStart: 2, item: { type: 'user_message', text } }
    ]
  }
  const result = normalize(page, { agent: 'main' }, null, 50, { status: 'idle' })
  assert.equal(result.through, 2)
  assert.deepEqual(result.messages, [{ seq: 2, text }])
})

test('the local signal provider handles lifecycle requests and refuses model prompts', () => {
  const sessionId = randomUUID()
  const calls = [
    ['initialize', { protocolVersion: 1, clientCapabilities: {} }],
    ['session/new', { cwd: process.cwd(), mcpServers: [] }],
    ['session/load', { cwd: process.cwd(), mcpServers: [], sessionId }],
    ['session/prompt', { sessionId, prompt: [{ type: 'text', text: 'private question' }] }]
  ]
  const input = calls.map(([method, params], id) => JSON.stringify({ jsonrpc: '2.0', method, params, id }))
  const response = spawnSync(process.execPath, ['adapters/paseo/signal-provider.mjs'], {
    input: input.join('\n') + '\n', encoding: 'utf8', timeout: 5000
  })
  assert.equal(response.status, 0, response.stderr)
  const results = response.stdout.trim().split('\n').map((line) => JSON.parse(line)).sort((a,b) => a.id - b.id)
  assert.equal(results[0].result.agentCapabilities.loadSession, true)
  assert.ok(results[1].result.sessionId)
  assert.deepEqual(results[2].result, {})
  assert.ok(results[3].error)
  assert.doesNotMatch(response.stdout + response.stderr, /private question/)
})

test('only fresh owner decisions steer a live foreground Claude turn without a permission gate', async () => {
  const { turnBehavior } = await import('../adapters/paseo/signal.mjs')
  const running = { provider: 'claude-m', status: 'running', activeTurn: { turnId: 'foreground-turn-abc' }, pendingPermissions: [] }
  const event = ['decisions', randomUUID()]
  for (const provider of ['claude-m', 'claude-p', 'claude'])
    assert.equal(turnBehavior({ ...running, provider }, event), 'steer')
  for (const patch of [{ status: 'idle' }, { activeTurn: null }, { activeTurn: { turnId: 'autonomous' } },
    { provider: 'other' }, { pendingPermissions: [{}] }, { pendingPermissions: undefined }])
    assert.equal(turnBehavior({ ...running, ...patch }, event), 'queue')
  for (const kind of ['notice', 'checks', 'pass', 'handoff'])
    assert.equal(turnBehavior(running, [kind, randomUUID()]), 'queue')
})

test('only an archived background sender bound to this project can rotate in the configured directory', async () => {
  const dir = process.cwd()
  const coord = createHash('sha256').update(JSON.stringify(['coord-signal', dir])).digest('hex')
  const first = randomUUID(), next = randomUUID()
  const sender = { provider: 'coord-signal', background: true, labels: { coord }, cwd: dir }
  let old = { ...sender, archivedAt: 123 }
  const requests = []
  const agents = {
    ref: id => ({ refresh: async () => ({agent: { ...(id === first ? old : sender), id }}) }),
    create: async opts => { requests.push(opts); return { id: next } }
  }
  await assert.rejects(resolveSender(agents, dir, first), /Archived/)
  await assert.rejects(resolveSender(agents, dir, first, 'verification'), /Archived/)
  for (const bad of [{provider: 'claude'}, {background: false}, {labels: {coord: 'wrong'}}]) {
    old = { ...sender, archivedAt: 123, ...bad }
    await assert.rejects(resolveSender(agents, dir, first, dir), /Wrong/)
  }
  assert.equal(requests.length, 0)
  old = { ...sender, archivedAt: 123 }
  assert.equal(await resolveSender(agents, dir, first, dir), next)
  assert.equal(await resolveSender(agents, dir, next, dir), next)
  assert.equal(requests.length, 1)
  assert.equal(await resolveSender(agents, dir, first, dir), next)
  assert.equal(requests[0].idempotencyKey, requests[1].idempotencyKey)
  assert.equal(requests[0].autoArchive, false)
  assert.equal(requests[0].config.provider, 'coord-signal/signal')
  assert.equal(requests[0].prompt, undefined)
})
