import test from 'node:test'
import assert from 'node:assert/strict'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import { execFileSync } from 'node:child_process'
import { writeFileSync } from 'node:fs'
import { cli, database, run } from './mcp-fixture.mjs'
import { intakeCycle, intakeReview } from '../scripts/intake-cycle.mjs'
import { followUps } from '../scripts/follow-ups.mjs'

const source = 'paseo/srv_demo/session'
function fixture(t) {
  const db = database(t)
  const invoke = (cmd, input) => run(cli, [db, cmd], input)
  const workboard = db + '.work'
  const tracker = new DatabaseSync(workboard)
  tracker.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
    CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task);
    INSERT INTO tasks(id,title,state) VALUES ('W42','ERP-99 Profile','building'),('W43','Logs','done');
    INSERT INTO prs(n,state,task) VALUES(215,'open','W42');`)
  tracker.close()
  const add = (messages, name = source, after = 0) =>
    invoke('sync', {
      source: name,
      state: 'idle',
      observed_at: 100 + after,
      epoch: 'x',
      after,
      through: after + messages.length,
      messages: messages.map((text, i) => ({ seq: i + 1 + after, text }))
    })
  const cycle = (overrides) => intakeCycle({ db, cli, workboard, ...overrides })
  return { invoke, db, add, cycle, board: () => invoke('board') }
}

test('exact references produce private replayable suggestions and preserve every pending receipt', (t) => {
  const { add, board, cycle, invoke } = fixture(t)
  add(['Please fix W42', 'What happened to W43?', 'Compare checkout previews.'])
  add(['Review #215'], 'owner/b')
  add(['Test ERP-99'], 'owner/c')
  const result = cycle()
  assert.deepEqual(result, {
    pending: 5,
    covered: 5,
    saved: 5,
    unresolved: 0,
    relays: 0,
    context: 0,
    deferred: 0,
    failed: false
  })
  const snapshot = board()
  assert.deepEqual(snapshot.requests, [])
  assert.equal(snapshot.messages.length, 5)
  const proposals = snapshot.suggestions.sort((a, b) => a.evidence[0].receipt - b.evidence[0].receipt)
  assert.deepEqual(
    proposals.map((s) => s.related),
    [['W42'], ['W43'], [], ['W42'], ['W42']]
  )
  assert.equal(proposals[1].kind, 'question')
  assert.deepEqual(proposals[2].outcomes, ['Compare checkout previews.'])
  assert.deepEqual(proposals[0].evidence, [{ receipt: 1, quote: 'Please fix W42', role: 'ask' }])
  assert.equal(invoke('status').pending, 5)
  assert.equal(cycle().saved, 0)
  assert.deepEqual(board().suggestions, snapshot.suggestions)
  assert.deepEqual(intakeReview(snapshot, []), [])
})

test('separate relays, ambiguous replies, multiple asks, unknown tasks and follow-ups without deciding them', (t) => {
  const { add, board, cycle } = fixture(t)
  add([
    'Fix W42',
    '[runner24-watch] Fix W42',
    'ok',
    'Design mockups and compare benchmarks',
    'Review W404',
    'Where is the test evidence?',
    'Check W42',
    'Review W42',
    'Approve the merge.',
    'Update token=private',
    'Fix W42 and W43'
  ])
  const result = cycle()
  assert.equal(result.saved, 1)
  assert.equal(result.relays, 1)
  assert.equal(result.unresolved, 9)
  assert.ok(!JSON.stringify(result).includes('private'))
  const snap = board()
  const tasks = [
    { id: 'W42', prs: [] },
    { id: 'W43', prs: [] }
  ]
  const rows = intakeReview(snap, tasks, followUps(snap, tasks)).sort((a, b) => a.receipt - b.receipt)
  assert.deepEqual(
    rows.map((r) => r.reason),
    [
      'relay',
      'approval',
      'multiple',
      'missing_evidence',
      'missing_evidence',
      'follow_up',
      'follow_up',
      'approval',
      'ambiguous',
      'multiple'
    ]
  )
  assert.deepEqual(rows.at(-1).related, ['W42', 'W43'])
  assert.ok(rows.every((r) => r.action && !r.action.includes('private')))
  assert.equal(cycle().saved, 0)
  assert.equal(board().requests.length, 0)
})

test('owner edits win and partially interpreted text stays in review', (t) => {
  const { add, board, cycle, invoke } = fixture(t)
  add(['Fix the launch page', 'Review the remaining changes'])
  assert.equal(cycle().saved, 2)
  const { source: name, ...prior } = board().suggestions.find((s) => s.evidence[0].receipt === 2)
  invoke('suggest', {
    source: name,
    items: [
      {
        ...prior,
        revision: 2,
        title: 'Owner wording',
        evidence: [{ receipt: 2, role: 'ask', quote: 'remaining changes' }]
      }
    ]
  })
  invoke('resolve', {
    actor: 'owner',
    receipt: 1,
    expected_version: 0,
    change_id: 'c1',
    parts: [{ kind: 'no_work', passage: 'Fix', reason: 'typo' }]
  })
  assert.equal(cycle().saved, 0)
  const current = board()
  assert.deepEqual(
    current.suggestions.map((s) => s.title),
    ['Owner wording']
  )
  assert.deepEqual(
    intakeReview(current, []).map((r) => r.reason),
    ['review', 'review']
  )
  assert.deepEqual(current.requests, [])
})

test('a lost save reply replays through Rust, and a missing tracker defers the unknown link', (t) => {
  const { db, add, board, cycle } = fixture(t)
  add(['Check a private fixture', 'Fix W42'])
  const shim = db + '.sh'
  writeFileSync(shim, '#!/bin/sh\n"' + cli + '" "$@" || exit 1\n[ "$2" != suggest ]\n', { mode: 0o700 })
  const result = cycle({ cli: shim, workboard: db + '.absent' })
  assert.equal(result.failed, true)
  assert.equal(result.saved, 0)
  assert.equal(result.deferred, 1)
  assert.equal(board().suggestions.length, 1)
  assert.equal(cycle().saved, 1)
  assert.equal(cycle().saved, 0)
  assert.equal(board().suggestions.length, 2)
  assert.equal(cycle({ cli: db + '.missing' }).failed, true)
})

test('a backlog of 1400 receipts drains in bounded batches without creating work', (t) => {
  const { add, board, cycle } = fixture(t)
  for (let after = 0; after < 1400; after += 200) {
    add(
      Array.from({ length: 200 }, (_, i) => (after + i < 60 ? 'Review item' + i : 'ok')),
      source,
      after
    )
  }
  const first = cycle()
  assert.equal(first.saved, 48)
  assert.equal(first.deferred, 12)
  assert.equal(cycle().saved, 12)
  assert.equal(cycle().saved, 0)
  assert.equal(board().messages.length, 1400)
  assert.deepEqual(board().requests, [])
})

test('a coordinator replacement gets an earlier session lead without copying work into the new source', (t) => {
  const { add, cycle, board } = fixture(t)
  const current = 'paseo/srv_demo/current'
  add(['Fix W42'])
  assert.equal(cycle().saved, 1)
  add(['Check W42'], current)
  const selection = { coordinator: current, targets: [{ source: current }], missing: false }
  const result = cycle({ selection })
  assert.equal(result.saved, 0)
  assert.equal(result.unresolved, 1)
  assert.deepEqual(
    board().suggestions.map((s) => s.source),
    [source]
  )
  add(['Check W42'], 'paseo/srv_other/session')
  assert.equal(cycle({ selection }).saved, 1)
})

test('conflicting earlier topics cannot become a third suggestion', (t) => {
  const { add, invoke, cycle, board } = fixture(t)
  add(['Fix W42', 'Test W42', 'Review W42'])
  const items = ['Fix W42', 'Test W42'].map((title, i) => ({
    title,
    key: 'manual-' + i,
    kind: 'request',
    revision: 1,
    outcomes: [title],
    related: ['W42'],
    evidence: [{ receipt: i + 1, quote: title, role: 'ask' }]
  }))
  invoke('suggest', { source, items })
  assert.equal(cycle().saved, 0)
  assert.deepEqual(
    intakeReview(board(), [{ id: 'W42', prs: [] }]).map((r) => r.reason),
    ['ambiguous']
  )
})

test('a deliberate pending disposition never blocks a later ask in the same source', (t) => {
  const { add, invoke, cycle, board } = fixture(t)
  add(['Review W42', 'Update the layout'])
  invoke('resolve', {
    actor: 'owner',
    receipt: 1,
    expected_version: 0,
    change_id: 'later',
    parts: [{ kind: 'pending', passage: 'Review W42' }]
  })
  const result = cycle()
  assert.equal(result.failed, false)
  assert.equal(result.saved, 1)
  assert.deepEqual(
    board().suggestions.map((s) => s.title),
    ['Update the layout']
  )
  assert.equal(cycle().saved, 0)
})

test('a single catch-up cycle leaves a cross-session follow-up pending even when both messages just arrived', (t) => {
  const { add, cycle, board } = fixture(t)
  const current = 'paseo/srv_demo/replacement'
  add(['Check W42'])
  add(['Review W42'], current)
  const selection = { coordinator: current, targets: [{ source: current }], missing: false }
  assert.equal(cycle({ selection }).saved, 1)
  assert.equal(cycle({ selection }).saved, 0)
  assert.deepEqual(
    board().suggestions.map((s) => s.source),
    [source]
  )
})

test('the recurring monitor drafts new asks once and prints counts without owner text', (t) => {
  const { db, add, board } = fixture(t)
  add(['Fix the private dashboard'])
  const scan = () => {
    const output = execFileSync(process.execPath, ['scripts/watch', db, '--once'], {
      encoding: 'utf8',
      env: { PATH: process.env.PATH, COORD_BIN: cli },
      timeout: 15000
    })
    assert.ok(!output.includes('private dashboard'))
    return JSON.parse(output).intake
  }
  assert.equal(scan().saved, 1)
  assert.equal(scan().saved, 0)
  add(['Please check the benchmark'], source, 1)
  assert.equal(scan().saved, 1)
  assert.equal(board().suggestions.length, 2)
  assert.deepEqual(board().requests, [])
})

test('Coord steers stay visible as relays and cannot inflate owner requests', (t) => {
  const f = fixture(t)
  f.add([
    '[Coord alpha · owner decisions] legacy',
    '[Coord · owner decisions] Data only.',
    '[Coord alpha] 2 overdue workboard checks. Read checks.',
    'Please check W42'
  ])
  const result = f.cycle()
  assert.equal(result.relays, 3)
  assert.equal(result.saved, 1)
  assert.equal(f.board().messages.length, 4)
  assert.equal(f.board().suggestions[0].evidence[0].receipt, 4)
})

test('work cards link pending messages by exact unique references without granting scope', async (t) => {
  const { workReferences } = await import('../scripts/intake-review.mjs')
  const f = fixture(t)
  f.add(['Please check W42', 'Look at #215', 'Is ERP-99 ready?', '[Coord · owner decisions] W42'])
  f.cycle()
  const snapshot = f.board()
  const tasks = [
    { id: 'W42', title: 'ERP-99', prs: [{ n: 215 }] },
    { id: 'W52', title: 'ERP-99' }
  ]
  assert.deepEqual(workReferences(snapshot, [tasks[0]]), { W42: [3, 2, 1] })
  assert.deepEqual(workReferences(snapshot, tasks), { W42: [2, 1] })
  const proposal = { related: ['W52'], evidence: [{ receipt: 3 }, { receipt: 4 }] }
  assert.deepEqual(workReferences({ ...snapshot, suggestions: [proposal] }, tasks), { W42: [2, 1], W52: [3] })
  assert.deepEqual(workReferences(snapshot, [{ ...tasks[0], state: 'missing' }]), {})
  assert.equal(snapshot.requests.length, 0)
  assert.equal(snapshot.work.length, 0)
})

test('multiple exact passages can account for one message without losing a remaining ask', (t) => {
  const { add, invoke, cycle, board } = fixture(t)
  const cases = ['Fix A.\nTest B.', 'Fix A. Test B. Send evidence.', 'Fix A. Fix A.', 'Fix A. Test B.']
  add(cases)
  const evidence = (receipt, quote) => ({ receipt, quote, role: 'ask' })
  invoke('suggest', {
    source,
    items: [
      {
        key: 'fix',
        revision: 1,
        kind: 'request',
        title: 'Fix A',
        outcomes: ['A'],
        evidence: [1, 2, 3, 4].map((id) => evidence(id, 'Fix A.'))
      },
      {
        key: 'test',
        revision: 1,
        kind: 'request',
        title: 'Test B',
        outcomes: ['B'],
        evidence: [evidence(1, 'Test B.'), evidence(2, 'Test B.'), evidence(4, 'A. Test B.')]
      }
    ]
  })
  assert.equal(cycle().covered, 2)
  assert.deepEqual(
    intakeReview(board(), [])
      .map((r) => r.receipt)
      .sort(),
    [2, 3]
  )
  assert.equal(cycle().saved, 0)
  assert.equal(board().requests.length, 0)
})

test('lookup includes older closed matches and keeps collisions ambiguous before board filtering', (t) => {
  const { db, add, cycle, board } = fixture(t)
  const work = new DatabaseSync(db + '.work')
  work.exec(`UPDATE tasks SET title='ERP-99 Older profile' WHERE id='W43';
    INSERT INTO prs(n,state,task) VALUES(216,'merged','W43')`)
  work.close()
  add(['Review #216', 'Check ERP-99'])
  assert.equal(cycle().saved, 1)
  assert.deepEqual(
    board().suggestions.map((s) => s.related),
    [['W43']]
  )
  assert.equal(cycle().unresolved, 1)
})

test('reconciliation routes gaps, separates stale and dropped matches and never infers proof', async (t) => {
  const { reconciliation, intakeChecks } = await import('../scripts/reconciliation.mjs')
  const { add, board, cycle } = fixture(t)
  add(['Fix W42', 'Compare checkout previews.', 'And this?', '[mac-permit] Allow it'])
  cycle()
  const snapshot = board()
  const briefing = { tasks: [{ id: 'W42', state: 'building' }] }
  const view = () => reconciliation(snapshot, briefing, [], false)
  const tracked = () => view().topics.find((row) => row.receipt === 1)
  assert.equal(tracked().stage, 'tracked')
  assert.equal(view().relays, 1)
  assert.deepEqual(
    view().remaining.map((row) => row.receipt),
    [3]
  )
  assert.deepEqual(
    intakeChecks(view()).map((row) => row.id),
    ['message/2', 'message/3']
  )
  briefing.tasks[0].state = 'merged'
  assert.equal(tracked().stage, 'proof')
  assert.equal(
    reconciliation(snapshot, briefing, [], true).topics.find((row) => row.receipt === 1).stage,
    'unavailable'
  )
  briefing.tasks[0].state = 'dropped'
  assert.equal(intakeChecks(view())[0].reason, 'Dropped match')
  briefing.tasks = []
  assert.equal(tracked().stage, 'missing')
  assert.equal(board().requests.length, 0)
  assert.equal(board().work.length, 0)
})

test('two unmatched asks from one message share a check and revising either resurfaces it', async () => {
  const { intakeChecks } = await import('../scripts/reconciliation.mjs')
  const topic = { source, key: 'first', receipt: 1, stage: 'unmatched', revision: 1 }
  const next = { ...topic, key: 'second', stage: 'dropped' }
  const report = (...topics) => intakeChecks({ topics, remaining: [] })
  const initial = report(topic, next)
  assert.equal(initial.length, 1)
  assert.equal(initial[0].reason, 'Dropped match')
  assert.deepEqual(report(next, topic), initial)
  assert.notEqual(report({ ...topic, revision: 2 }, next)[0].revision, initial[0].revision)
  assert.ok(!JSON.stringify(initial).includes(source))
})

test('message alerts name the dropped task before its live siblings and retain every gap', async () => {
  const { reconciliation, intakeChecks } = await import('../scripts/reconciliation.mjs')
  const snapshot = {
    history: [], messages: [{ id: 9, source, text: 'Check costs' }],
    suggestions: [{ source, kind: 'request', key: 'costs', revision: 1, related: ['W8', 'W4', 'W5'],
      evidence: [{ receipt: 9, quote: 'Check costs' }] }]
  }
  const briefing = { tasks: [{ id: 'W8', state: 'live' }, { id: 'W4', state: 'dropped' }] }
  const [alert] = intakeChecks(reconciliation(snapshot, briefing, [], false))
  assert.equal(alert.reason, 'Dropped match')
  assert.match(alert.action, /W4.*dropped/i)
  assert.match(alert.action, /W5.*missing/i)
  assert.doesNotMatch(alert.action, /W8/)
  briefing.tasks[1].state = 'planned'
  assert.equal(intakeChecks(reconciliation(snapshot, briefing, [], false))[0].reason, 'Missing work link')
  briefing.tasks.push({id:'W5',state:'building'})
  assert.deepEqual(intakeChecks(reconciliation(snapshot, briefing, [], false)), [])
})

test('review separates incidental context from approvals, steering and substantive asks without resolving text', async (t) => {
  const { reconciliation, intakeChecks } = await import('../scripts/reconciliation.mjs')
  const { add, cycle, board } = fixture(t)
  const link = 'https://example.invalid/Mockup?token=private'
  const error = '[genui] Your last reply has ```ui blocks the user sees as errors:\nBlock 1: The block does not compile.'
  const texts = [
    link, link, '/ce-handoff', error, 'Go ahead.', 'Please pause W42', 'Could you fix the hotel card?',
    '/ce-handoff then fix the report', error + '\nReview W42', link + ' Fix W42', 'yes, but only after review',
    'Can you do it?', link.toLowerCase(), '[genui] Fix the render failure'
  ]
  add(texts)
  add([link], 'owner/b')
  const result = cycle()
  assert.equal(result.context, 3)
  assert.equal(result.unresolved, 11)
  assert.equal(result.saved, 1)
  const snapshot = board()
  assert.deepEqual(snapshot.messages.map(m => m.text).reverse(), [...texts, link])
  assert.deepEqual(snapshot.suggestions.map(s => s.evidence), [[{ receipt: 7, role: 'ask', quote: texts[6] }]])
  const view = reconciliation(snapshot, { tasks: [{ id: 'W42', state: 'building' }] }, [], false)
  const checks = intakeChecks(view)
  assert.equal(view.unresolved, 11)
  assert.equal(view.gapCount, 1)
  assert.deepEqual(view.context.map(r => r.receipt).sort(), [2, 3, 4])
  assert.match(view.context.find(r => r.receipt === 2).action, /#1\b/)
  assert.equal(view.remaining.find(r => r.receipt === 5).reason, 'approval')
  assert.equal(view.remaining.find(r => r.receipt === 6).reason, 'steering')
  assert.deepEqual(view.remaining.find(r => r.receipt === 6).related, ['W42'])
  assert.deepEqual(checks.map(r => Number(r.id.slice(8))).sort((a, b) => a - b), [
    1, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15
  ])
  assert.doesNotMatch(JSON.stringify([result, checks, view.context]), /private|example.invalid/)
  assert.equal(cycle().saved, 0)
  assert.deepEqual(board().requests, [])
  assert.deepEqual(board().work, [])
})

