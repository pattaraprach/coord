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
  assert.equal(reopened.check.dueAt, start + 7 * hour)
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
  assert.deepEqual(done.latest.coordinatorChecks, [])
  assert.equal(done.tasks.find((t) => t.id === 'W1').clock.check.reason, 'W2 marked merged')
  assert.equal(done.tasks.find((t) => t.id === 'W1').clock.check.dueAt, start + hour + 15 * 60000)
  source.exec("UPDATE tasks SET waits='W2 plus external review' WHERE id='W1'")
  assert.deepEqual(scan(hour + 1).latest.coordinatorChecks, [])
  source.exec("UPDATE tasks SET waits='' WHERE id='W1'")
  assert.equal(scan(hour + 2).latest.coordinatorChecks[0].reason, 'Draft #101 · no recorded hold')
  source.exec('UPDATE prs SET draft=0')
  assert.deepEqual(scan(hour + 3).latest.coordinatorChecks, [])
})

test('a landed PR stays visible beyond a day and its due check takes priority over an older draft', (t) => {
  const { source, scan } = setup(t)
  source.exec(`UPDATE tasks SET state='waiting', waits='#123 lands; then review changes';
    INSERT INTO tasks VALUES ('W2','Proof','done',NULL,NULL,NULL,NULL,'2026-10-01');
    INSERT INTO prs VALUES (123,'open',0,NULL,NULL,'main',NULL,NULL,'W2')`)
  scan(0)
  source.exec("UPDATE prs SET state='merged' WHERE n=123")
  const landed = scan(4 * hour)
  assert.deepEqual(landed.latest.merged, [123])
  assert.equal(landed.latest.coordinatorChecks[0].reason, 'Draft #101')
  const due = scan(4 * hour + 15 * 60000)
  assert.equal(due.latest.coordinatorChecks.length, 1)
  const [check] = due.latest.coordinatorChecks
  assert.equal(check.id, 'W1')
  assert.equal(check.reason, '#123 merged on main')
  assert.equal(check.recheck, true)
  assert.equal(check.dueAt, start + 4 * hour + 15 * 60000)
  assert.equal(due.tasks.find((task) => task.id === 'W1').state, 'waiting')
  source.exec("UPDATE tasks SET waits='review #123' WHERE id='W1'")
  const incidental = scan(5 * hour)
  assert.deepEqual(incidental.latest.merged, [])
  assert.equal(incidental.latest.coordinatorChecks[0].reason, 'Draft #101')
})

test('a PR wait needs main or deployment evidence and a closed PR is a separate blocker', (t) => {
  const { source, scan } = setup(t)
  source.exec(`UPDATE tasks SET state='waiting', waits='#123';
    INSERT INTO tasks VALUES ('W2','Proof','done',NULL,NULL,NULL,NULL,'2026-10-01');
    INSERT INTO prs VALUES (123,'merged',0,NULL,NULL,'topic',NULL,NULL,'W2')`)
  assert.equal(scan(0).tasks[0].clock.check.reason, 'Draft #101')
  source.exec("UPDATE prs SET base=NULL WHERE n=123")
  assert.equal(scan(1).tasks[0].clock.check.reason, 'Draft #101')
  source.exec("UPDATE prs SET state='closed' WHERE n=123")
  assert.equal(scan(2).latest.coordinatorChecks[0].reason, '#123 closed without merge')
  source.exec("UPDATE prs SET state='merged',live='abcd1234' WHERE n=123")
  assert.equal(scan(3).tasks[0].clock.check.reason, '#123 deployed')
  source.exec("UPDATE tasks SET waits='#123 merges' WHERE id='W1'")
  assert.equal(scan(4).tasks[0].clock.check.reason, '#123 deployed')
  const unrelated = ['#123 and #124', '#123 merges after approval', '#123 lands; also #124', '#1234']
  for (const [i, waits] of unrelated.entries()) {
    source.prepare("UPDATE tasks SET waits=? WHERE id='W1'").run(waits)
    assert.equal(scan(5 + i).tasks[0].clock.check.reason, 'Draft #101', waits)
  }
})

