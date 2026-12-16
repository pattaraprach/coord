import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, readFileSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { once } from 'node:events'
import test from 'node:test'
import { ownerKey, ownerServer } from '../scripts/owner.mjs'
import { followUps } from '../scripts/follow-ups.mjs'
import { relatedTopics } from '../scripts/related.mjs'

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), 'coord-owner-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const path = join(dir, 'owner.sqlite')
  const cli = (cmd, input) =>
    JSON.parse(
      execFileSync(process.env.COORD_BIN ?? 'target/debug/coord', [path, cmd], { input: JSON.stringify(input) })
    )
  const load = (name) => JSON.parse(readFileSync('fixtures/' + name + '.json'))
  cli('capture', load('1-capture'))
  cli('suggest', load('suggestions'))
  return { path, cli, load }
}

async function connect(t, path) {
  const key = ownerKey(path)
  assert.equal(statSync(path + '.owner-key').mode & 0o777, 0o600)
  const server = ownerServer(path, undefined, key)
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const close = () => {
    server.closeAllConnections()
    server.close()
  }
  t.after(close)
  const origin = 'http://127.0.0.1:' + server.address().port
  const api = (cmd, data, headers) =>
    fetch(origin + '/api/' + cmd, {
      method: data ? 'POST' : 'GET',
      headers: { Authorization: 'Bearer ' + key, Origin: origin, 'Content-Type': 'application/json', ...headers },
      body: data && JSON.stringify(data)
    })
  return { close, api, origin, key }
}

test('private shell excludes data and key, actions reject foreign origins and arbitrary commands', async (t) => {
  const { path, cli } = fixture(t)
  const { api, origin, key } = await connect(t, path)
  const shell = await (await fetch(origin)).text()
  assert.ok(!shell.includes(key) && !shell.includes('Give me three mockups'))
  assert.equal((await fetch(origin + '/api/board')).status, 401)
  assert.equal((await api('board', null, { Authorization: 'Bearer invalid' })).status, 401)
  assert.equal((await api('resolve', {}, { Origin: 'https://example.org' })).status, 403)
  assert.equal((await api('capture', {}, { 'Content-Type': 'text/plain' })).status, 403)
  assert.equal((await api('track', { kind: 'approve' })).status, 409)
  for (const kind of ['host', 'claim', 'ack', 'freeze', 'resume']) {
    assert.equal((await api('dispatch', { kind, host: 'lab', worker: 'example' })).status, 409)
  }
  assert.equal((await api('track', { kind: 'observe', repo: 'sample/project', pr: 8, seq: 1, state: 'merged' })).status, 409)
  assert.equal((await api('capture', { text: 'x'.repeat(135000) })).status, 413)
  assert.equal(cli('status').pending, 1)
})

test('only authenticated owners can list and retrieve private previews or poll the train', async (t) => {
  const { path } = fixture(t)
  const before = process.env.COORD_HANDOFF
  process.env.COORD_HANDOFF = join(path, '..')
  t.after(() => {
    if (before === undefined) delete process.env.COORD_HANDOFF
    else process.env.COORD_HANDOFF = before
  })
  const html = '<script>privatePreview()</script>'
  writeFileSync(join(path, '..', 'work-plan.html'), html)
  const { api, origin } = await connect(t, path)
  const catalog = await (await api('files')).json()
  const item = catalog.items.find((item) => item.path === 'handoff/work-plan.html')
  const url = 'files/' + item.id
  for (const endpoint of ['files', url, 'train']) {
    assert.equal((await fetch(origin + '/api/' + endpoint)).status, 401)
    assert.equal((await api(endpoint, null, { Origin: 'https://example.org' })).status, 403)
  }
  assert.equal((await api('files/unknown')).status, 404)
  assert.equal((await api('files/%2e%2e%2fwork-plan.html')).status, 404)
  const preview = await api(url)
  assert.equal(preview.headers.get('content-disposition'), 'attachment')
  assert.match(preview.headers.get('content-security-policy'), /sandbox/)
  assert.equal(await preview.text(), html)
  assert.ok(!(await (await api('board')).text()).includes('work-plan.html'))
})

