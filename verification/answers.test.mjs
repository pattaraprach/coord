import assert from 'node:assert/strict'
import { test } from 'node:test'
import { randomUUID } from 'node:crypto'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { once } from 'node:events'
import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import { answersAt } from '../scripts/answer-store.mjs'
import { ownerKey, ownerServer } from '../scripts/owner.mjs'
import { questionService } from '../scripts/questions.mjs'
import { deliver, follow } from '../scripts/answer-delivery.mjs'
import { validateComparison } from '../adapters/interpret/decision.mjs'
import { approvedQuestions, mergedReviews, observation, reviewReports } from '../scripts/github-review.mjs'
import { present } from '../adapters/question-source.mjs'

function fixture(t) {
  const home = mkdtempSync(join(realpathSync(tmpdir()), "answer-test-"))
  const path = join(home, 'private.sqlite')
  const target = randomUUID(),
    id = randomUUID()
  mkdirSync(join(home, '.rsh-coord'))
  mkdirSync(join(home, 'coord-run'))
  writeFileSync(join(home, 'coord-run/coord-id'), target)
  writeFileSync(join(home, '.rsh-coord/oq.py'), 'import sys\nassert sys.argv[1]=="render"')
  const db = new DatabaseSync(join(home, '.rsh-coord/owner-questions.db'))
  db.exec(
    'CREATE TABLE items(ref TEXT PRIMARY KEY,kind TEXT,lane TEXT,title TEXT,body TEXT,choices TEXT,rec TEXT,why TEXT,imgs TEXT,status TEXT,answer TEXT,updated TEXT)'
  )
  for (const ref of ['X', 'Y'])
    db.prepare(
      "insert into items values(?,'q','main',?,'',?,'wait','Leaves the other trial alone','[]','open','','11-12 02:00')"
    ).run(
      ref,
      'Check ' + ref,
      JSON.stringify([
        ['go', 'Run trial'],
        ['wait', 'Wait']
      ])
    )
  const source = async (data) =>
    JSON.parse(
      execFileSync('python3', ['adapters/owner-questions.py'], {
        input: JSON.stringify(data) + '\n',
        env: { HOME: home, PATH: process.env.PATH }
      })
    )
  const sent = []
  const io = {
    source,
    recipient: () => target,
    send: async (key, prompt) => sent.push({ key, prompt }),
    feedback: 'test-only'
  }
  const now = { ms: 1000 }
  const open = () => answersAt(path, () => now.ms)
  const store = open()
  t.after(() => {
    store.close()
    db.close()
    rmSync(home, { recursive: true, force: true })
  })
  return {
    path,
    id,
    target,
    source,
    io,
    sent,
    store,
    open,
    now,
    db,
    async batch() {
      const items = (await source({})).items.map(present)
      const payload = {
        op: 'send',
        id,
        target,
        answers: items.map(({ ref, revision, updated }) => ({
          ref,
          revision,
          updated,
          key: 'wait',
          note: "owner's note"
        }))
      }
      return { items, payload }
    }
  }
}

test('untitled history displays the selected answer without changing the receipt or sending it', async (t) => {
  const f = fixture(t)
  const { items, payload } = await f.batch()
  items.find(q => q.ref === 'X').title = ''
  f.store.enqueue(payload, items, f.target)
  const service = questionService(f.path, f.io)
  t.after(() => service.close())
  const { history } = await service.read()
  assert.equal(history.find(a => a.ref === 'X').question.title, 'Selected · Wait')
  assert.equal(history.find(a => a.ref === 'Y').question.title, 'Check Y')
  assert.equal(f.store.list().find(a => a.ref === 'X').question.title, '')
  assert.equal(f.sent.length, 0)
})

