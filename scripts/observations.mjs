import { DatabaseSync } from 'node:sqlite'
import { statSync } from 'node:fs'
import { staleTracker } from './operations.mjs'

export function refreshEvidence(path, repo, waits, observe) {
  const result = { saved: 0, failed: false }
  if (!repo) return result
  let db
  try {
    const links = new Map()
    for (const item of waits) {
      if (item.repo !== repo || ['satisfied', 'cancelled', 'scope_changed'].includes(item.status)) continue
      for (const link of item.links) links.set(link.pr, link.state)
    }
    if (!links.size) return result
    const seq = Math.floor(
      Math.max(...[path, path + '-wal'].map((file) => statSync(file, { throwIfNoEntry: false })?.mtimeMs ?? 0))
    )
    if (staleTracker(seq)) return { ...result, failed: true }
    db = new DatabaseSync(path, { readOnly: true, timeout: 500 })
    db.exec('PRAGMA query_only=ON; BEGIN')
    const read = db.prepare('SELECT state FROM prs WHERE n=? LIMIT 2')
    for (const [pr, prior] of links) {
      const found = read.all(pr)
      const state = found[0]?.state
      if (found.length !== 1 || !['open', 'closed', 'merged'].includes(state)) {
        result.failed = true
        continue
      }
      if (state === prior) continue
      try {
        observe({ actor: 'source', kind: 'observe', repo, pr, seq, state })
        result.saved++
      } catch {
        result.failed = true
      }
    }
  } catch {
    result.failed = true
  } finally {
    db?.close()
  }
  return result
}
