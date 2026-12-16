import { closeSync, fstatSync, openSync, readSync } from 'node:fs'
import { execFileSync } from 'node:child_process'

function tail(path) {
  const fd = openSync(path, 'r')
  try {
    const { size } = fstatSync(fd)
    const buffer = Buffer.alloc(Math.min(size, 1024 * 1024))
    const bytes = readSync(fd, buffer, 0, buffer.length, size - buffer.length)
    const lines = buffer.subarray(0, bytes).toString('utf8').split('\n')
    lines.pop()
    if (size > buffer.length) lines.shift()
    return lines
  } finally {
    closeSync(fd)
  }
}

export function releaseReport(lines, now) {
  let plan
  for (const line of lines) {
    const [timestamp, route, kind, body] = line.split('\t', 4)
    if (route !== 'main->all' || !body || !['PLAN', 'PASS'].includes(kind)) continue
    const at = Date.parse(timestamp)
    if (!Number.isFinite(at) || at > now || at < now - 48 * 3600000 || at < (plan?.at ?? 0)) continue
    const match = /(?:^|\. )Release (\d{1,5}\.\d{1,5}\.\d{1,5})(?=\s|:|$)/.exec(body)
    if (!match) continue
    const version = match[1]
    if (kind === 'PLAN' && match.index === 0) plan = { version, at, waits: [] }
    if (!plan || plan.version !== version) continue
    const sentence = body.slice(match.index + match[0].length).split(/\.\s/)[0]
    const ref = /\b(?:owner yes|owner batch|decision) ([A-Za-z0-9_-]+\.\d+)\b/i.exec(sentence)?.[1]
    if (ref) plan.decisionRef = ref
    const waiting = /^ waits (?:on )?#\d+/.test(sentence)
    if (waiting) {
      plan.check = /full (?:Main )?backend check/i.test(sentence) ? 'Full backend check' : 'Verify candidate'
      plan.waits = [...new Set([...sentence.split(/,? then /)[0].matchAll(/#(\d+)/g)].map(m => Number(m[1])))]
        .filter(n => Number.isSafeInteger(n) && n > 0).slice(0, 6)
    }
    const estimate = /\bdeploy at least (\d{1,2}) h after #(\d+) merges\b/i.exec(sentence)
    if (estimate && plan.waits.includes(Number(estimate[2]))) {
      plan.estimate = estimate[1] + 'h after #' + estimate[2] + ' merges'
    } else if (waiting) delete plan.estimate
    if (kind === 'PLAN' || waiting || estimate || ref) plan.at = at
  }
  return plan
}

function releaseNotes(checkout, version) {
  if (!checkout) return
  const git = (...args) => execFileSync('git', ['-C', checkout, ...args], {
    timeout: 1500, maxBuffer: 256 * 1024, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, GIT_NO_LAZY_FETCH: '1', GIT_TERMINAL_PROMPT: '0', GIT_OPTIONAL_LOCKS: '0' }
  })
  const ref = 'refs/remotes/origin/coord/release-' + version
  const hash = git('rev-parse', '--verify', ref + '^{commit}').trim()
  const file = git('cat-file', 'blob', hash + ':src/content/releases/' + version + '.md')
  const [heading, ...lines] = file.replace(/<!--[\s\S]*?(?:-->|$)/g, '').split(/\r?\n/)
  if (heading.trim() !== '# ' + version) return
  const changes = []
  let group
  for (const line of lines) {
    if (line.startsWith('## ')) group = line.slice(3).trim()
    const entry = /^- \*\*([^*]{1,140})\*\* (?:\[[^\]]+\] )?\((#\d+(?:, #\d+)*)\)/.exec(line)
    if (entry && group && group.length <= 40)
      changes.push({ group, title: entry[1], prs: entry[2].split(', ').map(id => Number(id.slice(1))) })
  }
  return changes.length && changes.length <= 200 ? { hash, changes } : undefined
}

export function reportedWindow(manual, now, ledger, checkout) {
  if (!ledger) return manual
  let report
  try {
    report = releaseReport(tail(ledger), now)
  } catch {
    return { invalid: true }
  }
  if (!report || (Date.parse(manual?.updated) <= now && Date.parse(manual.updated) >= report.at)) return manual
  const { version, decisionRef, estimate, waits, at } = report
  let notes
  try {
    notes = releaseNotes(checkout, version)
  } catch {
    // A local checkout can lag the ledger. The report still identifies the version.
    notes = undefined
  }
  const gates = waits.map(pr => ({ label: 'Merge', pr, done: false }))
  if (gates.length) gates.push({ label: report.check, done: false })
  const same = manual?.version === version
  return {
    ...(same ? manual : {}),
    version, name: same ? manual.name : 'Coordinator report',
    updated: new Date(at).toISOString(), source: 'Main · release ledger',
    reason: 'Reported target. Draft notes describe possible changes, including earlier fixes. Production requires separate evidence.',
    decisionRef: decisionRef ?? (same ? manual.decisionRef : undefined),
    estimate, eta: undefined, notes,
    gates: gates.length ? gates : [{ label: 'Confirm release checks', done: false }],
    items: same ? manual.items : [], reported: true
  }
}
