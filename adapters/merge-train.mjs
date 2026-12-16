import { execFile } from 'node:child_process'
import { readFile, stat } from 'node:fs/promises'
import { join } from 'node:path'
import { promisify } from 'node:util'

const run = promisify(execFile)
const files = ['merge-train.txt', 'merge-held.txt', 'migration-line.txt']
const limit = 128 * 1024
const separator = '\n--coord-section--\n'

async function readQueue(host, dir, inputs = files) {
  if (dir)
    return Promise.all(
      inputs.map(async (name) => {
        const path = join(dir, name)
        const info = await stat(path)
        if (!info.isFile() || info.size > limit) throw Error('Invalid train file')
        return readFile(path, 'utf8')
      })
    )
  if (!/^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,126}$/.test(host)) throw Error('Invalid host')
  const command =
    'set -e; cd "$HOME/coord-run"; ' +
    inputs.map((name) => 'cat ' + name).join("; printf '\\n--coord-section--\\n'; ")
  const { stdout } = await run(
    'ssh',
    [
      '-T',
      '-oBatchMode=yes',
      '-oStrictHostKeyChecking=yes',
      '-oConnectTimeout=4',
      '-oClearAllForwardings=yes',
      host,
      command
    ],
    { timeout: 6500, killSignal: 'SIGKILL', maxBuffer: limit }
  )
  return stdout.split(separator)
}

function rows(text, format) {
  return text
    .split(/\r?\n/)
    .filter((line) => line.trim())
    .map((line) => {
      const match = format.exec(line.trim())
      if (!match) throw Error('Unknown merge queue entry')
      return {
        n: Number(match[1]),
        ...(match.groups.head
          ? { head: match.groups.head }
          : match.groups.after
            ? { after: Number(match.groups.after) }
            : {})
      }
    })
}

export function trainReader({ COORD_TRAIN_HOST: host, COORD_TRAIN_DIR: dir } = process.env) {
  if (!host && !dir) return () => null
  let pending,
    expires = 0
  return () => {
    if (Date.now() < expires) return pending
    expires = Date.now() + 60000
    pending = readQueue(host, dir)
      .then((parts) => {
        if (parts.length !== 3 || parts.some((s) => s.length > limit)) throw Error('Incomplete merge queue')
        const queued = /^([1-9]\d{0,9}):(?<head>[a-f0-9]{40})$/
        return {
          at: Date.now(),
          queue: rows(parts[0], queued),
          held: rows(parts[1], queued),
          migrations: rows(parts[2], /^([1-9]\d{0,9})(?:\s+dep=(?<after>[1-9]\d{0,9}))?$/)
        }
      })
      .catch(() => ({ unavailable: true }))
    return pending
  }
}

async function openHeads(repo) {
  if (!/^[\w.-]+\/[\w.-]+$/.test(repo)) throw Error('Invalid repository')
  const { stdout } = await run('gh', ['pr', 'list', '--repo', repo, '--state', 'open',
    '--limit', '101', '--json', 'number,headRefOid'], { timeout: 9000, killSignal: 'SIGKILL', maxBuffer: limit })
  return JSON.parse(stdout)
}

export async function gateReview(env, heads = openHeads) {
  const { COORD_TRAIN_HOST: host, COORD_TRAIN_DIR: dir, COORD_TRACKER_REPO: repo } = env
  if (!host && !dir) return { unavailable: true }
  try {
    const parts = await readQueue(host, dir, ['merge-train.txt', 'merge-held.txt', 'ready-gate-fail.seen'])
    if (parts.length !== 3) throw Error('Missing gate inputs')
    const queued = /^([1-9]\d{0,9}):(?<head>[a-f0-9]{40})$/
    const admitted = new Set([...rows(parts[0], queued), ...rows(parts[1], queued)].map(r => r.n + ':' + r.head))
    const failures = new Map()
    for (const line of parts[2].split(/\r?\n/)) {
      if (!line.trim()) continue
      if (!/^[1-9]\d{0,9}:[a-f0-9]{40}:[a-f0-9]{12}$/.test(line)) throw Error('Malformed gate evidence')
      const [n, head, key] = line.split(':')
      if (!admitted.has(n + ':' + head)) failures.set(n + ':' + head, key)
    }
    const open = failures.size ? await heads(repo) : []
    if (!Array.isArray(open) || open.length > 100) throw Error('Incomplete head list')
    const findings = []
    for (const { number, headRefOid } of open) {
      if (!Number.isSafeInteger(number) || number < 1 || !/^[a-f0-9]{40}$/.test(headRefOid))
        throw Error('Invalid PR revision')
      const key = failures.get(number + ':' + headRefOid)
      if (key) findings.push({ number, head: headRefOid, key })
    }
    return { at: Date.now(), findings: findings.sort((a, b) => a.number - b.number) }
  } catch {
    return { unavailable: true }
  }
}

export function gateChecks(report, tasks, excluded = [], now = Date.now()) {
  if (!report) return []
  if (!Number.isSafeInteger(report.at) || now < report.at || now - report.at >= 180000)
    return [{ id: 'gate/source', reason: 'Gate review unavailable', action: 'Refresh train and PR heads. Preserve unresolved checks.' }]
  const byPr = new Map()
  for (const t of tasks ?? []) for (const p of t.prs ?? []) byPr.set(p.n, t)
  return report.findings.flatMap(({ number, head, key }) => {
    const task = byPr.get(number)
    if (task?.lane && excluded.includes(task.lane)) return []
    return [{
      id: 'gate/' + number, reason: 'Gate refusal recorded #' + number + ' ' + head.slice(0, 8),
      work: task?.id, head, key,
      action: 'Check GATE-FAIL and subsequent proof for this revision. Neither a finished watcher nor green CI confirms train entry.'
    }]
  })
}