test('an overdue draft cannot hide a new CI failure once it is due', (t) => {
  const { source, scan } = setup(t)
  source.exec("UPDATE tasks SET state='waiting'")
  scan(0)
  source.exec("UPDATE prs SET checks='failure'")
  assert.equal(scan(4 * hour).latest.coordinatorChecks[0].reason, 'Draft #101')
  assert.equal(scan(4 * hour + 20 * 60000).latest.coordinatorChecks[0].reason, 'CI failed #101')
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
  assert.equal(next.history[0].coordinatorChecks[0].dueAt, start + hour)
  source.exec('DELETE FROM tasks')
  const missing = scan(16 * hour)
  assert.equal(missing.tasks[0].state, 'missing')
  assert.equal(missing.latest.coordinatorChecks[0].reason, 'Missing from workboard')
  assert.equal(scan(16 * hour + 1000).tasks[0].missingSince, start + 16 * hour)
  source.exec("INSERT INTO tasks VALUES ('W1','Back','review',NULL,NULL,NULL,NULL,NULL)")
  assert.equal(scan(17 * hour).tasks[0].clock.since, start + 17 * hour)
})

test('queued, failed, skipped and owner-held checks have independent thresholds', (t) => {
  const { source, scan } = setup(t)
  source.exec("UPDATE tasks SET state='building'; UPDATE prs SET checks='queued',draft=0")
  const queued = scan(0).tasks[0].clock.check
  assert.equal(queued.warnAt, start + 15 * 60000)
  assert.equal(queued.dueAt, start + 30 * 60000)
  assert.equal(scan(30 * 60000).latest.coordinatorChecks[0].reason, 'CI queued #101')
  source.exec("UPDATE prs SET checks='failure'")
  assert.equal(scan(hour).tasks[0].clock.check.dueAt, start + hour + 20 * 60000)
  source.exec("UPDATE prs SET checks='skipped'")
  assert.equal(scan(2 * hour).tasks[0].clock.check.reason, 'No observed progress')
  source.exec("UPDATE tasks SET state='waiting-owner'")
  assert.equal(scan(3 * hour).tasks[0].clock.check.actor, 'owner')
  const overdue = scan(27 * hour)
  assert.deepEqual(overdue.latest.coordinatorChecks, [])
  assert.equal(overdue.tasks[0].clock.check.dueAt, start + 27 * hour)
})

test('only exact revision evidence can shorten a draft check or identify a repeated run', (t) => {
  const { source, scan } = setup(t)
  source.exec('ALTER TABLE prs ADD COLUMN head_sha; ALTER TABLE prs ADD COLUMN coord_evidence')
  const head = 'a'.repeat(40)
  const record = {
    head,
    approvedHead: head,
    files: ['auth/permissions.ts'],
    modules: ['accounts'],
    selected: ['required', 'permissions']
  }
  const save = (sha) =>
    source.prepare('UPDATE prs SET head_sha=?,coord_evidence=?').run(sha, JSON.stringify(record))
  save('b'.repeat(40))
  const unknown = scan(0).tasks[0]
  assert.equal(unknown.scope, undefined)
  assert.equal(unknown.clock.check.reason, 'Review')
  save(head)
  const reviewed = scan(60000).tasks[0]
  assert.deepEqual(reviewed.scope, { size: 'S', risk: 'elevated', selected: 2 })
  assert.equal(reviewed.clock.check.reason, 'Reviewed draft #101')
  assert.equal(reviewed.clock.check.dueAt, start + 16 * 60000)
  assert.equal(scan(16 * 60000).latest.coordinatorChecks.length, 1)
  const run = { name: 'required', id: '1', inputs: 'f'.repeat(64) }
  record.runs = [run, run, { ...run, id: '2', inputs: 'e'.repeat(64) }]
  save(head)
  assert.equal(scan(17 * 60000).tasks[0].prs[0].evidence.repeat, false)
  record.runs.push({ ...run, id: '3' })
  save(head)
  const repeated = scan(18 * 60000).tasks[0]
  assert.ok(
    repeated.clock.conditions.some((c) => c.reason === 'Repeated check #101' && c.dueAt === start + 18 * 60000)
  )
  assert.equal(repeated.clock.check.dueAt, start + 16 * 60000)
})

