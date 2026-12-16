import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { lstatSync, readdirSync, writeFileSync } from 'node:fs'
import { dirname, join } from 'node:path'
import test from 'node:test'
import { promisify } from 'node:util'
import { prepareHandoff } from '../scripts/handoff.mjs'
import { startQuestionReceipts } from '../scripts/question-receipt.mjs'
import { questionService } from '../scripts/questions.mjs'
import { body, cli, connect, database } from './mcp-fixture.mjs'

const caller = randomUUID()
const other = randomUUID()
const exec = promisify(execFile)
const feedback = async (db, ref, agent = caller) => {
  const { stdout } = await exec(
    process.execPath,
    ['scripts/answer-feedback.mjs', db + '.answers.sqlite', 'question', ref],
    {
      timeout: 12000,
      env: { ...process.env, PASEO_AGENT_ID: agent }
    }
  )
  return JSON.parse(stdout)
}

function setup(t) {
  const db = database(t)
  const path = db + '.id'
  writeFileSync(path, caller)
  const binding = prepareHandoff(db, { path, server: 'srv_test', pinned: [] }, cli)
  assert.equal(binding.state, 'candidate')
  async function activate() {
    const agent = await connect(t, db, '--coordinator', binding.session, String(binding.generation))
    const { checkpoint } = body(await agent.call('coord_read', { workflow: 'resume' }))
    body(await agent.call('coord_write', { workflow: 'ready', input: { checkpoint } }))
  }
  return { db, path, activate }
}

test('only active Main can refresh one question and recover batch status without exposing owner material', async (t) => {
  const { db, activate } = setup(t)
  const ref = 'T1216M.7'
  const question = {
    ref,
    kind: 'q',
    lane: 'main',
    title: 'private question',
    body: 'private context',
    imgs: [],
    choices: [['a', 'Wait']],
    revision: 'r1',
    updated: '1'
  }
  let items = [],
    reads = 0,
    notifications = 0
  const service = questionService(db + '.answers.sqlite', {
    recipient: () => caller,
    source: async ({ answers }) => {
      if (answers) return { result: 'recorded' }
      reads++
      return { target: caller, items }
    },
    send: async () => {},
    feedback: 'feedback'
  })
  const close = startQuestionReceipts(db, service, () => notifications++)
  t.after(async () => {
    close()
    await service.close()
  })
  await assert.rejects(feedback(db, ref), /active coordinator/)
  await activate()
  await assert.rejects(feedback(db, ref, other), /active coordinator/)
  await assert.rejects(feedback(db, '../secrets'), /question REF/)
  await assert.rejects(feedback(db + '.different', ref), /unconfirmed/)
  assert.equal(reads, 0)
  const dir = dirname(db)
  const socket = readdirSync(dir).find((name) => name.startsWith('.oq-'))
  assert.equal(lstatSync(join(dir, socket)).mode & 0o777, 0o600)
  await assert.rejects(feedback(db, ref), (error) => JSON.parse(error.stdout).state === 'not-found')
  items = [question]
  const open = await feedback(db, ref)
  assert.deepEqual(open, { ref, state: 'open', checked: open.checked })
  assert.ok(open.checked > 0)
  assert.equal(reads, 2)
  const batch = randomUUID()
  await service.act({
    op: 'send',
    id: batch,
    target: caller,
    answers: [{ ref, key: 'a', note: 'private note', revision: 'r1', updated: '1' }]
  })
  const answered = await feedback(db, ref)
  assert.deepEqual(answered, { ref, state: 'batch', batch, stage: 'sent', checked: answered.checked })
  items = [{ ...question, revision: 'r2' }]
  assert.equal((await feedback(db, ref)).state, 'open')
  assert.equal(notifications, 4)
  close()
  await assert.rejects(feedback(db, ref), /unconfirmed/)
})

test('a failed refresh, stale cache or coordinator transfer cannot yield a publication receipt', async (t) => {
  const { db, path, activate } = setup(t)
  await activate()
  let notified = false
  const ref = 'L23'
  const view = { target: caller, history: [], questions: [{ ref }] }
  const actions = [
    () => {
      throw Error('private details')
    },
    () => ({ error: 'private details' }),
    () => ({ checked: 1 }),
    () => ({ target: other }),
    () => {
      writeFileSync(path, other)
      return {}
    }
  ]
  const close = startQuestionReceipts(
    db,
    {
      async publication() {
        return { ...view, checked: Date.now(), ...actions.shift()() }
      }
    },
    () => {
      notified = true
    }
  )
  t.after(close)
  for (let i = 0; i < 5; i++)
    await assert.rejects(
      feedback(db, ref),
      (error) => !error.stdout && /unconfirmed/.test(error.stderr) && !error.stderr.includes('private details')
    )
  assert.equal(actions.length, 0)
  assert.equal(notified, false)
})

test('restart recovers a dead listener and preserves a different file at the same path', async (t) => {
  const { db, activate } = setup(t)
  await activate()
  const service = {
    publication: async () => ({ target: caller, checked: Date.now(), questions: [{ ref: 'T1' }], history: [] })
  }
  const initial = startQuestionReceipts(db, service)
  assert.equal((await feedback(db, 'T1')).state, 'open')
  const dir = dirname(db)
  const path = join(
    dir,
    readdirSync(dir).find((name) => name.startsWith('.oq-'))
  )
  initial()
  await exec('python3', [
    '-c',
    'import socket,sys; s = socket.socket(socket.AF_UNIX); s.bind(sys.argv[1]); s.close()',
    path
  ])
  const close = startQuestionReceipts(db, service)
  assert.equal((await feedback(db, 'T1')).state, 'open')
  close()
  writeFileSync(path, 'private')
  const stop = startQuestionReceipts(db, service)
  t.after(stop)
  await assert.rejects(feedback(db, 'T1'), /unconfirmed/)
  assert.ok(lstatSync(path).isFile())
})

test('an independently verified review is neither a fresh ask nor a sent owner batch', async t => {
  const { db, activate } = setup(t)
  await activate()
  const ref = 'T1.2'
  const close = startQuestionReceipts(db, {
    publication: async () => ({
      target: caller, checked: Date.now(), questions: [], history: [], approvals: [{ref, head: 'a'.repeat(40)}]
    })
  })
  t.after(close)
  const receipt = await feedback(db, ref)
  assert.deepEqual(receipt, { ref, state: 'github-approved', checked: receipt.checked })
})
