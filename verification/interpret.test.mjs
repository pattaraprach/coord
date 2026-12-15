import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { interpret } from '../adapters/interpret/run.mjs'
import { validate } from '../adapters/interpret/validate.mjs'
import { score } from './score.mjs'

const source = 'paseo/srv_demo/session'
const group = { title: 'Test preview', kind: 'request', outcomes: ['Compare two options'], refs: [[1, 'ask']] }
const answer = { groups: [group], deferred: [] }
function fixture(t, messages) {
  const dir = mkdtempSync(join(tmpdir(), 'coord-interpret-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const cli = (cmd, id, input) => JSON.parse(execFileSync(process.env.COORD_BIN ?? 'target/debug/coord',
    [join(dir, 'demo.db'), cmd, ...(id ? [String(id)] : [])], { input: JSON.stringify(input) }))
  for (const [i, text] of messages.entries()) cli('capture', null, { source, id: 'e'+i, position: i+1, text })
  return { path: join(dir, 'cache.sqlite'), source, cli, provider: 'test' }
}

test('invalid references, omitted receipts, authority fields and duplicates fail closed', () => {
  const rows = [{ id: 1, text: 'Compare two options' }]
  for (const invalid of [
    { groups: [], deferred: [] }, { groups: [group], deferred: [1] }, { ...answer, approve: true },
    { groups: [group, group], deferred: [] }, { groups: [{ ...group, refs: [[2,'ask']] }], deferred: [] },
    { groups: [{ ...group, related: ['W42'] }], deferred: [] }
  ]) assert.throws(() => validate(invalid, rows, source))
})

test('lost response after Rust commit reuses the batch, leaves intake pending and sends no duplicates', async t => {
  const text = 'Compare two options at /Users/demo/private for me@example.org via https://example.org'
  const opts = fixture(t, [text, '[runner24-watch] ping', 'password=unsafe', 'x'.repeat(4001)])
  let calls = 0
  const infer = async (_, __, rows) => {
    calls++
    assert.deepEqual(rows, [{ id: 1, text: 'Compare two options at [path] for [email] via [link]' }])
    return { model: 'fixture', answer }
  }
  const interrupted = (...args) => {
    const result = opts.cli(...args)
    if (args[0] === 'suggest') throw Error('reply lost')
    return result
  }
  await assert.rejects(interpret({ ...opts, cli: interrupted, infer }), /reply lost/)
  assert.equal((await interpret({ ...opts, infer })).saved, 0)
  assert.equal((await interpret({ ...opts, infer })).status, 'idle')
  assert.equal(calls, 1)
  const board = opts.cli('board')
  assert.equal(board.suggestions.length, 1)
  assert.equal(board.suggestions[0].evidence[0].quote, text)
  assert.deepEqual(board.requests, [])
  assert.equal(opts.cli('inspect', 1).status, 'pending')
})

test('bad output needs an explicit retry and a deferral stays visible', async t => {
  const opts = fixture(t, ['Ok'])
  let calls = 0
  const infer = async () => ({ answer: { groups: [], deferred: ++calls === 1 ? [99] : [1] } })
  await assert.rejects(interpret({ ...opts, infer }), /invalid deferral/)
  assert.equal((await interpret({ ...opts, infer })).status, 'failed')
  assert.equal((await interpret({ ...opts, infer, retry: true })).deferred, 1)
  assert.equal((await interpret({ ...opts, infer })).status, 'idle')
  assert.equal(calls, 2)
  assert.equal(opts.cli('inspect', 1).status, 'pending')
})

test('a second call sees the claim and a review during inference invalidates the result', async t => {
  const opts = fixture(t, ['Compare two options'])
  let reviewed = false
  const cli = (...args) => args[0] === 'inspect' && reviewed ? { source, version: 1 } : opts.cli(...args)
  const infer = async () => {
    assert.equal((await interpret({ ...opts, infer: assert.fail })).status, 'calling')
    reviewed = true
    return { answer }
  }
  assert.equal((await interpret({ ...opts, cli, infer })).status, 'stale')
  assert.equal((await interpret({ ...opts, cli, infer: assert.fail })).status, 'idle')
  assert.deepEqual(opts.cli('board').suggestions, [])
})

test('label agreement includes deferred messages and grouping uses only within-batch pairs', () => {
  const item = (kind, ...ids) => ({ kind, evidence: ids.map(receipt => ({ receipt })) })
  assert.deepEqual(score([1,2,3,4], [item('decision',1), item('request',2,3,5)],
    [item('request',1,2,3)]), {
    covered: 4, same: 3, decisionAsRequest: 1, expectedPairs: 1, groupedPairs: 3, sharedPairs: 1
  })
})
