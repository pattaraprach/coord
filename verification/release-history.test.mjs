import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import test from 'node:test'
import { briefings } from '../scripts/briefings.mjs'
import { releaseJourneys } from '../scripts/release-history.mjs'

const start = Date.parse('2026-12-15T09:01:00+07:00')
const base = { n: 41, state: 'draft', checks: null, draft: true, merge: 'CLEAN', base: 'main', live: null }

function database(t, file = ':memory:') {
  const db = new DatabaseSync(file)
  t.after(() => db.close())
  return db
}

test('observes changes hidden by a draft and preserves independent merge and deployment evidence', (t) => {
  const db = database(t)
  const read = (time, changes = {}) =>
    releaseJourneys(db, {
      tasks: [{ prs: [{ ...base, ...changes }] }],
      readAt: start + time
    })
  assert.deepEqual(read(0, { checks: '', live: '' }), {
    41: [{ at: start, state: 'draft', checks: null, draft: true, merge: 'CLEAN', base: 'main', live: null }]
  })
  read(1, { pushed: '2026-12-15T02:00:00Z', title: 'Reworded' })
  read(2, { checks: 'queued' })
  read(3, { checks: 'in_progress' })
  read(4, { checks: 'failure', merge: 'DIRTY', state: 'conflict' })
  read(5, { checks: 'success' })
  read(6, { checks: 'success', draft: false, state: 'checks passed' })
  read(7, { checks: 'success', draft: false, state: 'merged on main' })
  const rows = read(8, { checks: 'success', draft: false, state: 'deployed', live: 'a123def' })[41]
  assert.deepEqual(
    rows.map((r) => r.at - start),
    [8, 7, 6, 5, 4, 3, 2, 0]
  )
  assert.deepEqual(
    rows.map((r) => r.checks),
    ['success', 'success', 'success', 'success', 'failure', 'in_progress', 'queued', null]
  )
  assert.equal(rows[0].live, 'a123def')
  assert.equal(rows[1].live, null)
  assert.equal(rows[4].merge, 'DIRTY')
  assert.equal(rows[4].draft, true)
})

test('duplicate coverage, repeated polls and out-of-order scans cannot invent transitions', (t) => {
  const db = database(t)
  const read = (time, pr) => releaseJourneys(db, { readAt: start + time, tasks: [{ prs: [pr] }, { prs: [pr] }] })
  read(0, base)
  const changed = read(4, { ...base, base: 'feature' })
  assert.deepEqual(
    changed[41].map((r) => r.base),
    ['feature', 'main']
  )
  const before = db.prepare('SELECT total_changes() AS count').get().count
  for (const [at, pr] of [
    [4, base],
    [2, base],
    [5, { ...base, base: 'feature' }]
  ])
    assert.deepEqual(read(at, pr), changed)
  assert.equal(db.prepare('SELECT total_changes() AS count').get().count, before)
})

test('limits history per PR and expires observations outside the retained window', (t) => {
  const db = database(t)
  const read = (now, prs) => releaseJourneys(db, { readAt: now, tasks: [{ prs }] })
  const second = { ...base, n: 42 }
  read(start, [base, second])
  for (let n = 1; n <= 15; n++) read(start + n, [{ ...base, draft: n % 2 === 0 }])
  const both = read(start + 16, [{ ...base, draft: false }, second])
  assert.deepEqual(
    both[41].map((r) => r.at - start),
    [15, 14, 13, 12, 11, 10, 9, 8, 7, 6, 5, 4]
  )
  assert.deepEqual(
    both[42].map((r) => r.at),
    [start]
  )
  const after = start + 14 * 86400000 + 30
  assert.deepEqual(Object.keys(read(after, [{ ...base, checks: 'skipped' }])), ['41'])
  assert.equal(db.prepare('SELECT count(*) AS count FROM release_history').get().count, 1)
})

test('history survives reopening, stays out of scheduled snapshots and is hidden during source failure', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'coord-journey-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const path = join(dir, 'history.sqlite')
  const file = join(dir, 'work.db')
  const board = database(t, file)
  board.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
    CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task,title,branch,merged_at);
    INSERT INTO tasks VALUES('W5','Feature','building',NULL,NULL,NULL,NULL,NULL);
    INSERT INTO prs VALUES(5,'open',0,'CLEAN','success','main',NULL,NULL,'W5','Feature','feature',NULL)`)
  writeFileSync(
    join(dir, 'work-features.json'),
    JSON.stringify({
      stacks: { W5: [{ label: 'Benchmark', after: '#5' }] }
    })
  )
  const read = (offset) => briefings(path, file, [], start + offset)
  const first = read(0)
  assert.equal(first.journeys[5][0].state, 'checks passed')
  assert.equal(first.journeys[5][0].checks, 'success')
  assert.equal(first.releasePlan.trains[0].stages[1].label, 'Benchmark')
  assert.equal(first.releasePlan.trains[0].stages[1].after, '#5')
  board.exec("UPDATE prs SET checks='failure'")
  const during = read(1)
  assert.deepEqual(
    during.journeys[5].map((row) => row.state),
    ['failed checks', 'checks passed']
  )
  assert.equal(during.history.length, 1)
  assert.equal(during.history[0].openChecksPassed.length, 1)
  assert.equal('journeys' in during.tasks[0], false)
  const db = database(t, path)
  const saved = db.prepare('SELECT snapshot FROM briefings').get()
  assert.equal('journeys' in JSON.parse(saved.snapshot), false)
  const before = readFileSync(path)
  db.exec('BEGIN IMMEDIATE')
  try {
    assert.deepEqual(read(2).journeys, during.journeys)
  } finally {
    db.exec('ROLLBACK')
  }
  assert.deepEqual(readFileSync(path), before)
  const unavailable = briefings(path, file + '.missing', [], start + 3)
  assert.equal(unavailable.unavailable, true)
  assert.deepEqual(unavailable.journeys, {})
  assert.deepEqual(read(4).journeys, during.journeys)
  const next = read(3 * 3600000)
  assert.deepEqual(next.latest.changed, [{ id: 'W5', before: 'building', state: 'building' }])
  assert.deepEqual(read(6 * 3600000).latest.changed, [])
})