test('two answers, one steer across restart, distinct proof, retry-safe acknowledgement', async (t) => {
  const f = fixture(t),
    { items, payload } = await f.batch()
  const other = f.open()
  other.enqueue(payload, items, f.target)
  other.close()
  await Promise.all([deliver(f.store, f.io, f.target), deliver(f.store, f.io, f.target)])
  assert.equal(f.sent.length, 1)
  assert.equal(f.sent[0].key, f.target)
  assert.match(f.sent[0].prompt, /Check X/)
  assert.match(f.sent[0].prompt, /Check Y/)
  assert.equal(
    f.db.prepare("select count(*) n from items where answer=? and status='answered'").get("wait owner's note").n,
    2
  )
  f.store.enqueue(payload, items, f.target)
  assert.throws(() => f.store.enqueue({ ...payload, answers: [] }, items, f.target))
  assert.throws(() => f.store.enqueue({ ...payload, id: randomUUID() }, items, f.target))
  const cli = (...args) =>
    execFileSync(process.execPath, ['scripts/answer-feedback.mjs', f.path, ...args], { stdio: 'pipe' })
  cli('ack', f.id, 'all')
  cli('ack', f.id, 'all')
  cli('progress', f.id, 'X', 'test running')
  cli('proof', f.id, 'X', 'Passed check 7')
  assert.throws(() => f.store.report(f.id, 'Y', 'verified', 'not yet'))
  f.store.report(f.id, 'X', 'verified', 'Owner checked')
  assert.deepEqual(
    f.store
      .list(f.id)
      .map((a) => a.stage)
      .sort(),
    ['ack', 'verified']
  )
  assert.equal(
    f.store
      .list(f.id)
      .find((a) => a.ref === 'Y')
      .history.filter((e) => e.stage === 'ack').length,
    1
  )
  assert.match(String(cli('list')), /"ref":"Y"/)
})
test('stale choice or changed recipient rejects the entire batch', async (t) => {
  const f = fixture(t),
    { items, payload } = await f.batch()
  assert.throws(() => f.store.enqueue(payload, items, randomUUID()))
  assert.throws(() =>
    f.store.enqueue(
      { ...payload, answers: [payload.answers[0], { ...payload.answers[1], key: 'invented' }] },
      items,
      f.target
    )
  )
  assert.equal(f.store.list().length, 0)
  f.store.enqueue(payload, items, f.target)
  f.db.exec("update items set title='new scope' where ref='X'")
  await deliver(f.store, f.io, f.target)
  assert.equal(f.sent.length, 0)
  assert.equal(f.db.prepare("select count(*) n from items where status='open'").get().n, 2)
  assert.equal(f.store.list()[0].stage, 'conflict')
})
test('retry a lost source reply, hold an uncertain transport receipt without a duplicate steer', async (t) => {
  const f = fixture(t),
    { items, payload } = await f.batch()
  f.store.enqueue(payload, items, f.target)
  await assert.rejects(
    deliver(
      f.store,
      {
        ...f.io,
        source: async (data) => {
          await f.source(data)
          throw Error('lost')
        }
      },
      f.target
    )
  )
  await assert.rejects(
    deliver(
      f.store,
      {
        ...f.io,
        send: async (...args) => {
          await f.io.send(...args)
          throw Error('lost')
        }
      },
      f.target
    )
  )
  await deliver(f.store, f.io, f.target)
  f.now.ms += 60001
  assert.equal(f.store.list()[0].flag, 'Delivery uncertain')
  assert.equal(f.sent.length, 1)
  f.store.report(f.id, 'all', 'ack', 'received')
  assert.ok(f.store.list().every((a) => a.stage === 'ack'))
})
test('one reminder per deadline, one open handoff, no repeated transfer', async (t) => {
  const f = fixture(t),
    { items, payload } = await f.batch()
  f.store.enqueue(payload, items, f.target)
  await deliver(f.store, f.io, f.target)
  f.now.ms += 899999
  await follow(f.store, f.io, f.target)
  assert.equal(f.sent.length, 1)
  f.now.ms++
  await follow(f.store, f.io, f.target)
  await follow(f.store, f.io, f.target)
  assert.equal(f.sent.length, 2)
  f.store.report(f.id, 'all', 'ack', '')
  f.now.ms += 1800000
  await follow(f.store, f.io, f.target)
  assert.equal(f.sent.length, 3)
  const next = randomUUID()
  f.io.recipient = () => next
  await follow(f.store, f.io, next)
  await follow(f.store, f.io, next)
  assert.equal(f.sent.length, 4)
  assert.equal(f.sent.at(-1).key, next)
})
test('authenticated owner route, reject wrong origin and mismatched choice details', async (t) => {
  const f = fixture(t),
    { items, payload } = await f.batch()
  const question = items[0]
  assert.throws(() => validateComparison(question, { cards: [{ key: 'bad', cost: 'c', benefit: 'b' }] }))
  const cards = question.choices.map(([key]) => ({ key, cost: 'delay', benefit: 'saves time' }))
  assert.throws(() => validateComparison(question, { cards: [...cards].reverse() }))
  assert.deepEqual(validateComparison(question, { cards }), cards)
  const db = f.path + '.board',
    key = ownerKey(db)
  const service = questionService(f.path, f.io)
  const server = ownerServer(db, null, key, null, null, service)
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  t.after(() => server.close())
  const origin = 'http://127.0.0.1:' + server.address().port
  const url = origin + '/api/questions'
  const send = (body, from = origin) =>
    fetch(url, {
      method: 'POST',
      headers: { origin: from, Authorization: 'Bearer ' + key, 'Content-Type': 'application/json' },
      body: JSON.stringify(body)
    })
  assert.equal((await fetch(url)).status, 401)
  assert.equal((await send(payload, 'https://invalid.test')).status, 403)
  assert.equal((await send(payload)).status, 200)
  await send({ op: 'refresh' })
  assert.equal((await send(payload)).status, 200)
  assert.equal(f.sent.length, 1)
  assert.equal((await send({ op: 'verify', id: f.id, ref: 'X' })).status, 409)
})

