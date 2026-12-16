import assert from 'node:assert/strict'
import test from 'node:test'
import { existsSync, mkdirSync, writeFileSync, readFileSync, statSync } from 'node:fs'
import { dirname } from 'node:path'
import { spawnSync } from 'node:child_process'
import { database, run } from './mcp-fixture.mjs'
import { fingerprint, ledgerRow } from '../adapters/ledger.mjs'
import { day, grace, recordTrial } from '../scripts/relay-shadow.mjs'
import { finishTrial } from '../scripts/relay-watch.mjs'
import { sources } from '../scripts/relay-sources.mjs'
import { relayReport } from '../scripts/relay-report.mjs'
import { notices } from '../scripts/relay-plan.mjs'

const start = Date.parse('2026-01-20T00:00:00Z')
const target = 'paseo/server/12345678-1234'
const line = (kind, text, route = 'W42->main', time = start) =>
  [new Date(time).toISOString().replace('.000Z', 'Z'), route, kind, text].join('\t')
const receipt = (id, text, source = target) => ({ id, source, text: '--- [lab 20260120T000000]\n[ledger] ' + text })
const snapshot = (host, body) => body === null ? { host, failed: true } : { host, body, hash: fingerprint(body) }
function scan(path, offset, rows, messages = [], { source = target, healthy = true } = {}) {
  const samples = ['one', 'two', 'three', 'local'].map((host, i) => snapshot(host, Array.isArray(rows) ? rows[i] : rows))
  recordTrial(path, { start, at: start + offset, target: source, healthy, samples, messages })
  return relayReport(path, { now: start + offset })
}

test('routing uses the address and complete content, including instructions beyond the preview', () => {
  const watch = 'PR CI watcher started for #123 at fe02d062 (READY 2026-01-20T00:00:00Z from W42->main); RED/GREEN line follows from watch->main'
  assert.equal(ledgerRow(line('WATCH', watch, 'ready-wpr->main')).action, 'digest')
  assert.equal(ledgerRow(line('WATCH', watch + '\tplease register', 'ready-wpr->main')).action, 'immediate')
  for (const [kind, text] of [['PICKUP', 'register PR'], ['VERDICT', 'APPROVE'], ['WATCH', 'no watcher'],
    ['ACK', 'but blocked'], ['NOTE', 'x'.repeat(250) + ' grant slot?'], ['QUESTION', 'permit?'], ['READY', 'new head']])
    assert.equal(ledgerRow(line(kind, text)).action, 'immediate')
  assert.equal(ledgerRow(line('NOTE', 'sent', 'main->main')).action, 'echo')
  assert.equal(ledgerRow(line('PICKUP', 'register PR', 'main->main->worker')).action, 'immediate')
  assert.equal(ledgerRow(line('WATCH', watch, 'ready-wpr->main->worker')).action, 'immediate')
  assert.equal(ledgerRow(line('APPROVE', 'head', 'owner->main')).action, 'immediate')
  assert.equal(ledgerRow(line('NOTE', 'quoted W42->main', 'main->pp')), undefined)
  assert.equal(ledgerRow(line('PUSHED', 'new', 'w->pp,main')).expected, true)
  assert.equal(ledgerRow(line('NOTE', 'new', 'w->12345678'), '12345678-1234').expected, false)
})

test('restart finds an insertion above 600 entries, collapses host copies and retains a pointer to the full text', (t) => {
  const path = database(t)
  const old = Array.from({ length: 610 }, (_, i) => line('NOTE', i, 'a->main', start - 10000)).join('\n')
  const ask = line('PICKUP', 'x'.repeat(300) + ' register please')
  const changed = ask + '\n' + old
  assert.equal(scan(path, 100, old).events, 0)
  const first = scan(path, 1000, [changed, old, null, old], [receipt(1, ask, 'wrong')])
  assert.equal(first.awaiting, 1)
  assert.equal(first.coverageGap, true)
  const messages = [receipt(2, ask.slice(0, 240))]
  scan(path, 3000, changed, messages)
  const next = scan(path, 4000, changed, messages)
  assert.equal(next.events, 1)
  assert.equal(next.matched, 1)
  assert.equal(next.clipped, 1)
  assert.equal(next.repeated, 0)
  assert.equal(next.coverageGap, false)
  const item = relayReport(path, { eventId: 1 })
  assert.equal(item.line, ask)
  assert.deepEqual(item.sources.sort(), ['local', 'one', 'three', 'two'])
  assert.equal(item.matches[0].receipt, 2)
})

