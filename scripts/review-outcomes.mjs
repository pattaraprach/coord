import { isReport, mergedReviews } from './github-review.mjs'

export async function reviewOutcomes(rows, receipts, open, read = mergedReviews) {
  const reviewer = process.env.COORD_QUESTIONS_REVIEWER
  const repo = process.env.COORD_QUESTIONS_REPO
  if (!reviewer || !/^[\w.-]+\/[\w.-]+$/.test(repo) || !Array.isArray(receipts)) return []
  const closed = new Map()
  for (const r of receipts) {
    if (open.has(r.ref) || !/^[1-9]\d{0,9}$/.test(r.pr) || !/^[a-f0-9]{7,40}$/.test(r.head)) continue
    closed.set(r.ref, closed.has(r.ref) ? null : r)
  }
  const pending = []
  const outcomes = []
  for (const row of rows) {
    if (!isReport(row) || !['ack', 'progress', 'proof'].includes(row.stage)) continue
    const previous = closed.get(row.ref)
    if (!previous || previous.revision !== row.revision) continue
    const e = row.question.external
    if (e.url !== 'https://github.com/' + repo + '/pull/' + previous.pr ||
        e.prs.length !== 1 || e.prs[0] !== previous.pr ||
        (e.head && e.head.toLowerCase() !== previous.head)) continue
    const current = previous.replacement ? closed.get(previous.replacement) : previous
    if (!current || current.pr !== previous.pr || current.replacement ||
        (current !== previous && (current.head.startsWith(previous.head) || previous.head.startsWith(current.head)))) continue
    const key = { batch: row.batch, ref: row.ref, revision: row.revision, reviewer,
      repo, pr: current.pr, reference: current.ref, sourceRevision: current.revision }
    const saved = row.reviewOutcome
    if (saved && Object.entries(key).every(([k,v]) => saved[k] === v) && saved.head.startsWith(current.head))
      outcomes.push(saved)
    else pending.push({ key, head: current.head })
  }
  if (pending.length) {
    const merged = await read(repo, [...new Set(pending.map(({key}) => key.pr))], reviewer)
    for (const { key, head } of pending) {
      const commit = merged.get(key.pr)
      if (commit?.startsWith(head)) outcomes.push({ ...key, head: commit, at: Date.now() })
    }
  }
  return outcomes
}
