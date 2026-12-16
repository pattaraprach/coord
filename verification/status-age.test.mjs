import assert from 'node:assert/strict'
import test from 'node:test'
import { utimesSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import { briefings } from '../scripts/briefings.mjs'
import { database } from './mcp-fixture.mjs'

const start = Date.parse('2026-12-14T19:00:00+07:00')
const hour = 3600000
function setup(t) {
  const history = database(t)
  const path = history + '.source'
  const source = new DatabaseSync(path)
  t.after(() => source.close())
  source.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
    CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task);
    INSERT INTO tasks VALUES('W1','Example','review','Worker','Check','W2',NULL,'2026-10-14');
    INSERT INTO prs VALUES(101,'open',1,NULL,NULL,'main',NULL,NULL,'W1')`)
  const scan = (delta, age = 0) => {
    const now = start + delta
    utimesSync(path, 1, (now - age) / 1000)
    return briefings(history, path, [], now)
  }
  return { history, source, scan }
}

test('review survives restarts, edits and stale scans, separate draft check spans a status transition', (t) => {
  const { source, scan } = setup(t)
  assert.deepEqual(scan(0).latest.coordinatorChecks, [])
  source.exec("UPDATE tasks SET who='New worker',touched='2026-12-14',title='Updated'")
  assert.equal(scan(hour).tasks[0].clock.since, start)
  source.exec("UPDATE tasks SET state='building'")
  assert.equal(scan(hour + 1000, hour).latest.coordinatorChecks, undefined)
  source.exec("UPDATE tasks SET state='waiting'")
  const wait = scan(2 * hour).tasks[0].clock
  assert.equal(wait.since, start + 2 * hour)
  assert.deepEqual(wait.history, [{ state: 'review', since: start, until: start + hour }])
  assert.equal(scan(3 * hour - 1).latest.coordinatorChecks.length, 0)
  const due = scan(3 * hour)
  assert.equal(due.latest.coordinatorChecks[0].dueAt, start + 3 * hour)
  assert.equal(due.history.length, 1)
  assert.equal(due.latest.coordinatorChecks[0].reason, 'Draft #101')
  source.exec("UPDATE tasks SET state='review'")
  assert.equal(scan(2 * hour + 1).tasks[0].clock, undefined)
  assert.equal(scan(4 * hour).tasks[0].clock.since, start + 4 * hour)
  source.exec("UPDATE tasks SET state='waiting-owner'")
  assert.deepEqual(scan(5 * hour).latest.coordinatorChecks, [])
  source.exec("UPDATE tasks SET state='review'")
  const reopened = scan(6 * hour).tasks[0].clock
  assert.equal(reopened.check.dueAt, start + 9 * hour)
  assert.equal(reopened.since, start + 6 * hour)
  source.exec("UPDATE prs SET draft=0; UPDATE tasks SET state='done',touched='2026-12-14T19:00Z'")
  assert.deepEqual(scan(10 * hour).latest.coordinatorChecks, [])
})

test('a draft held behind an owner question or a finished predecessor needs a coordinator decision', (t) => {
  const { source, scan } = setup(t)
  source.exec(`UPDATE tasks SET state='waiting';
    INSERT INTO tasks VALUES ('W2','Proof','waiting',NULL,'Check authorization','Owner: promote?',NULL,'2026-12-14')`)
  const queue = scan(0).latest.coordinatorChecks
  assert.deepEqual(queue.map((c) => c.reason).sort(), ['Draft #101 · decision on W2', 'Unrouted decision'])
  source.exec("UPDATE tasks SET state='merged',touched='2026-11-01' WHERE id='W2'")
  const done = scan(hour)
  assert.equal(done.latest.coordinatorChecks[0].reason, 'W2 marked merged')
  assert.equal(done.latest.coordinatorChecks[0].dueAt, start + hour)
  source.exec("UPDATE tasks SET waits='W2 plus external review' WHERE id='W1'")
  assert.deepEqual(scan(hour + 1).latest.coordinatorChecks, [])
  source.exec("UPDATE tasks SET waits='' WHERE id='W1'")
  assert.equal(scan(hour + 2).latest.coordinatorChecks[0].reason, 'Draft #101 · no recorded hold')
  source.exec('UPDATE prs SET draft=0')
  assert.deepEqual(scan(hour + 3).latest.coordinatorChecks, [])
})

test('legacy snapshot supplies first sighting but a missing task breaks continuity', (t) => {
  const { history, scan, source } = setup(t)
  scan(0)
  const db = new DatabaseSync(history)
  db.exec(`DROP TABLE status_clocks;
    UPDATE briefings SET snapshot=json_remove(snapshot,'$.coverage','$.tasks[0].prs[0].rawState','$.tasks[0].prs[0].draft')`)
  db.close()
  const next = scan(15 * hour)
  assert.equal(next.tasks[0].clock.since, start)
  assert.equal(next.history[0].coordinatorChecks[0].dueAt, start + 3 * hour)
  source.exec('DELETE FROM tasks')
  assert.deepEqual(scan(16 * hour).tasks, [])
  source.exec("INSERT INTO tasks VALUES ('W1','Back','review',NULL,NULL,NULL,NULL,NULL)")
  assert.equal(scan(17 * hour).tasks[0].clock.since, start + 17 * hour)
})