test('confirmed sender startup failures recover once, hold a changed revision', async (t) => {
  const f = fixture(t),
    { items, payload } = await f.batch()
  f.store.enqueue(payload, items, f.target)
  await assert.rejects(
    deliver(
      f.store,
      {
        ...f.io,
        send: async () => {
          throw Object.assign(Error('missing'), { code: 'ENOENT' })
        }
      },
      f.target
    )
  )
  assert.equal(f.store.get(f.id).state, 'recorded')
  await deliver(f.store, f.io, f.target)
  await deliver(f.store, f.io, f.target)
  assert.equal(f.sent.length, 1)
})
test('offline answers are held when a coordinator rotates before source confirmation', async (t) => {
  const f = fixture(t),
    { items, payload } = await f.batch()
  f.store.enqueue(payload, items, f.target)
  const next = randomUUID()
  f.io.recipient = () => next
  await deliver(f.store, f.io, next)
  assert.equal(f.sent.length, 0)
  assert.equal(f.store.list()[0].stage, 'conflict')
  assert.equal((await f.source({})).items.length, 2)
})

test('feedback distinguishes an empty queue from an unavailable database and explains usage', (t) => {
  const f = fixture(t)
  const call = (...args) =>
    execFileSync(process.execPath, ['scripts/answer-feedback.mjs', ...args], { stdio: 'pipe', encoding: 'utf8' })
  assert.match(call(f.path), /coord-feedback progress BATCH REF/)
  assert.deepEqual(JSON.parse(call(f.path, 'list')), { openBatches: 0, openAnswers: 0, database: f.path })
  assert.throws(() => call(f.path + '.missing', 'list'))
})

test('a GitHub review cannot be turned into a local approval, even by a direct POST', async (t) => {
  const f = fixture(t)
  const original = process.env.COORD_QUESTIONS_REPO
  t.after(() => {
    if (original === undefined) delete process.env.COORD_QUESTIONS_REPO
    else process.env.COORD_QUESTIONS_REPO = original
  })
  process.env.COORD_QUESTIONS_REPO = 'sample/widgets'
  f.db.exec('ALTER TABLE items ADD COLUMN prs TEXT')
  f.db.prepare("UPDATE items SET choices=?,body='Head abc12345. Reviewed.',prs='82' WHERE ref='X'").run(
    JSON.stringify([
      ['go', 'Approve on GitHub'],
      ['wait', 'Hold']
    ])
  )
  f.db.exec('ALTER TABLE items ADD COLUMN tradeoffs TEXT')
  const cards = [['go','Ship','Risk'],['wait','Review','Delay']].map(([key,benefit,cost])=>({key,benefit,cost}))
  f.db.prepare("UPDATE items SET tradeoffs=? WHERE ref='X'").run(JSON.stringify({cards}))
  const { items, payload } = await f.batch()
  const item = items.find((x) => x.ref === 'X')
  assert.equal(item.external.url, 'https://github.com/sample/widgets/pull/82')
  const visual = questionService(f.path, f.io)
  try {
    assert.equal((await visual.read()).questions.find((q) => q.ref === 'X').comparison, undefined)
    await assert.rejects(
      visual.act({
        ...payload,
        op: 'send',
        answers: payload.answers.map((a) => (a.ref === 'X' ? { ...a, key: 'go' } : a))
      })
    )
    assert.equal(f.store.list().length, 0)
    f.store.enqueue(payload, items, f.target)
    await deliver(f.store, f.io, f.target)
    const review = f.sent[0].prompt
      .split('\n')
      .slice(2)
      .map((line) => JSON.parse(line))
      .find(([ref]) => ref === 'X')
      .at(-1)
    assert.match(f.sent[0].prompt, /Verify GitHub HEAD/)
    assert.equal(review.head, 'abc12345')
    assert.deepEqual(review.prs, ['82'])
    assert.equal(review.url, 'https://github.com/sample/widgets/pull/82')
    assert.equal(f.store.list().length, 2)
  } finally {
    await visual.close()
  }
})

