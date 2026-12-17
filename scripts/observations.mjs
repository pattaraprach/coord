import { DatabaseSync } from 'node:sqlite'
import { statSync } from 'node:fs'
import { staleTracker } from './operations.mjs'

export function refreshEvidence(entries, waits, observe) {
  const result = { saved: 0, failed: false }
  if (!entries.length) return result
  for (const { repo, workboard } of entries) {
    let db
    try {
      const links = new Map()
      for (const item of waits) {
        if (item.repo !== repo || ['satisfied', 'cancelled', 'scope_changed'].includes(item.status)) continue
        for (const link of item.links) links.set(link.pr, link.state)
      }
      if (!links.size) continue
      if (!workboard) {
        result.failed = true
        continue
      }
      const seq = Math.floor(
        Math.max(...[workboard, workboard + '-wal'].map((file) => statSync(file, { throwIfNoEntry: false })?.mtimeMs ?? 0))
      )
      if (staleTracker(seq)) {
        result.failed = true
        continue
      }
      db = new DatabaseSync(workboard, { readOnly: true, timeout: 500 })
      db.exec('PRAGMA query_only=ON; BEGIN')
      const found = new Map(db.prepare(`SELECT n,MIN(state) AS state,COUNT(*) AS matches FROM prs
        WHERE n IN (SELECT value FROM json_each(?)) GROUP BY n`)
        .all(JSON.stringify([...links.keys()])).map(row => [row.n, row]))
      for (const [pr, prior] of links) {
        const { state, matches } = found.get(pr) ?? {}
        if (matches !== 1 || !['open', 'closed', 'merged'].includes(state)) {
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
  }
  return result
}