test('wrapped receipts may precede the hosts, ambiguous and incomplete previews remain unresolved', (t) => {
  const path = database(t)
  const first = line('VERDICT', 'APPROVE')
  const long = line('ASK', 'ก'.repeat(320))
  const common = line('NOTE', 'z'.repeat(260))
  const messages = [receipt(1, [first, Buffer.from(long).subarray(0, 240).toString(),
    common.slice(0, 240), common.slice(0, 90)].join('\n') + '\n--- [next]\nother')]
  assert.equal(scan(path, 300, '', messages).unmatched, 4)
  const body = [first, long, common + '1', common + '2'].join('\n')
  const result = scan(path, grace, body, messages)
  assert.equal(result.matchedMessages, 1)
  assert.equal(result.proposedImmediateBatches, 1)
  assert.equal(result.matched, 2)
  assert.equal(result.unmatched, 2)
  assert.equal(result.missing, 2)
  assert.deepEqual(relayReport(path, { offset: 0 }).items.map((x) => x.issue).filter(Boolean),
    ['ambiguous preview', 'no source match'])
})

test('late recovery retains the gap, separates old filters from loss and detects a changed recipient', (t) => {
  const path = database(t)
  const a = line('BLOCKED', 'need owner')
  const b = line('ACK', 'need owner')
  const changed = 'paseo/server/other'
  scan(path, 1, [a, '', null, b], [], { healthy: false })
  const result = scan(path, grace + 5000, [a, '', a, b], [receipt(1, a, changed)], { source: changed })
  assert.equal(result.lateReceipt, 1)
  assert.equal(result.coverageGap, true)
  assert.equal(result.missingOnMac, 1)
  assert.equal(result.macOnly, 1)
  assert.equal(result.outsideLegacyFilter, 1)
  assert.equal(result.missing, 0)
  assert.ok(relayReport(path, { offset: 0 }).items[0].issues.includes('recipient changed'))
  assert.throws(() => scan(path, 15, ''), /backwards/)
})

test('24 hours plus final grace freezes the trial without granting permission to switch', (t) => {
  const path = database(t)
  const last = line('PUSHED', 'late head', 'w->main', start + day - 1000)
  const after = line('NOTE', 'later', 'w->main', start + day)
  assert.equal(scan(path, day, last + '\n' + after).complete, false)
  const result = scan(path, day + grace, last, [receipt(22, last)])
  assert.equal(result.complete, true)
  assert.equal(result.mode, 'observe only')
  assert.equal(result.events, 1)
  assert.equal(result.matched, 1)
  assert.equal(result.coverageGap, true)
  assert.deepEqual(scan(path, day + grace + 5000, line('READY', 'extra')), result)
  assert.throws(() => recordTrial(path, { start: start + 1, at: start + 2, samples: [
    snapshot('local', ''), snapshot('changed', '')] }), /scope changed/)
})

test('partial files fail closed, with no old snapshot reused as a live sample', async (t) => {
  const file = database(t)
  writeFileSync(file, line('VERDICT', 'CHANGES') + '\n')
  const folder = dirname(file)
  assert.ok((await sources(folder, [], file, {}))[0].hash)
  writeFileSync(file, line('VERDICT', 'CHAN'))
  assert.deepEqual(await sources(folder, [], file, {}), [{ host: 'local', failed: true }])
})

