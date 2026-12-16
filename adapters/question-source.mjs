import { readFileSync } from 'node:fs'
import { execFile } from 'node:child_process'
import { createHash } from 'node:crypto'
import { artifacts, readArtifact } from './artifacts.mjs'
import { referencePattern } from './identifiers.mjs'

export function questionSource(host) {
  if (!/^[\w][\w.-]*$/.test(host)) throw Error('Expected SSH host alias')
  const code = readFileSync(new URL('./owner-questions.py', import.meta.url), 'utf8')
  const command = "python3 -c '" + code.replaceAll("'", "'\\''") + "'"
  return (data) =>
    new Promise((resolve, reject) => {
      const child = execFile(
        'ssh',
        ['-o', 'BatchMode=yes', '-o', 'ConnectTimeout=5', host, command],
        { timeout: 28000, maxBuffer: 4 * 1024 * 1024 },
        (err, out) => {
          if (err) return reject(Error('Question source offline'))
          try {
            resolve(JSON.parse(out))
          } catch {
            reject(Error('Question reply invalid'))
          }
        }
      )
      child.stdin.on('error', reject)
      child.stdin.end(JSON.stringify(data) + '\n')
    })
}
export function reviewLink(q) {
  const keys = q.choices.filter(([, text]) => /\bapprove\b.*\bgithub\b/i.test(text)).map(([key]) => key)
  if (!keys.length) return
  const repo = process.env.COORD_QUESTIONS_REPO
  const prs = String(q.prs || '').match(/\d+/g) ?? []
  const url =
    repo && /^[\w.-]+\/[\w.-]+$/.test(repo) && prs.length === 1
      ? 'https://github.com/' + repo + '/pull/' + prs[0]
      : null
  const head = /\bhead\s+([a-f0-9]{7,40})\b/i.exec(q.body || '')?.[1] ?? null
  let report = 'github-approval-reported'
  while (q.choices.some(([key]) => key === report)) report += '-'
  return { keys, url, prs, head, report }
}
export function present(q) {
  const refs = [...new Set((q.title + ' ' + q.body).toUpperCase().match(referencePattern({ legacy: true })) ?? [])]
  const images = q.imgs.map(([path, caption, hash]) => {
    const file = hash && artifacts()?.items.find((f) => f.path === 'reports/' + path && f.kind === 'image')
    const blob = file && readArtifact(file.id)
    const ok = blob && createHash('sha256').update(blob.data).digest('hex') === hash
    return { id: ok ? file.id : null, caption }
  })
  const { ref, title, body, choices, kind, rec, why, lane, revision, updated, prs } = q
  const external = reviewLink(q)
  const options = external
    ? [[external.report, 'I approved on GitHub'], ...choices.filter(([key]) => !external.keys.includes(key))]
    : choices
  return {
    ref,
    title,
    body,
    choices: options,
    kind,
    rec,
    why,
    lane,
    revision,
    updated,
    prs,
    refs,
    images,
    external
  }
}
