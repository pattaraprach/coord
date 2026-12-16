import { execFile } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'

const program = fileURLToPath(new URL('ci_audit.py', import.meta.url))
const minute = 60
let started = 0
let running = false
let failed = false

function load(db) {
  try {
    return JSON.parse(readFileSync(db + '.ci-review.json', 'utf8'))
  } catch (error) {
    if (error.code === 'ENOENT') return null
    throw error
  }
}

export function auditView(report, id, now = Math.floor(Date.now() / 1000), start = 0) {
  if (!report) throw Error('No CI history yet')
  const { at, repo, counts, coverage, runs, findings } = report
  const stale = !Number.isSafeInteger(at) || now < at || now - at > 45 * minute
  if (id) {
    const run = runs[id]
    if (!run) throw Error('Unknown CI run')
    const matches = findings.filter((f) => String(f.run) === id)
    return { at, stale, url: 'https://github.com/' + repo + '/actions/runs/' + id,
      ...run, findings: matches.slice(start, start + 10), total: matches.length,
      next: start + 10 < matches.length ? start + 10 : null }
  }
  const groups = new Map()
  for (const { run, pr, kind } of findings) {
    if (!groups.has(run)) groups.set(run, { run, pr, flags: {} })
    const { flags } = groups.get(run)
    flags[kind] = (flags[kind] ?? 0) + 1
  }
  return { at, stale, counts, coverage, flaggedRuns: groups.size, recent: [...groups.values()].slice(0, 8) }
}

export function auditCommand(db, args) {
  const [id, offset] = args
  const report = load(db)
  if (id === 'list' && args.length <= 2 && /^\d{1,7}$/.test(offset ?? '0')) {
    const from = Number(offset ?? 0)
    const { stale, at } = auditView(report)
    const total = report.findings.length
    return { at, stale, total, items: report.findings.slice(from, from + 10), next: from + 10 < total ? from + 10 : null }
  }
  if (args.length > 2 || !/^\d{1,7}$/.test(offset ?? '0') || (id !== undefined && !/^[1-9]\d{0,17}$/.test(id)))
    throw Error('Use audit [RUN_ID] or audit list [OFFSET]')
  return auditView(report, id, undefined, Number(offset ?? 0))
}

export function auditChecks(summary) {
  if (!summary) return []
  const action = 'Use coord-feedback audit and audit RUN_ID. Compare change scope and proof before retrying. Preserve required checks.'
  if (summary.failed || summary.stale)
    return [{ id: 'ci/review', reason: 'CI history unavailable', action: 'Restore CI history. Keep previous evidence.' }]
  if (!summary.latest) return summary.testReview
    ? [{ id: 'ci/review', reason: 'Review expensive passing tests', action }]
    : []
  return [{ id: 'ci/review', reason: 'Review CI cost · run ' + summary.latest, action }]
}

export function observeAudit(db, repo, workflow) {
  if (!workflow || !repo) return
  const now = Math.floor(Date.now() / 1000)
  let report
  try {
    report = load(db)
    if (report && (report.repo !== repo || report.workflow !== workflow)) return { failed: true }
  } catch {
    failed = true
  }
  if (!running && now - Math.max(started, report?.at > now ? 0 : report?.at ?? 0) >= 15 * minute) {
    started = now
    running = true
    execFile('python3', ['-B', program, db + '.ci-review', repo, workflow],
      { timeout: 120000, maxBuffer: 8192 }, (error) => {
        running = false
        failed = !!error
        if (failed) process.stderr.write('CI history refresh failed. Check repository access and local cache.\n')
      })
  }
  if (!report) return { failed }
  const summary = auditView(report, undefined, now)
  const recent = report.findings.filter((f) => now - f.at <= 24 * 3600)
  const latest = recent.find((f) => f.kind !== 'test-review')
  const testReview = recent.some((f) => f.kind === 'test-review')
  return { ...summary, failed, testReview, latest: latest?.run }
}