test('context cues cannot suppress an instruction or an explicit pending decision', () => {
  const error = '[genui] Your last reply has ```ui blocks the user sees as errors: Block 1: The block does not compile'
  const messages = [
    { id: 1, source, text: error + ', please investigate' },
    { id: 2, source, text: '/ce-handoff', reviewed: true },
    { id: 3, source, text: 'OK, stop the rollout' }
  ]
  const rows = intakeReview({ messages, history: [], suggestions: [] }, [])
  assert.deepEqual(rows.map(row => row.reason), ['multiple', 'review', 'steering'])
})

test('partial coverage keeps a tracker gap and the remaining message visible together', async (t) => {
  const { reconciliation, intakeChecks } = await import('../scripts/reconciliation.mjs')
  const { operations } = await import('../scripts/operations.mjs')
  const snapshot = {
    history: [], messages: [{ id: 1, source, text: 'Check W42. Go ahead.' }],
    suggestions: [{ source, kind: 'request', key: 'test', revision: 1, related: ['W42'],
      evidence: [{ receipt: 1, quote: 'Check W42.' }] }]
  }
  const briefing = { tasks: [{ id: 'W42', state: 'dropped' }] }
  const view = reconciliation(snapshot, briefing, [], false)
  assert.equal(view.unresolved, 1)
  assert.equal(view.gapCount, 1)
  const [alert] = intakeChecks(view)
  assert.equal(alert.reason, 'Dropped match')
  assert.match(alert.action, /W42 dropped/)
  assert.match(alert.action, /outside the quoted passage/)
  const owner = operations(database(t), snapshot, { ...briefing, modified: Date.now() }, [])
  assert.deepEqual(owner.alerts.filter(row => row.id === '#1').map(row => row.kind), [
    'message review', 'suggested requests'
  ])
  const stale = reconciliation(snapshot, briefing, [], true)
  assert.equal(stale.unresolved, 1)
  assert.equal(stale.gapCount, 0)
  assert.equal(stale.topics[0].stage, 'unavailable')
})

