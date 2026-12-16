import { DatabaseSync } from 'node:sqlite'
import { spawnSync } from 'node:child_process'
import { comparison } from '../scripts/relay-report.mjs'
import { notices } from '../scripts/relay-plan.mjs'
import { grace } from '../scripts/relay-shadow.mjs'
import { fingerprint } from '../adapters/ledger.mjs'

const [file, cadence] = process.argv.slice(2)
if (cadence && !['65', '120'].includes(cadence)) throw Error('Expected a 65 or 120 second simulation')
if (!file) throw Error('Expected a read-only relay database path')
const db = new DatabaseSync(file, { readOnly: true })
const legacy = new Map()
const rereads = []
let trial, events, unmatched
try {
  db.exec('BEGIN')
  trial = db.prepare('SELECT * FROM trial').get()
  const report = comparison(db)
  events = report.events
  unmatched = report.unmatched
  const previews = db.prepare('SELECT preview FROM received WHERE source=? AND receipt=? AND part=?')
  for (const event of events) {
    if (event.matches.some((match) => match.clipped)) rereads.push(event.line)
    for (const { source, receipt, part } of event.matches) {
      const key = source + '/' + receipt
      if (!legacy.has(key)) legacy.set(key, [])
      legacy.get(key).push({ part, text: previews.get(source, receipt, part).preview })
    }
  }
} finally {
  db.close()
}

if (cadence) {
  const interval = Number(cadence) * 1000
  for (const row of events) {
    if (row.posted === null || row.posted < trial.start) throw Error('Cannot simulate missing or prior timestamps')
    row.observed = trial.start + (Math.floor((row.posted - trial.start) / interval) + 1) * interval
  }
}

function uid(value) {
  const hex = fingerprint(value)
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20, 32)].join('-')
}

function envelope(key, text, native) {
  const origin = native ? 'agent-message" source-agent-id="' + uid('coord') : 'user-message'
  const id = native ? uid(key) : 'msg_' + trial.start + '_' + fingerprint(key).slice(0, 9)
  return '<paseo-system version="1" kind="' + origin + '" message-id="' + id + '">\n' +
    text.replaceAll('&', '&amp;').replaceAll('<', '&lt;').replaceAll('>', '&gt;').replaceAll('"', '&quot;') +
    '\n</paseo-system>'
}

const previous = [...legacy].map(([key, parts]) =>
  envelope(key, '[ledger] ' + parts.sort((a, b) => a.part - b.part).map((p) => p.text).join('\n'), false))

function cases(rows) {
  const packets = notices(trial.start, rows)
  const direct = []
  const pointers = []
  const remaining = new Map(rows.filter((r) => r.action !== 'echo').map((r) => [r.id, r]))
  const timing = { scheduledRows: remaining.size, urgentBatches: 0, unknownClockRows: 0,
    lateRows: 0, unaddressedRows: 0, maxUrgentAgeMs: 0, maxAgeMs: 0 }
  for (const p of packets) {
    let urgent = false
    for (const [id, line] of p.data) {
      const row = remaining.get(id)
      if (!row || row.line !== line || row.target !== p.target)
        throw Error('Duplicate, unexpected, changed or misrouted relay row')
      remaining.delete(id)
      const immediate = row.action === 'immediate'
      urgent ||= immediate
      if (p.due < row.observed || (immediate && p.due !== row.observed))
        throw Error('Relay schedule predates capture or holds an urgent row')
      if (!row.target) timing.unaddressedRows++
      if (row.posted === null || row.posted > row.observed + 60000) {
        timing.unknownClockRows++
        continue
      }
      const age = p.due - row.posted
      if (age > grace) timing.lateRows++
      timing.maxAgeMs = Math.max(timing.maxAgeMs, age)
      if (immediate) timing.maxUrgentAgeMs = Math.max(timing.maxUrgentAgeMs, age)
    }
    if (urgent) timing.urgentBatches++
    direct.push(envelope(p.key, p.text, true))
    pointers.push(envelope(p.key, p.reference, true))
    const read = [p.reference.slice(p.reference.indexOf('~/')), JSON.stringify(p.data)]
    if (p.linked) direct.push(...read)
    pointers.push(...read)
  }
  if (remaining.size) throw Error('Relay plan omits rows')
  return { direct, pointers, batches: packets.length, timing }
}

const shared = cases(events.filter((e) => e.matches.length))
const all = cases(events)
const inputs = { previous, rereads, sameRows: shared.direct, referenceWithRead: shared.pointers, allRows: all.direct }
const python = `
import sys,json,tiktoken
encoding=tiktoken.get_encoding("o200k_base")
groups=json.load(sys.stdin)
print(json.dumps({key:sum(len(encoding.encode_ordinary(s)) for s in items) for key,items in groups.items()}))
`
const result = spawnSync(process.env.COORD_TOKEN_PYTHON || 'python3', ['-I', '-c', python], {
  input: JSON.stringify(inputs), encoding: 'utf8', timeout: 60000
})
if (result.status !== 0) throw Error('Check the local Python tiktoken install and o200k_base cache')
const counts = JSON.parse(result.stdout)
const old = counts.previous + counts.rereads
const half = counts.previous + Math.ceil(counts.rereads / 2)
console.log(JSON.stringify({
  tokenizer: 'o200k_base', mode: 'modelled input only', cadence: cadence ? cadence + 's ideal polling' : 'observed', through: new Date(trial.last).toISOString(),
  rows: events.length, matched: events.filter((e) => e.matches.length).length, unmatchedPreviews: unmatched.length,
  clippedRows: rereads.length, oldMessages: previous.length, sameRowsBatches: shared.batches, allBatches: all.batches,
  allRowsTiming: all.timing,
  tokens: { ...counts, previousWithReads: old, previousWithHalfReadVolume: half },
  breakEvenRereadTokenPercent: counts.rereads ? Math.ceil(100 * (counts.sameRows - counts.previous) / counts.rereads) : null,
  sameRowsSavingsPercent: old ? Math.round(1000 * (old - counts.sameRows) / old) / 10 : null
}, null, 2))
