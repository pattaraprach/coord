import { createHash } from 'node:crypto'
import { intakeReview } from './intake-review.mjs'

function stage(item, tasks, report) {
  if (!item.related.length && report) return 'reported'
  if (!item.related.length) return 'unmatched'
  if (!tasks) return 'unavailable'
  const states = item.related.map((id) => tasks.get(id))
  if (states.includes('dropped')) return 'dropped'
  if (states.some((state) => !state || state === 'missing')) return 'missing'
  if (states.every((state) => ['done', 'merged', 'live'].includes(state))) return 'proof'
  if (states.includes('dropped')) return 'dropped'
  if (states.some((state) => ['waiting', 'waiting-owner', 'parked', 'blocked'].includes(state))) return 'waiting'
  return 'tracked'
}

export function reconciliation(snapshot, briefing, links, stale) {
  const review = intakeReview(snapshot, briefing?.tasks, links)
  const remaining = review.filter((row) => row.reason !== 'relay')
  const tasks =
    !briefing || briefing.unavailable || stale ? null : new Map(briefing.tasks.map((t) => [t.id, t.state]))
  const topics = snapshot.suggestions
    .filter((item) => item.kind === 'request')
    .map((item) => {
      const report = briefing?.reports?.find(
        (r) => r.source === item.source && r.key === item.key && r.revision === item.revision
      )
      const gaps = tasks
        ? item.related.flatMap((id) => {
            const state = tasks.get(id) || 'missing'
            return ['dropped', 'missing'].includes(state) ? [id + ' ' + state] : []
          })
        : []
      return {
        source: item.source,
        key: item.key,
        revision: item.revision,
        stage: stage(item, tasks, report),
        receipt: Math.min(...item.evidence.map((e) => e.receipt)),
        gaps,
        report
      }
    })
  return {
    pending: snapshot.messages.length,
    relays: review.length - remaining.length,
    unresolved: remaining.length,
    remaining,
    topics
  }
}

export function intakeChecks(intake) {
  const rows = new Map()
  const revisions = new Map()
  const gaps = new Map()
  for (const topic of intake.topics) {
    const { stage, receipt } = topic
    if (!['unmatched', 'missing', 'dropped'].includes(stage)) continue
    if (!gaps.has(receipt)) gaps.set(receipt, new Set())
    for (const gap of topic.gaps ?? []) gaps.get(receipt).add(gap)
    if (!revisions.has(receipt)) revisions.set(receipt, [])
    revisions.get(receipt).push(JSON.stringify([topic.source, topic.key, topic.revision, stage]))
    if (rows.get(receipt)?.reason === 'Dropped match') continue
    rows.set(receipt, {
      id: 'message/' + receipt,
      reason: stage === 'dropped' ? 'Dropped match' : 'Missing work link',
      action:
        stage === 'dropped'
          ? 'Check the reason for dropping this work and find its replacement or missing result.'
          : 'Compare the original ask with existing tasks and proof. A suggestion grants no authority.'
    })
  }
  for (const { receipt, action } of intake.remaining) {
    rows.set(receipt, { id: 'message/' + receipt, reason: 'Unclassified message', action })
  }
  for (const [receipt, versions] of revisions) {
    const row = rows.get(receipt)
    const names = [...gaps.get(receipt)].sort()
    if (names.length) row.action = names.join(', ') + '. ' + row.action
    row.revision = createHash('sha256').update(JSON.stringify(versions.sort())).digest('hex')
  }
  return [...rows.values()].sort((a, b) => a.id.localeCompare(b.id))
}
