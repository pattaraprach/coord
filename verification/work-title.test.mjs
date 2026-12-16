import assert from 'node:assert/strict'
import { execFileSync, spawnSync } from 'node:child_process'
import { existsSync } from 'node:fs'
import test from 'node:test'
import { displayWork, nameWork } from '../adapters/work-title.mjs'
import { cli, database, run } from './mcp-fixture.mjs'

const sample = { id: 'W42', kind: 'Bug', title: 'Restore booking prices', issue: 'ERP-151' }
const branch = 'fix/ERP-151-W42-restore-booking-prices'

test('the proposed branch names the work, optional issue and outcome, and can be checked before creation', () => {
  const name = nameWork(sample)
  assert.deepEqual(name, { ...sample, branch })
  assert.deepEqual(nameWork(name), name)
  const cases = [
    ['Feature', 'feat'],
    ['Maintenance', 'chore'],
    ['CI', 'ci'],
    ['Performance', 'perf'],
    ['Testing', 'test']
  ]
  for (const [kind, prefix] of cases) {
    const proposed = nameWork({ id: 'W7', kind, title: 'ค้นหา Hotel & café' })
    assert.equal(proposed.branch, prefix + '/W7-ค้นหา-hotel-café')
    execFileSync('git', ['check-ref-format', '--branch', proposed.branch])
  }
})

test('rejects mixed identities, technical prefixes, controls and branch substitutions', () => {
  for (const override of [
    { id: 'W0' },
    { issue: 'BET-1' },
    { kind: 'Other' },
    { unknown: true },
    { branch: 'fix/W42-other' },
    { branch: branch + '\n' },
    { title: 'W73 fix charges' },
    { title: 'fix: restore prices' },
    { title: 'Read #92' },
    { title: 'https://example.com/' },
    { title: 'Restore\nbookings' },
    { title: 'Mark\u202eprices' },
    { title: 'x'.repeat(81) },
    { title: '12345' }
  ])
    assert.throws(() => nameWork({ ...sample, ...override }))
})

test('legacy display uses conventional titles and plan overrides without replacing evidence', () => {
  const original = 'fix(billing): Keep café rates'
  const task = { title: original, prs: [{ kind: 'Feature', kindSource: 'Plan' }] }
  assert.deepEqual(displayWork(task), { kind: 'Feature', title: 'Keep café rates' })
  assert.equal(task.title, original)
  assert.deepEqual(displayWork({ title: 'test: Check rebooking' }), { kind: 'Testing', title: 'Check rebooking' })
  assert.deepEqual(displayWork({ title: 'Q2: Export daily totals' }), {
    kind: 'Other',
    title: 'Q2: Export daily totals'
  })
  assert.equal(
    displayWork({ title: 'Release workflow', prs: [{ kind: 'CI' }, { kind: 'Feature' }] }).kind,
    'Other'
  )
  const perf = { id: 'W42', title: 'Measure latency', prs: [{ branch: 'perf/ERP-151-W42-measure-latency' }] }
  assert.equal(displayWork(perf).kind, 'Performance')
  assert.equal(displayWork({ ...perf, id: 'W43' }).kind, 'Other')
  const long = 'Check the room price ' + 'without rounding '.repeat(8)
  assert.equal(
    displayWork({ title: long }).title,
    'Check the room price without rounding without rounding without rounding without…'
  )
})

test('standalone CLI checks project vocabulary, including the exact existing branch', () => {
  const call = (data) =>
    spawnSync(process.execPath, ['scripts/name-work.mjs'], {
      input: JSON.stringify(data),
      encoding: 'utf8',
      env: { ...process.env, COORD_TASK_PREFIX: 'TASK-', COORD_ISSUE_PREFIX: 'OPS-' }
    })
  const custom = { ...sample, id: 'TASK-2', issue: 'OPS-17' }
  assert.equal(JSON.parse(call(custom).stdout).branch, 'fix/OPS-17-TASK-2-restore-booking-prices')
  assert.equal(call(sample).status, 1)
  assert.equal(call({ ...custom, branch }).status, 1)
})

test('required names fail before import, then a valid assignment preserves its authorization and wait', (t) => {
  const db = database(t)
  const work = {
    id: 'W42',
    request: 1,
    revision: 1,
    subject: 'v1',
    deliverable: 'Report',
    repo: 'example/prices',
    note: 'Wait for #28',
    check_at: 100
  }
  const call = (name) =>
    spawnSync(process.execPath, ['scripts/assign.mjs', db], {
      env: { ...process.env, COORD_BIN: cli, COORD_REQUIRE_WORK_NAME: '1' },
      input: JSON.stringify({ work, name, prs: [28], budget: { memory_mb: 256, cpu: 25 }, approve: 'v1' }),
      encoding: 'utf8'
    })
  for (const invalid of [undefined, { ...sample, id: 'W41' }, { ...sample, branch: 'feature/demo' }]) {
    assert.equal(call(invalid).status, 1)
    assert.equal(existsSync(db), false)
  }
  const text = 'Restore the booking prices.'
  run(cli, [db, 'capture'], { source: 'owner/test', id: 'first', position: 1, text })
  run(cli, [db, 'resolve'], {
    actor: 'owner',
    receipt: 1,
    expected_version: 0,
    change_id: 'confirm',
    parts: [{ kind: 'new', passage: text, title: 'Booking', deliverables: ['Report'] }]
  })
  const approved = call(sample)
  assert.equal(approved.status, 0, approved.stderr)
  assert.deepEqual(JSON.parse(approved.stdout).name, { ...sample, branch })
  const [item] = run(cli, [db, 'waits', '100']).work
  assert.equal(
    item.note,
    'Bug · Restore booking prices\nBranch fix/ERP-151-W42-restore-booking-prices\nWait for #28'
  )
  assert.equal(item.subject, 'v1')
  assert.equal(item.status, 'waiting')
  assert.deepEqual(item.candidates, [28])
})
