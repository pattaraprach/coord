import { execFile } from 'node:child_process'
import { promisify } from 'node:util'

const exec = promisify(execFile)
export const unavailable = 'GitHub check unavailable. Main must verify the latest revision.'

export function isReport({ question, choice }) {
  return !!question.external?.report && choice === question.external.report
}

export function githubReview(row) {
  const review = row.question.external
  if (!review) return
  return {
    prs: review.prs,
    url: review.url,
    askedAtHead: review.head,
    ownerReport: isReport(row)
      ? (row.history.find((e) => e.stage === 'recorded')?.detail ?? 'Pending check')
      : undefined,
    rule: isReport(row)
      ? 'Report only. Verify the current head on GitHub before acting and reconcile the open question in oq.'
      : 'Only GitHub confirms approval. Verify the current head there.'
  }
}

export function observation(pr, head, reviewer) {
  if (!reviewer || !/^[0-9a-f]{7,40}$/i.test(head) || !/^[0-9a-f]{40}$/.test(pr?.headRefOid)) return unavailable
  if (pr.state !== 'OPEN') return 'PR is no longer open. Check its status on GitHub.'
  if (!pr.headRefOid.startsWith(head.toLowerCase())) return 'PR revision changed. Check the new head on GitHub.'
  const approved = pr.latestOpinionatedReviews.nodes.some(
    (r) =>
      r.author?.login?.toLowerCase() === reviewer.toLowerCase() &&
      r.state === 'APPROVED' &&
      r.commit?.oid === pr.headRefOid
  )
  return approved
    ? 'GitHub showed approval by @' + reviewer + ' on ' + pr.headRefOid + ' when checked.'
    : 'No matching GitHub approval found on the current revision. Main must check.'
}

export async function reviewReports(reports, read = readPulls) {
  const reviewer = process.env.COORD_QUESTIONS_REVIEWER
  const repo = process.env.COORD_QUESTIONS_REPO
  const checks = new Map(reports.map((a) => [a.ref, unavailable]))
  const eligible = reports.filter(
    ({ question: { external: e } }) =>
      e.prs.length === 1 &&
      /^[1-9]\d{0,9}$/.test(e.prs[0]) &&
      e.url === 'https://github.com/' + repo + '/pull/' + e.prs[0] &&
      e.head
  )
  if (!eligible.length || !reviewer || !/^[\w.-]+\/[\w.-]+$/.test(repo)) return checks
  try {
    const pulls = await read(repo, [...new Set(eligible.map((a) => a.question.external.prs[0]))])
    for (const {
      ref,
      question: { external: e }
    } of eligible)
      checks.set(ref, observation(pulls['pr' + e.prs[0]], e.head, reviewer))
  } catch {
    // A report can still reach Main when the read-only check is offline.
    return checks
  }
  return checks
}

async function readPulls(repo, numbers) {
  const [owner, name] = repo.split('/')
  const fields = numbers
    .map(
      (n) => `pr${n}:pullRequest(number:${n}) {
    headRefOid state latestOpinionatedReviews(first:100){nodes{author{login} state commit{oid}}}
  }`
    )
    .join('\n')
  const query = 'query($owner:String!,$name:String!){repository(owner:$owner,name:$name){' + fields + '}}'
  const { stdout } = await exec(
    'gh',
    [
      'api',
      'graphql',
      '--hostname',
      'github.com',
      '-f',
      'query=' + query,
      '-f',
      'owner=' + owner,
      '-f',
      'name=' + name
    ],
    { timeout: 8000 }
  )
  return JSON.parse(stdout).data.repository
}