test('linking a follow-up twice leaves every receipt pending, stale links and cross-source IDs fail', async (t) => {
  const { path, cli } = fixture(t)
  const { api } = await connect(t, path)
  for (const n of [2, 3])
    cli('capture', {
      source: 'demo',
      position: n,
      id: 'm' + n,
      text: 'Recheck W42 before measuring tablet layouts.'
    })
  const before = await (await api('board')).json()
  assert.deepEqual(
    before.links.map((l) => l.receipt),
    [2, 3]
  )
  const link = { id: 2, key: 'design-comparison', revision: 1 }
  assert.equal((await (await api('link', link)).json()).saved, 1)
  assert.equal((await (await api('link', link)).json()).saved, 0)
  assert.equal((await api('link', { ...link, id: 3 })).status, 409)
  const body = { id: randomUUID(), text: 'Follow up W42' }
  assert.equal((await api('capture', body)).status, 200)
  assert.equal((await api('capture', body)).status, 200)
  assert.equal((await api('link', { ...link, id: 4, revision: 2 })).status, 409)
  assert.equal(cli('status').pending, 4)
  const after = cli('board')
  assert.equal(after.suggestions.find((s) => s.key === link.key).evidence[1].role, 'follow_up')
  assert.deepEqual(after.requests, [])
})

test('owner confirmation survives restart with workboard references, prior wording and missing results', async (t) => {
  const { path, cli, load } = fixture(t)
  const { api, close } = await connect(t, path)
  const payload = { ...load('1-resolve'), actor: 'worker', change_id: randomUUID() }
  assert.equal((await api('resolve', payload)).status, 200)
  assert.equal((await api('resolve', payload)).status, 200)
  assert.equal((await api('resolve', { ...payload, change_id: randomUUID() })).status, 409)
  close()
  cli('capture', { source: 'demo', position: 2, id: 'm2', text: 'Add W42 on mobile.' })
  const second = await connect(t, path)
  const board = await (await second.api('board')).json()
  assert.deepEqual(board.history[0].related, ['W42'])
  assert.equal(board.history[0].quote, load('1-capture').text)
  assert.deepEqual(board.links, [{ receipt: 2, topic: 1, reason: 'W42' }])
  assert.deepEqual(board.requests[0].missing, load('1-resolve').parts[0].deliverables)
  assert.equal(board.requests.length, 1)
  assert.equal(board.suggestions.length, 0)
  const proof = {
    kind: 'accept',
    request: 1,
    revision: 1,
    deliverable: 'Comparison',
    criteria: [],
    sha256: 'a'.repeat(64),
    environment: 'QA'
  }
  assert.equal((await second.api('review', proof)).status, 200)
  assert.equal(cli('board').requests[0].missing.length, 4)
  assert.equal((await second.api('review', { ...proof, revision: 2 })).status, 409)
  assert.equal((await (await second.api('inspect', { id: 1 })).json()).original_text, load('1-capture').text)
})

test('earlier evidence only, no relays, future text, ambiguous references or cross-session results', () => {
  const source = 'paseo/srv_test/session'
  const topic = (key, receipt, quote) => ({ key, source, related: ['W8'], evidence: [{ receipt, quote }] })
  const suggestions = [
    topic('a', 1, 'Compare hotel pricing'),
    topic('b', 3, 'Check packages'),
    topic('c', 8, 'Verify nightly benchmark')
  ]
  const messages = [
    'Compare hotel pricing',
    'Nightly benchmark',
    'Check packages',
    'W8',
    '[mac-permit] Hotel pricing',
    'Hotel pricing',
    'Hotel pricing'
  ].map((text, i) => ({ id: i + 1, source: i === 5 ? 'other' : source, text }))
  const board = { suggestions, messages }
  assert.deepEqual(followUps(board), [{ receipt: 7, topic: 'a', reason: 'hotel pricing' }])
  assert.deepEqual(relatedTopics(board), { 7: ['a'] })
  assert.equal(messages.length, 7)
})

test('backup reopens with current evidence and excludes the owner key', (t) => {
  const { path, cli, load } = fixture(t)
  ownerKey(path)
  cli('resolve', load('1-resolve'))
  cli('review', {
    actor: 'owner',
    request: 1,
    revision: 1,
    kind: 'accept',
    deliverable: 'Comparison',
    sha256: 'b'.repeat(64),
    criteria: [],
    environment: 'demo'
  })
  const out = path + '.backup'
  execFileSync(process.execPath, ['scripts/backup', path, out], { stdio: 'pipe' })
  const restored = JSON.parse(
    execFileSync(process.env.COORD_BIN ?? 'target/debug/coord', [join(out, 'coord.sqlite'), 'board'])
  )
  assert.deepEqual(restored.requests[0].missing, [
    'Three mockups',
    'Baseline benchmark',
    'Approved implementation',
    'Follow-up benchmark'
  ])
  assert.equal(restored.requests[0].deliverables[1].evidence[0].environment, 'demo')
  assert.equal(statSync(join(out, 'coord.sqlite.owner-key'), { throwIfNoEntry: false }), undefined)
  assert.throws(() => execFileSync(process.execPath, ['scripts/backup', path, out], { stdio: 'pipe' }))
})

