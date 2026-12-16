import assert from 'node:assert/strict'
import test from 'node:test'
import { spawnSync } from 'node:child_process'
import { existsSync, writeFileSync } from 'node:fs'
import { auditView, auditChecks } from '../scripts/ci-audit.mjs'
import { database, run } from './mcp-fixture.mjs'

test('review compares scope, outcomes, cost and resource evidence across distinct revisions', () => {
  const proof = spawnSync('python3', ['-B', 'verification/ci_audit_test.py'], { encoding: 'utf8', timeout: 15000 })
  assert.equal(proof.status, 0, proof.error?.message ?? proof.stderr)
})

test('the audit CLI returns bounded, read-only evidence and exposes stale data', (t) => {
  const db = database(t)
  const fixtures = { at: 1000, repo: 'org/project', runs: { 20: { head: 'abc', runnerSeconds: 150 } },
    counts: { 'repeat-pass': 12 }, coverage: { runs: 1 },
    findings: Array.from({ length: 12 }, (_, n) => ({ run: 20, job: n + 1, kind: 'repeat-pass', name: 'private-test' })) }
  writeFileSync(db + '.ci-review.json', JSON.stringify(fixtures))
  const args = ['scripts/answer-feedback.mjs', db + '.answers.sqlite', 'audit']
  const read = (...params) => run(process.execPath, [...args, ...params])
  const summary = read()
  assert.equal(summary.stale, true)
  assert.equal(summary.flaggedRuns, 1)
  assert.equal(JSON.stringify(summary).includes('private-test'), false)
  assert.equal(read('list').next, 10)
  assert.equal(read('list', '10').items.length, 2)
  assert.equal(read('20').url, 'https://github.com/org/project/actions/runs/20')
  assert.equal(read('20').findings[0].name, 'private-test')
  assert.equal(read('20').next, 10)
  assert.equal(read('20', '10').findings.length, 2)
  assert.equal(auditView(fixtures, undefined, 1005).stale, false)
  for (const parts of [['list', '-1'], ['20', 'extra'], ['21'], ['__proto__']])
    assert.notEqual(spawnSync(process.execPath, [...args, ...parts]).status, 0)
  assert.equal(existsSync(db + '.answers.sqlite'), false)
})

test('a changing all-pass ranking alone does not wake Main for each test or repeat', () => {
  const first = auditChecks({ testReview: true, at: 10 })
  assert.deepEqual(first, auditChecks({ testReview: true, at: 100 }))
  assert.equal(first.length, 1)
  assert.equal(auditChecks({ stale: true, latest: 32 })[0].reason, 'CI history unavailable')
  assert.equal(auditChecks({ latest: 32 })[0].reason, 'Review CI cost · run 32')
  assert.deepEqual(auditChecks({}), [])
})
