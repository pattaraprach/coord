import assert from 'node:assert/strict'
import { randomUUID } from 'node:crypto'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { setImmediate as nextTurn } from 'node:timers/promises'
import { answersAt } from '../scripts/answer-store.mjs'
import { publishChecks } from '../scripts/check-digest.mjs'
import { questionService } from '../scripts/questions.mjs'

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), 'answer-push-'))
  const path = join(dir, 'answers.sqlite')
  const items = ['X', 'Y'].map(ref => ({
    ref, kind: 'q', title: 'Question ' + ref, lane: 'main', body: '', imgs: [],
    choices: [['wait', 'Wait']], revision: ref + '1', updated: 'today'
  }))
  const f = {
    path, target: randomUUID(), reads: 0, writes: [], sent: [], gates: [],
    block() {
      const gate = Promise.withResolvers()
      this.gates.push(gate)
      return gate
    },
    batch(ref) {
      return { op: 'send', id: randomUUID(), target: this.target,
        answers: [{ ref, key: 'wait', note: '', revision: ref + '1', updated: 'today' }] }
    }
  }
  f.io = {
    feedback: 'feedback',
    recipient: () => f.target,
    expired: () => f.expired,
    holding: () => f.hold,
    source: async ({ answers }) => {
      if (!answers) {
        f.reads++
        await f.readBlock?.promise
        return { items, target: f.target }
      }
      f.writes.push(answers[0].ref)
      await f.writeBlock?.promise
      return { result: f.result ?? 'recorded' }
    },
    send: async (target, text, [kind, id]) => {
      if (kind === 'checks') {
        f.checkStarted = true
        await f.checkBlock.promise
        return
      }
      f.sent.push([target, kind, id])
      await f.sendBlock?.promise
    }
  }
  f.store = answersAt(path)
  f.service = questionService(path, f.io)
  t.after(async () => {
    for (const gate of f.gates) gate.resolve()
    await f.service.close()
    f.store.close()
    rmSync(dir, { recursive: true, force: true })
  })
  return f
}

test('a warm send commits, records and wakes Main with the source refresh still blocked', async t => {
  const f = fixture(t)
  await f.service.read()
  f.readBlock = f.block()
  const refresh = f.service.act({ op: 'refresh' })
  const batch = f.batch('X')
  const submit = f.service.act(batch)
  await nextTurn()
  assert.equal(f.reads, 2)
  assert.equal(f.store.get(batch.id)?.state, 'sent')
  assert.deepEqual(f.sent, [[f.target, 'decisions', batch.id]])
  f.readBlock.resolve()
  await Promise.all([refresh, submit])
  assert.deepEqual(f.writes, ['X'])
})

test('a pending check notification does not delay decisions or require another poll', async t => {
  const f = fixture(t)
  f.io.checks = f.path + '.checks'
  f.checkBlock = f.block()
  publishChecks(f.io.checks, f.target, {
    latest: { readAt: Date.now(), coordinatorChecks: [{ id: 'W1', reason: 'Late', dueAt: Date.now(), action: 'Check' }] },
    tasks: [{ id: 'W1', title: 'Example', who: 'Main', next: 'Check', state: 'review' }]
  })
  const refresh = f.service.act({ op: 'refresh' })
  let shown
  const opening = f.service.read().then(view => { shown = view.target })
  await nextTurn()
  assert.ok(f.checkStarted)
  assert.equal(shown, f.target)
  const batch = f.batch('X')
  const submit = f.service.act(batch)
  await nextTurn()
  assert.deepEqual(f.sent, [[f.target, 'decisions', batch.id]])
  assert.equal(f.reads, 1)
  f.checkBlock.resolve()
  await Promise.all([opening, submit, refresh])
})

test('concurrent sends use a single writer and wake again for arrivals during delivery', async t => {
  const f = fixture(t)
  const x = f.batch('X'), y = f.batch('Y')
  f.sendBlock = f.block()
  await f.service.act(x)
  await nextTurn()
  assert.equal(f.store.get(x.id).state, 'sending')
  const submissions = Promise.all([f.service.act(x), f.service.act(y)])
  await nextTurn()
  assert.equal(f.store.get(y.id).state, 'recording')
  assert.deepEqual(f.writes, ['X'])
  f.sendBlock.resolve()
  await submissions
  await nextTurn()
  assert.deepEqual(f.writes, ['X', 'Y'])
  assert.deepEqual(f.sent, [[f.target, 'decisions', x.id], [f.target, 'decisions', y.id]])
  assert.equal(f.reads, 1)
})

