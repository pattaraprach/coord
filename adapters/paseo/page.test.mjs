import assert from 'node:assert/strict'
import test from 'node:test'
import { HistoryGap, normalize } from './page.mjs'

const target = { agent: 'demo', source: 'paseo/srv_test/demo' }
const epoch = 'e'
const prior = { epoch, through: 10 }
const entry = (seqStart, type) => ({ seqStart, item: { type, text: 'hello' }, timestamp: '1970-01-01T00:00:45Z' })
const page = {
  agentId: 'demo', epoch, startCursor: { epoch, seq: 11 }, endCursor: { epoch, seq: 13 },
  entries: [entry(11, 'tool_call'), entry(12, 'user_message'), entry(13, 'assistant_message')],
  hasNewer: true
}
const read = changes => normalize({ ...page, ...changes }, target, prior, 50, { status: 'running', pendingPermissions: [1] })

test('only user events enter triage and timeline progress includes tools', () => {
  assert.deepEqual(read({}), {
    source: target.source, epoch, after: 10, through: 13, observed_at: 50, activity_at: 45,
    state: 'permission', backlog: true, messages: [{ seq: 12, text: 'hello' }]
  })
  assert.equal(read({ entries: [], startCursor: null, endCursor: null, hasNewer: false }).through, 10)
})

test('a projected tool can span two pages without losing a subsequent ask', () => {
  const overlap = { ...entry(9, 'tool_call'), seqEnd: 12 }
  const data = read({ entries: [overlap, entry(13, 'user_message')] })
  assert.deepEqual(data.messages, [{ seq: 13, text: 'hello' }])
  assert.throws(() => read({ entries: [{ ...entry(10, 'user_message'), seqEnd: 11 }] }), HistoryGap)
})

test('missing, rewritten and unrelated histories cannot advance a cursor', () => {
  for (const change of [
    { gap: true }, { staleCursor: true }, { agentId: 'other' }, { epoch: 'new' },
    { reset: true }, { entries: [] }, { startCursor: { epoch, seq: 12 } },
    { entries: [entry(14, 'user_message')] }, { entries: [entry(12, 'rewind')] },
    { entries: [{ seqStart: 12, item: { type: 'user_message' } }] }
  ]) assert.throws(() => read(change), HistoryGap)
})
