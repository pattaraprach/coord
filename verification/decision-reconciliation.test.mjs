import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { existsSync, readFileSync, utimesSync, writeFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import test from 'node:test'
import { answersAt } from '../scripts/answer-store.mjs'
import { briefings } from '../scripts/briefings.mjs'
import { database } from './mcp-fixture.mjs'

const now = Date.parse('2026-12-16T12:00:00+07:00')
const touched = new Date(now - 10000).toISOString()
function setup(t) {
  const base = database(t)
  const path = base + '.tracker'
  const answers = base + '.answers.sqlite'
  const tracker = new DatabaseSync(path)
  t.after(() => tracker.close())
  tracker.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
    CREATE TABLE prs(n,state,task);`)
  function hold(id, waits, next = 'Check', state = 'waiting-owner', time = touched) {
    tracker.prepare("INSERT INTO tasks VALUES(?,'Example',?,'Main',?,?,NULL,?)").run(id, state, next, waits, time)
  }
  function scan(at = now, age = 0) {
    utimesSync(path, 1, (at - age) / 1000)
    return briefings(base + '.briefings.sqlite', path, [], at)
  }
  function record(ref, refs = [], { at = now - 500, stage = 'recorded', report, revision = 'v1', kind = 'q' } = {}) {
    const store = answersAt(answers, () => at)
    const id = randomUUID()
    const target = randomUUID()
    const key = report ? 'github-approval-reported' : kind === 'look' ? 'ok' : 'private-choice'
    const data = { ref, revision, updated: '1' }
    const question = { ...data, kind, refs, title: 'private-title', images: [], choices: [[key, 'private-label']] }
    if (report) question.external = { keys: ['approve'], report: key }
    try {
      store.enqueue({ id, target, answers: [{ ...data, key, note: 'private-note' }] }, [question], target)
      if (stage !== 'recording') store.move(id, 'recording', stage, 'private-detail')
    } finally {
      store.close()
    }
    return id
  }
  function source(answered, open = [], at = now) {
    const store = answersAt(answers, () => at)
    try {
      store.observeQuestions(answered, open)
    } finally {
      store.close()
    }
  }
  return { hold, scan, record, source, answers, path }
}

test('an exact recorded decision routes a review immediately without changing either input or copying private text', t => {
  const { hold, record, scan, answers, path } = setup(t)
  hold('W1', 'T1216M.7')
  hold('W2', ' Owner: confirm', 'See (Q4.5).', 'waiting')
  assert.equal(scan(now - 1000).tasks.find(r => r.id === 'W1').clock.check.actor, 'owner')
  assert.equal(existsSync(answers), false)
  record('T1216M.7')
  record('Q4.5', [], { stage: 'verified' })
  const before = [readFileSync(answers), readFileSync(path)]
  const view = scan()
  assert.deepEqual([readFileSync(answers), readFileSync(path)], before)
  assert.deepEqual(view.tasks.map(r => [r.id, r.state, r.waits, r.decisionReview]), [
    ['W1', 'waiting-owner', 'T1216M.7', { ref: 'T1216M.7' }],
    ['W2', 'waiting', ' Owner: confirm', { ref: 'Q4.5' }]
  ])
  assert.deepEqual(view.latest.coordinatorChecks.map(c => [c.id, c.actor, c.reason, c.dueAt]), [
    ['W1', 'coordinator', 'Answer recorded · T1216M.7', now],
    ['W2', 'coordinator', 'Answer recorded · Q4.5', now]
  ])
  assert.doesNotMatch(JSON.stringify(view), /private-/)
  assert.ok(scan(now - 1).tasks.every(r => !r.decisionReview))
  assert.ok(scan(now + 1, 3600000).tasks.every(r => !r.decisionReview))
})

test('partial, historical, ambiguous and unresolved references cannot replace a current decision', t => {
  const { hold, record, source, scan } = setup(t)
  const examples = ['T1216M.70', 'XT1216M.7', 'T1216M.7abc', 'T1216M.7.4', 'T1216M.7 and Q8.9',
    'superseded T1216M.7', 'unrelated prior T1216M.7', 'Q1.1', 'Q1.2', 'Q1.3', 'Q1.4', 'Q1.5']
  examples.forEach((text, i) => hold('W' + (i + 1), text))
  hold('W20', 'T1216M.7', 'Check', 'waiting')
  hold('W21', 'owner: T1216M.7', 'Check', 'done')
  record('T1216M.7')
  record('Q1.1', [], { stage: 'recording' })
  record('Q1.2', [], { stage: 'conflict' })
  record('Q1.3', [], { report: true })
  record('Q1.4', [], { kind: 'look' })
  record('Q1.5')
  record('Q1.5', [], { revision: 'v2' })
  source(['Q1.1', 'Q1.2', 'Q1.3', 'Q1.4', 'Q1.5'])
  const rows = scan().tasks
  assert.deepEqual(rows.filter(row => row.decisionReview), [])
  assert.equal(rows.filter(row => row.clock.check?.actor === 'owner').length, examples.length)
})

test('task links require one decision for exactly one task after the current hold, regardless of later delivery', t => {
  const { hold, record, scan, answers } = setup(t)
  for (let i = 1; i <= 6; i++) hold('W' + i, 'Decision needed')
  hold('W7', 'Q99.1')
  hold('W8', 'Decision needed', 'Check', 'waiting-owner', null)
  hold('W9', 'Q1.9extra')
  hold('W10', 'Decision needed', 'Check', 'waiting-owner', '12-15 12:01')
  record('Q1.9', ['W9'])
  record('Q1.10', ['W10'])
  record('Q1.1', ['W1', '#1', 'ERP-1'])
  record('Q1.2', ['W2', 'W3'])
  record('Q1.3', ['W4'])
  record('Q1.4', ['W4'])
  const id = record('Q1.5', ['W5'], { at: now - 20000 })
  const store = answersAt(answers, () => now)
  store.move(id, 'recorded', 'sending', 'retry')
  store.close()
  record('Q1.6', ['W60'])
  record('Q1.7', ['W7'])
  record('Q1.8', ['W8'])
  assert.deepEqual(scan().latest.coordinatorChecks.map(r => [r.id, r.reason]), [['W1', 'Answer recorded · Q1.1']])
})

test('source-only receipts need a fresh exact link and reopening blocks an older receipt until refreshed', t => {
  const { hold, record, source, scan } = setup(t)
  hold('W1', 'Owner: WAVE-2_A.19')
  hold('W2', 'Q4.5')
  record('Q4.5')
  source(['WAVE-2_A.19'], ['Q4.5'])
  const checks = at => scan(at).latest.coordinatorChecks.map(r => r.id)
  assert.deepEqual(checks(now + 179999), ['W1'])
  assert.deepEqual(checks(now + 180000), [])
  source(['Q4.5'], [], now + 180001)
  assert.deepEqual(checks(now + 180001), ['W2'])
})

test('unavailable receipt data leaves the tracker and owner check readable', t => {
  const { hold, scan, answers } = setup(t)
  hold('W1', 'Q4.5')
  writeFileSync(answers, 'unreadable SQLite')
  const view = scan()
  assert.equal(view.unavailable, false)
  assert.equal(view.tasks[0].clock.check.actor, 'owner')
  assert.equal(readFileSync(answers, 'utf8'), 'unreadable SQLite')
})

test('a release hold requires agreement on a unique main merge, decision and PR, never the branch alone', async t => {
  const {reconcileDecisions} = await import('../scripts/decision-reconciliation.mjs')
  const {path,answers,hold,record,scan} = setup(t)
  hold('W1','','MERGED abc12345. Waits owner release answer: data repair')
  record('T100.7',['#72','W2'])
  const store = new DatabaseSync(answers)
  store.exec("UPDATE answers SET question=json_set(question,'$.prs','72')")
  store.close()
  const db = new DatabaseSync(path)
  t.after(()=>db.close())
  db.exec("ALTER TABLE prs ADD COLUMN merged_sha; ALTER TABLE prs ADD COLUMN base; INSERT INTO prs VALUES(72,'merged','W2','abc123456789','main')")
  const resolve = (ref, delta) => {
    const b = scan(now+delta)
    const row = b.tasks.find(t=>t.id==='W1')
    assert.equal(row.decisionReview,undefined)
    reconcileDecisions(answers.replace('.answers.sqlite','.briefings.sqlite'), {tasks:[row],readAt:now+delta,modified:b.modified},ref)
    return row.decisionReview
  }
  assert.deepEqual(resolve('T100.7',1),{ref:'T100.7'})
  assert.equal(resolve('T100.8',2),undefined)
  db.exec("INSERT INTO prs VALUES(77,'merged','W3','abc12345ffff','main')")
  assert.equal(resolve('T100.7',3),undefined)
  db.exec("UPDATE prs SET base='topic'")
  assert.equal(resolve('T100.7',4),undefined)
})
