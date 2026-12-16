import { staleTracker } from './operations.mjs'
import { execFileSync } from 'node:child_process'
import { looksRelayed } from '../adapters/paseo/relay.mjs'
import { reconcile } from '../adapters/workboard.mjs'
import { followUps, handoffLeads } from './follow-ups.mjs'
import { requestedTasks, reviewQueue } from './intake-review.mjs'

export { intakeReview } from './intake-review.mjs'

const maxBytes = 8 * 1024 * 1024

function call(cli, db, command, input) {
  return execFileSync(cli, [db, command], {
    input: JSON.stringify(input),
    encoding: 'utf8',
    stdio: 'pipe',
    maxBuffer: maxBytes,
    timeout: 20000,
    env: { ...process.env, COORD_CRASH: '' }
  })
}

function leads(snapshot, tasks, selection, relays, drafts = []) {
  const withDrafts = (items) =>
    items.length ? { ...snapshot, suggestions: [...snapshot.suggestions, ...items] } : snapshot
  const links = followUps(withDrafts(drafts), tasks)
  if (!selection?.coordinator) return links
  const monitor = {
    coordinator: selection.coordinator,
    missing: selection.missing,
    watching: selection.targets.map((t) => t.source)
  }
  const previous = withDrafts(drafts.filter((d) => d.source !== monitor.coordinator))
  return links.concat(handoffLeads(previous, monitor, links, relays))
}

function batches(snapshot, queue, available, findLinks) {
  const sources = new Map(snapshot.messages.map((m) => [m.id, m.source]))
  const proposed = []
  const selected = new Set()
  const batches = new Map()
  const claimed = new Set()
  for (const { draft, receipt } of queue
    .filter((entry) => entry.draft)
    .sort((a, b) => a.receipt - b.receipt)) {
    const source = sources.get(receipt)
    if (!selected.has(source) && selected.size >= 8) continue
    const identity = JSON.stringify([source, draft.related[0] ?? draft.title.toLowerCase()])
    if (claimed.has(identity)) continue
    const item = { source, ...draft }
    const size = Buffer.byteLength(JSON.stringify(item)) + 64
    if (size > available) continue
    claimed.add(identity)
    selected.add(source)
    available -= size
    proposed.push(item)
    if (proposed.length === 48) break
  }
  if (!proposed.length) return batches
  const held = new Set(findLinks(proposed).map((l) => l.receipt))
  for (const { source, ...item } of proposed) {
    if (held.has(item.evidence[0].receipt)) continue
    if (!batches.has(source)) batches.set(source, [])
    batches.get(source).push(item)
  }
  return batches
}

export function intakeCycle({ db, cli, workboard, selection, now = Date.now() }) {
  const counts = { pending: 0, covered: 0, saved: 0, unresolved: 0, relays: 0, context: 0, deferred: 0, failed: false }
  let snapshot, bytes
  try {
    const output = call(cli, db, 'board')
    bytes = Buffer.byteLength(output)
    snapshot = JSON.parse(output)
  } catch {
    return { ...counts, failed: true }
  }
  counts.pending = snapshot.messages.length
  if (!counts.pending) return counts
  let tasks = []
  if (workboard) {
    try {
      const result = reconcile(workboard, [...snapshot.suggestions, requestedTasks(snapshot.messages)], now)
      if (staleTracker(result.modified, now)) counts.failed = true
      else tasks = result.tasks
    } catch {
      counts.failed = true
    }
  }
  const relays = snapshot.messages.filter(looksRelayed).map((m) => m.id)
  const findLinks = (drafts) => leads(snapshot, tasks, selection, relays, drafts)
  const queue = reviewQueue(snapshot, tasks, findLinks())
  counts.covered = counts.pending - queue.length
  counts.relays = relays.length
  counts.context = queue.filter((entry) => entry.reason === 'context').length
  counts.unresolved = queue.length - counts.relays - counts.context
  counts.deferred = queue.filter((entry) => entry.draft).length
  for (const [source, items] of batches(snapshot, queue, maxBytes - bytes, findLinks)) {
    try {
      const { saved } = JSON.parse(call(cli, db, 'suggest', { source, items }))
      counts.saved += saved
      counts.covered += items.length
      counts.unresolved -= items.length
      counts.deferred -= items.length
    } catch {
      counts.failed = true
    }
  }
  return counts
}