const head = 'abc12345'.repeat(5)
const approved = {
  state: 'OPEN',
  headRefOid: head,
  latestOpinionatedReviews: { nodes: [{ state: 'APPROVED', author: { login: 'owner' }, commit: { oid: head } }] }
}

test('review evidence requires the requested revision, current commit, owner and approval', () => {
  assert.match(observation(approved, 'abc12345', 'Owner'), /GitHub showed approval/)
  assert.match(observation(approved, '12345678', 'owner'), /revision changed/)
  assert.match(observation(approved, null, 'owner'), /unavailable/)
  assert.match(observation(approved, 'abc12345', 'other'), /No matching/)
  assert.match(observation({ ...approved, state: 'MERGED' }, 'abc12345', 'owner'), /no longer open/)
  const changed = { ...approved, headRefOid: 'abc12345' + 'd'.repeat(32) }
  assert.match(observation(changed, 'abc12345', 'owner'), /No matching/)
  const rejected = structuredClone(approved)
  rejected.latestOpinionatedReviews.nodes[0].state = 'CHANGES_REQUESTED'
  assert.match(observation(rejected, 'abc12345', 'owner'), /No matching/)
})

async function reportBatch(t) {
  const f = fixture(t)
  for (const [key, value] of Object.entries({
    COORD_QUESTIONS_REPO: 'sample/widgets',
    COORD_QUESTIONS_REVIEWER: 'owner'
  })) {
    const original = process.env[key]
    process.env[key] = value
    t.after(() => {
      if (original === undefined) delete process.env[key]
      else process.env[key] = original
    })
  }
  f.db.exec('ALTER TABLE items ADD COLUMN prs TEXT')
  f.db.prepare("UPDATE items SET choices=?,body='Head abc12345.',prs='82' WHERE ref='X'").run(
    JSON.stringify([
      ['go', 'Approve on GitHub'],
      ['wait', 'Hold']
    ])
  )
  const { items, payload } = await f.batch()
  const report = items.find((q) => q.ref === 'X').choices.find(([, label]) => label === 'I approved on GitHub')
  const answer = payload.answers.find((a) => a.ref === 'X')
  answer.key = report[0]
  answer.note = 'I approved this morning.'
  return { f, items, payload, answer }
}

test('one report and one decision survive retry as one message, with a read-only GitHub observation', async (t) => {
  const { f, payload, answer } = await reportBatch(t)
  const queries = []
  f.io.review = (rows) =>
    reviewReports(rows, async (repo, ids) => {
      queries.push([repo, ids])
      return { pr82: approved }
    })
  const service = questionService(f.path, f.io)
  t.after(() => service.close())
  await assert.rejects(
    service.act({ ...payload, answers: payload.answers.map((a) => ({ ...a, key: answer.key })) })
  )
  await service.act(payload)
  await service.act({ op: 'refresh' })
  const result = await service.act(payload)
  assert.deepEqual(queries, [['sample/widgets', ['82']]])
  assert.equal(f.sent.length, 1)
  const rows = f.sent[0].prompt
    .split('\n')
    .slice(2)
    .map((line) => JSON.parse(line))
  assert.equal(rows.length, 2)
  const report = rows.find(([ref]) => ref === 'X')
  assert.equal(report[2], 'I approved on GitHub')
  assert.equal(report[4], 'I approved this morning.')
  assert.match(report.at(-1).report, /approval by @owner on abc12345/)
  assert.equal(f.db.prepare("select status from items where ref='X'").get().status, 'open')
  assert.equal(f.db.prepare("select answer from items where ref='Y'").get().answer, "wait owner's note")
  assert.equal(result.questions.length, 0)
  assert.ok(result.history.find((a) => a.ref === 'X').history.some((e) => e.detail.includes('approval by @owner')))
  const recovery = execFileSync(process.execPath, ['scripts/answer-feedback.mjs', f.path, 'list'], {
    encoding: 'utf8'
  })
  assert.match(recovery, /approval by @owner/)
})

