import assert from 'node:assert/strict'
import test from 'node:test'
import { checkAdmission, ciCandidates } from '../scripts/ci-admission.mjs'
import { ciState } from '../scripts/ci-pressure.mjs'
import { probeCi } from '../scripts/host-observer.mjs'

const now = 1000
const sample = { total: 64000, free: 32000, suites: [], unreadable: 0 }
const health = (prior = sample) => ({
  observers: { workers: [{ status: 'ok', at: now, host: 'runner', placement: { name: 'build' } }] },
  ci: ciState({ runner: prior }, null, now)
})
test('a fresh CI check can veto an earlier clear host before pickup', async () => {
  for (const [change, reason] of [
    [{ free: 13000 }, 'RAM below 14 GiB'],
    [{ unreadable: 1 }, 'Test inventory incomplete'],
    [{ suites: [{ count: 2, anon: 9600 }] }, 'Heavy test overlap'],
    [{ suites: [{ count: 2, anon: 30900 }] }, 'High total test memory']
  ]) {
    const result = await checkAdmission(
      health(),
      'build',
      async () => ({ ...sample, ...change }),
      () => now
    )
    assert.deepEqual(result, { allowed: false, reason })
  }
  const clear = await checkAdmission(
    health(),
    'build',
    async (host, group) => {
      assert.equal(host, 'runner')
      assert.equal(group, null)
      return sample
    },
    () => now
  )
  assert.equal(clear.allowed, true)
})
test('stale, missing and untrusted routes or changed slice observations never grant pickup', async () => {
  let calls = 0
  const read = async () => {
    calls++
    return sample
  }
  for (const [alias, at] of [
    ['other', now],
    ['build', now + 120],
    ['build', now - 1]
  ]) {
    assert.equal((await checkAdmission(health(), alias, read, () => at)).allowed, false)
  }
  assert.equal(calls, 0)
  let at = now
  assert.equal(
    (
      await checkAdmission(
        health(),
        'build',
        async () => {
          at += 16
          return sample
        },
        () => at
      )
    ).allowed,
    false
  )
  for (const failing of [
    async () => null,
    async () => {
      throw Error('offline')
    }
  ])
    assert.equal((await checkAdmission(health(), 'build', failing, () => now)).allowed, false)
  const slice = { epoch: '1111111111111111', limit: 32000, anon: 1900, kills: 0 }
  const h = health({ ...sample, slice })
  h.observers.workers[0].placement.group = 'test.slice'
  const oom = await checkAdmission(
    h,
    'build',
    async () => ({ ...sample, slice: { ...slice, kills: 1 } }),
    () => now
  )
  assert.equal(oom.reason, 'CI out-of-memory kill')
})
test('probe reads only test telemetry from the selected worker', async () => {
  const data = await probeCi('runner', null, {}, async (host, jump, group, only) => {
    assert.deepEqual([host, jump, group, only], ['runner', undefined, null, true])
    return 'cpu 1\ncpu 2\nMemAvailable: 32768000 kB\nunavailable\nunknown\n{"total":64000,"tests":[],"unreadable":0}\n'
  })
  assert.deepEqual(data, sample)
})

test('the launcher shortlist excludes pressure and stale hosts and rejects malformed slice names', async () => {
  assert.deepEqual(ciCandidates(health(), now), ['build'])
  assert.deepEqual(ciCandidates(health(), now + 120), [])
  assert.deepEqual(ciCandidates(health({ ...sample, unreadable: 1 }), now), [])
  await assert.rejects(
    probeCi('runner', 'bad name', {}, async () => assert.fail()),
    /Invalid CI host or slice/
  )
})
