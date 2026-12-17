import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { DatabaseSync, StatementSync } from 'node:sqlite'
import test from 'node:test'
import { answersAt } from '../scripts/answer-store.mjs'
import { refreshEvidence } from '../scripts/observations.mjs'
import { questionService } from '../scripts/questions.mjs'
import { comparison } from '../scripts/relay-report.mjs'
import { recordTrial } from '../scripts/relay-shadow.mjs'
import { database } from './mcp-fixture.mjs'

function meter(t) {
  let executions = 0
  for (const name of ['all','get','iterate','run']) {
    const original = StatementSync.prototype[name]
    t.mock.method(StatementSync.prototype, name, function (...args) {
      executions++
      return original.apply(this, args)
    })
  }
  return () => {
    const n = executions
    executions = 0
    return n
  }
}

test('multiple answer batches, notices and comparisons need a bounded number of reads', async t => {
  const path = database(t)
  const target = randomUUID()
  const store = answersAt(path)
  t.after(() => store.close())
  const open = []
  const batchIds = []
  for (let n = 1; n <= 25; n++) {
    const id = randomUUID()
    batchIds.push(id)
    const question = { ref:'A.1', title:'Question', revision:'v'+n, updated:'today', kind:'q', choices:[['go','Go']] }
    store.enqueue({ id,target,answers:[{...question,key:'go',note:''}] }, [question], target)
    store.move(id,'recording','recorded','Recorded '+n)
    store.claim(id,'notice'+n)
    const draft = {...question,ref:'B.'+n,revision:'b'+n,body:'',imgs:[],prs:''}
    open.push(draft)
    draft.tradeoffs = JSON.stringify({cards:[{key:'go',benefit:'Save '+n,cost:'Delay'}]})
  }
  const service = questionService(path,{ source:async()=>({target,items:open}),recipient:()=>target })
  t.after(() => service.close())
  await service.read()
  const count = meter(t)
  const {history,questions} = await service.read()
  assert.ok(count() <= 3)
  assert.equal(history.length,25)
  assert.equal(questions.length,25)
  for (const row of history) {
    const n = batchIds.indexOf(row.batch) + 1
    assert.deepEqual(row.history.map(e=>e.stage),['recording','recorded'])
    assert.equal(row.history[1].detail,'Recorded '+n)
    assert.deepEqual(row.notices.map(n=>n.token),['notice'+n])
  }
  assert.deepEqual(questions[22].comparison.cards,[{key:'go',benefit:'Save 23',cost:'Delay'}])
  const refs = Array.from({length:1000},(_,i)=>'T.'+i)
  store.observeQuestions([...refs,refs[1]], [refs[4]])
  assert.ok(count() <= 3)
  const db = new DatabaseSync(path,{readOnly:true})
  try {
    assert.equal(db.prepare('SELECT count(*) n FROM source_decisions').get().n,999)
    assert.equal(db.prepare("SELECT count(*) n FROM source_decisions WHERE ref='T.4'").get().n,0)
  } finally { db.close() }
})

test('one scan records all distinct ledger rows, exact receipts and separate host coverage', t => {
  const path = database(t)
  const target = 'paseo/host/test'
  const start = Date.parse('2026-12-15T00:00:00Z')
  const lines = Array.from({length:300},(_,n)=>'2026-12-15T00:00:00Z\tW->main\tREADY\t#'+n)
  const samples = ['alpha','beta','local','gamma'].map(host=>({
    host,hash:host,body:host === 'gamma' ? lines[1] : [...lines,lines[0]].join('\n')
  }))
  const messages = lines.map((line,i)=>({id:i+1,source:target,text:'[ledger] '+line}))
  const count = meter(t)
  recordTrial(path,{start,at:start+1234,target,samples,messages,healthy:true})
  assert.ok(count() <= 20)
  const db = new DatabaseSync(path,{readOnly:true})
  try {
    const {events, unmatched} = comparison(db)
    assert.equal(events.length,300)
    assert.equal(unmatched.length,0)
    assert.deepEqual(events[1].sources.toSorted(),['alpha','beta','gamma','local'])
    assert.deepEqual(events[2].sources.toSorted(),['alpha','beta','local'])
    for (const e of events) assert.deepEqual(e.matches.map(m=>m.receipt),[e.id])
  } finally { db.close() }
})

test('one workboard read keeps duplicate and missing PR states unresolved', t => {
  const workboard = database(t)
  const db = new DatabaseSync(workboard)
  db.exec("CREATE TABLE prs(n INTEGER,state TEXT); INSERT INTO prs VALUES(1,'merged'),(2,'open'),(2,'merged')")
  db.close()
  const links = [1,2,3].map(pr=>({pr,state:'open'}))
  const facts = []
  const count = meter(t)
  const repo = 'team/app'
  const result = refreshEvidence([{repo,workboard}],[{repo,links,status:'waiting'}],fact=>facts.push(fact.pr))
  assert.equal(count(),1)
  assert.deepEqual(facts,[1])
  assert.deepEqual(result,{saved:1,failed:true})
})
