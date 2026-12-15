import assert from 'node:assert/strict'
import { mkdtempSync, renameSync, rmSync, truncateSync, utimesSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { ciJourney } from '../adapters/ci-journey.mjs'

function files(t) {
  const root = mkdtempSync(join(tmpdir(), 'coord-journey-'))
  t.after(() => rmSync(root, { recursive: true, force: true }))
  return {
    root,
    alerts: join(root, 'waiting.tsv'),
    budget: join(root, 'ci-budget.tsv'),
    journal: join(root, 'ci-journey.md')
  }
}

const first = '2026-04-01T00:30:00Z\t315\t7\t45\t8.7\t13.5'
const last = '2026-04-03T00:30:00Z\t180\t6\t30\t1.2\t8.2'
const red =
  '2026-04-01T00:31:22Z\tci-budget->main\tCI-BUDGET RED\t24h to 2026-04-01T00:30:00Z: 315 runner-min, 7 merged, 45 min/merged PR (target 40), cancelled 8.7% (target <10), backend queue p90 13.5 min. RED: private detail\t-'
const ok =
  '2026-04-03T00:30:31Z\tci-budget->main\tCI-BUDGET OK\t24h to 2026-04-03T00:30:00Z: 180 runner-min, 6 merged, 30 min/merged PR (target 40), cancelled 1.2% (target <10), backend queue p90 8.2 min.\t-'
const expected = [
  { end: '2026-04-01T00:30:00Z', minutes: 315, merged: 7, perMerge: 45, cancelled: 8.7, queue: 13.5 },
  { end: '2026-04-03T00:30:00Z', minutes: 180, merged: 6, perMerge: 30, cancelled: 1.2, queue: 8.2 }
]

const read = (path) => ciJourney({ COORD_CI_BUDGET: path }).budget

test('both sources yield the same ordered days, without duplicate windows or a fabricated missing day', (t) => {
  const { alerts, budget } = files(t)
  writeFileSync(budget, [last, first, first, ''].join('\r\n'))
  writeFileSync(alerts, [ok, red, red + '\textra\tprivate\tfields', ''].join('\n'))
  for (const source of [alerts, budget]) {
    assert.deepEqual(read(source), { days: expected, other: [], invalid: 0 })
  }
})

test('07:30 Bangkok is the only daily cutoff and zero merges leave the average unknown', (t) => {
  const { alerts, budget } = files(t)
  const shifted = '2026-04-03T04:21:00Z'
  writeFileSync(alerts, [ok, ok.replace('00:30:00Z', '04:21:00Z')].join('\n'))
  assert.deepEqual(read(alerts), { days: [expected[1]], other: [{ ...expected[1], end: shifted }], invalid: 0 })
  writeFileSync(budget, ['2026-04-03T00:30:00Z\t18\t0\t0\t0\t0', last.replace('00:30:00', '00:30:01')].join('\n'))
  assert.deepEqual(read(budget), {
    days: [{ end: '2026-04-03T00:30:00Z', minutes: 18, merged: 0, perMerge: null, cancelled: 0, queue: 0 }],
    other: [{ ...expected[1], end: '2026-04-03T00:30:01Z' }],
    invalid: 0
  })
})

test('invalid dates, partial rows and invalid measurements never displace a valid reading', (t) => {
  const { budget } = files(t)
  const invalid = [
    first.replace('04-01', '02-30'),
    first.replace('00:30', '24:30'),
    first.replace('Z', '+00:00'),
    first.replace('315', '-1'),
    first.replace('315', '12345678901'),
    first.replace('315', '3.1'),
    first.replace('8.7', '100.01'),
    first.replace('13.5', 'NaN'),
    first.replace('13.5', '1e6'),
    first.slice(0, first.lastIndexOf('\t')),
    first + '\textra'
  ]
  writeFileSync(budget, [first, ...invalid, ''].join('\n'))
  assert.deepEqual(read(budget), { days: [expected[0]], other: [], invalid: invalid.length })
})

test('the alert projection drops raw messages, unrelated events, paths and malformed payloads', (t) => {
  const { alerts } = files(t)
  writeFileSync(
    alerts,
    [
      '2026-04-01T00:15:00Z\tworker->main\tREPORT\tprivate work details',
      ok.replace('ci-budget->main', 'main->ci-budget'),
      red.replace('8.7%', '1000%'),
      red.replace('315 runner-min', 'private payload'),
      red
    ].join('\n')
  )
  const result = ciJourney({ COORD_CI_BUDGET: alerts })
  assert.deepEqual(result.budget, { days: [expected[0]], other: [], invalid: 2 })
  assert.doesNotMatch(JSON.stringify(result), /private|waiting\.tsv|worker|ci-budget/)
})

test('same-size edits, atomic replacement, disconnection and recovery invalidate cached readings', (t) => {
  const { alerts, budget } = files(t)
  const at = Date.parse('2026-04-01T00:00:00Z') / 1000
  writeFileSync(budget, first)
  utimesSync(budget, at, at)
  assert.deepEqual(read(budget).days, [expected[0]])
  writeFileSync(budget, last)
  utimesSync(budget, at + 10, at + 10)
  assert.deepEqual(read(budget).days, [expected[1]])
  writeFileSync(alerts, first)
  utimesSync(alerts, at + 10, at + 10)
  renameSync(alerts, budget)
  assert.deepEqual(read(budget).days, [expected[0]])
  rmSync(budget)
  assert.equal(read(budget), null)
  writeFileSync(budget, last)
  assert.deepEqual(read(budget).days, [expected[1]])
})

test('unconfigured, unavailable, empty and oversized sources remain distinguishable', (t) => {
  const { root, budget, journal } = files(t)
  assert.equal(ciJourney({}), undefined)
  assert.equal(ciJourney({ COORD_CI_BUDGET: '', COORD_CI_JOURNAL: '' }), undefined)
  assert.deepEqual(ciJourney({ COORD_CI_BUDGET: budget }), { budget: null, journal: undefined })
  assert.deepEqual(ciJourney({ COORD_CI_JOURNAL: root }), { budget: undefined, journal: null })
  const env = { COORD_CI_BUDGET: budget, COORD_CI_JOURNAL: journal }
  writeFileSync(budget, '')
  writeFileSync(journal, '')
  assert.deepEqual(ciJourney(env), { budget: { days: [], other: [], invalid: 0 }, journal: '' })
  truncateSync(journal, 512 * 1024 + 1)
  truncateSync(budget, 64 * 1024 * 1024 + 1)
  assert.deepEqual(ciJourney(env), { budget: null, journal: null })
})

test('the optional journal keeps Markdown intact, refreshes independently and drops stale text on failure', (t) => {
  const { budget, journal } = files(t)
  const env = { COORD_CI_BUDGET: budget, COORD_CI_JOURNAL: journal }
  const entry = '# Daily check\n\n## First run\n\n⚙ Saved **3 minutes**.'
  writeFileSync(journal, '\n' + entry + '\n')
  assert.deepEqual(ciJourney(env), { budget: null, journal: entry })
  writeFileSync(budget, last)
  writeFileSync(journal, entry + '\n\n## Next run\n\nVerify on main.')
  const result = ciJourney(env)
  assert.equal(result.journal, entry + '\n\n## Next run\n\nVerify on main.')
  assert.deepEqual(result.budget.days, [expected[1]])
  rmSync(journal)
  assert.deepEqual(ciJourney(env), { budget: result.budget, journal: null })
})
