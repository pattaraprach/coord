import assert from 'node:assert/strict'
import test from 'node:test'
import { selectFiles } from '../mockup/src/lib/inventory.ts'

const tasks = [{ id: 'W1', title: 'Room selector' }, { id: 'W2', title: 'Commission' }]
const files = [
  { id: 'a', path: 'old/preview.html', group: 'Old', kind: 'html', approved: true, updated: 1, refs: ['W1'] },
  { id: 'b', path: 'new/mobile.png', group: 'New', kind: 'image', updated: 2, refs: ['W1'] },
  { id: 'c', path: 'both/draft.png', group: 'Shared', kind: 'image', updated: 4, refs: ['W1','W2'] },
  { id: 'd', path: 'other/sample.png', group: 'New', kind: 'image', updated: 5, refs: ['W2'] }
]
test('feature search groups versions across folders and leaves multi-task files separate', () => {
  const {groups} = selectFiles(files, tasks, '', 'All', '', new Set())
  assert.deepEqual(groups.map(g => [g.title,g.files.map(f=>f.id)]), [
    ['Room selector', ['a','b']], ['Commission',['d']], ['Shared',['c']]
  ])
})
test('a type filter preserves search counts and exact approval scope', () => {
  const filtered = selectFiles(files, tasks, 'room', 'Approved', '', new Set())
  const all = selectFiles(files, tasks, 'room', 'All', '', new Set())
  assert.deepEqual(all.results.map(f=>f.id), ['a','b','c'])
  assert.deepEqual(all.groups.find(g=>g.title==='Shared').files.map(f=>f.id), ['c'])
  assert.deepEqual(filtered.results, all.results)
  assert.deepEqual(filtered.groups.flatMap(g=>g.files.map(f=>f.id)), ['a'])
  const linked = selectFiles(files, tasks, '', 'Images', 'W1', new Set(['W1']))
  assert.deepEqual(linked.groups.flatMap(g=>g.files.map(f=>f.id)), ['c','b'])
})
