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
  db.exec("ALTER TABLE tasks ADD COLUMN created; UPDATE tasks SET created='2026-12-11T01:00:00Z'")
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
  assert.deepEqual(same.hours, [9, 12, 15, 18])
  assert.equal(same.sinceSaved.comparedAt, at('15T09:05'))
  assert.deepEqual(same.sinceSaved.changed, [{ id: 'W42', before: 'building', state: 'review' }])
  assert.deepEqual(same.latest.counts, { review: 1 })
  assert.equal(same.tasks[0].state, 'review')
  assert.equal(same.tasks[0].created, '2026-12-11T01:00:00Z')
  assert.equal(same.tasks[0].display.title, 'Compare previews')
  const missed = read('15T17:00')
  assert.deepEqual(missed.history.map(h => h.slot), [at('15T15:00'), at('15T09:00')])
  assert.deepEqual(missed.history[0].changed, [{ id: 'W42', before: 'building', state: 'review' }])
  const unavailable = read('15T18:15', file + '.missing')
  assert.equal(missed.sinceSaved.comparedAt, at('15T17:00'))
  assert.deepEqual(missed.sinceSaved.changed, [])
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

test('workboard changes reach the owner independently of conversation labels', t => {
  const dir = mkdtempSync(join(tmpdir(), 'coord-worklist-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const file = join(dir, 'work.db')
  const db = new DatabaseSync(file)
  t.after(() => db.close())
  db.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
    CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task);
    INSERT INTO tasks VALUES
    ('W5','Old closed task','done',NULL,NULL,NULL,NULL,'2026-12-01T07:00:00Z'),
    ('W6','Waiting for review','waiting',NULL,NULL,NULL,NULL,'2026-12-01T07:00:00Z'),
    ('W7','An older match','merged',NULL,NULL,NULL,NULL,'2026-12-01T07:00:00Z'),
    ('W8','Recent merge','merged',NULL,NULL,NULL,NULL,'2026-12-15T06:00:00Z');
    INSERT INTO prs VALUES(88,'merged',0,NULL,NULL,'main',NULL,NULL,'W8');`)
  const read = () => briefings(join(dir,'history.sqlite'),file,[{kind:'request',related:['W7']}],at('15T15:00'))
  const first = read()
  assert.deepEqual(first.tasks.map(t=>t.id),['W8','W6','W7'])
  assert.deepEqual(first.latest.merged,[88])
  db.exec("INSERT INTO tasks VALUES('W9','New item','untriaged',NULL,NULL,NULL,NULL,'2026-12-15T07:55:00Z')")
  const next = read()
  assert.equal(next.latest.nextSteps[0].id,'W9')
  assert.deepEqual(next.latest.needsAttention,['W9'])
  assert.equal(next.history[0].total,3)
  assert.equal(next.latest.total,4)
})

test('a report without a tracker row survives restart only for that exact ask and cannot suppress a drop', async t => {
  const { recordReport } = await import('../scripts/topic-reports.mjs')
  const { reconciliation, intakeChecks } = await import('../scripts/reconciliation.mjs')
  const dir = mkdtempSync(join(tmpdir(), 'reported-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const file = join(dir, 'tracker.sqlite')
  const ledger = join(dir, 'briefings.sqlite')
  const db = new DatabaseSync(file)
  db.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
    CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task);
    INSERT INTO tasks(id,title,state) VALUES ('W88','Legacy','dropped')`)
  db.close()
  const item = {source:'demo',key:'bench',revision:1,kind:'request',title:'Compare time',related:[],evidence:[{receipt:4,quote:'Compare time'}]}
  const scan = suggestion => {
    const snapshot={history:[],suggestions:[suggestion],messages:[{id:4,source:suggestion.source,text:'Compare time'}]}
    const view=briefings(ledger,file,[suggestion])
    const intake=reconciliation(snapshot,view,[],false)
    return [view.latest.unmatched,intake.topics[0].stage,intakeChecks(intake).length]
  }
  assert.deepEqual(scan(item),[1,'unmatched',1])
  const note={actor:'main',reference:'report-123',summary:'Measured on the same input'}
  assert.equal(recordReport(ledger,item,note).saved,1)
  assert.equal(recordReport(ledger,item,note).saved,0)
  assert.throws(()=>recordReport(ledger,item,{...note,summary:'changed'}))
  assert.deepEqual(scan(item),[0,'reported',0])
  for (const change of [{revision:2},{source:'other'},{title:'Different scope'}])
    assert.deepEqual(scan({...item,...change}),[1,'unmatched',1])
  const dropped={...item,related:['W88']}
  assert.throws(()=>recordReport(ledger,dropped,note))
  assert.deepEqual(scan(dropped),[0,'dropped',1])
})
