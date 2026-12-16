import assert from 'node:assert/strict'
import { chmodSync, mkdtempSync, rmSync, symlinkSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { issueLinks } from '../adapters/issue-links.mjs'

const origin = 'https://plan.example'
const issue = { id: 906, identifier: 'APP-42', projectId: 7, sequenceNumber: 42, archivedAt: null }
const catalog = {
  source: 'itsaplan',
  project: 'books',
  origin,
  teamRef: 'ops',
  projectKey: 'APP',
  projectId: 7,
  issues: [issue]
}
const task = { title: 'APP-42 Repair checkout' }
const expected = { identifier: 'APP-42', url: origin + '/issue/906' }

function fixture(t) {
  const dir = mkdtempSync(join(tmpdir(), 'coord-issues-'))
  const path = join(dir, 'issues.json')
  const env = {
    COORD_ISSUE_CATALOG: path,
    COORD_ISSUE_PREFIX: 'APP-',
    COORD_WORKSPACE: JSON.stringify({ current: 'books' }),
    COORD_ISSUE_ORIGIN: origin,
    COORD_ISSUE_PROJECT: 'books'
  }
  for (const [key, value] of Object.entries(env)) {
    const saved = process.env[key]
    process.env[key] = value
    t.after(() => {
      if (saved === undefined) delete process.env[key]
      else process.env[key] = saved
    })
  }
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const write = (entry = catalog) => writeFileSync(path, JSON.stringify(entry), { mode: 0o600 })
  write()
  return { path, write }
}

test('verified tracker IDs resolve once per task, regardless of branch case or repeated references', (t) => {
  const { write } = fixture(t)
  write({
    ...catalog,
    issues: [
      {
        ...issue,
        startDate: '2028-02-29',
        dueDate: '2028-03-03',
        url: 'https://untrusted.invalid',
        shareToken: 'private'
      },
      { ...issue, id: 42, identifier: 'APP-6', sequenceNumber: 6, dueDate: '2028-04-15' },
      { ...issue, id: 90, identifier: 'APP-8', sequenceNumber: 8, archivedAt: '2027-10-25' }
    ]
  })
  const lookup = issueLinks()
  assert.deepEqual(lookup({ title: 'No number here', prs: [{ branch: 'fix/app-42-W12-checkout' }] }), [
    { ...expected, startDate: '2028-02-29', dueDate: '2028-03-03' }
  ])
  assert.deepEqual(lookup({ title: 'See https://other.example/issue/APP-42' }), [])
  assert.deepEqual(
    lookup({
      title: 'Work APP-8 and APP-99',
      prs: [{ title: 'fix checkout', branch: 'fix/app-42-W12-checkout' }, { title: 'APP-42 [APP-6]' }]
    }),
    [
      { ...expected, startDate: '2028-02-29', dueDate: '2028-03-03' },
      { identifier: 'APP-6', url: origin + '/issue/42', dueDate: '2028-04-15' }
    ]
  )
  assert.deepEqual(
    lookup({ title: 'APP-42X APP-420 #42 APP-042 NOT-APP-42 APP-42_NA XAPP-42', next: 'APP-42', note: 'APP-42' }),
    []
  )
})

test('a workspace takes precedence over ambient bindings, while standalone requires an explicit project', (t) => {
  fixture(t)
  const warn = t.mock.method(console, 'warn', () => {})
  process.env.COORD_WORKSPACE = JSON.stringify({ current: 'another' })
  assert.deepEqual(issueLinks()(task), [])
  delete process.env.COORD_WORKSPACE
  assert.deepEqual(issueLinks()(task), [expected])
  delete process.env.COORD_ISSUE_PROJECT
  assert.deepEqual(issueLinks()(task), [])
  delete process.env.COORD_ISSUE_CATALOG
  assert.deepEqual(issueLinks()(task), [])
  assert.equal(warn.mock.callCount(), 2)
})

test('an invalid or ambiguous catalog cannot cross projects, redirect links, or supply misleading dates', (t) => {
  const { write } = fixture(t)
  const warn = t.mock.method(console, 'warn', () => {})
  const invalid = [
    { source: 'external' },
    { project: 'other' },
    { projectKey: 'XYZ' },
    { origin: 'https://untrusted.invalid' },
    { issues: [{ ...issue, projectId: 70 }] },
    { issues: [{ ...issue, sequenceNumber: 43 }] },
    { issues: [{ ...issue, id: '../private' }] },
    { issues: [issue, { ...issue, id: 990 }] },
    { issues: [issue, { ...issue, sequenceNumber: 5, identifier: 'APP-5' }] },
    { issues: [{ ...issue, startDate: '2026-02-29' }] },
    { issues: [{ ...issue, startDate: '2026-02-01', dueDate: '2026-01-01' }] }
  ]
  for (const mutation of invalid) {
    write({ ...catalog, ...mutation })
    assert.deepEqual(issueLinks()(task), [])
  }
  for (const unsafe of [
    'http://tracker.example',
    'https://secret@tracker.example',
    'https://tracker.example/redirect'
  ]) {
    process.env.COORD_ISSUE_ORIGIN = unsafe
    write({ ...catalog, origin: unsafe })
    assert.deepEqual(issueLinks()(task), [])
  }
  assert.equal(warn.mock.callCount(), invalid.length + 3)
  assert.ok(warn.mock.calls.every((call) => !call.arguments[0].includes('secret')))
})

test('refresh uses a new catalog on the next pass and warns for unsafe or missing files', (t) => {
  const { path, write } = fixture(t)
  const warn = t.mock.method(console, 'warn', () => {})
  const first = issueLinks()
  write({ ...catalog, issues: [] })
  assert.deepEqual(first(task), [expected])
  assert.deepEqual(issueLinks()(task), [])
  write()
  chmodSync(path, 0o644)
  assert.deepEqual(issueLinks()(task), [])
  chmodSync(path, 0o600)
  symlinkSync(path, path + '.link')
  process.env.COORD_ISSUE_CATALOG = path + '.link'
  assert.deepEqual(issueLinks()(task), [])
  process.env.COORD_ISSUE_CATALOG = path + '.missing'
  assert.deepEqual(issueLinks()(task), [])
  assert.equal(warn.mock.callCount(), 3)
})
