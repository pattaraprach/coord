import test from 'node:test'
import assert from 'node:assert/strict'
import { existsSync, utimesSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import { ownerView } from '../scripts/board.mjs'
import { database } from './mcp-fixture.mjs'
import { checkList, notifyChecks, publishChecks, checkAttention } from '../scripts/check-digest.mjs'

const start = 1800000000000
const at = minutes => start + minutes * 60000
function fixture(t) {
  const path = database(t)
  const sent = []
  const publish = (m, options = {}) => {
    const { target = 'main', items = ['W1'], push = 'v1', messages = [], recheck = false } = options
    publishChecks(path, target, {
      latest: { readAt: at(m), coordinatorChecks: items.map(id => ({
        id, reason: 'Review', action: 'Check', dueAt: start - 1000, recheck
      })) },
      tasks: items.map(id => ({id, state:'review', who:'Reviewer', title:'Private', prs:[{n:21, pushed:push}]}))
    }, messages)
  }
  const seen = m => checkList(path, { now: at(m), seen: checkList(path,{now:at(m)}).version })
  const read = m => checkAttention(path, 'main', at(m))
  const notify = m => notifyChecks(path, 'main', async (...args) => sent.push(args), at(m))
  return { path, sent, publish, seen, read, notify }
}

test('a seen review escalates on the board without waking the same model again', async t => {
  const { path, sent, publish, seen, read, notify } = fixture(t)
  publish(0)
  await notify(0)
  seen(1)
  publish(59)
  assert.equal(read(59).length,0)
  publish(60)
  assert.deepEqual(read(60).map(c=>[c.id,c.since,c.seen]),[['W1',start,at(1)]])
  assert.equal(checkList(path,{now:at(60)}).escalated,1)
  assert.equal(checkList(path,{now:at(60),task:'W1'}).seen,at(1))
  await notify(60)
  seen(60)
  publish(120)
  await notify(120)
  assert.equal(sent.length,1)
  assert.equal(read(120)[0].seen,at(1))
  publish(121,{push:'v2'})
  assert.deepEqual(read(121),[])
  assert.equal(checkList(path,{now:at(121)}).changed,1)
  publish(182,{push:'v2'})
  assert.equal(read(182)[0].seen,null)
  publish(183,{items:[]})
  assert.deepEqual(read(183),[])
})

test('only current, fresh, unchanged checks qualify, including unacknowledged messages', t => {
  const { path, publish, read } = fixture(t)
  const messages = [{id:'message/4', reason:'Multiple outcomes',action:'Read',revision:'1'}]
  publish(0,{messages})
  publish(60,{messages})
  assert.equal(read(60).length,2)
  assert.equal(read(60)[1].seen,null)
  assert.deepEqual(checkList(path, { now: at(60), stalled: true }).items[1],
    { id: 'message/4', reason: 'Multiple outcomes', since: start, seen: null })
  assert.throws(() => checkList(path, { now: at(63), stalled: true }), /stale/)
  assert.deepEqual(checkAttention(path,'other',at(60)),[])
  assert.deepEqual(read(63),[])
  publish(64,{messages:[{...messages[0],revision:'2'}]})
  assert.deepEqual(read(64).map(c=>c.id),['W1'])
  publish(65,{target:'new',messages})
  assert.deepEqual(checkAttention(path,'new',at(65)),[])
})

test('escalation cannot resend a notice with an uncertain receipt', async t => {
  const {path,publish,read,sent,notify} = fixture(t)
  publish(0)
  await assert.rejects(notifyChecks(path,'main', async()=>{throw Error('lost receipt')},at(0)))
  publish(61)
  await notify(61)
  assert.equal(sent.length,0)
  assert.equal(read(61).length,1)
  assert.equal(checkList(path,{now:at(61)}).delivery,'uncertain')
})

test('reading an old digest does not migrate it, and recording PR evidence preserves the receipt', async t => {
  const { path, publish, read, notify, sent } = fixture(t)
  assert.deepEqual(read(0), [])
  assert.equal(existsSync(path), false)
  const db = new DatabaseSync(path)
  t.after(() => db.close())
  const original = JSON.stringify({
    id: 'W1', reason: 'Review', dueAt: start - 1000, action: 'Check',
    who: 'Reviewer', state: 'review', title: 'Private'
  })
  const body = '[' + original + ']'
  db.exec(`CREATE TABLE check_digest (id INTEGER PRIMARY KEY, version, target, observed, body, seen, attempted, delivery);
    CREATE TABLE check_receipt (id INTEGER PRIMARY KEY, target, body);
    CREATE TABLE check_followup (id TEXT PRIMARY KEY, original TEXT NOT NULL, acknowledged INTEGER) STRICT`)
  db.prepare("INSERT INTO check_digest VALUES(1,'old','main',?,?,?,?, 'sent')").run(start, body, start, start)
  db.prepare("INSERT INTO check_receipt VALUES(1,'main',?)").run(body)
  db.prepare("INSERT INTO check_followup VALUES('W1',?,?)").run(original, start)
  assert.deepEqual(read(0), [])
  assert.throws(() => checkList(path, { now: start, stalled: true }), /unavailable/)
  assert.equal(db.prepare("SELECT count(*) AS n FROM pragma_table_info('check_followup')").get().n, 3)
  publish(60)
  assert.equal(read(60)[0].seen, start)
  assert.equal(checkList(path, { now: at(60) }).changed, 0)
  await notify(60)
  assert.equal(sent.length, 0)
  publish(61, { push: 'v2' })
  assert.equal(checkList(path, { now: at(61) }).changed, 1)
  assert.deepEqual(read(61), [])
})

test('owner board scopes unchanged checks to active Main and removes changed evidence before the next publish', t => {
  const db = database(t)
  const path = db + '.briefings.sqlite'
  const workboard = db + '.source'
  const source = new DatabaseSync(workboard)
  t.after(() => source.close())
  source.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched,lane);
    CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task);
    INSERT INTO tasks VALUES('W1','Decision','waiting','Main','Check','Owner: proceed?',NULL,NULL,'one'),
      ('W2','Other','waiting','Main','Check','Owner: proceed?',NULL,NULL,'two');
    INSERT INTO prs VALUES(7,'open',0,NULL,NULL,'main',NULL,NULL,'W1')`)
  const now = Date.now()
  const coordinator = 'paseo/srv_test/main'
  const active = { session: coordinator, expires_at: now / 1000 + 600 }
  const snapshot = { rotation: { active }, messages: [], suggestions: [], history: [], feeds: [], requests: [] }
  const view = (selected = coordinator) =>
    ownerView(db, snapshot, workboard, { coordinator: selected, targets: [{ source: selected }] })
  const briefing = view().briefing
  assert.equal(briefing.latest.coordinatorChecks.length, 2)
  for (const readAt of [now - 3600000, now]) {
    publishChecks(path, 'main', { ...briefing, latest: { ...briefing.latest, readAt } }, [], undefined, ['two'])
  }
  assert.deepEqual(view().operations.stalled.map(({ id, seen }) => [id, seen]), [['W1', null]])
  assert.equal(view('paseo/srv_test/next').operations.stalled, undefined)
  active.reason = 'expired'
  assert.equal(view().operations.stalled, undefined)
  delete active.reason
  source.exec("UPDATE prs SET pushed='2026-12-14T09:45:00Z'")
  assert.deepEqual(view().operations.stalled, [])
  assert.equal(checkList(path, { now }).seen, false)
  utimesSync(workboard, 1, 1)
  assert.equal(view().operations.stalled, undefined)
})