test('a report alone still reaches Main during a GitHub outage without writing a source answer', async (t) => {
  const { f, payload, items, answer } = await reportBatch(t)
  f.store.enqueue({ ...payload, answers: [answer] }, items, f.target)
  f.io.review = (rows) =>
    reviewReports(rows, async () => {
      throw Error('offline')
    })
  await deliver(f.store, f.io, f.target)
  assert.equal(f.sent.length, 1)
  assert.match(f.sent[0].prompt, /GitHub check unavailable/)
  assert.equal(f.db.prepare("select count(*) n from items where status='open' and answer=''").get().n, 2)
})

test('a changed report revision stops the entire batch before other source writes', async (t) => {
  const { f, payload, items } = await reportBatch(t)
  f.store.enqueue(payload, items, f.target)
  f.db.exec("update items set body='Head 11111111' where ref='X'")
  await deliver(f.store, f.io, f.target)
  assert.equal(f.sent.length, 0)
  assert.equal(f.store.get(f.id).state, 'conflict')
  assert.equal(f.db.prepare("select count(*) n from items where status='open'").get().n, 2)
})

test('oversized batches use one ID with a complete, retrievable decision record', async (t) => {
  const f = fixture(t),
    { items, payload } = await f.batch()
  payload.answers[0].note = 'full note '.repeat(190)
  f.store.enqueue(payload, items, f.target)
  await deliver(f.store, f.io, f.target)
  const text = f.sent[0].prompt
  assert.ok(text.length < 260)
  assert.equal(text.split(f.id).length, 2)
  assert.match(text, /show BATCH/)
  const answer = JSON.parse(
    execFileSync(process.execPath, ['scripts/answer-feedback.mjs', f.path, 'show', f.id, payload.answers[0].ref], {
      encoding: 'utf8'
    })
  )
  assert.equal(answer.note, payload.answers[0].note.trim())
})

test('review receipts stay in history without asking for a second approval', async (t) => {
  const f = fixture(t)
  const { items, payload } = await f.batch()
  items[0].kind = 'look'
  payload.answers[0].key = 'change'
  f.store.enqueue(payload, items, f.target)
  f.store.move(f.id, 'recording', 'sent', 'Delivered')
  f.store.report(f.id, 'all', 'ack', 'Read')
  const list = () =>
    JSON.parse(
      execFileSync(process.execPath, ['scripts/answer-feedback.mjs', f.path, 'list'], {
        encoding: 'utf8',
        stdio: 'pipe'
      }).split('\n')[0]
    )
  assert.equal(list().openAnswers, 2)
  f.store.report(f.id, items[0].ref, 'proof', 'New review L37')
  f.store.report(f.id, items[1].ref, 'proof', 'Check 7')
  assert.equal(list().openAnswers, 1)
  const receipt = f.store.list().find((r) => r.ref === items[0].ref)
  assert.equal(receipt.receiptOnly, true)
  assert.equal(receipt.history.at(-1).detail, 'New review L37')
  assert.throws(() => f.store.report(f.id, receipt.ref, 'verified', 'No'), /already answered/)
  f.store.report(f.id, items[1].ref, 'verified', 'Test reviewed')
  assert.equal(list().openBatches, 0)
})

test('a preflight failure retries the same decision and reminder, an uncertain receipt stays held', async (t) => {
  const f = fixture(t)
  const { items, payload } = await f.batch()
  f.store.enqueue(payload, items, f.target)
  const events = []
  let fail = true
  const io = {
    ...f.io,
    send: async (_, text, key) => {
      events.push(key)
      if (fail) throw Object.assign(Error('no binding'), { code: 'COORD_NOT_SENT' })
    }
  }
  await assert.rejects(deliver(f.store, io, f.target), /no binding/)
  fail = false
  await deliver(f.store, io, f.target)
  assert.deepEqual(events, [['decisions', f.id], ['decisions', f.id]])
  f.now.ms += 900000
  fail = true
  await assert.rejects(follow(f.store, io, f.target), /no binding/)
  fail = false
  await follow(f.store, io, f.target)
  await follow(f.store, io, f.target)
  assert.equal(events.length, 4)
  assert.equal(events[2][0], 'notice')
  assert.deepEqual(events[3], events[2])
  f.now.ms += 5000
  const next = randomUUID()
  io.recipient = () => next
  io.send = async () => { throw Error('lost receipt') }
  await assert.rejects(follow(f.store, io, next), /lost receipt/)
  await follow(f.store, io, next)
  assert.equal(f.store.notices(f.id).find((n) => n.token === 'handoff-' + next).state, 'sending')
})

