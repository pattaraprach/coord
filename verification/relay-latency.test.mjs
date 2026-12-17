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

test('late insertion of an older line requires exact post-start proof in the selected session', async t => {
  const old = '2026-12-11T01:00:00Z\twork->main\tSTALLED W31'
  const saved = { ...receipt, text: '[ledger] ' + old }
  const path = fixture(t, { body: '', message: saved })
  const samples = ['local', 'host'].map(host => ({ body: old, host, hash: 'new' }))
  recordTrial(path + '.relay/shadow.sqlite', {
    start, at: start + 700000, samples, target: source, messages: [saved], healthy: true
  })
  const audit = (ms, value = saved.text) => latencyAudit(path, 6767, timeline([user(1,'one'), user(2,value,ms)]))
  const report = await audit(650000)
  assert.equal(report.unreceived, 1)
  assert.equal(report.onTime, 0)
  assert.deepEqual(report.preTrialLinesReceived, [{ id: 1, receipt: 12, part: 0, at: start + 650000 }])
  for (const ms of [-5000,701000]) assert.deepEqual((await audit(ms)).preTrialLinesReceived, [])
  assert.deepEqual((await audit(650000, saved.text + '!')).preTrialLinesReceived, [])
  assert.doesNotMatch(JSON.stringify(report), /W31|successor/)
})

test('a shared clipped prefix cannot prove either distinct line, even with two timeline receipts', async t => {
  const prefix = (line + 'a'.repeat(240)).slice(0,240)
  const body = prefix + 'first\n' + prefix + 'second'
  const message = { ...receipt, text: '[ledger] ' + prefix }
  const path = fixture(t, { body, message })
  const other = { ...message, id: 13, text: 'later\n' + message.text }
  const db = new DatabaseSync(path)
  db.prepare('INSERT INTO receipts VALUES(?,?,3,?)').run(other.id, source, other.text)
  db.close()
  recordTrial(path + '.relay/shadow.sqlite', {
    start, at: start + 700000, samples: ['local','host'].map(host => ({ body, host, hash:'same' })),
    target: source, messages: [message,other], healthy: true
  })
  const audit = third => latencyAudit(path, 6767, timeline([user(1,'one'),user(2,message.text),user(3,third)]))
  const report = await audit(other.text)
  assert.deepEqual([report.unreceived,report.unmatchedPreviews,report.matchedParts,report.onTime], [2,2,0,0])
  assert.deepEqual(report.ambiguousParts.map(p => [p.receipt, p.candidates]), [[12,[1,2]],[13,[1,2]]])
  assert.equal((await audit('changed')).ambiguousParts.length, 1)
  assert.doesNotMatch(JSON.stringify(report), /private detail|successor/)
})

test('minute precision only proves a deadline when the entire possible interval agrees', async t => {
  const body = line.replace('00:00:00Z', '00:00Z')
  const message = { ...receipt, text: '[ledger] ' + body }
  const path = fixture(t, { body: '', message: { ...receipt, id: 11, text: 'hello' }, saved: message })
  recordTrial(path + '.relay/shadow.sqlite', {
    start, at: start + 700000, samples: ['local','host'].map(host => ({ body, host, hash:'new' })),
    target: source, messages: [message], healthy: true
  })
  for (const [ms, expected] of [[300000,[1,0,0]],[300001,[0,0,1]],[360000,[0,1,0]]]) {
    const report = await latencyAudit(path,6767,timeline([user(1,'one'), user(2,message.text,ms)]))
    assert.deepEqual([report.onTime,report.late,report.unverified], expected)
    assert.deepEqual(report.minuteBounds, [{id:1,receipt:12,lowerMs:ms-59999,upperMs:ms}])
    assert.equal(report.maxTransportMs, null)
  }
})
