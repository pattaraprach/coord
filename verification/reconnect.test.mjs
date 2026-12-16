import assert from 'node:assert/strict'
import test from 'node:test'
import { spawnSync } from 'node:child_process'
import { readPage } from '../adapters/paseo/replay.mjs'
import { HistoryGap } from '../adapters/paseo/page.mjs'
import { cli, database, run } from './mcp-fixture.mjs'

const target = { agent: 'demo', source: 'paseo/test/demo' }
const now = () => 100
const reset = { agentId: 'demo', epoch: 'new', staleCursor: true, reset: true }
function page(start, texts, hasNewer = false) {
  return {
    agentId: 'demo',
    epoch: 'new',
    hasNewer,
    startCursor: { epoch: 'new', seq: start },
    endCursor: { epoch: 'new', seq: start + texts.length - 1 },
    entries: texts.map((text, n) => ({ seqStart: start + n, item: { type: 'user_message', text } }))
  }
}
function replay(prior, pages) {
  let cursor = { epoch: prior.epoch, seq: prior.through }
  const timeline = {
    refetch: async (options) => {
      assert.deepEqual(options.cursor, cursor)
      const result = pages.shift()
      assert.ok(result)
      cursor = result.endCursor
      return result
    }
  }
  return readPage({ status: 'running', timeline }, target, prior, now)
}

test('three pages of reordered IDs resume at the same message position, even for repeated wording', async (t) => {
  const db = database(t)
  const sync = (p) => run(cli, [db, 'sync'], p).feed
  const texts = Array.from({ length: 221 }, (_, i) => (i === 220 ? 'อีกครั้ง' : 'message ' + i))
  const base = { source: target.source, epoch: 'old', observed_at: 90, state: 'idle' }
  let prior
  for (let i = 0; i < texts.length; i += 100) {
    const messages = texts.slice(i, i + 100).map((text, j) => ({ seq: 2 * (i + j + 1), text }))
    prior = sync({ ...base, after: 2 * i, through: messages.at(-1).seq, messages })
  }
  const input = (items) =>
    replay(prior, [
      reset,
      page(1, items.slice(0, 100), true),
      page(101, items.slice(100, 200), true),
      page(201, items.slice(200))
    ])
  for (const altered of [texts.toReversed(), ['different', ...texts.slice(1)], texts.slice(1).concat('new')]) {
    const result = spawnSync(cli, [db, 'sync'], { input: JSON.stringify(await input(altered)) })
    assert.equal(result.status, 1)
    assert.equal(run(cli, [db, 'status']).feeds[0].epoch, 'old')
  }
  const data = await input([...texts, 'อีกครั้ง'])
  assert.deepEqual(data.messages, [{ seq: 222, text: 'อีกครั้ง' }])
  assert.equal(sync(data).position, 222)
  assert.equal(run(cli, [db, 'inbox']).receipts.length, 222)
})

test('truncation, skipped entries and a second reset keep the saved boundary', async () => {
  const prior = { epoch: 'old', position: 3, through: 7 }
  const broken = page(1, ['a', 'b', 'c'])
  broken.entries.splice(1, 1)
  for (const pages of [
    [reset, page(1, ['a'])],
    [reset, page(1, ['a'], true), page(3, ['c'])],
    [reset, broken],
    [reset, page(1, ['a'], true), { ...page(2, ['b', 'c']), epoch: 'other' }],
    [{ ...reset, gap: true }],
    [{ ...reset, agentId: 'other' }]
  ])
    await assert.rejects(replay(prior, pages), HistoryGap)
})