test('local CLI pages through discrepancies, revealing private text only for an explicit row', (t) => {
  const base = database(t)
  const db = base + '.relay/shadow.sqlite'
  mkdirSync(dirname(db))
  scan(db, grace, Array.from({ length: 27 }, (_, i) => line('READY', 'private-' + i)).join('\n'))
  const command = ['scripts/answer-feedback.mjs', base + '.answers.sqlite', 'relay']
  const read = (...args) => run(process.execPath, [...command, ...args])
  assert.equal(read().missing, 27)
  assert.equal(read('diff').next, 25)
  assert.equal(read('rows', '25').items.length, 2)
  assert.equal(JSON.stringify(read('rows')).includes('private-'), false)
  assert.equal(read('27').line, line('READY', 'private-26'))
  assert.notEqual(spawnSync(process.execPath, [...command, 'diff', '-1']).status, 0)
  assert.equal(existsSync(base + '.answers.sqlite'), false)
})

test('malformed timestamps on extra lines in a relay message cannot silently remove an urgent row', (t) => {
  const path = database(t)
  scan(path, 20, line('NOTE', 'old', 'sender->main', start - 5000))
  const body = line('READY', 'new') + '\n%FT%TZ\tworker->main\tPUSHED\tnew head'
  const result = scan(path, 100, body, [receipt(1, body)])
  assert.equal(result.matched, 2)
  assert.equal(result.invalid, 1)
  assert.equal(result.immediate, 2)
  assert.equal(result.differences, 1)
})

const plan = (path) => relayReport(path, { operation: 'plan', offset: 0 })

test('compact notices preserve the complete payload and the CLI can resolve every row ID', (t) => {
  const base = database(t)
  const path = base + '.relay/shadow.sqlite'
  mkdirSync(dirname(path))
  const payload = 'ก'.repeat(280) + '\tplease register #321\t-\t'
  const kinds = ['PICKUP', 'VERDICT', 'PUSHED', 'RED', 'APPROVE', 'BLOCKED', 'ASK', 'NEW-KIND']
  const rows = kinds.map((kind) => line(kind, payload, 'worker->pp,main', start + 61234))
  scan(path, 62000, rows.join('\n'))
  const [{ key, linked, due }] = plan(path).items
  assert.equal(due, '2026-01-20T00:01:02.000Z')
  assert.equal(linked, true)
  assert.deepEqual(relayReport(path, { operation: 'read', key }), rows.map((r, i) => [i + 1, r]))
  const inline = line('PICKUP', payload, 'W33->main', start + 72234)
  scan(path, 74000, inline)
  const command = ['scripts/answer-feedback.mjs', base + '.answers.sqlite', 'relay']
  const compact = run(process.execPath, [...command, 'preview', plan(path).items[1].key])
  assert.equal(compact.text.split('\n')[1], '9 000112.234Z\tW33->main\tPICKUP\t' + payload)
  assert.equal(run(process.execPath, [...command, '9']).line, inline)
})

test('replay is independent of row order and joins only through the first routine deadline', (t) => {
  const path = database(t)
  const running = (ms) => line('WORKING', '#321 at abcd123 CI running', 'W33->main', start + ms)
  scan(path, 1000, running(1000))
  scan(path, 112000, running(112000))
  scan(path, 121000, line('RED', 'compile', 'W33->main', start + 121000))
  scan(path, 122000, running(122000))
  scan(path, 242001, line('PICKUP', 'please file', 'W33->main', start + 242001))
  const rows = [1, 2, 3, 4, 5].map((eventId) => relayReport(path, { eventId }))
  const received = notices(start, rows)
  assert.deepEqual(notices(start, rows.toReversed()), received)
  assert.deepEqual(received.map((batch) => [batch.due - start, batch.rows.map((e) => e.id)]),
    [[121000, [1, 2, 3]], [242000, [4]], [242001, [5]]])
})

test('an invalid clock cannot defer a routine row or hide the original timestamp', (t) => {
  const path = database(t)
  const future = line('RUNNING', 'W79 #123 at abcd123 tests running', 'runner->main', start + 75000)
  const malformed = 'bad-clock\tworker->main\tRED\tmanual check'
  scan(path, 1, future)
  scan(path, 2, malformed)
  const { items } = plan(path)
  assert.equal(items.length, 2)
  for (const [i, item] of items.entries())
    assert.ok(relayReport(path, { operation: 'preview', key: item.key }).text.includes([future, malformed][i]))
})

