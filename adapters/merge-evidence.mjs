import { execFileSync } from 'node:child_process'

export function localGit(checkout) {
  return (...args) => execFileSync('git', ['--no-replace-objects', '-C', checkout, ...args], {
    timeout: 1500, maxBuffer: 256 * 1024, encoding: 'utf8', stdio: ['ignore', 'pipe', 'pipe'],
    env: { ...process.env, GIT_NO_LAZY_FETCH: '1', GIT_TERMINAL_PROMPT: '0', GIT_OPTIONAL_LOCKS: '0' }
  })
}

let last
function commits(checkout, repo) {
  const git = localGit(checkout)
  const url = git('remote', 'get-url', 'origin').trim()
  const name = /^(?:https:\/\/github\.com\/|git@github\.com:|ssh:\/\/git@github\.com\/)([\w.-]+\/[\w.-]+?)(?:\.git)?$/i.exec(url)?.[1]
  if (name?.toLowerCase() !== repo.toLowerCase()) return
  const head = git('rev-parse', '--verify', 'refs/remotes/origin/main^{commit}').trim()
  if (last?.checkout === checkout && last.head === head) return last.index
  const index = new Map()
  const lines = git('log', '--first-parent', '--no-show-signature', '--format=%H %s', '-n', '1024', head)
  for (const line of lines.split('\n')) {
    const sha = line.split(' ',1)[0]
    const subject = line.slice(sha.length+1)
    const pr = /^Merge pull request #(\d+) from /.exec(subject) ?? /\(#(\d+)\)$/.exec(subject)
    if (pr) index.set(sha, Number(pr[1]))
  }
  last = {checkout, head, index}
  return index
}

export function recoverBases(prs, checkout, repo) {
  if (!checkout || !repo) return
  const unknown = prs.filter(p => p.state === 'merged' && !p.base && !p.live && p.merged_sha)
  if (!unknown.length) return
  let index
  try {
    index = commits(checkout, repo)
  } catch {
    // Missing or truncated local history cannot establish a base.
    return
  }
  if (!index) return
  for (const row of unknown) {
    if (!index.has(row.merged_sha) || index.get(row.merged_sha) !== row.n) continue
    row.base = 'main'
    row.recoveredMerge = row.merged_sha
  }
}
