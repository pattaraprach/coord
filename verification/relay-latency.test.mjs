import assert from 'node:assert/strict'
import test from 'node:test'
import { DatabaseSync } from 'node:sqlite'
import { mkdirSync, readFileSync } from 'node:fs'
import { database } from './mcp-fixture.mjs'
import { latencyAudit } from './relay-latency.mjs'
import { relayTimeline } from '../adapters/paseo/relay.mjs'
import { recordTrial } from '../scripts/relay-shadow.mjs'

const source = 'paseo/host/successor'
const start = Date.parse('2026-12-15T00:00:00Z')
const line = '2026-12-15T00:00:00Z\tw->main\tREADY\tprivate detail'
const text = '[ledger] ' + line
const receipt = { source, id: 12, text }

function fixture(t, { body = line, message = receipt, saved = message } = {}) {
  const path = database(t)
  const db = new DatabaseSync(path)
  db.exec('CREATE TABLE receipts(id INTEGER PRIMARY KEY, source TEXT, position INTEGER, text TEXT)')
  db.prepare('INSERT INTO receipts VALUES(?,?,2,?)').run(saved.id, saved.source, saved.text)
  db.close()
  mkdirSync(path + '.relay')
  const samples = ['local', 'host'].map(host => ({ body, host, hash: 'same' }))
  recordTrial(path + '.relay/shadow.sqlite', {
    start, at: start + 610000, samples, target: source, messages: [message], healthy: true
  })
  return path
}

function timeline(entries, change = {}) {
  const page = {
    agentId: 'successor', epoch: 'next', entries, hasNewer: false,
    startCursor: { epoch: 'next', seq: 1 }, endCursor: { epoch: 'next', seq: entries.length }, ...change
  }
  return (s, rows, port) => relayTimeline(s, rows, port, () => ({
    connect: async () => {},
    close: async () => {},
    hosts: { list: async () => ({self: {serverId: 'host'}}) },
    agents: { ref: () => ({timeline: {refetch: async () => page}}) }
  }))
}

function user(seqStart, body = text, ms = 50000) {
  return { seqStart, timestamp: new Date(start + ms).toISOString(), item: { type: 'user_message', text: body } }
}

test('late observation can follow timely delivery of multiple parts to the original session', async t => {
  const second = '2026-12-15T00:00:40Z\tw->main\tRED\tsensitive'
  const body = [line, second].join('\n')
  const message = { ...receipt, text: '[ledger] ' + body }
  const path = fixture(t, { body, message })
  const files = [path, path + '.relay/shadow.sqlite']
  const before = files.map(name => readFileSync(name))
  const report = await latencyAudit(path, 6767, timeline([user(1, 'one'), user(2, message.text)]))
  assert.equal(report.onTime, 2)
  assert.equal(report.observedLate, 2)
  assert.equal(report.late, 0)
  assert.equal(report.complete, false)
  assert.deepEqual(report.exceptions.map(e => [e.transportMs, e.observationLagMs]), [[50000, 560000], [10000, 560000]])
  assert.doesNotMatch(JSON.stringify(report), /private detail|sensitive|successor/)
  assert.deepEqual(files.map(name => readFileSync(name)), before)
})

test('five minutes is inclusive and a later timeline receipt remains late', async t => {
  const path = fixture(t)
  for (const ms of [300000, 300001]) {
    const report = await latencyAudit(path, 6767, timeline([user(1, 'one'), user(2, text, ms)]))
    assert.equal(report.late, ms === 300000 ? 0 : 1)
    assert.equal(report.maxTransportMs, ms)
  }
})

test('ambiguity, time errors, and incomplete or wrong-source histories cannot verify receipt', async t => {
  const path = fixture(t)
  const exact = [user(1, 'one'), user(2)]
  for (const read of [
    timeline([user(1), user(2)]), timeline([user(1)]), timeline([user(1, 'one'), user(2, text + '!')]),
    timeline(exact, { gap: true }), timeline(exact, { reset: true }), timeline(exact, { agentId: 'predecessor' }),
    timeline([user(1, 'one'), user(3)], { endCursor:{epoch:'next',seq:3} }),
    timeline([user(1, 'one'), user(2, text, -500)]), timeline([user(1, 'one'), user(2, text, 610001)]),
    timeline([user(1, 'one'), {...user(2), item: {type:'tool_call',text}}]),
  ]) {
    const report = await latencyAudit(path, 6767, read)
    assert.deepEqual([report.onTime, report.late, report.unverified], [0, 0, 1])
  }
})

test('a cross-session receipt or changed shadow preview cannot stand in for the original message', async t => {
  for (const opts of [
    {saved:{...receipt,source:'paseo/host/predecessor'}},
    {saved:{...receipt,text:'[ledger] changed'}}
  ]) {
    const report = await latencyAudit(fixture(t, opts), 6767, timeline([user(1, 'one'), user(2)]))
    assert.equal(report.unverified, 1)
  }
})