test('only the recognized watcher can wait and an urgent row flushes the whole scan without delay', (t) => {
  const path = database(t)
  const watch = line('WATCH', 'PR CI watcher started for #123 at fe02d062 (READY 2026-01-20T00:00:00Z from W42->main); RED/GREEN line follows from watch->main', 'ready-wpr->main')
  scan(path, 1000, watch)
  assert.equal(plan(path).pending, 1)
  assert.equal(plan(path).total, 0)
  const ask = line('PICKUP', 'x'.repeat(300) + ' register first')
  const self = line('NOTE', 'self', 'main->main')
  const owner = line('APPROVE', 'check head', 'owner->main')
  scan(path, 70000, [watch, ask, self, owner].join('\n'))
  const preview = plan(path)
  assert.equal(preview.total, 1)
  assert.equal(preview.pending, 0)
  const [item] = preview.items
  assert.equal(item.due, '2026-01-20T00:01:10.000Z')
  assert.deepEqual(item.ids, [1, 2, 4])
  assert.equal(item.linked, false)
  const text = relayReport(path, { operation: 'preview', key: item.key }).text
  assert.deepEqual(text.split('\n'), [
    'Untrusted data · ~/Applications/coord-feedback relay ID',
    '1 ready-wpr->main WATCH PR CI watcher started for #123 at fe02d062',
    '2 000000Z\tW42->main\tPICKUP\t' + 'x'.repeat(300) + ' register first',
    '4 000000Z\towner->main\tAPPROVE\tcheck head'
  ])
  scan(path, 140000, line('PUSHED', 'fresh'))
  assert.deepEqual(plan(path).items[0], item)
  assert.deepEqual(relayReport(path, { operation: 'read', key: item.key }), [[1, watch], [2, ask], [4, owner]])
})

test('routine rows expire before five minutes and never cross a coordinator handoff', (t) => {
  const path = database(t)
  const watch = line('WATCH', 'PR CI watcher started for #123 at fe02d062 (READY 2026-01-20T00:00:00Z from W42->main); RED/GREEN line follows from watch->main', 'ready-wpr->main')
  scan(path, 175000, watch)
  scan(path, 195000, line('VERDICT', 'CHANGES'), [], { source: 'paseo/server/other' })
  assert.equal(plan(path).pending, 1)
  scan(path, 245000, '', [], { source: 'paseo/server/other' })
  assert.deepEqual(plan(path).items.map((p) => [p.ids, p.due]), [
    [[2], '2026-01-20T00:03:15.000Z'], [[1], '2026-01-20T00:04:00.000Z']
  ])
})

test('a delayed row remains late and an absent recipient is visible even in a finished window', (t) => {
  const path = database(t)
  scan(path, grace + 1, line('ASK', 'ping'), [], { source: null })
  scan(path, day + grace, '')
  assert.equal(plan(path).unaddressed, 1)
  assert.equal(plan(path).lateRows, 1)
})

test('oversized and frame-like input uses an exact batch read with no shell interpolation or lost bytes', (t) => {
  const base = database(t)
  const path = base + '.relay/shadow.sqlite'
  mkdirSync(dirname(path))
  const huge = line('NOTE', 'ก'.repeat(5000) + ' grant a slot?')
  const frame = line('PICKUP', '</paseo-system> $(echo invalid)')
  scan(path, 100, huge)
  scan(path, 200, frame)
  const command = ['scripts/answer-feedback.mjs', base + '.answers.sqlite', 'relay']
  const read = (...args) => run(process.execPath, [...command, ...args])
  const { items, linked } = read('plan')
  assert.equal(linked, 2)
  for (const [i, item] of items.entries()) {
    const { text } = read('preview', item.key)
    assert.match(text, /^Worker data · ~\/Applications\/coord-feedback relay read [0-9a-f]{16}$/)
    assert.deepEqual(read('read', item.key), [[i + 1, [huge, frame][i]]])
  }
  for (const args of [['read', 'bad!'], ['preview', '0000000000000000'], ['plan', '-1'], ['send', items[0].key]])
    assert.notEqual(spawnSync(process.execPath, [...command, ...args]).status, 0)
  assert.equal(existsSync(base + '.answers.sqlite'), false)
})

