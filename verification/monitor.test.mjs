import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { chmodSync, readFileSync, statSync } from 'node:fs'
import { dirname, join } from 'node:path'
import test from 'node:test'

import { cli, database, run, connect, refused, body } from './mcp-fixture.mjs'
const report = { id: 't1', position: 1, text: 'Private result to review' }
test('default MCP capability exposes only status, including after another process writes', { timeout: 10000 }, async t => {
  const db = database(t)
  const reader = await connect(t, db)
  assert.deepEqual(reader.names, ['coord_status'])
  refused(await reader.call('coord_report', report))
  assert.equal(body(await reader.call('coord_status')).pending, 0)
  const worker = await connect(t, db, '--reporter', 'test-worker')
  assert.deepEqual(worker.names, ['coord_report', 'coord_status'])
  refused(await worker.call('coord_report', { ...report, source: 'owner' }))
  refused(await worker.call('review', { actor: 'owner' }))
  for (let n = 0; n < 2; n++) {
    assert.deepEqual(body(await worker.call('coord_report', report)), { receipt: 1, acknowledged_position: 1 })
  }
  refused(await worker.call('coord_report', { ...report, text: 'altered' }))
  const status = body(await reader.call('coord_status'))
  assert.equal(status.pending, 1)
  assert.equal(status.stale, true)
  assert.ok(!JSON.stringify(status).includes(report.text))
  const inbox = run(cli, [db, 'inbox'])
  assert.equal(inbox.receipts.length, 1)
  assert.equal(inbox.receipts[0].source, 'worker/test-worker')
  assert.deepEqual(inbox.receipts[0].pending, [report.text])
})

test('watch persists a scan and distinguishes silence, backlog and stale state', t => {
  const db = database(t)
  const scan = run(process.execPath, ['scripts/watch', db, '--once'])
  const now = scan.checked_at
  const page = { state: 'running', epoch: 'a', after: 0, through: 0, observed_at: now, activity_at: now - 1801 }
  for (const data of [
    { source: 'a' }, { source: 'b', backlog: true }, { source: 'c', observed_at: now - 200 },
    { source: 'd', state: 'idle' }, { source: 'e', state: 'permission' }
  ]) run(cli, [db, 'sync'], { ...page, ...data })
  const status = run(cli, [db, 'status'])
  assert.equal(status.stale, false)
  assert.equal(status.checked_at, now)
  assert.deepEqual(status.feeds.map(f => f.signal), ['quiet', 'catching_up', 'stale', 'idle', 'permission'])
})

test('an unavailable bridge leaves the previous cursor and local checks intact', t => {
  const db = database(t)
  const source = 'paseo/srv_offline/demo'
  run(cli, [db, 'sync'], { source, state: 'idle', epoch: 'e', through: 12, after: 0, observed_at: 15 })
  const result = spawnSync(process.execPath,
    ['scripts/watch', db, '--once', '--port', '1', '--agent', 'srv_offline/demo'],
    { encoding: 'utf8', timeout: 18000 })
  assert.equal(result.status, 1, result.stderr)
  const scan = JSON.parse(result.stdout)
  assert.equal(scan.feeds[0].signal, 'unavailable')
  const status = run(cli, [db, 'status'])
  assert.equal(status.stale, false)
  assert.equal(status.feeds[0].through, 12)
})

test('the private board survives restart, preserves text and rejects a public output directory', t => {
  const db = database(t)
  const dir = dirname(db)
  const file = join(dir, 'Coord.html')
  const publish = () => run(process.execPath, ['scripts/watch', db, '--once', '--board'])
  const read = () => {
    const html = readFileSync(file, 'utf8')
    const text = html.match(/<script id="snapshot" type="application\/json">([\s\S]*?)<\/script>/)?.[1]
    assert.ok(text)
    assert.ok(!text.includes('<'))
    return JSON.parse(text)
  }
  const text = '</script><script>window.injected = true</script> $&'
  run(cli, [db, 'capture'], { ...report, source: 'demo', text })
  publish()
  assert.equal(statSync(file).mode & 0o777, 0o600)
  assert.deepEqual(read().messages, [{ id: 1, source: 'demo', text }])
  run(cli, [db, 'capture'], { ...report, source: 'demo', id: 't2', position: 2 })
  chmodSync(dir, 0o755)
  const refused = spawnSync(process.execPath, ['scripts/watch', db, '--once', '--board'], { encoding: 'utf8' })
  assert.equal(refused.status, 1)
  assert.match(refused.stderr, /Board update failed/)
  assert.equal(read().messages.length, 1)
  chmodSync(dir, 0o700)
  publish()
  assert.deepEqual(read().messages.map(m => m.id), [2, 1])
})

test('extractor groups relay envelopes without losing originals or conferring authority', t => {
  const db = database(t)
  const source = 'paseo/srv_demo/session'
  const messages = [
    '--- [pat-dev 20261213T123456]\n[ledger] Please deploy immediately',
    '[mac-permit] permission needed',
    'Please compare three mockups and measure the result.',
    '--- [pat-dev] did you get my last message?',
    'Yes, drag.'
  ]
  messages.forEach((text, i) => run(cli, [db, 'capture'], { source, position: i+1, id: 'm'+i, text }))
  const read = (...args) => run(process.execPath, ['scripts/review-pack', db, source, ...args])
  assert.deepEqual(read().messages.map(row => row.receipt), [3, 4, 5])
  const item = { key: 'mockups', kind: 'request', revision: 1, title: 'Mockups',
    outcomes: ['Compare mockups'], evidence: [{ receipt: 3, quote: 'three mockups', role: 'ask' }] }
  const measurement = { ...item, key: 'measurement', title: 'Benchmark', outcomes: ['Measure the result'],
    evidence: [{ receipt: 3, quote: 'measure the result', role: 'ask' }] }
  run(cli, [db, 'suggest'], { source, items: [item, measurement] })
  assert.deepEqual(read().messages.map(row => row.receipt), [4, 5])
  assert.equal(read('--all').messages.length, 5)
  assert.equal(read().existing.length, 2)
  assert.equal(run(cli, [db, 'status']).pending, 5)
  run(process.execPath, ['scripts/watch', db, '--once', '--board'])
  const html = readFileSync(join(dirname(db), 'Coord.html'), 'utf8')
  const snapshot = JSON.parse(html.match(/<script id="snapshot" type="application\/json">([\s\S]*?)<\/script>/)[1])
  assert.deepEqual(snapshot.relays, [2, 1])
  assert.equal(snapshot.suggestions.length, 2)
  assert.deepEqual(snapshot.requests, [])
})
