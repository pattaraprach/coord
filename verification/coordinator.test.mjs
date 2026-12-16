import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { once } from 'node:events'
import { copyFileSync, existsSync, lstatSync, mkdirSync, readFileSync, realpathSync, symlinkSync, unlinkSync, writeFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { pathToFileURL } from 'node:url'
import test from 'node:test'
import { prepareHandoff } from '../scripts/handoff.mjs'
import { body, cli, client, connect, database, refused, run } from './mcp-fixture.mjs'

const first = '00000000-0000-0000-0000-000000000001'
const second = '00000000-0000-0000-0000-000000000002'
const config = (db) => ({ path: db + '.id', server: 'srv_demo', pinned: [] })
const prepare = (db, bin = cli) => prepareHandoff(db, config(db), bin)
const publish = (db, id) => {
  writeFileSync(config(db).path, id)
  return prepare(db)
}
const entry = (binding) => JSON.parse(readFileSync(binding.file)).mcpServers.coord
const options = (id) => ({ env: { ...process.env, PASEO_AGENT_ID: id, COORD_BIN: '/invalid' } })
const launch = (t, server, id) => client(t, spawn(server.command, server.args, options(id)))
function denied(server, id) {
  const result = spawnSync(server.command, server.args, { ...options(id), timeout: 8000 })
  assert.equal(result.status, 1, result.stderr?.toString())
  assert.equal(result.stdout.length, 0)
}
const resume = async (agent) => body(await agent.call('coord_read', { workflow: 'resume' }))
const ready = (agent, overview) => agent.call('coord_write', { workflow: 'ready', input: { checkpoint: overview.checkpoint } })

test('publishing a new selection recovers missing work after coordinator death and fences older clients', async (t) => {
  const db = database(t)
  const initial = publish(db, first)
  assert.equal(initial.state, 'candidate')
  assert.equal(initial.generation, 1)
  assert.equal(lstatSync(initial.file).mode & 0o777, 0o600)
  assert.deepEqual(prepare(db), initial)
  const a = entry(initial)
  assert.equal(a.env, undefined)
  const old = await launch(t, a, first)
  assert.deepEqual(old.names, ['coord_read', 'coord_write'])
  const empty = await resume(old)
  assert.equal(empty.sections.requests.total, 0)
  assert.equal(body(await ready(old, empty)).active.generation, 1)
  assert.equal(prepare(db).state, 'active')
  for (const action of ['capture', 'resolve']) {
    run(cli, [db, action], JSON.parse(readFileSync('fixtures/1-' + action + '.json')))
  }
  const cached = await launch(t, a, first)
  const exited = once(old.child, 'exit')
  old.child.kill('SIGKILL')
  await exited
  const replacement = publish(db, second)
  assert.equal(replacement.generation, 2)
  const b = entry(replacement)
  denied(a, first)
  denied(a, second)
  denied(b, first)
  const candidate = await launch(t, b, second)
  const view = await resume(candidate)
  assert.equal(view.state, 'candidate')
  assert.equal(view.rotation.active.generation, 1)
  assert.ok(view.sections.requests.items[0].missing.includes('Follow-up benchmark'))
  assert.ok(Buffer.byteLength(JSON.stringify(view)) < 14000)
  refused(await candidate.call('coord_write', { workflow: 'note', input: { id: 'early', kind: 'risk', text: 'premature' } }))
  const reporter = await connect(t, db, '--reporter', 'qa')
  const result = { id: 'update', position: 1, text: 'Benchmark still missing' }
  const receipt = body(await reporter.call('coord_report', result))
  assert.deepEqual(body(await reporter.call('coord_report', result)), receipt)
  refused(await ready(candidate, view))
  const current = await resume(candidate)
  assert.equal(current.sections.reports.total, 1)
  const accepted = body(await ready(candidate, current))
  assert.equal(accepted.active.generation, 2)
  assert.deepEqual(body(await ready(candidate, current)), accepted)
  refused(await cached.call('coord_read', { workflow: 'resume' }))
  refused(await cached.call('coord_write', { workflow: 'note', input: { id: 'retired', kind: 'risk', text: 'retired' } }))
  const restart = await launch(t, entry(prepare(db)), second)
  const recovered = await resume(restart)
  assert.equal(recovered.state, 'active')
  assert.equal(recovered.generation, 2)
  assert.ok(recovered.sections.requests.items[0].missing.includes('Follow-up benchmark'))
  assert.equal(publish(db, first).state, 'refused')
  denied(a, first)
  assert.equal(run(cli, [db, 'rotation']).latest, 2)
})

test('the launcher checks the published binding, pointer and generation on every restart', async (t) => {
  const db = database(t)
  assert.equal(prepareHandoff(db, {}, cli).state, 'disabled')
  assert.equal(prepare(db).state, 'missing')
  assert.equal(publish(db, 'invalid').state, 'missing')
  assert.equal(existsSync(db), false)
  const binding = publish(db, first)
  const original = entry(binding)
  denied(original, undefined)
  const wrong = structuredClone(original)
  wrong.args[wrong.args.indexOf('--generation') + 1] = '99'
  denied(wrong, first)
  writeFileSync(binding.file, JSON.stringify({ mcpServers: { coord: wrong } }, null, 2) + '\n')
  denied(wrong, first)
  assert.equal(run(cli, [db, 'rotation']).latest, 1)
  unlinkSync(binding.file)
  denied(original, first)
  assert.deepEqual(prepare(db), binding)
  const bundle = db + '.new-bundle'
  mkdirSync(bundle + '/scripts', { recursive: true })
  for (const name of ['coordinator.mjs', 'handoff.mjs', 'continuity.mjs']) {
    copyFileSync('scripts/' + name, bundle + '/scripts/' + name)
  }
  symlinkSync(resolve('adapters'), bundle + '/adapters')
  symlinkSync(resolve('scripts/board.mjs'), bundle + '/scripts/board.mjs')
  symlinkSync(cli, bundle + '/coord')
  const moved = await import(pathToFileURL(bundle + '/scripts/handoff.mjs'))
  const updated = entry(moved.prepareHandoff(db, config(db), bundle + '/coord'))
  assert.ok(updated.args.includes(bundle + '/coord'))
  assert.equal(updated.args[0], realpathSync(bundle + '/scripts/coordinator.mjs'))
  denied(original, first)
  const current = await launch(t, updated, first)
  assert.equal((await resume(current)).generation, 1)
  unlinkSync(config(db).path)
  denied(updated, first)
  assert.equal(prepare(db).state, 'missing')
  assert.equal(run(cli, [db, 'rotation']).latest, 1)
})

test('reject unsafe pointers and preserve unrelated files at the publication path', (t) => {
  const db = database(t)
  writeFileSync(db + '.real', first)
  symlinkSync(db + '.real', config(db).path)
  assert.equal(prepare(db).state, 'refused')
  assert.equal(existsSync(db), false)
  unlinkSync(config(db).path)
  const output = db + '.coordinator.mcp.json'
  writeFileSync(output, 'not a generated profile', { mode: 0o600 })
  assert.equal(publish(db, first).state, 'refused')
  assert.equal(readFileSync(output, 'utf8'), 'not a generated profile')
  assert.equal(existsSync(db), false)
})

test('watch prepares and repairs only opted-in bindings while the Paseo feed is offline', async (t) => {
  const db = database(t)
  const file = db + '.coordinator.mcp.json'
  const { path, server } = config(db)
  const scan = (enabled) => {
    const check = spawnSync(process.execPath, [
      'scripts/watch', db, '--once', '--port', '1', '--coordinator-file', path, '--coordinator-server', server
    ], {
      env: { PATH: process.env.PATH, COORD_BIN: cli, COORD_HANDOFF_AUTO: enabled ? '1' : '0' },
      encoding: 'utf8', timeout: 25000
    })
    assert.equal(check.status, 1, check.stderr)
    const result = JSON.parse(check.stdout)
    if (result.feeds.length) assert.equal(result.feeds[0].state, 'unavailable')
    return result.handoff.state
  }
  assert.equal(scan(true), 'missing')
  writeFileSync(path, first)
  assert.equal(scan(false), 'disabled')
  assert.equal(existsSync(file), false)
  assert.equal(run(cli, [db, 'rotation']).latest, 0)
  assert.equal(scan(true), 'candidate')
  const original = entry({ file })
  const a = await launch(t, original, first)
  body(await ready(a, await resume(a)))
  unlinkSync(file)
  assert.equal(scan(true), 'active')
  assert.deepEqual(entry({ file }), original)
  writeFileSync(path, second)
  assert.equal(scan(true), 'candidate')
  const b = await launch(t, entry({ file }), second)
  const view = await resume(b)
  assert.equal(view.generation, 2)
  assert.equal(view.rotation.active.generation, 1)
  body(await ready(b, view))
  refused(await a.call('coord_read', { workflow: 'resume' }))
  assert.equal(scan(true), 'active')
})
