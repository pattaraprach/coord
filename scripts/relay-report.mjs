import { relayPlan } from './relay-plan.mjs'
import { DatabaseSync } from 'node:sqlite'
import { fingerprint, previewKeys, ledgerRow } from '../adapters/ledger.mjs'
import { day, grace } from './relay-shadow.mjs'

export function comparison(db) {
  const events = db.prepare('SELECT rowid AS id,* FROM events ORDER BY rowid').all()
  const byHash = new Map()
  const byPreview = new Map()
  for (const event of events) {
    if (event.kind === 'UNKNOWN') event.kind = ledgerRow(event.line, event.target?.split('/').at(-1))?.kind ?? 'UNKNOWN'
    byHash.set(event.hash, event)
    event.sources = []
    event.matches = []
    for (const key of previewKeys(event.line)) {
      if (!byPreview.has(key)) byPreview.set(key, [])
      byPreview.get(key).push(event)
    }
  }
  for (const { hash, host } of db.prepare('SELECT * FROM sightings').iterate())
    byHash.get(hash).sources.push(host)
  const unmatched = []
  const received = new Map()
  const keyFor = (source, receipt, part) => JSON.stringify([source,receipt,part])
  for (const { source, receipt, part, preview, observed } of db.prepare('SELECT * FROM received ORDER BY observed').iterate()) {
    received.set(keyFor(source,receipt,part), {preview,observed})
    const candidates = byPreview.get(fingerprint(preview.trimEnd())) ?? []
    if (candidates.length === 1) {
      const event = candidates[0]
      event.matches.push({ source, receipt, part, observed, clipped: preview.trimEnd() !== event.line.trimEnd() })
    } else {
      unmatched.push({ source, receipt, part, issue: candidates.length ? 'ambiguous preview' : 'no source match' })
    }
  }
  return { events, unmatched, lookup: (source, receipt, part) => received.get(keyFor(source,receipt,part)) }
}

export function relayReport(path, options = {}) {
  const { now = Date.now(), eventId, offset, rows = false } = options
  const db = new DatabaseSync(path, { readOnly: true, timeout: 1500 })
  try {
    db.exec('BEGIN')
    const trial = db.prepare('SELECT * FROM trial').get()
    if (!trial) throw Error('No comparison scan yet')
    const end = trial.start + day
    const final = end + grace
    const { events, unmatched } = comparison(db)
    if (options.operation) return relayPlan(trial, events, options)
    if (eventId !== undefined) {
      const item = events.find((e) => e.id === eventId)
      if (!item) throw Error('Unknown ledger event')
      return item
    }
    const monitors = db.prepare('SELECT * FROM monitors ORDER BY host').all().map((m) => ({
      host: m.host, errors: m.errors, stale: !!m.stale || Math.min(now, final) - m.last > grace,
      maxGapSeconds: Math.ceil(Math.max(m.gap, Math.min(now, final) - m.last) / 1000),
      ...(m.host === 'main-feed' ? {} : { rows: events.filter((e) => e.sources.includes(m.host)).length })
    }))
    const elapsed = Math.min(now, trial.last)
    const scans = new Set()
    const receipts = new Set()
    const counts = { immediate: 0, digest: 0, echo: 0, matched: 0, clipped: 0, repeated: 0,
      awaiting: 0, missing: 0, outsideLegacyFilter: 0, lateCapture: 0, lateReceipt: 0, invalid: 0, macOnly: 0, missingOnMac: 0 }
    const diff = [...unmatched]
    for (const e of events) {
      counts[e.action]++
      if (e.action === 'immediate') scans.add(e.observed)
      for (const match of e.matches) receipts.add(match.source + '/' + match.receipt)
      const issues = []
      if (elapsed - e.observed >= grace) {
        if (!e.sources.includes('local')) {
          counts.missingOnMac++
          issues.push('absent from Mac ledger')
        } else if (e.sources.length === 1) {
          counts.macOnly++
          issues.push('absent from worker ledgers')
        }
      }
      if (e.kind === 'UNKNOWN' || e.posted === null || e.posted > e.observed + 60000) {
        counts.invalid++
        issues.push('check format or clock')
      }
      if (e.posted !== null && e.observed - e.posted > grace) {
        counts.lateCapture++
        issues.push('capture over 5m')
      }
      if (e.matches.length) {
        counts.matched++
        counts.clipped += Number(e.matches.some((m) => m.clipped))
        counts.repeated += e.matches.length - 1
        if (e.matches.length > 1) issues.push('multiple receipts')
        if (e.matches[0].source !== e.target) issues.push('recipient changed')
        if (e.posted !== null && e.matches[0].observed - e.posted > grace) {
          counts.lateReceipt++
          issues.push('receipt observed after 5m')
        }
      } else if (!e.expected) {
        counts.outsideLegacyFilter++
        if (e.action !== 'echo') issues.push('outside legacy filter')
      } else if (elapsed < (e.posted ?? e.observed) + grace) counts.awaiting++
      else {
        counts.missing++
        issues.push('no receipt after 5m')
      }
      if (issues.length) diff.push({ id: e.id, kind: e.kind, issues })
    }
    if (offset !== undefined) {
      const list = rows ? events.map(({ id, kind, posted, action, sources, matches }) => ({
        id, kind, posted, action, sources, receipts: matches.length
      })) : diff
      return { total: list.length, items: list.slice(offset, offset + 25),
        next: offset + 25 < list.length ? offset + 25 : null }
    }
    return {
      mode: 'observe only', start: new Date(trial.start).toISOString(), end: new Date(end).toISOString(),
      reviewAfter: new Date(final).toISOString(), matchedMessages: receipts.size, proposedImmediateBatches: scans.size,
      last: new Date(trial.last).toISOString(), complete: trial.last >= final,
      coverageGap: monitors.some((m) => m.stale || m.maxGapSeconds > 300),
      events: events.length, ...counts, unmatched: unmatched.length, differences: diff.length, monitors
    }
  } finally {
    db.close()
  }
}
