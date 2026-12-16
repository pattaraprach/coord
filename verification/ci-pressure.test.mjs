import assert from 'node:assert/strict'
import test from 'node:test'
import { spawnSync } from 'node:child_process'
import { mkdirSync, writeFileSync } from 'node:fs'
import { join, dirname } from 'node:path'
import { ciSample, ciConfig, ciChecks, ciState, ciView } from '../scripts/ci-pressure.mjs'
import { observeHosts } from '../scripts/host-observer.mjs'
import { publishHealth, operations } from '../scripts/operations.mjs'
import { publishChecks, notifyChecks } from '../scripts/check-digest.mjs'
import { database, run } from './mcp-fixture.mjs'

const now = Math.floor(Date.now() / 1000)
const slice = { epoch: 'abcdef0123456789', limit: 27000, anon: 700, kills: 36 }
const group = 'machine.slice/ci.slice'
const measure = (tests = [], options = {}) => ciSample(JSON.stringify({
  total: 64000, tests, unreadable: 0, ...options
}), 24000, options.slice && group)
const busy = (n) => measure([['Example.Architecture.Tests', 3, n, 3]])
const tick = (sample, prior, at = now) => ciState({ build: sample }, prior, at)

test('the Linux probe groups test app hosts without counting the CLI or exporting private paths and arguments', (t) => {
  const root = dirname(database(t))
  writeFileSync(join(root, 'meminfo'), 'MemTotal: 65536000 kB\n')
  for (const [pid, comm, args] of [
    ['1', 'Rsh.Erp.Archite', '/private/a/Example.Architecture.Tests\0@@\0secret'],
    ['2', 'Example.Archite', '/private/b/Example.Architecture.Tests\0--arg'],
    ['3', 'dotnet', 'dotnet\0/private/c/Example.Architecture.Tests.dll\0secret'],
    ['4', 'dotnet', 'dotnet\0test\0/private/c/Example.Architecture.Tests.dll'],
    ['5', 'dotnet', 'dotnet\0exec\0/private/a/testhost.dll']
  ]) {
    const dir = join(root, pid)
    mkdirSync(dir)
    writeFileSync(join(dir, 'comm'), comm)
    writeFileSync(join(dir, 'cmdline'), args)
    writeFileSync(join(dir, 'status'), 'Name: t\nVmRSS: 13000000 kB\nRssAnon: 8388608 kB\nSig: 0xfffff\n')
  }
  const result = spawnSync('python3', ['-B', '-c',
    'import runpy,json,sys,pathlib;print(json.dumps(runpy.run_path("scripts/ci-probe.py")["probe"](pathlib.Path(sys.argv[1]),None)))',
    root], { encoding: 'utf8' })
  assert.equal(result.status, 0, result.stderr)
  assert.doesNotMatch(result.stdout, /private|secret|--arg/)
  assert.deepEqual(JSON.parse(result.stdout), { total: 64000, unreadable: 0, tests: [['Example.Architecture.Tests', 3, 24576, 3]] })
})