test('an existing unlinked request gains an advisory match only from fresh, unique evidence', async () => {
  const { reconciliation, intakeChecks } = await import('../scripts/reconciliation.mjs')
  const task = {id:'W42',state:'done',prs:[{n:31}]}
  const view = (text, tasks=[task], stale=false) => {
    const item = {kind:'request', source, key:'k', revision:1, related:[], evidence:[{receipt:8,quote:text}]}
    const result = reconciliation({history:[],messages:[{id:8,source,text}],suggestions:[item]}, {tasks}, [], stale)
    assert.deepEqual(item.related, [])
    assert.equal(result.gapCount, 1)
    return result
  }
  const result = view('Fix #31')
  assert.equal(result.topics[0].candidate, 'W42')
  assert.equal(result.topics[0].stage,'unmatched')
  assert.match(intakeChecks(result)[0].action, /W42/)
  assert.equal(view('Fix #31',[task],true).topics[0].candidate, undefined)
  assert.equal(view('Fix #31',[task,{...task,id:'W43'}]).topics[0].candidate, undefined)
  assert.equal(view('Fix #31',[task,{...task,id:'W43',state:'dropped'}]).topics[0].candidate, undefined)
  assert.equal(view('Fix W42/W43').topics[0].candidate, undefined)
  assert.equal(view('Fix #31 and test W99').topics[0].candidate, undefined)
  assert.equal(view('Fix #31',[{...task,state:'dropped'}]).topics[0].candidate,undefined)
})
test('missing or stale sources cannot draft a work link, and a slash never discards a second outcome', t => {
  const {db,add,cycle,board}=fixture(t)
  add(['Fix W42/W43','Check #215/#123','Fix W42'])
  assert.equal(cycle({now:Date.now()+3600000}).saved,0)
  assert.equal(cycle().saved,1)
  assert.deepEqual(board().suggestions.map(s=>s.title),['Fix W42'])
})
test('only exact handoff invocations are context, even with a conversation lead', () => {
  const commands=['/compound-engineering:ce-handoff','/ce-handoff resume /tmp/compound-engineering-123/ce-handoff/project/notes.md']
  const messages=[...commands,...commands.map(c=>c+' then check W42')].map((text,i)=>({text,id:i+1,source}))
  const rows=intakeReview({messages,history:[],suggestions:[]},[],[{receipt:1,topic:'k'}])
  assert.deepEqual(rows.filter(r=>r.reason==='context').map(r=>r.receipt),[1,2])
  assert.equal(rows.length,4)
})

