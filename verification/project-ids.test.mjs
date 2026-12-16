import assert from 'node:assert/strict'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'
import test from 'node:test'
import { issueIdPattern, repositories, taskIdPattern } from '../adapters/identifiers.mjs'
import { intakeReview, requestedTasks } from '../scripts/intake-review.mjs'
import { refreshEvidence } from '../scripts/observations.mjs'

function env(t, entries) {
  for (const [key, value] of Object.entries(entries)) {
    const prior = process.env[key]
    if (value === undefined) delete process.env[key]
    else process.env[key] = value
    t.after(() => {
      if (prior === undefined) delete process.env[key]
      else process.env[key] = prior
    })
  }
}

test('task and issue prefixes select one project vocabulary and reject unsafe values', (t) => {
  env(t, { COORD_TASK_PREFIX: 'OPS-', COORD_ISSUE_PREFIX: 'PLAN-' })
  assert.equal(taskIdPattern().test('OPS-42'), true)
  assert.equal(taskIdPattern().test('W42'), false)
  assert.equal(issueIdPattern().test('PLAN-8'), true)
  assert.equal(issueIdPattern().test('ERP-8'), false)
  assert.deepEqual(requestedTasks([{ source: 'test', text: 'Fix OPS-42; see PLAN-8 and W7' }]), {
    related: ['OPS-42'], references: ['PLAN-8']
  })
  assert.deepEqual(
    intakeReview(
      { messages: [{ id: 1, source: 'test', text: 'Please fix PLAN-8' }], history: [], suggestions: [] },
      [{ id: 'OPS-42', title: 'Update PLAN-8', prs: [] }]
    )[0].related,
    ['OPS-42']
  )
  env(t, { COORD_TASK_PREFIX: 'ops/' })
  assert.throws(() => taskIdPattern(), /Invalid COORD_TASK_PREFIX/)
})

test('repository config keeps owner PR evidence on its matching workboard', (t) => {
  const dir = mkdtempSync(join(tmpdir(), 'coord-projects-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const first = join(dir, 'first.sqlite')
  const second = join(dir, 'second.sqlite')
  for (const [path, state] of [
    [first, 'closed'],
    [second, 'merged']
  ]) {
    const db = new DatabaseSync(path)
    db.exec('CREATE TABLE prs(n INTEGER, state TEXT);')
    db.prepare('INSERT INTO prs VALUES(71, ?)').run(state)
    db.close()
  }
  env(t, {
    COORD_REPOSITORIES: JSON.stringify([
      { repo: 'team/first', workboard: first },
      { repo: 'team/second', workboard: second }
    ])
  })
  assert.deepEqual(repositories(undefined), [
    { repo: 'team/first', workboard: first },
    { repo: 'team/second', workboard: second }
  ])
  const observations = []
  const waits = [
    { repo: 'team/first', status: 'waiting', links: [{ pr: 71, state: 'open' }] },
    { repo: 'team/second', status: 'waiting', links: [{ pr: 71, state: 'open' }] }
  ]
  const result = refreshEvidence(repositories(undefined), waits, (fact) => observations.push(fact))
  assert.deepEqual(result, { saved: 2, failed: false })
  assert.deepEqual(
    observations.map(({ repo, pr, state }) => ({ repo, pr, state })),
    [
      { repo: 'team/first', pr: 71, state: 'closed' },
      { repo: 'team/second', pr: 71, state: 'merged' }
    ]
  )
  env(t, {
    COORD_REPOSITORIES: JSON.stringify([{ repo: 'team/first' }, { repo: 'team/second', workboard: second }])
  })
  assert.deepEqual(
    refreshEvidence(repositories(second), [], () => assert.fail()),
    { saved: 0, failed: false }
  )
  const scoped = []
  assert.deepEqual(
    refreshEvidence(repositories(second), waits, (fact) => scoped.push(fact.repo)),
    { saved: 1, failed: true }
  )
  assert.deepEqual(scoped, ['team/second'])
  env(t, { COORD_REPOSITORIES: '[{"repo":"team/first"},{"repo":"team/first"}]' })
  assert.throws(() => repositories(), /Invalid COORD_REPOSITORIES/)
})
