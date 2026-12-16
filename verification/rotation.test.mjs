import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import { readFileSync, writeFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import test from 'node:test'
import { client, cli, database, run, connect, connectWith, refused, body } from './mcp-fixture.mjs'

const admin = (db, input) => run(cli, [db, 'admin'], input)
const nominate = (db, session, expected) => admin(db, { kind: 'nominate', session, expected })
const coordinator = (t, db, session, generation) => connect(t, db, '--coordinator', session, String(generation))
const resume = async (agent, args = {}) => body(await agent.call('coord_read', { workflow: 'resume', input: args }))
const ready = (agent, view) => agent.call('coord_write', { workflow: 'ready', input: { checkpoint: view.checkpoint } })
const note = { id: 'keyboard-risk', kind: 'risk', text: 'Remember keyboard navigation.' }
const fixture = (name) => JSON.parse(readFileSync('fixtures/' + name + '.json'))
async function take(agent) {
  const view = await resume(agent)
  assert.equal(view.state, 'candidate')
  const result = body(await ready(agent, view))
  assert.equal(result.active.generation, view.generation)
  assert.deepEqual(body(await ready(agent, view)), result)
}

test('handoff fences every old connection even when a session name returns', async (t) => {
  const db = database(t)
  const initial = nominate(db, 'a', 0)
  assert.deepEqual(nominate(db, 'a', 0), initial)
  assert.equal(initial.active, null)
  const a = await coordinator(t, db, 'a', 1)
  assert.deepEqual(a.names, ['coord_read', 'coord_write'])
  refused(await a.call('coord_write', { workflow: 'ready', input: { checkpoint: '' } }))
  refused(await a.call('coord_read', { workflow: 'resume', input: { generation: 3 } }))
  refused(await a.call('coord_write', { workflow: 'note', input: note }))
  await take(a)
  const signal = admin(db, { kind: 'signal', generation: 1, reason: 'compaction' })
  assert.equal(signal.active.reason, 'compaction')
  nominate(db, 'b', 1)
  const b = await coordinator(t, db, 'b', 2)
  const old = await resume(b)
  assert.equal(old.rotation.active.session, 'a')
  refused(await b.call('coord_write', { workflow: 'note', input: note }))
  for (let i = 0; i < 2; i++) assert.equal(body(await a.call('coord_write', { workflow: 'note', input: note })).id, note.id)
  refused(await a.call('coord_write', { workflow: 'note', input: { ...note, text: 'altered' } }))
  refused(await ready(b, old))
  const current = await resume(b)
  assert.equal(current.sections.notes.total, 1)
  assert.equal(current.sections.notes.items[0].text, note.text)
  body(await ready(b, current))
  refused(await a.call('coord_read', { workflow: 'resume' }))
  refused(await a.call('coord_write', { workflow: 'note', input: note }))
  nominate(db, 'a', 2)
  const c = await coordinator(t, db, 'a', 3)
  await take(c)
  refused(await a.call('coord_write', { workflow: 'note', input: { ...note, id: 'stale' } }))
  refused(await b.call('coord_read', { workflow: 'resume' }))
  const wrong = await coordinator(t, db, 'b', 3)
  refused(await wrong.call('coord_read', { workflow: 'resume' }))
  assert.equal((await resume(c)).sections.notes.total, 1)
})

test('30 requests survive process death, amendments, worker retries and pending approvals', async (t) => {
  const db = database(t)
  const call = (cmd, input) => run(cli, [db, cmd], input)
  nominate(db, 'provider-a', 0)
  const old = await coordinator(t, db, 'provider-a', 1)
  await take(old)
  const worker = await connect(t, db, '--reporter', 'design')
  const first = fixture('1-capture')
  for (let i = 1; i <= 30; i++) {
    const text = first.text + ' Project ' + i
    call('capture', { ...first, id: 'e' + i, position: i, text })
    const input = fixture('1-resolve')
    input.parts[0].passage = text
    input.parts[0].title = 'Design ' + i
    call('resolve', { ...input, receipt: i, change_id: 'create' + i })
  }
  const wait = fixture('wait')
  call('track', wait)
  call('track', { kind: 'approve', actor: 'owner', id: wait.id, revision: 1, subject: wait.subject })
  call('track', { ...wait, id: 'board:43', request: 2 })
  call('track', { kind: 'confirm', actor: 'owner', id: 'board:43', repo: wait.repo, prs: [11, 12, 13] })
  for (const pr of [11, 12, 13])
    call('track', { kind: 'observe', actor: 'source', repo: wait.repo, pr, seq: 1, state: 'merged' })
  const dead = once(old.child, 'exit')
  old.child.kill('SIGKILL')
  await dead
  nominate(db, 'provider-b', 1)
  const next = await coordinator(t, db, 'provider-b', 2)
  const before = await resume(next)
  const amend = fixture('3-resolve')
  const passage = amend.parts[0].passage
  call('capture', { ...fixture('3-capture'), id: 'amend', position: 31, text: passage })
  call('resolve', { ...amend, receipt: 31, parts: [amend.parts[0]] })
  refused(await ready(next, before))
  const amended = await resume(next)
  const report = { id: 'submission', position: 1, text: 'Mockups ready for review' }
  body(await worker.call('coord_report', report))
  refused(await ready(next, amended))
  const view = await resume(next)
  assert.ok(Buffer.byteLength(JSON.stringify(view)) < 14000)
  assert.equal(view.sections.requests.total, 30)
  assert.equal(view.sections.reports.items[0].text, report.text)
  assert.equal(view.sections.work.items[0].status, 'scope_changed')
  assert.equal(view.sections.work.items[1].status, 'needs_approval')
  assert.deepEqual(
    view.sections.work.items[1].links.map((link) => link.pr),
    [11, 12, 13]
  )
  const rows = []
  let offset = 0
  do {
    const page = await resume(next, { section: 'requests', offset })
    assert.equal(page.checkpoint, view.checkpoint)
    rows.push(...page.sections.requests.items)
    offset = page.sections.requests.next
  } while (offset !== null)
  assert.deepEqual(
    rows.map((r) => r.id),
    Array.from({ length: 30 }, (_, i) => i + 1)
  )
  assert.equal(rows[0].revision, 2)
  assert.ok(rows[0].missing.includes('Follow-up benchmark'))
  const details = (await resume(next, { section: 'deliverables' })).sections.deliverables.items
  assert.deepEqual(details.find((d) => d.request === 1 && d.name === 'Comparison').criteria, ['Keyboard access'])
  body(await ready(next, view))
  body(await worker.call('coord_report', report))
  assert.equal((await resume(next)).sections.reports.total, 1)
  assert.equal(call('board').requests.length, 30)
  assert.equal(call('board').work.length, 2)
})

test('only the latest nomination can take over and a racing old note cannot disappear', async (t) => {
  const db = database(t)
  nominate(db, 'first', 0)
  const a = await coordinator(t, db, 'first', 1)
  await take(a)
  nominate(db, 'second', 1)
  const b = await coordinator(t, db, 'second', 2)
  const before = await resume(b)
  nominate(db, 'third', 2)
  refused(await ready(b, before))
  const c = await coordinator(t, db, 'third', 3)
  const next = await resume(c)
  const [transfer, write] = await Promise.all([ready(c, next), a.call('coord_write', { workflow: 'note', input: note })])
  if (transfer.error || transfer.result.isError) {
    body(write)
    await take(c)
    assert.equal((await resume(c)).sections.notes.total, 1)
  } else {
    refused(write)
    assert.equal((await resume(c)).sections.notes.total, 0)
  }
  assert.equal(run(cli, [db, 'rotation']).active.generation, 3)
})

if (!process.env.COORD_RELEASE)
  for (const phase of ['before', 'after']) {
    test('process death ' + phase + ' handoff commit leaves one durable answer', async (t) => {
      const db = database(t)
      nominate(db, 'a', 0)
      const a = await coordinator(t, db, 'a', 1)
      await take(a)
      nominate(db, 'b', 1)
      const b = await connectWith(
        t,
        db,
        { COORD_CRASH: 'handoff_' + phase + '_commit' },
        '--coordinator',
        'b',
        '2'
      )
      const view = await resume(b)
      const exited = once(b.child, 'exit')
      await assert.rejects(ready(b, view))
      assert.equal((await exited)[0], 86)
      const status = run(cli, [db, 'rotation'])
      assert.equal(status.active.generation, phase === 'before' ? 1 : 2)
      const recovered = await coordinator(t, db, 'b', 2)
      const now = await resume(recovered)
      body(await ready(recovered, now))
      refused(await a.call('coord_write', { workflow: 'note', input: note }))
    })
  }

test('watch hands off real tracker fields and distinguishes missing data from no work', async (t) => {
  const db = database(t)
  const path = db + '.tracker'
  const tracker = new DatabaseSync(path)
  tracker.exec(`CREATE TABLE tasks(id,title,state,who,"next",waits,eta,touched);
    CREATE TABLE prs(n,state,draft,"merge",checks,base,live,pushed,task);
    INSERT INTO tasks VALUES('W42','Design','building','Luna','Measure','W43',NULL,NULL)`)
  tracker.close()
  const args = ['scripts/watch', db, '--once', '--board', '--workboard', path]
  run(process.execPath, args)
  nominate(db, 'test', 0)
  const candidate = await coordinator(t, db, 'test', 1)
  const view = await resume(candidate)
  assert.equal(view.tracker_available, true)
  assert.equal(view.sections.tracker.items[0].who, 'Luna')
  assert.equal(view.sections.tracker.items[0].minutes_in_status, 0)
  assert.equal(view.sections.tracker.items[0].waits, 'W43')
  const result = spawnSync(process.execPath, [...args.slice(0, -1), path + '.missing'])
  assert.equal(result.status, 1)
  refused(await ready(candidate, view))
  const offline = await resume(candidate)
  assert.equal(offline.tracker_available, false)
  assert.equal(offline.tracker_observed_ms, view.tracker_observed_ms)
  assert.equal(offline.sections.tracker.items[0].id, 'W42')
  assert.equal(admin(db, { kind: 'tracker', observed: view.tracker_observed_ms - 1, tasks: [] }).updated, false)
  assert.equal((await resume(candidate)).sections.tracker.total, 1)
  run(process.execPath, args)
  assert.equal((await resume(candidate)).tracker_available, true)
})

test('Paseo launcher follows selected fresh identity without transferring previous sessions', async (t) => {
  const db = database(t)
  const file = db + '.id'
  const first = '00000000-0000-0000-0000-000000000001'
  const second = '00000000-0000-0000-0000-000000000002'
  const args = ['scripts/coordinator.mjs', db, '--coordinator-file', file, '--coordinator-server', 'srv_demo']
  const opts = (id) => ({ env: { ...process.env, PASEO_AGENT_ID: id, COORD_BIN: cli } })
  const attach = (id) => client(t, spawn(process.execPath, args, opts(id)))
  writeFileSync(file, first)
  assert.equal(spawnSync(process.execPath, args, opts(second)).status, 1)
  const a = await attach(first)
  await take(a)
  assert.equal((await resume(await attach(first))).state, 'active')
  writeFileSync(file, second)
  const b = await attach(second)
  assert.equal((await resume(a)).state, 'active')
  await take(b)
  refused(await a.call('coord_write', { workflow: 'note', input: note }))
  writeFileSync(file, first)
  assert.equal(spawnSync(process.execPath, args, opts(first)).status, 1)
  assert.equal((await resume(b)).generation, 2)
})

test('the age warning precedes hard expiry and never reinstates the old holder', async (t) => {
  const db = database(t)
  nominate(db, 'a', 0)
  const a = await coordinator(t, db, 'a', 1)
  await take(a)
  const clock = new DatabaseSync(db, { timeout: 1500 })
  t.after(() => clock.close())
  clock.exec('UPDATE coordinator_terms SET activated=activated-28801')
  assert.equal((await resume(a)).rotation.active.reason, 'age')
  clock.exec('UPDATE coordinator_terms SET activated=activated-86400')
  refused(await a.call('coord_write', { workflow: 'note', input: note }))
  refused(await a.call('coord_read', { workflow: 'resume' }))
  assert.equal(run(cli, [db, 'rotation']).active.reason, 'expired')
  nominate(db, 'b', 1)
  await take(await coordinator(t, db, 'b', 2))
})

test('large queues are bounded, page without omissions and keep raw owner text private', async (t) => {
  const db = database(t)
  const tasks = Array.from({ length: 120 }, (_, n) => ({
    id: 'T' + n,
    title: 'งานที่ต้องตรวจสอบ'.repeat(3),
    state: 'building',
    who: 'host-' + n,
    next: 'compare results'
  }))
  admin(db, { kind: 'tracker', observed: Date.now(), tasks })
  run(cli, [db, 'capture'], { source: 'owner', id: 'one', position: 1, text: 'PRIVATE_TRANSCRIPT' })
  const worker = await connect(t, db, '--reporter', 'qa')
  body(await worker.call('coord_report', { id: 'large', position: 1, text: 'x'.repeat(64000) }))
  body(await worker.call('coord_report', { id: 'small', position: 2, text: 'Current result' }))
  nominate(db, 'fresh', 0)
  const a = await coordinator(t, db, 'fresh', 1)
  const overview = await resume(a)
  assert.equal(overview.sections.tracker.total, 120)
  assert.equal(overview.sections.pending.total, 1)
  assert.ok(!JSON.stringify(overview).includes('PRIVATE_TRANSCRIPT'))
  const pending = await resume(a, { section: 'pending' })
  assert.deepEqual(pending.sections.pending.items, [{ id: 1, source: 'owner' }])
  const reports = await resume(a, { section: 'reports' })
  assert.equal(reports.sections.reports.items[0].text, 'Current result')
  const more = await resume(a, { section: 'reports', offset: reports.sections.reports.next })
  assert.equal(more.sections.reports.items[0].oversized, true)
  assert.equal(more.sections.reports.items[0].id, 2)
  const ids = []
  let offset = 0
  do {
    const page = await resume(a, { section: 'tracker', offset })
    assert.ok(Buffer.byteLength(JSON.stringify(page)) < 14000)
    ids.push(...page.sections.tracker.items.map((t) => t.id))
    offset = page.sections.tracker.next
  } while (offset !== null)
  assert.deepEqual(
    ids,
    tasks.map((t) => t.id)
  )
  refused(await a.call('coord_read', { workflow: 'resume', input: { section: 'tracker', offset: 121 } }))
  refused(await a.call('coord_read', { workflow: 'resume', input: { section: 'raw' } }))
})

test('coordinator sees late checks beyond page one, time alone cannot invalidate a handoff', async (t) => {
  const db = database(t)
  const now = Date.now()
  const tasks = Array.from({ length: 24 }, (_, i) => ({
    id: 'W' + i,
    state: 'review',
    title: 'Private draft example',
    clock: { since: now - 4 * 3600000 }
  }))
  tasks[23].clock.check = { reason: 'Draft #9', dueAt: now - 3600000 }
  admin(db, { kind: 'tracker', observed: now - 60000, tasks })
  nominate(db, 'new', 0)
  const candidate = await coordinator(t, db, 'new', 1)
  const first = await resume(candidate)
  assert.equal(first.coordinator_checks.oldest[0].minutes_late, 59)
  assert.ok(first.sections.tracker.next < 23)
  admin(db, { kind: 'tracker', observed: now, tasks })
  const second = await resume(candidate)
  assert.equal(first.checkpoint, second.checkpoint)
  const lookup = await resume(candidate, { section: 'tracker', offset: 23 })
  assert.equal(lookup.sections.tracker.items[0].minutes_in_status, 240)
  assert.equal(lookup.sections.tracker.items[0].minutes_late, 60)
  assert.deepEqual(second.coordinator_checks, {
    total: 1,
    oldest: [
      {
        id: 'W23',
        reason: 'Draft #9',
        tracker_offset: 23,
        minutes_late: 60,
        minutes_in_status: 240
      }
    ]
  })
  const status = body(await candidate.call('coord_read', { workflow: 'status' }))
  assert.equal(status.coordinator_checks_due, 1)
  assert.ok(!JSON.stringify(status).includes('Draft #9'))
  assert.equal(body(await ready(candidate, first)).active.generation, 1)
  admin(db, { kind: 'tracker', observed: now + 1, tasks: null })
  assert.equal((await resume(candidate)).coordinator_checks, undefined)
  assert.equal(body(await candidate.call('coord_read', { workflow: 'status' })).coordinator_checks_due, undefined)
})

test('feedback requires the selected Paseo session and an unchanged briefing before accepting handoff', async (t) => {
  const { prepareHandoff } = await import('../scripts/handoff.mjs')
  const db = database(t)
  const path = db + '.id'
  const first = '10000000-0000-0000-0000-000000000001'
  const next = '10000000-0000-0000-0000-000000000002'
  const feedback = (id, ...args) =>
    spawnSync(process.execPath, ['scripts/answer-feedback.mjs', db + '.answers.sqlite', ...args], {
      env: { ...process.env, PASEO_AGENT_ID: id },
      encoding: 'utf8',
      timeout: 13000
    })
  const read = (id, ...args) => {
    const r = feedback(id, ...args)
    assert.equal(r.status, 0, r.stderr)
    return JSON.parse(r.stdout)
  }
  const select = (id) => {
    writeFileSync(path, id, { mode: 0o600 })
    assert.equal(prepareHandoff(db, { path, server: 'srv_test', pinned: [] }, cli).state, 'candidate')
  }
  select(first)
  assert.equal(feedback(next, 'resume').status, 1)
  const overview = read(first, 'resume')
  assert.equal(overview.state, 'candidate')
  assert.equal(overview.counts.pending, 0)
  const { publishChecks } = await import('../scripts/check-digest.mjs')
  const tasks = ['Review', 'Draft #1', 'Draft #2', 'Draft #3', 'CI failed #9'].map((reason, i) => ({
    id: 'W' + i, reason, dueAt: i
  }))
  publishChecks(db + '.briefings.sqlite', first, {
    latest: { readAt: Date.now(), coordinatorChecks: tasks },
    tasks
  })
  const short = read(first, 'resume', 'focus')
  assert.equal(short.overdueOrFlagged, 5)
  assert.deepEqual(short.first[0], ['CI failed #9', ['W4']])
  assert.equal(short.first.length, 4)
  assert.equal(feedback(next, 'resume', 'focus').status, 1)
  assert.equal(feedback(first, 'ready', 'a'.repeat(64)).status, 1)
  assert.equal(read(first, 'resume').state, 'candidate')
  assert.deepEqual(read(first, 'ready', overview.checkpoint), { state: 'active', generation: 1 })
  assert.equal(read(first, 'resume', 'pending', '0').sections.pending.total, 0)
  select(next)
  assert.equal(feedback(first, 'resume').status, 1)
  assert.equal(feedback(next, 'ready', overview.checkpoint).status, 1)
  const current = read(next, 'resume')
  assert.deepEqual(read(next, 'ready', current.checkpoint), { state: 'active', generation: 2 })
  assert.equal(read(next, 'resume').state, 'active')
})

test('only active Main can read one flagged message and a change of coordinator fences the prior reader', async (t) => {
  const db = database(t)
  const path = db + '.id'
  const first = '40000000-0000-0000-0000-000000000001'
  const second = '40000000-0000-0000-0000-000000000002'
  const feedback = (id, ...args) =>
    spawnSync(process.execPath, ['scripts/answer-feedback.mjs', db + '.answers.sqlite', ...args], {
      env: { ...process.env, PASEO_AGENT_ID: id },
      encoding: 'utf8'
    })
  const { prepareHandoff } = await import('../scripts/handoff.mjs')
  const { publishChecks } = await import('../scripts/check-digest.mjs')
  for (const [index, text] of ['Fix the settings panel', 'token=private', 'Unrelated work'].entries()) {
    run(cli, [db, 'capture'], { source: 'owner/test', position: index + 1, id: String(index + 1), text })
  }
  writeFileSync(path, first, { mode: 0o600 })
  prepareHandoff(db, { path, server: 'srv_test', pinned: [] }, cli)
  const scan = { latest: { readAt: Date.now(), coordinatorChecks: [] }, tasks: [] }
  publishChecks(
    db + '.briefings.sqlite',
    first,
    scan,
    [1, 2].map((n) => ({ id: 'message/' + n, reason: 'Unclassified message' }))
  )
  run(cli,[db,'suggest'],{source:'owner/test',items:[{
    key:'settings',revision:1,kind:'request',title:'Fix the settings panel',
    outcomes:['Fix panel'],evidence:[{receipt:1,role:'ask',quote:'Fix the settings panel'}]
  }]})
  const report=(id,rev='1')=>feedback(id,'reported','message/1','settings',rev,'demo-1','Example report')
  assert.notEqual(report(first).status,0)
  const read = (id) => feedback(id, 'checks', 'message/1')
  assert.notEqual(read(first).status, 0)
  const { checkpoint } = JSON.parse(feedback(first, 'resume').stdout)
  assert.equal(feedback(first, 'ready', checkpoint).status, 0)
  const active = read(first)
  assert.equal(active.status, 0, active.stderr)
  assert.equal(JSON.parse(active.stdout).message.text, 'Fix the settings panel')
  assert.doesNotMatch(active.stdout, /Unrelated work/)
  assert.notEqual(report(first,'2').status,0)
  assert.equal(JSON.parse(report(first).stdout).saved,1)
  assert.equal(JSON.parse(report(first).stdout).saved,0)
  assert.equal(run(cli,[db,'board']).requests.length,0)
  const sensitive = feedback(first, 'checks', 'message/2')
  assert.equal(sensitive.status, 0, sensitive.stderr)
  assert.doesNotMatch(sensitive.stdout, /private/)
  assert.notEqual(feedback(first, 'checks', 'message/3').status, 0)
  assert.notEqual(read(second).status, 0)
  writeFileSync(path, second)
  assert.notEqual(report(first).status,0)
  assert.notEqual(read(first).status, 0)
})
