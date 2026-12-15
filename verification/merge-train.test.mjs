import assert from 'node:assert/strict'
import { mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { trainReader } from '../adapters/merge-train.mjs'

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
