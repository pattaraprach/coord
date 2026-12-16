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
    if (route !== 'main->all' || !body || !['PLAN', 'PASS', 'RELEASE'].includes(kind)) continue
    const at = Date.parse(timestamp)
    if (!Number.isFinite(at) || at > now || at < now - 48 * 3600000 || at < (plan?.at ?? 0)) continue
    if (kind === 'RELEASE') {
      const step = /^(\d+\.\d+\.\d+) step \d+ done: #(\d+) MERGED ([a-f0-9]{7,64})\b/.exec(body)
      if (!step || step[1] !== plan?.version || !plan.waits.includes(Number(step[2]))) continue
      plan.merges = { ...plan.merges, [step[2]]: step[3] }
      plan.at = at
      continue
    }
    const match = /(?:^|\. )Release (\d{1,5}\.\d{1,5}\.\d{1,5})(?=\s|:|$)/.exec(body)
    if (!match) continue
    const version = match[1]
    if (kind === 'PLAN' && match.index === 0) plan = { version, at, waits: [] }
    if (!plan || plan.version !== version) continue
    const sentence = body.slice(match.index + match[0].length).split(/\.\s/)[0]
    const ref = /\b(?:owner yes|owner batch|decision) ([A-Za-z0-9_-]+\.\d+)\b/i.exec(sentence)?.[1]
    if (ref) plan.decisionRef = ref
    const ready = /^: #(\d+) READY ([a-f0-9]{7,64})\b/.exec(sentence)
    if (ready && Number(ready[1]) === plan.notesPr) {
      plan.notesHead = ready[2]
      plan.at = at
    }
    const waiting = /^ waits (?:on )?#\d+/.test(sentence)
    if (waiting) {
      const notes = /\bnotes #(\d+)\b/.exec(sentence)
      if (notes && Number(notes[1]) !== plan.notesPr) {
        plan.notesPr = Number(notes[1])
        delete plan.notesHead
      }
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

let cached
function releaseNotes(checkout, version) {
  if (!checkout) return
  const git = (...args) => execFileSync('git', ['-C', checkout, ...args], {
    timeout: 1500, maxBuffer: 256 * 1024, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, GIT_NO_LAZY_FETCH: '1', GIT_TERMINAL_PROMPT: '0', GIT_OPTIONAL_LOCKS: '0' }
  })
  const ref = 'refs/remotes/origin/coord/release-' + version
  const hash = git('rev-parse', '--verify', ref + '^{commit}').trim()
  let production
  try {
    production = git('rev-parse', '--verify', 'refs/remotes/origin/production^{commit}').trim()
  } catch {
    // Production is optional in a notes-only checkout.
  }
  const key = JSON.stringify([checkout, version, hash, production])
  if (key === cached?.key) return cached.notes
  const notes = readDraft(git, hash, version, production)
  if (notes?.previous) cached = { key, notes }
  return notes
}

function readDraft(git, hash, version, production) {
  const file = git('cat-file', 'blob', hash + ':src/content/releases/' + version + '.md')
  const changes = entries(file, version)
  if (!changes) return
  try {
    const baseline = previousPatches(git, file, version, production)
    if (baseline) {
      const { previous, prs } = baseline
      return { hash, previous, changes: changes.map(change =>
        change.prs.every(n => prs.has(n)) ? { ...change, earlier: true } : change) }
    }
  } catch {
    // A shallow clone can lack the production branch or an individual patch document.
  }
  return { hash, changes }
}

function entries(file, version) {
  const [heading, ...lines] = file.replace(/<!--[\s\S]*?(?:-->|$)/g, '').split(/\r?\n/)
  if (heading.trim() !== '# ' + version) return
  const changes = []
  let group
  for (const line of lines) {
    if (line.startsWith('## ')) group = line.slice(3).trim()
    if (!line.startsWith('- **')) continue
    const entry = /^- \*\*([^*]{1,140})\*\* (?:\[([^\]]{1,100})\] )?\((#\d+(?:, #\d+)*)\)(?: (.*))?$/.exec(line)
    if (!entry || !group || group.length > 40) return
    const prs = entry[3].split(', ').map(id => Number(id.slice(1)))
    if (prs.some(n => !Number.isSafeInteger(n) || n < 1)) return
    changes.push({ group, title: entry[1], area: entry[2], detail: entry[4]?.slice(0, 1200), prs })
  }
  return changes.length && changes.length <= 200 ? changes : undefined
}

function previousPatches(git, file, version, production) {
  const base = /^Range: [a-f0-9]{7,64} \((\d+\.\d+)\.(\d+) base\) \.\. /m.exec(file)
  if (!base || !production) return
  const previous = JSON.parse(git('cat-file', 'blob', production + ':package.json')).version
  const match = /^(\d+\.\d+)\.(\d+)$/.exec(previous)
  if (!match || match[1] !== base[1] || typeof previous !== 'string') return
  const [major,minor,patch] = version.split('.').map(Number)
  const [oldMajor,oldMinor,end] = previous.split('.').map(Number)
  if (major < oldMajor || (major === oldMajor && (minor < oldMinor || (minor === oldMinor && patch <= end)))) return
  const start = Number(base[2])
  if (end < start || end - start > 25 || !Number.isSafeInteger(end)) return
  const prs = new Set()
  if (start === end) return { previous, prs }
  const versions = Array.from({length: end - start}, (_,i) => match[1] + '.' + (start+i+1))
  const files = git('show', ...versions.map(v => production + ':src/content/releases/' + v + '.md')).split(/(?=^# \d+\.\d+\.\d+\s*$)/m)
  if (files.length !== versions.length) return
  for (const [i, document] of files.entries()) {
    const rows = entries(document, versions[i])
    if (!rows) return
    for (const row of rows) for (const pr of row.prs) prs.add(pr)
  }
  return { previous, prs }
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
  const gates = waits.map(pr => ({
    label: pr === report.notesPr ? 'Release notes' : 'Merge', pr, done: false,
    reportedMerge: report.merges?.[pr]
  }))
  if (gates.length) gates.push({ label: report.check, done: false })
  const same = manual?.version === version
  return {
    ...(same ? manual : {}),
    version, name: same ? manual.name : 'Coordinator report',
    updated: new Date(at).toISOString(), source: 'Main · release ledger',
    reason: 'Reported target. Draft notes describe possible changes, including earlier fixes. Production requires separate evidence.',
    decisionRef: decisionRef ?? (same ? manual.decisionRef : undefined),
    estimate, eta: undefined, notes,
    olderDraft: !!(notes && report.notesHead && !notes.hash.startsWith(report.notesHead)),
    gates: gates.length ? gates : [{ label: 'Confirm release checks', done: false }],
    items: same ? manual.items : [], reported: true
  }
}
