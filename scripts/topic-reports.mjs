import { createHash } from 'node:crypto'
import { DatabaseSync } from 'node:sqlite'

function identity(item) {
  if (item.kind !== 'request' || item.related.length || !item.evidence?.length) return
  return createHash('sha256')
    .update(
      JSON.stringify([
        item.source,
        item.key,
        item.revision,
        item.title,
        item.outcomes,
        item.depends,
        item.evidence.map((e) => [e.receipt, e.role, e.quote])
      ])
    )
    .digest('hex')
}

export function recordReport(path, item, { actor, reference, summary }) {
  const digest = identity(item)
  if (!digest || ![actor, reference, summary].every((s) => typeof s === 'string' && s.trim() && s.length <= 500))
    throw Error('Expected an unlinked request, reporter, reference and short result')
  const db = new DatabaseSync(path, { timeout: 3000 })
  try {
    db.exec(`CREATE TABLE IF NOT EXISTS topic_reports (
      digest TEXT PRIMARY KEY, source TEXT NOT NULL, topic TEXT NOT NULL, revision INTEGER NOT NULL,
      actor TEXT NOT NULL, reference TEXT NOT NULL, summary TEXT NOT NULL, at INTEGER NOT NULL) STRICT`)
    const { changes } = db
      .prepare('INSERT INTO topic_reports VALUES (?,?,?,?,?,?,?,?) ON CONFLICT(digest) DO NOTHING')
      .run(digest, item.source, item.key, item.revision, actor, reference, summary, Date.now())
    if (!changes) {
      const prior = db.prepare('SELECT actor,reference,summary FROM topic_reports WHERE digest=?').get(digest)
      if (prior.actor !== actor || prior.reference !== reference || prior.summary !== summary)
        throw Error('A different report exists for this revision')
    }
    return { saved: changes }
  } finally {
    db.close()
  }
}

export function topicReports(db, items) {
  if (!db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='topic_reports'").get()) return []
  const read = db.prepare(
    'SELECT source,topic AS key,revision,actor,reference,summary,at FROM topic_reports WHERE digest=?'
  )
  return items.flatMap((item) => {
    const digest = identity(item)
    return (digest && read.get(digest)) || []
  })
}