test('an exact single ask follows active evidence without rewriting the receipt, even across restarts', async t => {
  const { ownerView } = await import('../scripts/board.mjs')
  const { intakeChecks } = await import('../scripts/reconciliation.mjs')
  const { db, add, invoke, board } = fixture(t)
  add(['Fix #215'])
  const item = {key:'ask',revision:1,kind:'request',title:'Fix #215',outcomes:['Fix #215'],related:[],
    evidence:[{receipt:1,role:'ask',quote:'Fix #215'}]}
  invoke('suggest', {source,items:[item]})
  const original = board()
  const view = () => ownerView(db,board(),db+'.work')
  const snapshot = view()
  assert.equal(snapshot.operations.intake.topics[0].automatic,'W42')
  assert.equal(snapshot.briefing.latest.unmatched,0)
  assert.equal(snapshot.operations.intake.gapCount,0)
  assert.deepEqual(intakeChecks(snapshot.operations.intake),[])
  const tracker = new DatabaseSync(db+'.work')
  try {
    tracker.exec("UPDATE tasks SET state='waiting' WHERE id='W42'")
    assert.equal(view().operations.intake.topics[0].stage,'waiting')
    tracker.exec("INSERT INTO prs(n,state,task) VALUES(215,'open','W43')")
    const collision = view()
    assert.equal(collision.operations.intake.topics[0].automatic,undefined)
    assert.equal(collision.briefing.latest.unmatched,1)
    assert.deepEqual(intakeChecks(collision.operations.intake).map(c=>c.id),['message/1'])
    tracker.exec("DELETE FROM prs WHERE task='W43'")
    assert.equal(view().operations.intake.topics[0].automatic,'W42')
    tracker.exec("UPDATE tasks SET state='done' WHERE id='W42'")
    assert.equal(view().operations.intake.topics[0].stage,'unmatched')
  } finally { tracker.close() }
  assert.deepEqual(board().suggestions,original.suggestions)
  assert.deepEqual(board().requests,[])
  assert.deepEqual(board().work,[])
})

