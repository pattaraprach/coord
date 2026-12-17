import { fingerprint, previewKeys, previews } from '../adapters/ledger.mjs'

export function exceptionsFor(events, unmatched, lookup, start) {
  const pending = events.filter(e => e.expected && !e.matches.length)
  const historical = pending.filter(e => e.posted !== null && e.posted < start)
  const collisions = []
  for (const {source, receipt, part, issue} of unmatched) {
    if (issue !== 'ambiguous preview') continue
    const { preview, observed } = lookup(source, receipt, part)
    const key = fingerprint(preview.trimEnd())
    const ids = events.filter(e => e.target === source && previewKeys(e.line).includes(key)).map(e => e.id)
    if (ids.length > 1) collisions.push({ ids, source, receipt, part, preview, observed })
  }
  return { historical, collisions }
}

export function historicalParts(db, historical) {
  const parts = []
  const read = db.prepare("SELECT id,source,position,text FROM receipts WHERE source=? AND instr(text,'[ledger] ')>0")
  for (const [source, rows] of Object.entries(Object.groupBy(historical, e => e.target))) {
    const full = new Map(rows.map(e => [e.line, e.id]))
    for (const item of read.iterate(source)) {
      for (const [part, preview] of previews(item.text).entries()) {
        const id = full.get(preview)
        if (id) parts.push({ source, receipt: item.id, part, preview, historical: id })
      }
    }
  }
  return parts
}

export function explainPart(row, item, times, start, last, result) {
  if (item?.source !== row.source || previews(item.text)[row.part] !== row.preview) return
  const matches = times?.get(item.text)
  if (matches?.length !== 1 || matches[0].position !== item.position) return
  const at = matches[0].at
  if (!Number.isFinite(at) || at < start || at > (row.observed ?? last)) return
  const evidence = { receipt: item.id, part: row.part, at }
  if (row.historical) result.preTrialLinesReceived.push({ id: row.historical, ...evidence })
  else result.ambiguousParts.push({ candidates: row.ids, ...evidence })
}