test('green CI can still be expensive, changing memory values do not send repeated alerts', async (t) => {
  const db = database(t)
  const first = tick(busy(24000))
  assert.match(ciChecks(first)[0].reason, /Heavy test overlap/)
  const health = { ci: first, at: now }
  publishHealth(db, health)
  const report = run(process.execPath, ['scripts/answer-feedback.mjs', db + '.answers.sqlite', 'ci', 'build'])
  assert.equal(report.hosts.build.state, 'defer-heavy')
  assert.equal(report.hosts.build.suites[0].locations, 3)
  assert.equal(report.recent[0].testsMiB, 24000)
  assert.ok(operations(db, { messages: [], history: [], suggestions: [] }, null, []).alerts.some((item) => item.id === 'ci/build'))
  const second = tick(busy(23000), first)
  assert.equal(second.history.length, 1)
  const sent = []
  for (const [i, ci] of [first, second].entries()) {
    const at = now * 1000 + i * 1900000
    publishChecks(db, 'main', { tasks: [], latest: { coordinatorChecks: [], readAt: at } }, ciChecks(ci))
    await notifyChecks(db, 'main', async (_, text) => sent.push(text), at)
  }
  assert.equal(sent.length, 1)
  assert.match(sent[0], /ci\/build/)
  assert.equal(ciView(second, 'build', now + 181).hosts.build.state, 'unknown')
  assert.equal(tick(measure(), second).history.length, 1)
  const recovered = tick(measure(), second)
  assert.equal(ciView(recovered, 'build').hosts.build.state, 'clear')
  assert.deepEqual(ciChecks(recovered), ciChecks(first))
  const later = tick(measure(), recovered, now + 31 * 60)
  assert.deepEqual(ciChecks(later, now + 31 * 60), ciChecks(first))
  const expired = tick(measure(), later, now + 35 * 60)
  assert.deepEqual(ciChecks(expired, now + 35 * 60), [])
})

test('separate small shards do not raise a duplicate alarm and one heavy suite can warn before the next run', () => {
  assert.equal(ciChecks(tick(measure([['Suite.Tests', 4, 900, 4]]))).length, 0)
  const active = tick(measure([['Suite.Tests', 1, 4900, 1]]))
  assert.equal(active.hosts.build.state, 'defer-heavy')
  assert.equal(ciChecks(active).length, 0)
  assert.match(ciChecks(tick(measure([['Suite.Tests', 1, 9100, 1]])))[0].reason, /Heavy test/)
})

test('an existing kill count is baseline only and a new kill survives a missed sample and a restart', () => {
  const first = tick(measure([], { slice }))
  assert.deepEqual(ciChecks(first), [])
  const gap = tick(null, first)
  assert.equal(gap.hosts.build.state, 'unknown')
  const recovered = tick(measure([], { slice: { ...slice, kills: 37 } }), JSON.parse(JSON.stringify(gap)))
  assert.equal(recovered.history[0].newKills, 1)
  assert.match(ciChecks(recovered)[0].reason, /out-of-memory/)
  assert.equal(ciChecks(tick(measure([], { slice: { ...slice, epoch: 'eeeeeeeeeeeeeeee', kills: 50 } }), first)).length, 0)
  assert.match(ciChecks(tick(measure([], { slice: { ...slice, anon: 26000 } })))[0].reason, /near limit/)
})

test('bad probes cannot create false clearance or alter worker slots, runner-only hosts never enter dispatch', async (t) => {
  assert.throws(() => ciConfig('{"bad":"foo.slice; id"}'))
  assert.equal(ciSample('{}', 2000, group), null)
  assert.equal(measure([['bad\nname', 2, 9000, 1]]), null)
  const old = process.env.COORD_CI_HOSTS
  t.after(() => { if (old === undefined) delete process.env.COORD_CI_HOSTS
    else process.env.COORD_CI_HOSTS = old })
  process.env.COORD_CI_HOSTS = JSON.stringify({ runner: group, dev: null })
  const recorded = []
  const data = 'cpu 10 0 10 80 0 0 0 0\ncpu 15 0 15 95 0 0 0 0\nMemAvailable: 2048000 kB\n[]\n[23000,0]\n'
  const result = await observeHosts('dev', (r) => recorded.push(r), async (host) =>
    data + (host === 'dev' ? 'unknown' : JSON.stringify({ total: 32000, unreadable: 0, tests: [], slice })))
  assert.deepEqual(recorded.map((r) => [r.host, r.slots]), [['observed-dev', 0]])
  assert.equal(result.workers[0].status, 'ok')
  assert.equal(result.ci.dev, null)
  assert.equal(result.ci.runner.slice.kills, 36)
  assert.match(ciChecks(tick(result.ci.runner))[0].reason, /Low available/)
})
