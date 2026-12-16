import assert from 'node:assert/strict'
import { spawnSync } from 'node:child_process'
import { cpSync, mkdtempSync, rmSync, writeFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

const coord = resolve(process.argv[2])
const checker = fileURLToPath(new URL('./node_modules/.bin/everystate', import.meta.url))
const reference = process.env.TLA2TOOLS_JAR
const dir = mkdtempSync(join(tmpdir(), 'coord-models-'))

function run(command, args, expected = 0, input) {
  const result = spawnSync(command, args, {
    cwd: dir, input, encoding: 'utf8', timeout: 30000,
    env: { ...process.env, COORD_CRASH: '' },
  })
  if (result.error) throw result.error
  assert.equal(result.status, expected, [command, ...args, result.stdout, result.stderr].join(' '))
  return result.stdout.trim()
}

function check(spec, config, expected, property) {
  const args = ['-workers', '1', '-config', config + '.cfg', spec + '.tla']
  const result = JSON.parse(run(checker, ['-json', ...args], expected))
  assert.equal(result.status, { 0: 'ok', 12: 'invariant', 13: 'liveness' }[expected])
  if (property) assert.equal(result.name, property)
  if (reference) {
    const output = run('java', ['-Xmx256m', '-XX:+UseParallelGC', '-cp', resolve(reference), 'tlc2.TLC', ...args], expected)
    if (property) assert.ok(output.includes(property), output)
    else assert.ok(output.includes(result.distinct + ' distinct states found'), output)
  }
  console.log(config, property ? 'rejected as expected by ' + property : result.distinct + ' states passed')
}

function checkTrace() {
  const db = join(dir, 'trace.sqlite')
  const inspect = () => {
    const { receipts, sources } = JSON.parse(run(coord, [db, 'inbox']))
    return {
      seen: receipts.map(r => r.position),
      pending: receipts.filter(r => r.is_pending).map(r => r.position),
      cursor: sources.length ? sources[0].contiguous_position : 0,
      count: receipts.length,
    }
  }
  const trace = [{ state: inspect() }]
  for (const position of [1, 3, 3, 2]) {
    const event = { source: 'demo', id: 'e' + position, position, text: 'Compare two mockups' }
    const receipt = JSON.parse(run(coord, [db, 'capture'], 0, JSON.stringify(event)))
    const state = inspect()
    assert.equal(receipt.acknowledged, true)
    assert.equal(receipt.acknowledged_position, state.cursor)
    trace.push({ action: 'CaptureEvent', params: [position], state })
  }
  const args = ['conform', '-trace', 'trace.json', 'Capture.tla']
  writeFileSync(join(dir, 'trace.json'), JSON.stringify(trace))
  console.log(run(checker, args))
  trace[2].state.cursor = 3
  writeFileSync(join(dir, 'trace.json'), JSON.stringify(trace))
  run(checker, args, 20)
  const batch = join(dir, 'page.sqlite')
  const messages = [2, 5].map(seq => ({ seq, text: 'First pass' }))
  const page = { source: 'demo', state: 'idle', epoch: 'a', after: 0, through: 7, observed_at: 12, messages }
  const { feed } = JSON.parse(run(coord, [batch, 'sync'], 0, JSON.stringify(page)))
  assert.equal(feed.through, 7)
  const { receipts } = JSON.parse(run(coord, [batch, 'inbox']))
  const pageTrace = [trace[0], { action: 'CapturePage', params: [2], state: {
    seen: receipts.map(r => r.position), pending: receipts.filter(r => r.is_pending).map(r => r.position),
    count: receipts.length, cursor: feed.position,
  } }]
  const resumed = { ...page, epoch: 'b', after: 2, through: 3, observed_at: 13,
    replay: { epoch: 'a', through: 7, position: 2, sha256: '659dcb33290f2e8c43caba045dc71463756a9b1b05938d10f9169557112ad402' },
    messages: [{ seq: 3, text: 'First pass' }] }
  const reply = JSON.parse(run(coord, [batch, 'sync'], 0, JSON.stringify(resumed)))
  assert.equal(reply.captured, 1)
  const saved = JSON.parse(run(coord, [batch, 'inbox'])).receipts
  pageTrace.push({ action: 'Replay', state: {
    seen: saved.map(r => r.position), pending: saved.filter(r => r.is_pending).map(r => r.position),
    count: saved.length, cursor: reply.feed.position,
  } })
  writeFileSync(join(dir, 'trace.json'), JSON.stringify(pageTrace))
  console.log(run(checker, args))
  console.log('Rejected a trace that acknowledged event 3 before event 2')
}

try {
  cpSync(new URL('./models/', import.meta.url), dir, { recursive: true })
  assert.equal(run(checker, ['--version']), 'everystate 0.4.12')
  check('Capture', 'Capture', 0)
  check('Capture', 'ShortReplay', 12, 'OneReceiptPerEvent')
  check('Capture', 'SharedCursor', 12, 'NoSkippedReceipt')
  check('Capture', 'CursorOnly', 12, 'NoSkippedReceipt')
  check('Dispatch', 'Dispatch', 0)
  check('Dispatch', 'NoPickup', 12, 'Authorized')
  check('Dispatch', 'BlindRetry', 12, 'NoDuplicate')
  check('Dispatch', 'EarlyRelease', 12, 'HoldCapacity')
  check('Dispatch', 'Silent', 13, 'VisibleOutcome')
  check('Pickup', 'Pickup', 0)
  check('Pickup', 'RepeatProfile', 12, 'OneEffect')
  check('Lease', 'Lease', 0)
  check('Lease', 'ExpiredCapacity', 12, 'Reserved')
  check('Lease', 'LateProof', 12, 'Current')
  check('Lease', 'LostPickup', 12, 'Visible')
  check('Fleet', 'Fleet', 0)
  check('Fleet', 'SeparateBudgets', 12, 'OneSlot')
  check('Fleet', 'MissingLedger', 12, 'OneSlot')
  check('Handoff', 'Handoff', 0)
  check('Handoff', 'Unfenced', 12, 'CurrentWriter')
  check('Handoff', 'Unchecked', 12, 'CurrentBriefing')
  check('Successor', 'Successor', 0)
  check('Successor', 'Unapproved', 12, 'OwnerConsent')
  check('Successor', 'Overlap', 12, 'OneClock')
  check('Successor', 'Forget', 12, 'OneWake')
  check('Successor', 'SkipMode', 12, 'RequestedMode')
  check('Successor', 'Another', 12, 'OneReplacement')
  if (reference) console.log('TLC confirmed all twenty-three verdicts')
  checkTrace()
} finally {
  rmSync(dir, { recursive: true, force: true })
}