test('decision updates wake only the authenticated browser and carry no answer data', async (t) => {
  const f = fixture(t)
  const { payload } = await f.batch()
  const db = f.path + '.board'
  const key = ownerKey(db)
  const service = questionService(db + '.answers.sqlite', f.io)
  const server = ownerServer(db, null, key, null, null, service)
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const stop = AbortSignal.timeout(5000)
  t.after(() => {
    server.close()
    server.closeAllConnections()
  })
  const origin = 'http://127.0.0.1:' + server.address().port
  const url = origin + '/api/question-events'
  const headers = { authorization: 'Bearer ' + key }
  assert.equal((await fetch(url)).status, 401)
  const res = await fetch(url, { headers, signal: stop })
  assert.equal(res.headers.get('content-type'), 'text/event-stream')
  const reader = res.body.pipeThrough(new TextDecoderStream()).getReader()
  assert.equal((await reader.read()).value, ': ready\n\n')
  const sent = await fetch(origin + '/api/questions', {
    method: 'POST', headers: { ...headers, origin, 'content-type': 'application/json' }, body: JSON.stringify(payload)
  })
  assert.equal(sent.status, 200)
  assert.equal((await reader.read()).value, 'event: refresh\ndata: 1\n\n')
  const check = async () => (await (await fetch(origin + '/api/questions', { headers, signal: stop })).json()).history[0].stage
  assert.equal(await check(), 'sent')
  const external = answersAt(db + '.answers.sqlite')
  try {
    external.report(payload.id, 'all', 'ack', '')
  } finally {
    external.close()
  }
  assert.equal((await reader.read()).value, 'event: refresh\ndata: 1\n\n')
  assert.equal(await check(), 'ack')
  await reader.cancel()
})

test('proof on one answer does not repeat a reminder for its sibling', async t => {
  const f = fixture(t)
  const {items,payload} = await f.batch()
  f.store.enqueue(payload, items, f.target)
  await deliver(f.store, f.io, f.target)
  f.store.report(f.id, 'all', 'ack', '')
  f.now.ms += 1800000
  await follow(f.store, f.io, f.target)
  assert.equal(f.sent.length, 2)
  f.store.report(f.id, items[0].ref, 'proof', 'Check 7')
  await follow(f.store, f.io, f.target)
  assert.equal(f.sent.length, 2)
  f.store.report(f.id, items[1].ref, 'progress', 'Review started')
  f.now.ms += 1800000
  await follow(f.store, f.io, f.target)
  assert.equal(f.sent.length, 3)
})

test('the existing question refresh reconciles ordinary answer refs, removes reopened ones and never imports answer text', async t => {
  const f = fixture(t)
  const insert = f.db.prepare("insert into items(ref,kind,status,choices,answer) values(?,'q','answered',?,?)")
  insert.run('Q4.1','[["ok","Continue"]]','ok private choice')
  insert.run('Q4.2','[["ok","Approve on GitHub"]]','ok')
  insert.run('Q4.3','[["ok","Continue"]]','other')
  insert.run('Q4.4','malformed','ok')
  const result = await f.source({})
  assert.deepEqual(result.answered, ['Q4.1'])
  assert.ok(!JSON.stringify(result).includes('private choice'))
  const service = questionService(f.path, f.io)
  const db = new DatabaseSync(f.path, { readOnly:true })
  try {
    await service.publication()
    const refs = name => db.prepare('SELECT ref FROM '+name).all().map(r=>r.ref)
    assert.deepEqual(refs('source_decisions'),['Q4.1'])
    f.db.exec("UPDATE items SET status='open', title='Fresh',body='',imgs='[]' WHERE ref='Q4.1'")
    await service.publication()
    assert.deepEqual(refs('source_decisions'),[])
    assert.deepEqual(refs('source_reopened'),['Q4.1'])
    assert.equal(f.sent.length,0)
  } finally {
    db.close()
    await service.close()
  }
})