test('automatic tracking rejects a second obligation, a stale feed, an amendment and a reported revision', async () => {
  const { reconciliation } = await import('../scripts/reconciliation.mjs')
  const message = {id:7,source,text:'Fix W42'}
  const item = {key:'ask',revision:1,source,kind:'request',title:'Fix W42',outcomes:['Fix W42'],related:[],
    evidence:[{receipt:7,role:'ask',quote:message.text}]}
  const reports = [{source,key:'ask',revision:1,summary:'Reported'}]
  const view = (items,stale=false,overrides={}) => reconciliation(
    {messages:[message],history:[],suggestions:items}, {tasks:[{id:'W42',state:'building'}],...overrides},[],stale).topics[0]
  assert.equal(view([item]).automatic,'W42')
  assert.equal(view([item],true).automatic,undefined)
  assert.equal(view([item,{...item,key:'second'}]).automatic,undefined)
  assert.equal(view([{...item,outcomes:['Fix W42','Check cost']}]).automatic,undefined)
  assert.equal(view([{...item,evidence:[{...item.evidence[0],role:'amendment'}]}]).automatic,undefined)
  assert.equal(view([item],false,{reports}).stage,'reported')
  assert.equal(view([item],false,{reports}).automatic,undefined)
})

test('machine diagnostics stay separate from requests even with a wording match', () => {
  const diagnostic = [
    '[genui] Your last reply has ' + String.fromCharCode(96).repeat(3) + 'ui blocks the user sees as errors:',
    'Block 1:', 'The block does not compile:',
    '4:13 error: unexpected character ' + String.fromCharCode(96) + '|' + String.fromCharCode(96),
    'Send the corrected blocks only, using components from the Inline UI reference. Do not explain the fix.'
  ].join('\n')
  const messages = [diagnostic, diagnostic+'\nCheck W42', diagnostic.replace('4:13 error:', 'Review this:')]
    .map((text,i)=>({source,id:i+1,text}))
  const rows = intakeReview({messages,history:[],suggestions:[]},[],[{receipt:1,topic:'render'}])
  assert.deepEqual(rows.filter(r=>r.reason==='context').map(r=>r.receipt), [1])
  assert.equal(rows.length,3)
})
