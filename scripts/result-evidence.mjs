import { createHash } from 'node:crypto'
import { taskIdPattern } from '../adapters/identifiers.mjs'

const closed = new Set(['merged', 'live', 'done'])
const sha = /^[a-f0-9]{40}$/i
const live = /^[a-f0-9]{7,64}$/i

export function resultEvidence(item, tasks) {
  if (!tasks || item.kind !== 'request' || !item.related?.length) return
  const valid = taskIdPattern()
  const linked = [...new Set(item.related)].sort().map(id => valid.test(id) && tasks.get(id))
  if (!linked.every(task => task && closed.has(task.state))) return
  const reference = []
  const changes = []
  const stableChanges = []
  const missing = []
  const observed = []
  const stableObserved = []
  let merged = 0
  let deployed = 0
  for (const task of linked) {
    const prs = [...(task.prs ?? [])].sort((a, b) => a.n - b.n)
    if (!prs.length) missing.push(task.id)
    const labels = []
    for (const pr of prs) {
      if (!Number.isSafeInteger(pr.n) || pr.n <= 0) return
      const id = '#' + pr.n
      const commit = pr.mergedSha ?? pr.recoveredMerge
      if (pr.rawState === 'merged' && typeof pr.live === 'string' && live.test(pr.live)) {
        labels.push(id + ' live ' + pr.live.slice(0, 8))
        deployed++
      } else if (pr.rawState === 'merged' && pr.base === 'main' && typeof commit === 'string' && sha.test(commit)) {
        labels.push(id + ' merged ' + commit.slice(0, 8))
        merged++
      } else {
        labels.push(id)
        missing.push(id)
      }
      changes.push([task.id, pr.n, pr.rawState, pr.base, commit, pr.mergedAt, pr.live, pr.pushed])
      stableChanges.push([task.id, pr.n, pr.rawState, pr.base, commit, pr.mergedAt, pr.pushed])
    }
    reference.push([task.id, ...labels].join(' '))
    observed.push([task.id, task.state, task.title, prs.length ? undefined : task.touched])
    stableObserved.push([task.id, task.title, prs.length ? undefined : task.touched])
  }
  const outcomes = item.outcomes?.length || 1
  const outstanding = []
  if (missing.length) outstanding.push('No confirmed merge or deployment for ' + missing.join(', '))
  if (item.depends) outstanding.push('Check the prerequisite')
  outstanding.push(outcomes === 1 ? 'Check the requested result' : 'Check all ' + outcomes + ' requested outcomes')
  const fingerprint = createHash('sha256').update(JSON.stringify([observed, changes])).digest('hex').slice(0,24)
  const stableFingerprint = createHash('sha256')
    .update(JSON.stringify([stableObserved, stableChanges, outstanding]))
    .digest('hex')
    .slice(0, 24)
  const summary = [merged && merged + ' on main', deployed && deployed + ' deployed'].filter(Boolean).join(' · ')
  return { reference: reference.join(' · '), summary: summary || 'Only the workboard status is available', outstanding, fingerprint, stableFingerprint }
}
