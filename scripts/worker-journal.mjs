import { createHash } from 'node:crypto'
import { join } from 'node:path'
import { DatabaseSync } from 'node:sqlite'

const digest = (value) => createHash('sha256').update(JSON.stringify(value)).digest('hex')

export async function withPickup(config, run) {
  const { proofs, host, worker, project, db, via, agentVia, jobs } = config
  const identity = digest([host, worker, project, db, via, agentVia])
  const store = new DatabaseSync(join(proofs, '.pickup-' + identity + '.sqlite'), { timeout: 0 })
  try {
    // Each commit must survive a crash while the same process retains the local worker lock.
    store.exec(`PRAGMA locking_mode=EXCLUSIVE;
      BEGIN EXCLUSIVE;
      CREATE TABLE IF NOT EXISTS pickup (
        id INTEGER PRIMARY KEY CHECK(id=1), action TEXT NOT NULL, jobs TEXT NOT NULL, supported TEXT NOT NULL,
        stage TEXT NOT NULL, assignment TEXT
      ) STRICT;
      COMMIT`)
    const fingerprint = digest(jobs)
    return await run({
      begin(action, supported) {
        store.prepare("INSERT OR REPLACE INTO pickup VALUES(1,?,?,?,'claim',NULL)")
          .run(action, fingerprint, JSON.stringify(supported))
      },
      save(stage, assignment) {
        store.prepare('UPDATE pickup SET stage=?,assignment=? WHERE action=?')
          .run(stage, JSON.stringify(assignment), assignment.action)
      },
      read(active) {
        const row = store.prepare('SELECT * FROM pickup WHERE action=? AND jobs=?').get(active.action, fingerprint)
        if (!row) return
        const assignment = JSON.parse(row.assignment)
        if (assignment && !['action', 'attempt', 'generation', 'id'].every((k) => active[k] === assignment[k]))
          return
        return { stage: row.stage, supported: JSON.parse(row.supported), assignment }
      }
    })
  } finally {
    store.close()
  }
}