test('owner can flag a handoff but cannot choose an agent or bypass readiness over HTTP', async (t) => {
  const { path, cli } = fixture(t)
  const { api } = await connect(t, path)
  cli('admin', { kind: 'nominate', expected: 0, session: 'demo' })
  assert.equal((await api('rotate', { generation: 1 })).status, 409)
  assert.equal((await api('admin', { kind: 'nominate', expected: 1, session: 'wrong' })).status, 409)
  const { connect: coordinator, body } = await import('./mcp-fixture.mjs')
  const a = await coordinator(t, path, '--coordinator', 'demo', '1')
  const { checkpoint } = body(await a.call('coord_read', { workflow: 'resume' }))
  body(await a.call('coord_write', { workflow: 'ready', input: { checkpoint } }))
  assert.equal((await api('rotate', { generation: 1 }, { Authorization: 'Bearer wrong' })).status, 401)
  assert.equal((await api('rotate', { generation: 2 })).status, 409)
  assert.equal((await api('rotate', { generation: 1, kind: 'nominate', session: 'wrong' })).status, 200)
  const { rotation } = await (await api('board')).json()
  assert.equal(rotation.active.reason, 'owner')
  assert.equal(rotation.active.session, 'demo')
  assert.equal(rotation.candidate, null)
})

test('only an authenticated owner can request one replacement from a private policy and live term', async t => {
  const { path, cli } = fixture(t)
  const { api } = await connect(t, path)
  const { connect: coordinator, body } = await import('./mcp-fixture.mjs')
  cli('admin', {kind:'nominate',session:'runtime/one',expected:0})
  const a = await coordinator(t,path,'--coordinator','runtime/one','1')
  const {checkpoint}=body(await a.call('coord_read',{workflow:'resume'}))
  body(await a.call('coord_write',{workflow:'ready',input:{checkpoint}}))
  assert.equal((await api('replace',{generation:1,policy:'test'})).status,409)
  const config=path+'.continuity.json'
  writeFileSync(config,JSON.stringify({label:'Demo',minutes:20,offset:5,workspace:'private-path'}),{mode:0o600})
  const view=async()=> (await (await api('board')).json()).operations.continuity
  const details=await view()
  assert.equal(details.workspace,undefined)
  const input={generation:1,policy:details.policy}
  const auto={...input,enabled:true}
  assert.equal((await api('automatic',auto,{Authorization:'Bearer invalid'})).status,401)
  assert.equal((await api('automatic',auto,{Origin:'https://example.org'})).status,403)
  assert.equal((await api('automatic',auto)).status,409)
  assert.equal((await api('replace',input,{Authorization:'Bearer bad'})).status,401)
  assert.equal((await api('replace',{...input,session:'runtime/not-approved'})).status,409)
  assert.equal((await api('replace',{...input,generation:3})).status,409)
  assert.equal((await api('replace',{...input,policy:'stale'})).status,409)
  assert.equal((await view()).phase,'available')
  for (const result of await Promise.all([api('replace',input),api('replace',input)]))
    assert.deepEqual(await result.json(),{queued:true,generation:1})
  assert.equal((await view()).phase,'queued')
  assert.equal(cli('rotation').candidate,null)
})

test('only the owner can turn on and revoke recurring handoff for a confirmed transfer', async t => {
  const { path, cli } = fixture(t)
  const { api } = await connect(t, path)
  const { connect: coordinator, body } = await import('./mcp-fixture.mjs')
  const { runContinuity } = await import('../scripts/continuity.mjs')
  async function accept(name, generation) {
    const agent = await coordinator(t, path, '--coordinator', name, String(generation))
    const {checkpoint} = body(await agent.call('coord_read',{workflow:'resume'}))
    body(await agent.call('coord_write',{workflow:'ready',input:{checkpoint}}))
  }
  cli('admin', {kind:'nominate',session:'runtime/one',expected:0})
  await accept('runtime/one', 1)
  writeFileSync(path+'.continuity.json',JSON.stringify({label:'Demo',minutes:20,offset:5}),{mode:0o600})
  const view = async () => (await (await api('board')).json()).operations.continuity
  const {policy} = await view()
  assert.equal((await api('replace',{generation:1,policy})).status,200)
  const run = () => runContinuity(path, () => cli('rotation'), {
    idle:async()=>true,
    create:async()=> 'runtime/two',
    select:async()=>cli('admin',{kind:'nominate',session:'runtime/two',expected:1}),
    wake:async()=>{}, retire:async()=>{},exclusive:async()=>true
  })
  await run()
  await accept('runtime/two', 2)
  await run()
  assert.equal((await view()).automatic,false)
  for(const enabled of [true,false]){
    const response=await api('automatic',{generation:2,policy,enabled})
    assert.equal(response.status,200)
    assert.equal((await view()).automatic,enabled)
  }
})
