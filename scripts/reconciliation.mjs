import { createHash } from 'node:crypto'
import { resultEvidence } from './result-evidence.mjs'
import { reportKey } from './topic-reports.mjs'
import { candidateFor, intakeReview } from './intake-review.mjs'

const hasGap = ({ stage }) => ['unmatched', 'missing', 'dropped'].includes(stage)

const labels = {
  approval: 'Possible approval',
  status: 'Status question',
  update: 'Status report',
  steering: 'Possible change of scope',
  multiple: 'Multiple outcomes',
  missing_evidence: 'Check evidence',
  follow_up: 'Possible follow-up',
  review: 'Review wording',
  matched: 'Possible match'
}

function stage(item, tasks, report) {
  if (!item.related.length && report) return 'reported'
  if (!item.related.length) return 'unmatched'
  if (!tasks) return 'unavailable'
  const states = item.related.map((id) => tasks.get(id)?.state)
  if (states.includes('dropped')) return 'dropped'
  if (states.some((state) => !state || state === 'missing')) return 'missing'
  if (states.every((state) => ['done', 'merged', 'live'].includes(state))) return report ? 'reported' : 'proof'
  if (states.some((state) => ['waiting', 'waiting-owner', 'parked', 'blocked'].includes(state))) return 'waiting'
  return 'tracked'
}

const active = new Set(['planned', 'untriaged', 'building', 'waiting-worker', 'review', 'fix', 'waiting', 'waiting-owner', 'blocked'])

export function tracking(snapshot, fresh, reports) {
  const candidate = candidateFor(snapshot, fresh)
  const tasks = fresh && new Map(fresh.map(t => [t.id, t]))
  return snapshot.suggestions.filter(item => item.kind === 'request').map(item => {
    const result = resultEvidence(item, tasks)
    const digest = result && reportKey(item, result.fingerprint)
    const report = reports?.find(r => r.source === item.source && r.key === item.key && r.revision === item.revision &&
      (item.related.length ? digest && digest === r.digest : !r.digest))
    const possible = report ? undefined : candidate(item)
    const automatic = possible && active.has(tasks?.get(possible)?.state) &&
      item.outcomes?.length === 1 && item.outcomes[0].trim() === item.evidence[0].quote.trim() && !item.depends
      ? possible : undefined
    const related = automatic ? [automatic] : item.related
    const gaps = tasks ? related.flatMap(id => {
      const state = tasks.get(id)?.state || 'missing'
      return ['dropped', 'missing'].includes(state) ? [id + ' ' + state] : []
    }) : []
    return {
      source: item.source, key: item.key, revision: item.revision,
      stage: stage({ related }, tasks, report), automatic, candidate: automatic ? undefined : possible,
      receipt: Math.min(...item.evidence.map(e => e.receipt)), gaps, report, result: result && { ...result, digest }
    }
  })
}

export function reconciliation(snapshot, briefing, links, stale) {
  const fresh = briefing && !briefing.unavailable && !stale ? briefing.tasks : undefined
  const review = intakeReview(snapshot, fresh, links, fresh ? briefing.releasePlan : undefined)
  const context = review.filter((row) => row.reason === 'context')
  const remaining = review
    .filter((row) => row.reason !== 'relay' && row.reason !== 'context')
    .map((row) => ({ ...row, label: labels[row.reason] ?? 'Unclassified message' }))
  const topics = tracking(snapshot, fresh, briefing?.reports)
  return {
    compared: !!fresh,
    pending: snapshot.messages.length,
    relays: review.length - remaining.length - context.length,
    context,
    unresolved: remaining.length,
    remaining,
    gapCount: topics.filter(hasGap).length,
    topics
  }
}

export function gapChecks(intake) {
  const rows = new Map()
  const revisions = new Map()
  const gaps = new Map()
  for (const topic of intake.topics) {
    const { stage, receipt } = topic
    if (!hasGap(topic)) continue
    if (!gaps.has(receipt)) gaps.set(receipt, new Set())
    if (topic.candidate) gaps.get(receipt).add('Possible match ' + topic.candidate)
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
  for (const [receipt, versions] of revisions) {
    const row = rows.get(receipt)
    const names = [...gaps.get(receipt)].sort()
    if (names.length) row.action = names.join(', ') + '. ' + row.action
    row.revision = createHash('sha256').update(JSON.stringify(versions.sort())).digest('hex')
  }
  return rows
}

export function intakeChecks(intake) {
  const rows = gapChecks(intake)
  for (const { receipt, action: instruction, label, related } of intake.remaining) {
    const action = (related?.length ? 'Check ' + related.join(', ') + '. ' : '') + instruction
    const gap = rows.get(receipt)
    if (gap) gap.action += ' ' + action
    else rows.set(receipt, { id: 'message/' + receipt, reason: label, action })
  }
  for (const { receipt, stage, result } of intake.topics) {
    if (stage !== 'proof' || !result) continue
    const row = rows.get(receipt) ?? {
      id: 'message/' + receipt, reason: 'Check result',
      action: 'Compare outcomes to evidence. Use reported with resultRevision. Never infer completion from a merge.'
    }
    row.results ??= []
    row.results.push({
      digest: result.digest, fingerprint: result.fingerprint,
      stableFingerprint: result.stableFingerprint,
      reference: result.reference, outstanding: result.outstanding
    })
    row.results.sort((a, b) => a.digest.localeCompare(b.digest))
    rows.set(receipt, row)
  }
  return [...rows.values()].sort((a, b) => a.id.localeCompare(b.id))
}
