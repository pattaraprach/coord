import assert from 'node:assert/strict'
import test from 'node:test'
import { ownerView } from '../scripts/board.mjs'

const prior = 'paseo/srv_a/old'
const current = 'paseo/srv_a/new'
const selection = { coordinator: current, targets: [{ source: current }] }

function fixture() {
  return {
    feeds: [{ source: prior }, { source: current }],
    requests: [],
    history: [],
    suggestions: [
      {
        source: prior,
        kind: 'request',
        key: 'pricing',
        related: [],
        evidence: [{ receipt: 1, quote: 'W42 hotel pricing' }]
      }
    ],
    messages: [
      { source: prior, id: 1, text: 'W42 hotel pricing' },
      { source: current, id: 3, text: 'Check W42 again' }
    ]
  }
}

const view = (data, monitor = selection) => ownerView(null, data, null, monitor)

test('a shared work ID shows an earlier session for review without changing either receipt or ranking', () => {
  const data = fixture()
  const original = structuredClone(data)
  const { links, related } = view(data)
  assert.deepEqual(links, [
    { receipt: 3, topic: 'pricing', topicSource: prior, reason: 'W42 · earlier message #1' }
  ])
  assert.deepEqual(related, {})
  assert.deepEqual(data, original)
  assert.deepEqual(view(data).links, links)
})

test('the current coordinator can see an earlier confirmed request with the exact issue key', () => {
  const data = fixture()
  data.suggestions = []
  data.history = [{ source: prior, request: 5, quote: 'Fix ERP-72', receipt: 1 }]
  data.requests = [{ id: 5, status: 'open' }]
  data.messages = [{ source: current, id: 3, text: 'Revisit erp-72' }]
  assert.deepEqual(view(data).links, [
    { receipt: 3, topic: 5, topicSource: prior, reason: 'ERP-72 · earlier message #1' }
  ])
  for (const status of ['cancelled', 'fulfilled']) {
    data.requests[0].status = status
    assert.deepEqual(view(data).links, [])
  }
})

test('the coordinator pointer scopes review to inactive sessions on the same host', () => {
  const data = fixture()
  assert.deepEqual(view(data, null).links, [])
  assert.deepEqual(view(data, { coordinator: null, missing: true, targets: [] }).links, [])
  assert.deepEqual(view(data, { ...selection, targets: [...selection.targets, { source: prior }] }).links, [])
  for (const source of ['paseo/srv_other/old', 'worker/old', 'paseo/srv_a2/old', 'other']) {
    data.suggestions[0].source = data.feeds[0].source = data.messages[0].source = source
    assert.deepEqual(view(data).links, [])
  }
})

test('weak matches, relays, later evidence, ambiguous IDs and reviewed messages stay out of handoff leads', () => {
  const data = fixture()
  for (const text of ['Hotel pricing', '#42', 'W42 and W77', 'ADR-42', '[mac-permit] W42', '/W42', 'W420']) {
    data.messages[1].text = text
    assert.deepEqual(view(data).links, [], text)
  }
  for (const change of [
    (d) => (d.messages[0].text = '[outbox-bridge] W42 hotel pricing'),
    (d) => (d.suggestions[0].evidence[0].receipt = 4),
    (d) => d.history.push({ receipt: 3, source: current, request: null, quote: 'again' }),
    (d) => d.suggestions.push({ ...d.suggestions[0], key: 'second' }),
    (d) =>
      d.suggestions.push({ ...d.suggestions[0], source: current, evidence: [{ receipt: 3, quote: 'Check W42' }] }),
    (d) => {
      const source = 'paseo/srv_a/another'
      d.feeds.push({ source })
      d.suggestions.push({ ...d.suggestions[0], source, evidence: [{ receipt: 2, quote: 'W42' }] })
      d.messages.push({ source, id: 2, text: 'W42' })
    }
  ]) {
    const d = fixture()
    change(d)
    assert.deepEqual(view(d).links, [])
  }
})
