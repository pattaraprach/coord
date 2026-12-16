import assert from 'node:assert/strict'
import test from 'node:test'
import { body, cli, connect, connectWith, database, refused, run } from './mcp-fixture.mjs'

async function setup(t) {
  const path = database(t)
  const now = Date.now()
  const admin = (input) => run(cli, [path, 'admin'], input)
  const tracker = (tasks, delta = 0) => admin({ kind: 'tracker', tasks, observed: now - 10000 + delta })
  admin({ kind: 'nominate', session: 'workflow', expected: 0 })
  const flags = ['--coordinator', 'workflow', '1']
  const m = await connect(t, path, ...flags)
  const read = (workflow, input = {}) => m.call('coord_read', { workflow, input })
  const checks = async (input = {}) => body(await read('checks', input))
  return { m, path, admin, read, checks, tracker, flags, now }
}
function row(id, at) {
  return {
    id,
    title: 'Fix preview',
    state: 'waiting',
    next: 'PRIVATE proof',
    clock: {
      since: at - 3000000,
      check: { warnAt: at - 600000, dueAt: at, reason: 'Review', action: 'Check gate' }
    }
  }
}
test('two bounded workflows skip healthy rows and deliver changed, cleared and reappearing exceptions', async (t) => {
  const { m, path, read, checks, tracker, flags, now } = await setup(t)
  const legacy = await connectWith(t, path, { COORD_MCP_LEGACY: '1' }, ...flags)
  assert.deepEqual(m.names, ['coord_read', 'coord_write'])
  assert.ok(JSON.stringify(m.tools).length < JSON.stringify(legacy.tools).length)
  const rows = Array.from({ length: 157 }, (_, i) => row('W' + i, i < 8 ? now - 10000 : now + 900000))
  rows[2].clock.conditions = [{ reason: 'Repeated check #42', warnAt: now - 10000, dueAt: now - 10000 }]
  tracker(rows)
  const first = await checks()
  assert.equal(first.items.length, 8)
  assert.deepEqual(first.items.find((item) => item.id === 'W2').also, ['Repeated check #42'])
  assert.equal(first.next, null)
  assert.ok(Buffer.byteLength(JSON.stringify(first)) < 3000)
  assert.ok(!JSON.stringify(first).includes('PRIVATE'))
  assert.equal(body(await read('task', { id: 'W1' })).next, 'PRIVATE proof')
  refused(await m.call('coord_write', { workflow: 'ready', input: { checkpoint: first.version } }))
  refused(await m.call('coord_write', { workflow: 'pickup', input: { action: 'admit' } }))
  refused(await read('ready'))
  refused(await read('checks', { code: 'arbitrary' }))
  refused(await m.call('coord_resume'))
  const since = first.version
  tracker(rows.toReversed(), 1)
  const same = await checks({ since })
  assert.deepEqual(same.items, [])
  assert.equal(same.reset, false)
  rows[1].next = 'New proof'
  rows[3] = row('W3', now + 900000)
  tracker(rows, 2)
  const changed = await checks({ since })
  assert.deepEqual(
    changed.items.map((c) => [c.id, c.level]),
    [
      ['W1', 'red'],
      ['W3', 'cleared']
    ]
  )
  assert.deepEqual((await checks({ since })).items, changed.items)
  tracker(null, 3)
  assert.deepEqual(await checks({ since }), { unavailable: true })
  assert.deepEqual(body(await read('task', { id: 'W1' })), { unavailable: true })
  rows[3] = row('W3', now - 10000)
  tracker(rows, 4)
  assert.equal((await checks({ since: changed.version })).items[0].id, 'W3')
  const other = await connect(t, path, ...flags)
  const reset = body(await other.call('coord_read', { workflow: 'checks', input: { since } }))
  assert.equal(reset.reset, true)
  assert.equal(reset.items.length, 8)
})
test('severity crosses once and a changed version cannot splice two pages', async (t) => {
  const { tracker, checks, read, now, admin } = await setup(t)
  const tasks = Array.from({ length: 130 }, (_, i) => row('T' + i, now - 5000))
  tracker(tasks)
  const first = await checks()
  assert.ok(first.items.every((c) => c.level === 'warning'))
  assert.ok(first.next > 0)
  let page = first
  const ids = []
  while (true) {
    ids.push(...page.items.map((c) => c.id))
    if (page.next === null) break
    page = await checks({ offset: page.next, version: first.version })
  }
  assert.equal(new Set(ids).size, 130)
  tracker(tasks, 5000)
  refused(await read('checks', { offset: first.next, version: first.version }))
  const red = await checks({ since: first.version })
  assert.ok(red.items.length > 0 && red.items.every((c) => c.level === 'red'))
  admin({ kind: 'nominate', session: 'another', expected: 1 })
  refused(await read('checks'))
  refused(await read('task', { id: 'T3' }))
})