test('a manual approval leaves the queue only while the owner approval matches the exact PR head', async t => {
  const { f } = await reportBatch(t)
  const ask = f.db.prepare("UPDATE items SET title='', body=?, choices=? WHERE ref='X'")
  const label = JSON.stringify([['go', 'I approve #82 on GitHub at abc12345'], ['edit', 'Change it']])
  ask.run('', label)
  let pr = approved
  f.io.approvals = questions => approvedQuestions(questions, async () => ({ pr82: pr }))
  const service = questionService(f.path, f.io)
  t.after(() => service.close())
  const refresh = () => service.act({ op: 'refresh' })
  const view = await refresh()
  assert.deepEqual(view.questions.map(q => q.ref), ['Y'])
  assert.deepEqual(view.approvals, [{ ref: 'X', pr: '82', head, url: 'https://github.com/sample/widgets/pull/82' }])
  await assert.rejects(service.act({ op: 'send', id: randomUUID(), target: f.target,
    answers: [{ref:'X', revision:'stale', updated:'today', key:'go', note:''}] }))
  for (const state of ['DISMISSED', 'CHANGES_REQUESTED']) {
    pr = structuredClone(approved)
    pr.latestOpinionatedReviews.nodes[0].state = state
    assert.ok((await refresh()).questions.some(q => q.ref === 'X'))
  }
  for (const change of [{headRefOid: 'c'.repeat(40)}, {state:'CLOSED'}, {latestOpinionatedReviews:{nodes:[]}}]) {
    pr = { ...approved, ...change }
    assert.ok((await refresh()).questions.some(q => q.ref === 'X'))
  }
  pr = { ...approved, state: 'MERGED' }
  assert.equal((await refresh()).approvals.length, 1)
  ask.run('Head eeeeeeee', label)
  assert.equal((await refresh()).approvals.length, 0)
  ask.run('', label.replace('#82', '#83'))
  assert.equal((await refresh()).approvals.length, 0)
  assert.equal(f.store.list().length, 0)
  assert.equal(f.sent.length, 0)
  assert.equal(f.db.prepare("SELECT status FROM items WHERE ref='X'").get().status, 'open')
})

test('a superseded report retires only for a matching source revision and a verified replacement on the merged PR', async t => {
  const { f } = await reportBatch(t)
  const choice = short => JSON.stringify([['approve', 'I approve #82 on GitHub at ' + short], ['hold', 'Wait']])
  f.db.prepare("UPDATE items SET ref='T1.1',body='',choices=? WHERE ref='X'").run(choice('aaaa1111'))
  const q = (await f.source({})).items.find(row => row.ref === 'T1.1')
  const ask = present(q)
  ask.external.head = null
  const data = { op:'send', id:f.id, target:f.target,
    answers:[{ ref:q.ref, key:ask.external.report, revision:q.revision, updated:q.updated, note:'' }] }
  f.store.enqueue(data, [ask], f.target)
  await deliver(f.store, f.io, f.target)
  f.store.report(f.id, 'all', 'ack', 'received')
  f.store.report(f.id, q.ref, 'progress', 'Waiting for review')
  f.db.exec("UPDATE items SET status='answered',answer='approve dismissed by a push; replaced by T1.2' WHERE ref='T1.1'")
  f.db.prepare("UPDATE items SET ref='T1.2',prs='82',status='answered',answer='approve confirmed',choices=? WHERE ref='Y'").run(choice('abc12345'))
  const source = await f.source({})
  assert.equal(source.reviews.length, 2)
  assert.deepEqual(source.answered, [])
  assert.ok(!JSON.stringify(source).includes('approve confirmed'))
  let reads = 0
  let pr = approved
  f.io.mergedReviews = (repo, ids, reviewer) => mergedReviews(repo, ids, reviewer, async () => {
    reads++
    return { pr82: pr }
  })
  const service = questionService(f.path, f.io)
  t.after(() => service.close())
  const refresh = async () => (await service.act({op:'refresh'})).history.find(r => r.ref === q.ref)
  assert.equal((await refresh()).receiptOnly, false)
  const merged = { ...approved, state:'MERGED' }
  for (const change of [{headRefOid:'d'.repeat(40)}, {latestOpinionatedReviews:{nodes:[]}},
    { latestOpinionatedReviews:{nodes:[{state:'APPROVED',author:{login:'other'},commit:{oid:head}}]} }]) {
    pr = { ...merged, ...change }
    assert.equal((await refresh()).receiptOnly, false)
  }
  pr = merged
  f.db.exec("UPDATE items SET title='Changed title' WHERE ref='T1.1'")
  assert.equal((await refresh()).receiptOnly, false)
  f.db.exec("UPDATE items SET title='Check X' WHERE ref='T1.1'")
  const row = await refresh()
  assert.equal(row.receiptOnly, true)
  assert.equal(row.reviewOutcome.reference, 'T1.2')
  assert.equal(row.reviewOutcome.head, head)
  assert.equal(row.stage, 'progress')
  const before = reads
  await refresh()
  assert.equal(reads, before)
  f.now.ms += 3600000
  assert.equal(f.store.list()[0].flag, null)
  const reminders = f.sent.length
  await follow(f.store, f.io, f.target)
  assert.equal(f.sent.length, reminders)
  f.db.exec("UPDATE items SET status='open',answer='' WHERE ref='T1.2'")
  f.io.approvals = async () => []
  assert.equal((await refresh()).receiptOnly, false)
  assert.equal(f.store.list()[0].flag, 'No progress')
  assert.equal(f.store.list()[0].history.at(-1).stage,'progress')
})

