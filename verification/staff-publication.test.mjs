import test from 'node:test'
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, rmSync, writeFileSync, chmodSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { publishStaff, staffReader } from '../scripts/staff-publication.mjs'
import { serveStaff } from '../scripts/staff.mjs'

const now = Date.parse('2026-12-16T00:00:00Z')
const task = { id: 'PRIVATE-ID', state: 'review', next: 'PRIVATE', who: 'PRIVATE', title: 'PRIVATE',
  prs: [{ state: 'conflict', title: 'PRIVATE' }] }
function setup(t, project = 'north') {
  const dir = mkdtempSync(join(tmpdir(), 'staff-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  const policy = join(dir, 'policy')
  const source = join(dir, 'PRIVATE')
  const config = { project, source, name: project, items: [
    { id: task.id, staff: true, area: 'Garden', type: 'Fix', title: project + ' paths', update: 'Check tomorrow.' }
  ] }
  const save = () => writeFileSync(policy, JSON.stringify(config), { mode: 0o600 })
  save()
  return { config, save, policy, source, file: policy + '.' + project + '.snapshot' }
}

test('restart, failed refresh, stale source and approval withdrawal', t => {
  const { config, save, policy, source, file } = setup(t)
  assert.equal(publishStaff(undefined, [task]), 'disabled')
  assert.equal(publishStaff(policy, [task, { id: 'unapproved', title: 'PRIVATE' }], { source, now }), 'published')
  assert.doesNotMatch(readFileSync(file, 'utf8'), /PRIVATE/)
  assert.equal(publishStaff(policy, [], { source, failed: true }), 'failed')
  const reader = staffReader(policy, 'north')
  const result = reader.read(now + 1800000)
  assert.ok(result.failed && result.stale && result.items[0].conflict)
  assert.equal(result.items.length, 1)
  assert.doesNotMatch(JSON.stringify(result), /PRIVATE/)
  config.items = []
  save()
  assert.equal(reader.read(now), null)
  assert.equal(publishStaff(policy, [], { source, now: now + 1 }), 'published')
  assert.deepEqual(reader.read(now + 1).items, [])
  chmodSync(policy, 0o644)
  assert.equal(reader.read(now + 1), null)
})

test('same task ID cannot cross project or source, even after snapshot substitution', t => {
  const a = setup(t)
  const b = setup(t, 'south')
  assert.throws(() => staffReader(a.policy, 'south'))
  assert.equal(publishStaff(a.policy, [task], { source: b.source, now }), 'unavailable')
  for (const item of [a, b]) {
    assert.equal(publishStaff(item.policy, [task], { source: item.source, now }), 'published')
  }
  const reader = staffReader(b.policy, 'south')
  assert.equal(reader.read(now).items[0].title, 'south paths')
  writeFileSync(b.file, readFileSync(a.file))
  assert.equal(reader.read(now), null)
})

test('availability requires a staff attestation matching the deployed main PR', t => {
  const { config, save, policy, source } = setup(t)
  const build = 'a'.repeat(40)
  config.items[0].staffDeployment = { pr: 4, build, date: '2026-12-16' }
  save()
  const pr = { n: 4, base: 'main', state: 'deployed', live: 'b'.repeat(40) }
  const rows = [{ ...task, state: 'live', prs: [pr] }]
  publishStaff(policy, rows, { source, now })
  assert.equal(staffReader(policy, 'north').read(now).items[0].status, 'Awaiting rollout')
  pr.live = build
  publishStaff(policy, rows, { source, now: now + 86400000 })
  const [item] = staffReader(policy, 'north').read(now + 86400000).items
  assert.equal(item.status, 'Available')
  assert.deepEqual(item.changes, ['Newly available'])
})

test('separate trusted membership is required on every request', async t => {
  const { policy, source, config, save } = setup(t)
  publishStaff(policy, [task], { source, now: 1 })
  assert.throws(() => serveStaff({ policy, project: 'north' }))
  let allowed = true
  const server = serveStaff({ policy, project: 'north', member: async (_, id) => allowed && id === 'north' })
  t.after(() => new Promise(resolve => server.close(resolve)))
  await once(server, 'listening')
  const url = 'http://127.0.0.1:' + server.address().port + '/staff/'
  const html = await (await fetch(url + 'north')).text()
  assert.match(html, /north paths/)
  assert.doesNotMatch(html, /PRIVATE|south paths/)
  assert.equal((await fetch(url + 'south')).status, 404)
  allowed = false
  assert.equal((await fetch(url + 'north')).status, 403)
  allowed = true
  config.items[0].notes = 'PRIVATE'
  save()
  assert.equal((await fetch(url + 'north')).status, 503)
})
