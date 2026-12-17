import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { writeFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import test from 'node:test'
import { ownerView } from '../scripts/board.mjs'
import { publishChecks } from '../scripts/check-digest.mjs'
import { prepareHandoff } from '../scripts/handoff.mjs'
import { reviewQueue } from '../scripts/intake-review.mjs'
import { intakeChecks, reconciliation } from '../scripts/reconciliation.mjs'
import { recordReport } from '../scripts/topic-reports.mjs'
import { body, cli, connect, database, run } from './mcp-fixture.mjs'

const sha = 'ab23'.repeat(10)
const source = 'paseo/srv_test/' + randomUUID()
const snapshot = {
  history: [], messages: [{ id: 1, source, text: 'Fix W42' }],
  suggestions: [{ source, key: 'example', revision: 1, kind: 'request', title: 'Fix W42',
    related: ['W42'], outcomes: ['Fix W42'], evidence: [{quote:'Fix W42', receipt:1, role:'ask'}] }]
}
const task = {id:'W42', state:'merged', prs:[{n:82, rawState:'merged', base:'main', mergedSha:sha}]}

test('a result packet accounts for every linked task and every outcome, keeping a partial gap visible', () => {
  const view = structuredClone(snapshot)
  view.suggestions[0].related.push('W43','W44')
  view.suggestions[0].outcomes.push('Compare the output')
  view.suggestions.push({...snapshot.suggestions[0], key:'second'})
  const deployed = {id:'W43', state:'live', prs:[{n:83, rawState:'merged', live:'11223344'}]}
  const tasks = [task, deployed, {id:'W44',state:'done'}]
  const intake = reconciliation(view,{tasks},[],false)
  assert.equal(intake.topics[0].stage,'proof')
  const result = intake.topics[0].result
  assert.equal(result.summary,'1 on main · 1 deployed')
  assert.equal(result.reference,'W42 #82 merged ab23ab23 · W43 #83 live 11223344 · W44')
  assert.deepEqual(result.outstanding,['No confirmed merge or deployment for W44','Check all 2 requested outcomes'])
  assert.equal(intakeChecks(intake).length,1)
  assert.equal(intakeChecks(intake)[0].results.length,2)
  assert.ok(!JSON.stringify(intakeChecks(intake)).includes('Fix W42'))
  const stale = reconciliation(view,{tasks},[],true)
  assert.equal(stale.topics[0].result,undefined)
  assert.equal(intakeChecks(stale).length,0)
  const dropped = reconciliation(view,{tasks:[task,deployed,{id:'W44',state:'dropped'}]},[],false)
  assert.equal(intakeChecks(dropped)[0].reason,'Dropped match')
  assert.equal(intakeChecks(dropped)[0].results.length,1)
})

test('ambiguous messages keep their exact scope and stale, shared, or unverified PR links stay in review', t => {
  const before = process.env.COORD_TRACKER_REPO
  process.env.COORD_TRACKER_REPO = 'sample/widgets'
  t.after(() => {
    if (before === undefined) delete process.env.COORD_TRACKER_REPO
    else process.env.COORD_TRACKER_REPO = before
  })
  const url = 'https://github.com/sample/widgets/pull/82'
  function review(text,tasks=[task],links=[]) {
    return reviewQueue({suggestions:[],history:[],messages:[{source,id:1,text}]},tasks,links)[0]
  }
  assert.equal(review(url).reason,'context')
  assert.equal(review(url,undefined,[{receipt:1,topic:'earlier'}]).reason,'follow_up')
  assert.equal(review(url,[]).reason,'missing_evidence')
  assert.notEqual(review(url,[task,{...task,id:'W43'}]).reason,'context')
  assert.notEqual(review(url,[{...task,prs:[{...task.prs[0], mergedSha:null}]}]).reason,'context')
  assert.notEqual(review(url.replace('sample','other')).reason,'context')
  assert.notEqual(review('Fix '+url).reason,'context')
  assert.match(review('#82: fix A and B',[{...task,state:'dropped'}]).action,/W42 was dropped/)
  assert.match(review('Stop #82').action,/marked merged/)
  assert.equal(review('Should we automate grouping').draft.kind,'question')
  for (const text of ['Should we deploy now','Should we do this and merge','Approve #82']) {
    assert.equal(review(text).draft,undefined)
  }
})

test('a real coordinator can report a current check once, and a new merge or deployment resurfaces it', async t => {
  const db = database(t)
  const agent = randomUUID()
  const path = db + '.id'
  writeFileSync(path,agent)
  const binding = prepareHandoff(db,{path,server:'srv_test',pinned:[]},cli)
  const mcp = await connect(t,db,'--coordinator',binding.session,String(binding.generation))
  const {checkpoint} = body(await mcp.call('coord_read',{workflow:'resume'}))
  body(await mcp.call('coord_write',{workflow:'ready',input:{checkpoint}}))
  const invoke = (cmd,input) => run(cli,[db,cmd],input)
  invoke('sync',{source,state:'idle',observed_at:100,epoch:'1',after:0,through:1,messages:[{seq:1,text:'Fix W42'}]})
  const {source: origin, ...request} = snapshot.suggestions[0]
  invoke('suggest',{source:origin,items:[request]})
  const file = db + '.work'
  const ledger = db + '.briefings.sqlite'
  const tracker = new DatabaseSync(file)
  t.after(() => tracker.close())
  tracker.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
    CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task,merged_sha);
    INSERT INTO tasks(id,title,state) VALUES ('W42','Example','merged');
    INSERT INTO prs(n,state,base,task,merged_sha) VALUES(82,'merged','main','W42','${sha}');`)
  const scan = () => {
    const view = ownerView(db,invoke('board'),file)
    publishChecks(ledger,agent,view.briefing,intakeChecks(view.operations.intake))
    return view.operations.intake.topics[0]
  }
  const feedback = (...args) => JSON.parse(execFileSync(process.execPath,[
    'scripts/answer-feedback.mjs',db+'.answers.sqlite',...args
  ],{encoding:'utf8',env:{...process.env,PASEO_AGENT_ID:agent},stdio:'pipe'}))
  const first = scan()
  assert.equal(first.stage,'proof')
  const {resultRevision} = feedback('checks','message/1').message.topics[0]
  assert.match(resultRevision,/^1@[0-9a-f]{24}$/)
  const report = () => feedback('reported','message/1','example',resultRevision,'result-123','Exact input checked')
  assert.throws(()=>recordReport(ledger,snapshot.suggestions[0],{
    actor:'other',reference:'R',summary:'Incorrect',fingerprint:first.result.fingerprint
  }),/expired/)
  assert.equal(report().saved,1)
  assert.equal(scan().stage,'reported')
  assert.equal(report().saved,0)
  tracker.prepare("UPDATE prs SET merged_sha=?").run('a'.repeat(40))
  const second=scan()
  assert.equal(second.stage,'proof')
  assert.equal(second.report,undefined)
  assert.notEqual(second.result.fingerprint,first.result.fingerprint)
  tracker.exec("UPDATE prs SET live='beef1234'")
  assert.notEqual(scan().result.fingerprint,second.result.fingerprint)
  tracker.exec("UPDATE tasks SET state='dropped'")
  assert.equal(scan().stage,'dropped')
  assert.deepEqual(invoke('board').requests,[])
})

test('a current train or worker can suggest a task without claiming any part of a message', () => {
  const title = 'Dispatch v5'
  const train = { ...task, title, state:'building' }
  const worker = { id:'W56', state:'review', agent:{label:'QA82',status:'running'} }
  const releasePlan = {trains:[{id:train.id,title}]}
  function review(text, tasks = [train,worker], plan = releasePlan, stale = false) {
    const view = {messages:[{id:3,source,text}],suggestions:[],history:[]}
    const result = reconciliation(view,{tasks,releasePlan:plan},[],stale)
    assert.equal(result.unresolved,1)
    assert.deepEqual(result.topics,[])
    assert.deepEqual(result.remaining[0].related,[])
    return result.remaining[0]
  }
  const row = review('Dispatch v5 needs screenshots and a benchmark')
  assert.equal(row.reason,'multiple')
  assert.equal(row.candidate,'W42')
  assert.match(row.action,/Possible W42 \(feature train\)/)
  assert.equal(review('QA82 still waiting').candidate,'W56')
  for (const text of ['QA820 stalled', 'Dispatch v50', 'Dispatch v5.2', 'QA82 on Dispatch v5',
      'https://example.org/QA82', '"Dispatch v5"', 'Dispatch v5 token=private', 'Approve Dispatch v5',
      'Hold Dispatch v5']) assert.equal(review(text).candidate,undefined,text)
  const relay = {messages:[{id:3,source,text:'[runner24-watch] Dispatch v5'}],suggestions:[],history:[]}
  const [ignored] = reviewQueue(relay,[train],[],releasePlan)
  assert.equal(ignored.reason,'relay')
  assert.equal(ignored.candidate,undefined)
  assert.equal(review(title,[train,{...train,id:'W43'}],{trains:[...releasePlan.trains,{id:'W43',title}]}).candidate,undefined)
  assert.equal(review(title,[train],{...releasePlan,overlap:true}).candidate,undefined)
  assert.equal(review(title,[train],releasePlan,true).candidate,undefined)
  assert.equal(review(title,[{...train,state:'dropped'}]).candidate,undefined)
  assert.equal(review('QA82',[worker,{...worker,id:'W43'}]).candidate,undefined)
  assert.equal(review('QA82',[{...worker,state:'done'}]).candidate,undefined)
  assert.equal(review('QA82',[{...worker,agent:{label:'QA82',status:'idle'}}]).candidate,undefined)
})

test('an adjacent, single reference helps a status question only in the same session', () => {
  function review(text, previous = {}, tasks = [task]) {
    const messages = [{id:2,source,text},{id:1,source,text:'#82',...previous}]
    const result = reconciliation({messages,suggestions:[],history:[]},{tasks},[],false)
    return result.remaining.find(row => row.receipt === 2)
  }
  const status = review('Status?')
  assert.equal(status.label,'Status question')
  assert.equal(status.candidate,'W42')
  assert.match(status.action,/previous message #1/)
  assert.deepEqual(status.related,[])
  assert.equal(review('ETA?',{text:'W42'}).candidate,'W42')
  for (const previous of [{source:'elsewhere'},{id:0},{text:'#82 and #83'},{text:'Try #82'},{text:'[runner24-watch] #82'}])
    assert.equal(review('Status?',previous).candidate,undefined)
  assert.equal(review('Status?',{},[task,{...task,id:'W43'}]).candidate,undefined)
  assert.equal(review('Status? Also fix it').reason,'multiple')
  assert.equal(review('Did it not get blocked?').reason,'status')
  assert.equal(review('Merged').label,'Status report')
  for (const text of ['Yes','Go!','Approved']) {
    const response = review(text)
    assert.equal(response.reason,'approval')
    assert.equal(response.candidate,undefined)
    assert.match(response.action,/no authority/)
  }
  assert.equal(review('Go back').reason,'ambiguous')
  assert.equal(review('A separate thought').candidate,undefined)
})

test('moving linked tasks from merged to live does not re-raise seen message checks, while new commit or task evidence does', async t => {
  const { checkList, notifyChecks } = await import('../scripts/check-digest.mjs')
  const ledger = database(t)
  const sent = []
  const send = async (_, text) => sent.push(text)
  const now = 1800000000000
  const view = {
    history: [],
    messages: [
      { id: 1, source, text: 'Fix W42' },
      { id: 2, source, text: 'Stop #82' }
    ],
    suggestions: [{
      source, key: 'example', revision: 1, kind: 'request', title: 'Fix W42',
      related: ['W42'], outcomes: ['Fix W42'], evidence: [{ quote: 'Fix W42', receipt: 1, role: 'ask' }]
    }]
  }
  const publish = (at, tasks, viewSnapshot = view) => {
    const intake = reconciliation(viewSnapshot, { tasks }, [], false)
    publishChecks(ledger, 'main', { latest: { readAt: at, coordinatorChecks: [] }, tasks }, intakeChecks(intake))
    return checkList(ledger, { now: at })
  }
  const merged = [{ id: 'W42', state: 'merged', prs: [{ n: 82, rawState: 'merged', base: 'main', mergedSha: sha, live: '' }] }]
  const first = publish(now, merged)
  assert.deepEqual(first.groups, { 'Check result': ['message/1'], 'Possible change of scope': ['message/2'] })
  await notifyChecks(ledger, 'main', send, now)
  checkList(ledger, { now, seen: first.version })
  assert.equal(sent.length, 1)

  // Deploy moves W42 merged -> live and tags PR #82 with live sha: no re-raise, no new wake.
  const deployed = [{ id: 'W42', state: 'live', prs: [{ n: 82, rawState: 'merged', base: 'main', mergedSha: sha, live: '36bc962a' }] }]
  const afterDeploy = publish(now + 3600000, deployed)
  assert.equal(afterDeploy.changed, 0)
  assert.deepEqual(afterDeploy.groups, {})
  await notifyChecks(ledger, 'main', send, now + 3600000)
  assert.equal(sent.length, 1)
  assert.match(checkList(ledger, { now: now + 3600000, task: 'message/1' }).results[0].reference, /live 36bc962a/)
  assert.match(checkList(ledger, { now: now + 3600000, task: 'message/2' }).action, /marked live/)

  // A new merged commit DOES re-raise message/1.
  const newCommit = [{ id: 'W42', state: 'live', prs: [{ n: 82, rawState: 'merged', base: 'main', mergedSha: 'b'.repeat(40), live: '36bc962a' }] }]
  const afterCommit = publish(now + 3601000, newCommit)
  assert.deepEqual(afterCommit.groups, { 'Check result': ['message/1'] })
  checkList(ledger, { now: now + 3601000, seen: afterCommit.version })

  // A new linked task DOES re-raise message/1.
  const withSecondTask = structuredClone(view)
  withSecondTask.suggestions[0].related.push('W43')
  const twoTasks = [...newCommit, { id: 'W43', state: 'live', prs: [{ n: 83, rawState: 'merged', base: 'main', mergedSha: sha, live: '36bc962a' }] }]
  const afterNewTask = publish(now + 3602000, twoTasks, withSecondTask)
  assert.deepEqual(afterNewTask.groups, { 'Check result': ['message/1'] })
})