test('an interrupted held batch survives restart and revalidates against the source', async t => {
  const f = fixture(t)
  const batch = f.batch('X')
  f.hold = true
  await f.service.act(batch)
  await nextTurn()
  assert.equal(f.store.get(batch.id).state, 'recording')
  assert.deepEqual(f.writes, [])
  await f.service.close()
  f.hold = false
  f.result = 'changed'
  f.service = questionService(f.path, f.io)
  f.service.start()
  await nextTurn()
  assert.equal(f.store.get(batch.id).state, 'conflict')
  assert.deepEqual(f.sent, [])
})

for (const reason of ['hold', 'expired', 'retarget']) {
  test('recheck ' + reason + ' after the remote write before notifying Main', async t => {
    const f = fixture(t)
    f.writeBlock = f.block()
    const x = f.batch('X')
    await f.service.act(x)
    await nextTurn()
    assert.deepEqual(f.writes, ['X'])
    if (reason === 'retarget') f.target = randomUUID()
    else f[reason] = true
    f.writeBlock.resolve()
    await nextTurn()
    assert.equal(f.store.get(x.id).state, 'recorded')
    assert.deepEqual(f.sent, [])
    if (reason === 'expired') {
      await assert.rejects(f.service.act(f.batch('Y')))
      return
    }
    f.hold = false
    await f.service.act({ op: 'refresh' })
    assert.deepEqual(f.sent, [[f.target, 'decisions', x.id]])
    assert.deepEqual(f.writes, ['X'])
  })
}

test('shutdown during an OQ write keeps the receipt for one restart push without rewriting OQ', async t => {
  const f = fixture(t)
  f.writeBlock = f.block()
  const batch = f.batch('X')
  await f.service.act(batch)
  await nextTurn()
  assert.deepEqual(f.writes, ['X'])
  const closing = f.service.close()
  f.writeBlock.resolve()
  await closing
  assert.equal(f.store.get(batch.id).state, 'recorded')
  assert.deepEqual(f.sent, [])
  f.service = questionService(f.path, f.io)
  f.service.start()
  await nextTurn()
  assert.deepEqual(f.writes, ['X'])
  assert.deepEqual(f.sent, [[f.target, 'decisions', batch.id]])
})

test('reject a cached answer addressed to a coordinator that just stood down', async t => {
  const f = fixture(t)
  await f.service.read()
  const batch = f.batch('X')
  f.target = randomUUID()
  await assert.rejects(f.service.act(batch), /Cannot send/)
  assert.equal(f.store.get(batch.id), undefined)
  assert.deepEqual(f.writes, [])
  assert.deepEqual(f.sent, [])
})

test('a failed follow-up cannot block an independent digest or report a question source failure', async t => {
  const f = fixture(t)
  f.io.checks = f.path + '.checks'
  const batch = f.batch('X')
  await f.service.act(batch)
  await nextTurn()
  f.target = randomUUID()
  publishChecks(f.io.checks, f.target, {
    latest: { readAt: Date.now(), coordinatorChecks: [{ id: 'W1', reason: 'Late', dueAt: Date.now(), action: 'Check' }] },
    tasks: [{ id: 'W1', title: 'Example', who: 'Main', next: 'Check', state: 'review' }]
  })
  const deliveries = []
  f.io.send = async (_to, _text, [kind]) => {
    deliveries.push(kind)
    if (kind === 'notice' && deliveries.length === 1) throw Object.assign(Error(), {code:'COORD_NOT_SENT'})
  }
  await f.service.close()
  f.service = questionService(f.path, f.io)
  const result = await f.service.act({op:'refresh'})
  assert.equal(result.error, '')
  assert.match(result.warning, /reminder/)
  assert.deepEqual(deliveries, ['notice', 'checks'])
  assert.equal((await f.service.act({op:'refresh'})).warning, '')
  await f.service.act({op:'refresh'})
  assert.deepEqual(deliveries, ['notice', 'checks', 'notice'])
  assert.deepEqual(f.writes, ['X'])
})
