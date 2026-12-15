import { DatabaseSync } from 'node:sqlite'
import { createHash } from 'node:crypto'
import { eligible, sanitize } from './input.mjs'
import { validate } from './validate.mjs'

function transact(db, operation) {
  db.exec('BEGIN IMMEDIATE')
  try {
    const value = operation()
    db.exec('COMMIT')
    return value
  } catch (error) {
    db.exec('ROLLBACK')
    throw error
  }
}

function choose(db, source, cli) {
  const board = cli('board')
  const rows = []
  const seen = db.prepare('SELECT 1 FROM examined WHERE source=? AND receipt=?')
  let skipped = 0
  for (const row of eligible(board, source)) {
    if (seen.get(source, row.id)) continue
    if (row.text.length > 4000 || !sanitize(row.text)?.trim()) { skipped++; continue }
    const detail = cli('inspect', row.id)
    if (detail.source !== source || detail.version !== 0 || detail.text !== row.text) { skipped++; continue }
    rows.push(row)
    if (rows.length === 15) break
  }
  return { rows, skipped }
}

export async function interpret({ path, source, provider, cli, infer, selected, retry = false }) {
  const db = new DatabaseSync(path)
  try {
    db.exec('CREATE TABLE IF NOT EXISTS examined (source TEXT, receipt INTEGER, outcome TEXT, PRIMARY KEY(source,receipt));' +
      'CREATE TABLE IF NOT EXISTS jobs (source TEXT PRIMARY KEY, phase TEXT, payload TEXT, stamp INTEGER, signature TEXT)')
    const job = transact(db, () => {
      const prior = db.prepare('SELECT * FROM jobs WHERE source=?').get(source)
      if (prior?.phase === 'ready') return { result: JSON.parse(prior.payload), signature: prior.signature }
      if (prior && (!retry || (prior.phase === 'calling' && Date.now() - prior.stamp < 240000))) {
        return { status: prior.phase }
      }
      const { rows, skipped } = choose(db, source, cli)
      if (!rows.length) {
        db.prepare('DELETE FROM jobs WHERE source=?').run(source)
        return { status: 'idle', skipped }
      }
      const signature = createHash('sha256').update(JSON.stringify([rows, Date.now()])).digest('hex')
      db.prepare("INSERT OR REPLACE INTO jobs VALUES(?, 'calling', NULL, ?, ?)").run(source, Date.now(), signature)
      return { rows, signature, skipped }
    })
    if (job.status) return job
    let result = job.result
    if (!result) {
      try {
        const input = job.rows.map(({ id, text }) => ({ id, text: sanitize(text) }))
        const { answer, model, tokens } = await infer(provider, source, input, [], selected)
        const checked = validate(answer, job.rows, source)
        result = { ...checked, provider, model, tokens }
        const change = db.prepare("UPDATE jobs SET phase='ready',payload=? WHERE source=? AND signature=?")
          .run(JSON.stringify(result), source, job.signature)
        if (!change.changes) throw new Error('superseded')
      } catch (error) {
        db.prepare("UPDATE jobs SET phase='failed' WHERE source=? AND signature=?").run(source, job.signature)
        throw error
      }
    }
    const { batch, deferred, model, tokens } = result
    return transact(db, () => {
      if (!db.prepare('SELECT 1 FROM jobs WHERE source=? AND signature=?').get(source, job.signature)) return { status: 'superseded' }
      const ids = new Set([...deferred, ...batch.items.flatMap(item => item.evidence.map(ref => ref.receipt))])
      for (const id of ids) {
        const detail = cli('inspect', id)
        if (detail.source !== source || detail.version !== 0) {
          db.prepare('DELETE FROM jobs WHERE source=?').run(source)
          return { status: 'stale' }
        }
      }
      const { saved } = batch.items.length ? cli('suggest', null, batch) : { saved: 0 }
      const mark = db.prepare('INSERT OR IGNORE INTO examined VALUES(?,?,?)')
      for (const id of deferred) mark.run(source, id, 'deferred')
      for (const item of batch.items) for (const ref of item.evidence) mark.run(source, ref.receipt, 'suggested')
      db.prepare('DELETE FROM jobs WHERE source=?').run(source)
      return { status: 'processed', saved, deferred: deferred.length, model, tokens, skipped: job.skipped }
    })
  } finally {
    db.close()
  }
}
