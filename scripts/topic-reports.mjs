import { createHash } from 'node:crypto'
import { DatabaseSync } from 'node:sqlite'
import { resultEvidence } from './result-evidence.mjs'

export function reportKey(item, fingerprint) {
  if (item.kind !== 'request' || !item.evidence?.length) return
  if (item.related.length ? !/^[0-9a-f]{24}$/.test(fingerprint) : fingerprint !== undefined) return
  const fields = [
    item.source, item.key, item.revision, item.title, item.outcomes, item.depends,
    item.evidence.map((e) => [e.receipt, e.role, e.quote])
  ]
  if (item.related.length) fields.push([...item.related].sort(), fingerprint)
  return createHash('sha256').update(JSON.stringify(fields)).digest('hex')
}

function currentResult(db, actor, digest) {
  const row = db.prepare('SELECT observed, target, body FROM check_digest WHERE id=1').get()
  const age = Date.now() - row?.observed
  return age >= 0 && age < 180000 && row.target === actor.split('/').at(-1) &&
    JSON.parse(row.body).some(check => check.results?.some(result => result.digest === digest))
}

export function recordReport(path, item, { actor, reference, summary, fingerprint }) {
  const digest = reportKey(item, fingerprint)
  if (!digest || ![actor, reference, summary].every((s) => typeof s === 'string' && s.trim() && s.length <= 500))
    throw Error('Expected a current request revision, reporter, reference and short result')
  const db = new DatabaseSync(path, { timeout: 3000 })
  try {
    db.exec(`BEGIN IMMEDIATE;
      CREATE TABLE IF NOT EXISTS topic_reports (
      digest TEXT PRIMARY KEY, source TEXT NOT NULL, topic TEXT NOT NULL, revision INTEGER NOT NULL,
      actor TEXT NOT NULL, reference TEXT NOT NULL, summary TEXT NOT NULL, at INTEGER NOT NULL) STRICT`)
    const prior = db.prepare('SELECT actor,reference,summary FROM topic_reports WHERE digest=?').get(digest)
    if (prior) {
      if (prior.actor !== actor || prior.reference !== reference || prior.summary !== summary)
        throw Error('A different report exists for this revision')
      return { saved: 0 }
    }
    if (item.related.length && !currentResult(db, actor, digest))
      throw Error('Work evidence changed or expired. Read checks message/ID again.')
    db.prepare('INSERT INTO topic_reports VALUES (?,?,?,?,?,?,?,?)')
      .run(digest, item.source, item.key, item.revision, actor, reference, summary, Date.now())
    db.exec('COMMIT')
    return { saved: 1 }
  } finally {
    if (db.isTransaction) db.exec('ROLLBACK')
    db.close()
  }
}

export function topicReports(db, items, fresh) {
  if (!db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='topic_reports'").get()) return []
  const tasks = fresh && new Map(fresh.map(task => [task.id, task]))
  const keys = items.map(item => {
    const fingerprint = resultEvidence(item, tasks)?.fingerprint
    return { fingerprint, digest: reportKey(item, fingerprint) }
  }).filter(k => k.digest)
  if (!keys.length) return []
  const reports = new Map(db.prepare(`SELECT digest,source,topic AS key,revision,actor,reference,summary,at
    FROM topic_reports WHERE digest IN (SELECT value FROM json_each(?))`)
    .all(JSON.stringify(keys.map(k => k.digest))).map(({digest,...report}) => [digest,report]))
  return keys.flatMap(({fingerprint,digest}) => {
    const report = reports.get(digest)
    if (!report) return []
    return fingerprint ? { ...report, fingerprint, digest } : report
  })
}