test('a missing owner, a slipped deadline and a quiet build each keep a check through edits', (t) => {
  const { scan, source } = setup(t)
  source.exec("DELETE FROM prs;UPDATE tasks SET state='building',who=NULL")
  assert.equal(scan(0).tasks[0].clock.check.reason, 'Missing assignee')
  source.exec("UPDATE tasks SET who='Worker', touched='2026-12-14T20:00Z'")
  assert.equal(scan(hour).tasks[0].clock.check.dueAt, start + 2 * hour)
  source.exec("UPDATE tasks SET title='Rename',touched='2026-12-14T21:00Z'")
  assert.equal(scan(2 * hour).latest.coordinatorChecks[0].reason, 'No observed progress')
  source.exec("UPDATE tasks SET next='Review output'")
  assert.equal(scan(3 * hour).tasks[0].clock.check.dueAt, start + 5 * hour)
  source.exec("UPDATE tasks SET eta='2026-12-14T22:30:00+07:00'")
  assert.equal(scan(4 * hour).latest.coordinatorChecks[0].reason, 'Recorded deadline')
  source.exec("UPDATE tasks SET state='done',touched='2026-01-01'")
  assert.deepEqual(scan(5 * hour).tasks, [])
  source.exec('DELETE FROM tasks')
  assert.deepEqual(scan(6 * hour).tasks, [])
})

test('matched idle session on a building task raises a pickup check without declaring completion', (t) => {
  const { source, history } = setup(t)
  source.exec("UPDATE tasks SET state='building',who='WFIX1'")
  const read = (ms, status) => {
    const now = start + ms
    utimesSync(history + '.source', 1, now / 1000)
    return briefings(history, history + '.source', [], now, [
      {
        host: 'lab',
        status: 'ok',
        agents: [{ id: 'aabbccdd-aabb-ddcc-aabb-123412341234', label: 'WFIX1', status }]
      }
    ])
  }
  assert.equal(read(0, 'running').tasks[0].agent.host, 'lab')
  assert.equal(read(1000, 'idle').latest.coordinatorChecks.length, 0)
  const overdue = read(1000 + hour / 2, 'idle')
  assert.equal(overdue.latest.coordinatorChecks[0].reason, 'Worker aabbccdd idle')
  assert.equal(overdue.tasks[0].state, 'building')
  assert.deepEqual(read(2000 + hour / 2, 'running').latest.coordinatorChecks, [])
})

test('a review with no open PRs keeps distinct PR outcomes even when the original closed', t => {
  const {source,scan}=setup(t)
  source.exec("UPDATE prs SET state='closed'; INSERT INTO prs(n,state,base,task) VALUES(102,'merged','main','W1')")
  assert.equal(scan(0).latest.coordinatorChecks[0].reason,'Review ended · merged #102 · closed #101')
  source.exec("UPDATE prs SET state='open' WHERE n=101")
  assert.deepEqual(scan(10).latest.coordinatorChecks,[])
  source.exec("UPDATE prs SET state='closed'")
  assert.equal(scan(20).latest.coordinatorChecks[0].reason,'Review ended · closed #101, #102')
  source.exec("UPDATE tasks SET state='done'")
  assert.deepEqual(scan(30).latest.coordinatorChecks,[])
})
test('a written merge wait can clear while the actual work PR remains open', t => {
  const {source,scan}=setup(t)
  source.exec("UPDATE tasks SET state='waiting', waits='', next='Work is #101; waits #122 merge (watch for success).'; INSERT INTO tasks(id,state) VALUES('W2','done'); INSERT INTO prs(n,state,base,task) VALUES(122,'merged','main','W2')")
  scan(0)
  assert.equal(scan(hour/4).latest.coordinatorChecks[0].reason,'#122 merged on main')
  source.exec("UPDATE tasks SET next='Work is #101; waits #122 merge and #125 merge.'")
  assert.equal(scan(hour/4+1).latest.coordinatorChecks[0].reason,'Draft #101 · no recorded hold')
})
