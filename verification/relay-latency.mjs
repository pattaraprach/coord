import { DatabaseSync } from 'node:sqlite'
import { pathToFileURL } from 'node:url'
import { previews } from '../adapters/ledger.mjs'
import { relayTimeline } from '../adapters/paseo/relay.mjs'
import { comparison } from '../scripts/relay-report.mjs'
import { exceptionsFor, historicalParts, explainPart } from './relay-exceptions.mjs'
import { day, grace } from '../scripts/relay-shadow.mjs'

function minuteBeginning(line) {
  const stamp = line.split('\t', 1)[0]
  if (!/^\d{4}-\d\d-\d\dT\d\d:\d\dZ$/.test(stamp)) return null
  const value = Date.parse(stamp)
  return Number.isFinite(value) && new Date(value).toISOString().slice(0, 16) + 'Z' === stamp ? value : null
}

function snapshot(path) {
  const shadow = new DatabaseSync(path + '.relay/shadow.sqlite', { readOnly: true, timeout: 1500 })
  try {
    shadow.exec('BEGIN')
    const { start, last } = shadow.prepare('SELECT start,last FROM trial').get()
    const { events, unmatched } = comparison(shadow)
    const find = shadow.prepare('SELECT preview,observed FROM received WHERE source=? AND receipt=? AND part=?')
    const counts = { events: events.length, echo: 0, excludedExceptEcho: 0, unreceived: 0,
      invalidOther: 0, invalidOutsideLegacy: 0, unmatchedPreviews: unmatched.length }
    const rows = []
    for (const e of events) {
      const excluded = !e.expected && !e.matches.length && e.action !== 'echo'
      if (e.action === 'echo') counts.echo++
      if (excluded) counts.excludedExceptEcho++
      if (e.expected && !e.matches.length) counts.unreceived++
      if (e.kind === 'UNKNOWN' || e.posted === null || e.posted > e.observed + 60000)
        counts[excluded ? 'invalidOutsideLegacy' : 'invalidOther']++
      for (const m of e.matches) rows.push({
        id: e.id, target: e.target, posted: e.posted, minute: e.posted === null ? minuteBeginning(e.line) : null, ...m, repeated: e.matches.length > 1,
        preview: find.get(m.source, m.receipt, m.part).preview
      })
    }
    return { start, ...exceptionsFor(events, unmatched, find, start), last, complete: last >= start + day + grace, rows, counts }
  } finally {
    shadow.close()
  }
}

function readReceipts(path, rows, historical) {
  const db = new DatabaseSync(path, { readOnly: true, timeout: 1500 })
  try {
    db.exec('BEGIN')
    rows.push(...historicalParts(db, historical))
    const read = db.prepare('SELECT id,source,position,text FROM receipts WHERE id=?')
    return new Map([...new Set(rows.map(r => r.receipt))].map(id => [id, read.get(id)]))
  } finally {
    db.close()
  }
}

export async function latencyAudit(path, port = 6767, timeline = relayTimeline) {
  const { start, rows, last, complete, counts, historical, collisions } = snapshot(path)
  const matchedParts = rows.length
  const matchedReceipts = new Set(rows.map(r => r.receipt)).size
  rows.push(...collisions)
  const receipts = readReceipts(path, rows, historical)
  const result = {
    mode: 'observe only', through: new Date(last).toISOString(), complete,
    ...counts, receipts: matchedReceipts, matchedParts, onTime: 0, late: 0, unverified: 0,
    preTrialLinesReceived: [], ambiguousParts: [], minuteBounds: [],
    observedLate: 0, maxTransportMs: null, maxObservationLagMs: null, exceptions: []
  }
  for (const [source, parts] of Object.entries(Object.groupBy(rows, r => r.source))) {
    const candidates = [...receipts.values()].filter(r => r?.source === source)
    let times
    try {
      if (candidates.length) times = await timeline(source, candidates, port)
    } catch {
      times = undefined
    }
    for (const r of parts) {
      const item = receipts.get(r.receipt)
      if (r.historical || r.ids) {
        explainPart(r, item, times, start, last, result)
        continue
      }
      const matches = times?.get(item?.text)
      const { at, position } = matches?.[0] ?? {}
      const observedMs = r.posted === null ? null : r.observed - r.posted
      const detail = { id: r.id, receipt: r.receipt, observedMs }
      if (observedMs > grace) result.observedLate++
      if (r.repeated) detail.issue = 'multiple receipts'
      else if (r.target !== source || item?.source !== source) detail.issue = 'wrong session or missing receipt'
      else if (previews(item.text)[r.part] !== r.preview) detail.issue = 'preview differs from receipt'
      else if (!times) detail.issue = 'timeline unavailable or incomplete'
      else if (matches?.length !== 1 || position !== item.position) detail.issue = 'no unique exact receipt at saved position'
      else if (r.minute !== null && Number.isFinite(at) && at >= r.minute && at <= r.observed) {
        const upperMs = at - r.minute
        const lowerMs = Math.max(0, upperMs - 59999)
        result.minuteBounds.push({ id: r.id, receipt: r.receipt, lowerMs, upperMs })
        if (upperMs <= grace) result.onTime++
        else if (lowerMs > grace) result.late++
        else detail.issue = 'minute precision spans deadline'
        if (!detail.issue) continue
      } else if (r.posted === null || !Number.isFinite(at) || at < r.posted || at > r.observed)
        detail.issue = 'inconsistent clock'
      if (detail.issue) {
        result.unverified++
        result.exceptions.push(detail)
        continue
      }
      const transportMs = at - r.posted
      const observationLagMs = r.observed - at
      result.maxTransportMs = Math.max(result.maxTransportMs ?? 0, transportMs)
      result.maxObservationLagMs = Math.max(result.maxObservationLagMs ?? 0, observationLagMs)
      if (transportMs > grace) result.late++
      else result.onTime++
      if (observedMs > grace) result.exceptions.push({ ...detail, transportMs, observationLagMs })
    }
  }
  return result
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const [, , path, port = '6767'] = process.argv
  if (!path) throw Error('Usage: node verification/relay-latency.mjs PROJECT_DATABASE [PASEO_PORT]')
  const result = await latencyAudit(path, Number(port))
  console.log(JSON.stringify(result, null, 2))
  if (result.unverified || result.late || result.unmatchedPreviews || result.unreceived) process.exitCode = 1
}
