import assert from 'node:assert/strict'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, writeFileSync, rmSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { sessions, resolveSessions } from '../adapters/paseo/coordinator.mjs'

const first = '00000000-0000-0000-0000-000000000001'
const second = '00000000-0000-0000-0000-000000000002'

function pointer(t) {
  const dir = mkdtempSync(join(tmpdir(), 'coord-handoff-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  return join(dir, 'pointer')
}

test('re-read the coordinator at each poll, leave pinned sources intact, never infer a session', (t) => {
  const file = pointer(t)
  const configured = { 'coordinator-file': file, 'coordinator-server': 'srv_local', agent: ['srv_other/worker'] }
  const config = sessions(configured)
  const poll = () => resolveSessions(config)
  assert.throws(() => sessions({ ...configured, 'coordinator-server': undefined }))
  assert.equal(poll().missing, true)
  writeFileSync(file, first + '\n')
  assert.deepEqual(
    poll().targets.map((t) => t.source),
    ['paseo/srv_local/' + first, 'paseo/srv_other/worker']
  )
  writeFileSync(file, second)
  assert.equal(poll().coordinator, 'paseo/srv_local/' + second)
  assert.deepEqual(
    poll().targets.map((t) => t.agent),
    [second, 'worker']
  )
  writeFileSync(file, first + '\n' + second)
  assert.equal(poll().missing, true)
  assert.deepEqual(
    poll().targets.map((t) => t.agent),
    ['worker']
  )
  writeFileSync(file, first)
  assert.equal(poll().coordinator, 'paseo/srv_local/' + first)
  assert.equal(resolveSessions(sessions({ ...configured, agent: ['srv_local/' + first] })).targets.length, 1)
})

test('malformed pointer publishes an actionable warning without erasing prior messages', (t) => {
  const file = pointer(t)
  const db = file + '.sqlite'
  const bin = process.env.COORD_BIN ?? 'target/debug/coord'
  execFileSync(bin, [db, 'capture'], {
    input: JSON.stringify({
      source: 'paseo/srv_local/' + first,
      position: 1,
      id: 'a',
      text: 'Record the benchmark'
    })
  })
  writeFileSync(file, 'invalid')
  assert.throws(
    () =>
      execFileSync(
        process.execPath,
        [
          'scripts/watch',
          db,
          '--board',
          '--once',
          '--coordinator-file',
          file,
          '--coordinator-server',
          'srv_local'
        ],
        { stdio: 'pipe' }
      ),
    (e) => e.status === 1 && e.stderr.toString().includes('Coordinator pointer unavailable')
  )
  const snapshot = readFileSync(join(file, '..', 'Coord.html'), 'utf8')
    .split('id="snapshot" type="application/json">')[1]
    .split('</script>')[0]
  const board = JSON.parse(snapshot)
  assert.equal(board.monitor.missing, true)
  assert.deepEqual(board.monitor.watching, [])
  assert.equal(board.messages[0].text, 'Record the benchmark')
})
