import test from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, rmSync, writeFileSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { branchParents } from '../adapters/release-plan.mjs'
import { reconcile } from '../adapters/workboard.mjs'

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), 'coord-trains-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const file = join(dir, 'work.db')
  const db = new DatabaseSync(file)
  db.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
  CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task,title,branch,merged_at);
  INSERT INTO tasks VALUES
   ('W1','Billing','merged',NULL,NULL,NULL,NULL,'2024-01-01'),
   ('W2','Reports','review',NULL,NULL,NULL,NULL,NULL),
   ('W3','Review','review',NULL,NULL,NULL,NULL,NULL),
   ('W4','Fix code','review',NULL,NULL,NULL,NULL,NULL),
   ('W5','Same topic','review',NULL,NULL,NULL,NULL,NULL),
   ('W6','Same topic','review',NULL,NULL,NULL,NULL,NULL),
   ('W7','Done','done',NULL,NULL,NULL,NULL,'2023-01-01'),
   ('W8','Old member','done',NULL,NULL,NULL,NULL,'2023-01-01');
  INSERT INTO prs VALUES
   (11,'merged',0,NULL,'success','main',NULL,NULL,'W1','Billing','account','2024-01-01'),
   (12,'open',1,'DIRTY','failure','account',NULL,'2025-01-01','W2','CI actions','pipeline',NULL),
   (13,'open',1,'CLEAN','skipped','pipeline',NULL,NULL,'W3','Review changes','review',NULL),
   (14,'open',0,'CLEAN','success','main',NULL,NULL,'W4','Fix a regression','bug',NULL),
   (15,'open',1,'CLEAN',NULL,'bug',NULL,NULL,'W5','Add a filter','filters',NULL),
   (16,'open',0,'CLEAN',NULL,'main',NULL,NULL,'W6','Same topic','other',NULL),
   (17,'merged',0,NULL,NULL,'main','a0ab1de',NULL,'W8','Report','old',NULL);`)
  db.close()
  const plan = join(dir, 'work-features.json')
  return { file, plan, read: () => reconcile(file, [], Date.parse('2026-12-15')) }
}
test('ordered stages include old and planned work, each PR appears once, independent gates survive', (t) => {
  const { file, plan, read } = fixture(t)
  writeFileSync(
    plan,
    JSON.stringify({
      pins: ['W1'],
      stacks: {
        W1: [
          { task: 'W2', label: 'Build', after: 'W1' },
          { task: 'W8' },
          { label: 'Benchmark', issue: 'DEMO-1', after: '#12' },
          { task: 'W9' }
        ]
      },
      kinds: { W8: 'Maintenance' }
    })
  )
  const before = readFileSync(file)
  const { tasks, releasePlan } = read()
  assert.deepEqual(readFileSync(file), before)
  const [named, branch] = releasePlan.trains
  assert.equal(named.title, 'Billing')
  assert.equal(named.updatedAt, Date.parse('2025-01-01'))
  assert.equal(branch.updatedAt, null)
  assert.deepEqual(
    named.stages.map((s) => s.label),
    ['Billing', 'Build', 'Old member', 'Benchmark', 'W9', 'Review changes']
  )
  assert.equal(named.stages[3].state, 'Planned')
  assert.equal(named.stages[3].after, '#12')
  assert.equal(named.stages[4].state, 'Missing task')
  assert.equal(named.stages[5].after, '#12')
  assert.deepEqual(
    named.stages.flatMap((s) => s.prs),
    [11, 12, 17, 13]
  )
  assert.deepEqual(
    branch.stages.flatMap((s) => s.prs),
    [14, 15]
  )
  const p = Object.fromEntries(tasks.flatMap((t) => t.prs.map((pr) => [pr.n, pr])))
  assert.deepEqual([p[12].draft, p[12].checks, p[12].merge, p[12].state], [true, 'failure', 'DIRTY', 'conflict'])
  assert.deepEqual([p[11].state, p[17].state], ['merged on main', 'deployed'])
  assert.deepEqual(
    [11, 12, 13, 14, 15, 16, 17].map((n) => p[n].kind),
    ['Feature', 'CI', 'Feature', 'Bug', 'Feature', 'Other', 'Maintenance']
  )
  assert.equal(p[17].kindSource, 'Plan')
  assert.ok(!tasks.some((t) => t.id === 'W7'))
})

test('invalid plan never hides PRs or groups matching titles, duplicate heads and cycles stay separate', (t) => {
  const { plan, read } = fixture(t)
  writeFileSync(plan, '{')
  const { releasePlan, tasks } = read()
  assert.equal(releasePlan.invalid, true)
  assert.ok(tasks.some((t) => t.id === 'W6'))
  assert.deepEqual(releasePlan.trains.flatMap((t) => t.stages.flatMap((s) => s.prs)).sort(), [11, 12, 13, 14, 15])
  const pulls = [
    ['a', 'b'],
    ['b', 'a'],
    ['c', 'a'],
    ['d', 'main'],
    ['d', 'main'],
    ['e', 'd']
  ].map(([branch, base], i) => ({ branch, base, state: 'open', n: i + 1 }))
  assert.equal(branchParents(pulls).size, 0)
})

test('overlapping train declarations flag ambiguity and never count the same PR twice', (t) => {
  const { plan, read } = fixture(t)
  writeFileSync(
    plan,
    JSON.stringify({ pins: ['W1', 'W2'], stacks: { W1: [{ task: 'W2' }, { task: 'W3' }], W2: [{ task: 'W3' }] } })
  )
  const { releasePlan } = read()
  assert.equal(releasePlan.overlap, true)
  const ids = releasePlan.trains.flatMap((t) => t.stages.flatMap((s) => s.prs))
  assert.equal(new Set(ids).size, ids.length)
})

test('owner pins keep their own order apart from unpinned train roots', (t) => {
  const { plan, read } = fixture(t)
  writeFileSync(plan, JSON.stringify({ pins: ['W7', 'W1', 'W7', 'missing'], stacks: { W2: [] } }))
  const { releasePlan, tasks } = read()
  assert.deepEqual(releasePlan.pins, ['W7', 'W1', 'missing'])
  assert.ok(releasePlan.trains.some(t => t.id === 'W2'))
  assert.ok(tasks.some(t => t.id === 'W7'))
})
