import assert from 'node:assert/strict'
import { mkdtempSync, readFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import test from 'node:test'
import { briefings, schedule } from '../scripts/briefings.mjs'

const at = time => Date.parse('2026-12-' + time + ':00+07:00')
test('Bangkok slots include their boundary and skip the night on UTC hosts', () => {
  const times = ['14T18:00','15T09:00','15T12:00','15T15:00','15T18:00','16T09:00'].map(at)
  for (const [i, slot] of times.slice(0,-1).entries()) {
    const next = times[i+1]
    assert.deepEqual(schedule(slot), { slot, next })
    assert.deepEqual(schedule(next-1), { slot, next })
  }
})

test('read-only live links, one saved report per slot, catch-up and missing source recovery', t => {
  const dir = mkdtempSync(join(tmpdir(), 'coord-briefing-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const file = join(dir, 'work.db')
  const db = new DatabaseSync(file)
  t.after(() => db.close())
  db.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
    CREATE TABLE notes(task,at,text);
    INSERT INTO notes VALUES('W42','2026-12-14','Investigate'), ('W42','2026-12-15','Duplicate of W41');
    CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task);
    INSERT INTO tasks VALUES('W42','Compare previews','building','Demo','Measure',NULL,NULL,'2026-12-12T01:00:00Z');
    INSERT INTO prs VALUES
    (1,'merged',0,NULL,NULL,'main',NULL,NULL,'W42'),
    (2,'merged',0,NULL,NULL,'topic',NULL,NULL,'W42'),
    (3,'merged',0,NULL,NULL,'main','abcdef123',NULL,'W42'),
    (4,'merged',0,NULL,NULL,NULL,NULL,NULL,'W42'),
    (5,'open',0,NULL,'failure','main',NULL,NULL,'W42'),
    (6,'open',0,NULL,'success','main',NULL,NULL,'W42'),
    (7,'open',1,NULL,'success','main',NULL,NULL,'W42'),
    (8,'open',0,NULL,NULL,'main',NULL,NULL,'W42'),
    (9,'merged',0,NULL,NULL,'main',NULL,NULL,'W99');`)
  const before = readFileSync(file)
  const read = (time, path = file) => briefings(join(dir, 'history.sqlite'), path,
    [['W42'], ['W42'], ['W43'], []].map(related => ({ kind: 'request', related })), at(time))
  const first = read('15T09:05').history[0]
  assert.deepEqual(readFileSync(file), before)
  assert.equal(first.total, 1)
  assert.equal(first.unmatched, 2)
  assert.deepEqual(first.missing, ['W43'])
  assert.deepEqual(first.needsAttention, ['W42'])
  assert.equal(first.nextSteps[0].quiet, true)
  for (const [i, key] of ['merged','dependent','deployed','unknownBase','blockers','openChecksPassed','drafts'].entries())
    assert.deepEqual(first[key], [i+1])
  db.exec("UPDATE tasks SET state='review'")
  const writer = new DatabaseSync(join(dir, 'history.sqlite'))
  t.after(() => writer.close())
  writer.exec('BEGIN IMMEDIATE')
  const same = read('15T11:59')
  writer.exec('ROLLBACK')
  assert.deepEqual(same.history, [first])
  assert.deepEqual(same.latest.counts, { review: 1 })
  assert.equal(same.tasks[0].state, 'review')
  const missed = read('15T17:00')
  assert.deepEqual(missed.history.map(h => h.slot), [at('15T15:00'), at('15T09:00')])
  assert.deepEqual(missed.history[0].changed, [{ id: 'W42', before: 'building', state: 'review' }])
  const unavailable = read('15T18:15', file + '.missing')
  assert.equal(unavailable.unavailable, true)
  assert.equal(unavailable.latest, null)
  assert.deepEqual(unavailable.history, missed.history)
  db.exec("UPDATE tasks SET state='dropped'")
  const dropped = read('15T17:30').latest
  assert.deepEqual(dropped.dropped, [{ id: 'W42', title: 'Compare previews', note: 'Duplicate of W41' }])
  assert.deepEqual(dropped.nextSteps, [])
  db.exec('DELETE FROM tasks')
  assert.equal(read('15T18:16').history[0].changed[0].state, 'missing from workboard')
})