test('only the current asker’s trade-offs appear, and revisions change only for edited questions', async t => {
  const f = fixture(t)
  const old = (await f.source({})).items
  f.db.exec('ALTER TABLE items ADD COLUMN tradeoffs TEXT')
  const cards = [
    {key:'go',benefit:'Learn now',cost:'Occupy the only test slot'},
    {key:'wait',benefit:'Keep the slot free',cost:'Results tomorrow'}
  ]
  const db = new DatabaseSync(f.path)
  db.exec('CREATE TABLE IF NOT EXISTS comparisons(revision TEXT PRIMARY KEY,cards TEXT,source TEXT)')
  for (const q of old)
    db.prepare('INSERT INTO comparisons VALUES(?,?,?)').run(q.revision,JSON.stringify(cards),'Local model')
  db.close()
  const service = questionService(f.path,f.io)
  t.after(() => service.close())
  const legacy = (await service.read()).questions
  assert.deepEqual(legacy.map(q=>q.revision),old.map(q=>q.revision))
  assert.ok(legacy.every(q=>q.comparison === undefined))
  const change = f.db.prepare("UPDATE items SET tradeoffs=? WHERE ref='X'")
  change.run(JSON.stringify({cards}))
  const get = async () => (await service.publication()).questions.find(q=>q.ref==='X')
  const updated = await get()
  assert.notEqual(updated.revision,old.find(q=>q.ref==='X').revision)
  assert.deepEqual(updated.comparison,{source:'Asker',cards})
  change.run(JSON.stringify({cards:[...cards].reverse()}))
  assert.equal((await get()).comparison,undefined)
  change.run('{')
  assert.equal((await get()).comparison,undefined)
})

test('source images require owner authentication, active question, safe path and matching content', async t => {
  const f = fixture(t)
  const folder = join(f.path,'..','coord','reports')
  mkdirSync(join(folder,'private'),{recursive:true})
  const image = Buffer.from('89504e470d0a1a0a00000000','hex')
  for (const file of ['screen.png','private/hidden.png']) writeFileSync(join(folder,file),image)
  writeFileSync(join(folder,'bad.png'),'invalid')
  const change = f.db.prepare("UPDATE items SET imgs=? WHERE ref='X'")
  change.run(JSON.stringify([['screen.png','Test'],['bad.png','Invalid']]))
  let corrupt = false
  const service = questionService(f.path,{...f.io,source:async data=>{
    const reply = await f.source(data)
    if (corrupt) for (const key of Object.keys(reply.previews))
      reply.previews[key] = Buffer.concat([image,Buffer.from('changed')]).toString('base64')
    return reply
  }})
  const db = f.path + '.board', key = ownerKey(db)
  const server = ownerServer(db,null,key,null,null,service)
  server.listen(0,'127.0.0.1')
  await once(server,'listening')
  t.after(() => server.close())
  const images = async () => (await service.publication()).questions.find(q=>q.ref==='X').images
  const [valid,invalid] = await images()
  assert.equal(invalid.id,null)
  assert.match(valid.id,/^question-[a-f0-9]{64}$/)
  const url = 'http://127.0.0.1:'+server.address().port+'/api/files/'+valid.id
  const read = () => fetch(url,{headers:{Authorization:'Bearer '+key}})
  assert.equal((await fetch(url)).status,401)
  assert.equal((await images())[0].id,valid.id)
  assert.deepEqual(Buffer.from(await (await read()).arrayBuffer()),image)
  change.run(JSON.stringify([['private/hidden.png','Private']]))
  assert.equal((await images())[0].id,null)
  assert.equal((await read()).status,404)
  change.run(JSON.stringify([['screen.png','Test']]))
  corrupt = true
  assert.equal((await images())[0].id,null)
  corrupt = false
  assert.equal((await images())[0].id,valid.id)
  f.db.exec("UPDATE items SET status='closed' WHERE ref='X'")
  await service.publication()
  assert.equal((await read()).status,404)
})