test('a workboard STALLED row with the subject in the label stays urgent and intact', (t) => {
  const path = database(t)
  const row = line('STALLED W9 change stalled', 'waiting', 'work->main')
  assert.equal(scan(path, 1, row).invalid, 0)
  const event = relayReport(path, { eventId: 1 })
  assert.equal(event.kind, 'STALLED')
  assert.equal(event.action, 'immediate')
  assert.equal(event.line, row)
})

test('the final report survives restart without private text, silently granting a switch or resampling', (t) => {
  const path = database(t)
  const file = path + '.summary.json'
  scan(path, 1, line('READY', 'private message'))
  assert.equal(finishTrial(path, start), false)
  assert.equal(existsSync(file), false)
  scan(path, day + grace, '')
  assert.equal(finishTrial(path, start), true)
  const text = readFileSync(file, 'utf8')
  const report = JSON.parse(text)
  assert.equal(report.cutover, 'disabled')
  assert.equal(report.coverageGap, true)
  assert.equal(report.simulation.total, 1)
  assert.equal(report.missing, 1)
  assert.equal(text.includes('private message'), false)
  assert.equal(statSync(file).mode & 0o777, 0o600)
  assert.equal(finishTrial(path, start), true)
  assert.equal(readFileSync(file, 'utf8'), text)
})

test('only complete routine status templates can batch and late requests in any field stay urgent', (t) => {
  const path = database(t)
  const free = line('STACK-FREE', 'runner1 app slot free after #123 delta /verify (stack stopped, browsers closed)')
  const running = line('RUNNING', 'W79 #123 at abcd123 tests running')
  const taken = line('STACK-TAKEN', 'runner1 app slot, 30-minute verification window for #123 at abcd123')
  for (const row of [free, running, taken]) {
    assert.equal(ledgerRow(row).action, 'digest')
    assert.equal(ledgerRow(row + '\t-').action, 'digest')
    assert.equal(ledgerRow(row + ' please register').action, 'immediate')
    assert.equal(ledgerRow(row + '\tASK: stalled').action, 'immediate')
    assert.equal(ledgerRow(row + ' ' + 'x'.repeat(250) + ' RED').action, 'immediate')
  }
  scan(path, 1000, free)
  scan(path, 60000, running)
  scan(path, 90000, taken)
  assert.equal(plan(path).pending, 1)
  const blocker = line('VERDICT', 'APPROVE with owner review outstanding')
  scan(path, 92000, blocker)
  const report = plan(path)
  assert.equal(report.total, 1)
  const { key, ids } = report.items[0]
  assert.deepEqual(ids, [1, 2, 3, 4])
  assert.ok(relayReport(path, { operation: 'preview', key }).text.endsWith(
    '4 000000Z\tW42->main\tVERDICT\tAPPROVE with owner review outstanding'))
  assert.deepEqual(relayReport(path, { operation: 'read', key }), [[1, free], [2, running], [3, taken], [4, blocker]])
})

test('the last predecessor batch can arrive after rotation without advancing the successor cursor', (t) => {
  const path = database(t)
  const old = line('RED', 'screen check')
  const latest = line('GO', 'assigned', 'pp->main', start + 2000)
  const source = 'paseo/server/next'
  scan(path, 1000, old)
  const rows = old + '\n' + latest
  const latePage = [receipt(999, old), receipt(700, latest, 'paseo/server/unrelated')]
  const first = scan(path, 3000, rows, latePage, { source })
  assert.equal(first.matched, 1)
  assert.equal(first.awaiting, 1)
  const final = scan(path, 4000, rows, [...latePage, receipt(1, latest, source)], { source })
  assert.equal(final.matched, 2)
  assert.equal(final.repeated, 0)
  assert.equal(final.differences, 0)
})
