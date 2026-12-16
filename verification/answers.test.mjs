import assert from 'node:assert/strict'
import { test } from 'node:test'
import { randomUUID } from 'node:crypto'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { once } from 'node:events'
import { execFileSync } from 'node:child_process'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import { answersAt } from '../scripts/answer-store.mjs'
import { ownerKey, ownerServer } from '../scripts/owner.mjs'
import { questionService } from '../scripts/questions.mjs'
import { deliver, follow } from '../scripts/answer-delivery.mjs'
import { validateComparison } from '../adapters/interpret/decision.mjs'
import { present } from '../adapters/question-source.mjs'

function fixture(t) {
  const home = mkdtempSync(join(tmpdir(), 'answer-test-'))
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
test('authenticated owner route, reject wrong origin and model-altered choices', async (t) => {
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
  const { items, payload } = await f.batch()
  const item = items.find((x) => x.ref === 'X')
  assert.equal(item.external.url, 'https://github.com/sample/widgets/pull/82')
  const visual = questionService(f.path, f.io)
  try {
    f.store.save(item.revision, [{ key: 'go', benefit: 'bad', cost: 'bad' }], 'Local model')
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
    const review = JSON.parse(f.sent[0].prompt.split('\n')[2]).find((row) => row.ref === 'X').githubReview
    assert.equal(review.askedAtHead, 'abc12345')
    assert.deepEqual(review.prs, ['82'])
    assert.equal(review.url, 'https://github.com/sample/widgets/pull/82')
    assert.equal(f.store.list().length, 2)
  } finally {
    await visual.close()
  }
})
