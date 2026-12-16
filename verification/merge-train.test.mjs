import assert from 'node:assert/strict'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { trainReader, gateChecks, gateReview } from '../adapters/merge-train.mjs'

test('train keeps queued revisions, held revisions and migration dependencies distinct', async (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'coord-train-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const read = () => trainReader({ COORD_TRAIN_DIR: dir })()
  assert.equal(await trainReader({})(), null)
  assert.deepEqual(await read(), { unavailable: true })
  const head = 'a'.repeat(40)
  const write = (name, data) => writeFileSync(join(dir, name + '.txt'), data)
  write('merge-train', '')
  write('merge-held', '')
  write('migration-line', '12\n15 dep=12\n')
  const empty = await read()
  assert.deepEqual(empty.queue, [])
  assert.deepEqual(empty.migrations, [{ n: 12 }, { n: 15, after: 12 }])
  write('merge-train', '9:' + head + '\n3:' + head + '\n')
  write('merge-held', '7:' + head + '\n')
  const actual = await read()
  assert.deepEqual(actual.queue, [
    { n: 9, head },
    { n: 3, head }
  ])
  assert.deepEqual(actual.held, [{ n: 7, head }])
  write('merge-train', '9:short')
  assert.deepEqual(await read(), { unavailable: true })
  assert.deepEqual(await trainReader({ COORD_TRAIN_HOST: '-x' })(), { unavailable: true })
})

test('only gate failures for current, unadmitted revisions reach the correct coordinator', async t => {
  const dir = mkdtempSync(join(tmpdir(), 'coord-refusals-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const read = heads => gateReview({ COORD_TRAIN_DIR: dir }, heads)
  const head = 'a'.repeat(40)
  const other = head.slice(0, 8) + 'b'.repeat(32)
  const write = (name, text) => writeFileSync(join(dir, name), text)
  write('merge-train.txt', '1:' + head + '\n4:' + other + '\n')
  write('merge-held.txt', '2:' + head + '\n')
  write('ready-gate-fail.seen', [1,2,3,4,5,6,4].map(n => n + ':' + head + ':123456abcdef').join('\n'))
  const result = await read(() => [1,2,3,4,5].map(number => ({ number, headRefOid: number === 3 ? other : head })))
  const tasks = [{ id: 'W4', lane: 'main', prs: [{ n: 4, checks: 'success' }] }, { lane: 'pp', prs: [{ n: 5 }] }]
  assert.deepEqual(gateChecks(result, tasks).map(c => c.id), ['gate/4', 'gate/5'])
  const checks = gateChecks(result, tasks, ['pp'])
  assert.deepEqual(checks.map(c => [c.work, c.head]), [['W4', head]])
  assert.equal(gateChecks(result, tasks, [], result.at + 180000)[0].id, 'gate/source')
  assert.equal(gateChecks(await read(() => Array(101).fill({})), tasks)[0].id, 'gate/source')
  assert.equal(gateChecks(await read(() => { throw Error('offline') }), tasks)[0].id, 'gate/source')
  write('ready-gate-fail.seen', '4:broken')
  assert.equal(gateChecks(await read(() => []), tasks)[0].id, 'gate/source')
})
