import { DatabaseSync } from 'node:sqlite'
import { createHash } from 'node:crypto'
import { privateDirectory } from './board.mjs'

const stable = (obj) => createHash('sha256').update(JSON.stringify(obj)).digest('hex')
export const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i

export function flag(a, now) {
  const elapsed = now - a.at
  if (a.stage === 'sent' && elapsed >= 900000) return 'No acknowledgement'
  if (['ack', 'progress'].includes(a.stage) && elapsed >= 1800000) return 'No progress'
  if (a.stage === 'sending' && elapsed >= 60000) return 'Delivery uncertain'
  if (a.stage === 'conflict') return 'Source changed'
  if (a.stage === 'recording' && elapsed >= 60000) return 'Source sync pending'
  if (a.stage === 'recorded' && elapsed >= 60000) return 'Delivery pending'
  return null
}

export function answersAt(path, clock = Date.now) {
  privateDirectory(path)
  const db = new DatabaseSync(path)
  db.exec('PRAGMA busy_timeout=5000; PRAGMA journal_mode=WAL; PRAGMA synchronous=FULL; PRAGMA foreign_keys=ON')
  db.exec(`CREATE TABLE IF NOT EXISTS batches(id TEXT PRIMARY KEY, digest TEXT NOT NULL, target TEXT NOT NULL, state TEXT NOT NULL, created INTEGER NOT NULL);
 CREATE TABLE IF NOT EXISTS answers(batch TEXT REFERENCES batches,ref TEXT,revision TEXT,question TEXT NOT NULL,choice TEXT NOT NULL,note TEXT NOT NULL,stage TEXT NOT NULL,at INTEGER NOT NULL,PRIMARY KEY(batch,ref));
 CREATE UNIQUE INDEX IF NOT EXISTS answer_once ON answers(ref,revision) WHERE stage<>'conflict';
 CREATE TABLE IF NOT EXISTS events(id INTEGER PRIMARY KEY,batch TEXT,ref TEXT,stage TEXT,at INTEGER,detail TEXT,FOREIGN KEY(batch,ref) REFERENCES answers);
 CREATE INDEX IF NOT EXISTS answer_events ON events(batch,ref);
 CREATE TABLE IF NOT EXISTS review_outcomes(
    batch TEXT NOT NULL, ref TEXT NOT NULL, revision TEXT NOT NULL, evidence TEXT NOT NULL,
    PRIMARY KEY(batch,ref), FOREIGN KEY(batch,ref) REFERENCES answers) STRICT;
 CREATE TABLE IF NOT EXISTS source_decisions(ref TEXT PRIMARY KEY, observed INTEGER NOT NULL) STRICT;
 CREATE TABLE IF NOT EXISTS source_reopened(ref TEXT PRIMARY KEY, observed INTEGER NOT NULL) STRICT;
 CREATE TABLE IF NOT EXISTS notices(batch TEXT,token TEXT,at INTEGER,state TEXT,PRIMARY KEY(batch,token));
 CREATE TABLE IF NOT EXISTS comparisons(revision TEXT PRIMARY KEY,cards TEXT,source TEXT);`)
  const sql = (s) => db.prepare(s)
  function tx(fn) {
    db.exec('BEGIN IMMEDIATE')
    try {
      const result = fn()
      db.exec('COMMIT')
      return result
    } catch (e) {
      db.exec('ROLLBACK')
      throw e
    }
  }
  function event(id, ref, stage, text) {
    const now = clock()
    sql('INSERT INTO events(batch,ref,stage,at,detail) VALUES(?,?,?,?,?)').run(id, ref, stage, now, text)
    sql('UPDATE answers SET stage=?,at=? WHERE batch=? AND ref=?').run(stage, now, id, ref)
  }
  const get = (id) => sql('SELECT * FROM batches WHERE id=?').get(id)
  function replay(data) {
    if (!uuid.test(data.id)) throw Error('Invalid message ID')
    const old = get(data.id)
    if (old && old.digest !== stable(data)) throw Error('Different answer on retry')
    return !!old
  }
  function enqueue(data, questions, target) {
    return tx(() => {
      if (replay(data)) return
      if (
        !uuid.test(target) ||
        target !== data.target ||
        !Array.isArray(data.answers) ||
        data.answers.length < 1 ||
        data.answers.length > 40
      )
        throw Error('Check recipient or count')
      sql("INSERT INTO batches VALUES(?,?,?,'recording',?)").run(data.id, stable(data), target, clock())
      const byRef = new Map()
      for (const q of questions) if (!byRef.has(q.ref)) byRef.set(q.ref, q)
      for (const a of data.answers) {
        const q = byRef.get(a.ref)
        if (
          !q ||
          !['q', 'look'].includes(q.kind) ||
          q.updated !== a.updated ||
          q.revision !== a.revision ||
          typeof a.note !== 'string' ||
          a.note.length > 2500 ||
          a.note.includes('\0')
        )
          throw Error('Invalid answer')
        const keys = q.kind === 'look' ? ['ok', 'change'] : q.choices.map((c) => c[0])
        if (
          !keys.includes(a.key) ||
          q.external?.keys.includes(a.key) ||
          (a.key === 'change' && q.kind === 'look' && !a.note.trim()) ||
          (a.key === 'ok' && q.images.some((f) => !f.id))
        )
          throw Error('Invalid choice')
        sql("INSERT INTO answers VALUES(?,?,?,?,?,?,'recording',?)").run(
          data.id,
          q.ref,
          q.revision,
          JSON.stringify(q),
          a.key,
          a.note.trim(),
          clock()
        )
        event(data.id, q.ref, 'recording', 'Saved on this Mac. Checking the source revision.')
      }
    })
  }
  function move(id, from, to, detail) {
    return tx(() => {
      if (!sql('UPDATE batches SET state=? WHERE id=? AND state=?').run(to, id, from).changes) return false
      for (const { ref } of sql('SELECT ref FROM answers WHERE batch=? AND stage=?').all(id, from))
        event(id, ref, to, typeof detail === 'function' ? detail(ref) : detail)
      return true
    })
  }
  function list(id) {
    const filter = id ? 'a.batch=?' : "a.stage<>'verified' OR a.at>?"
    const value = id || clock() - 7 * 86400000
    const rows = sql(`SELECT a.*,o.evidence FROM answers a LEFT JOIN review_outcomes o
      ON o.batch=a.batch AND o.ref=a.ref AND o.revision=a.revision
      WHERE ${filter} ${id ? '' : 'ORDER BY a.at DESC'}`).all(value)
    const histories = new Map()
    for (const {batch,ref,...event} of sql(`SELECT e.batch,e.ref,e.at,e.stage,e.detail
      FROM events e JOIN answers a ON a.batch=e.batch AND a.ref=e.ref
      WHERE ${filter} ORDER BY e.id`).iterate(value)) {
      if (!histories.has(batch)) histories.set(batch, new Map())
      const group = histories.get(batch)
      if (!group.has(ref)) group.set(ref, [])
      group.get(ref).push(event)
    }
    return rows.map(({evidence,...row}) => {
      const question = JSON.parse(row.question)
      if (!question.title && question.external?.prs?.length === 1)
        question.title = 'GitHub review for #' + question.external.prs[0]
      const reviewOutcome = evidence ? JSON.parse(evidence) : undefined
      return {
        ...row,
        question,
        reviewOutcome,
        receiptOnly: !!reviewOutcome || (row.stage === 'proof' && question.kind === 'look' && !question.external),
        flag: reviewOutcome ? null : flag(row, clock()),
        history: histories.get(row.batch)?.get(row.ref) ?? []
      }
    })
  }
  function report(id, ref, stage, text) {
    return tx(() => {
      if (
        typeof text !== 'string' ||
        text.length > 1500 ||
        (!text.trim() && ['proof', 'progress'].includes(stage))
      )
        throw Error('Supply a short update or evidence')
      const targets = list(id).filter((a) => a.ref === ref || (stage === 'ack' && ref === 'all'))
      if (!targets.length) throw Error('Unknown decision')
      const allowed = {
        ack: ['sending', 'sent'],
        progress: ['ack', 'progress'],
        proof: ['ack', 'progress'],
        verified: ['proof']
      }
      for (const a of targets) {
        if (stage === 'verified' && a.receiptOnly)
          throw Error('Review already answered. No further verification required.')
        if (a.stage === stage && a.history.at(-1).detail === text) continue
        if (stage === 'ack' && ['ack', 'progress', 'proof', 'verified'].includes(a.stage)) continue
        if (!Object.hasOwn(allowed, stage) || !allowed[stage].includes(a.stage))
          throw Error('Unexpected stage. Acknowledge before progress and submit evidence before verification.')
        event(id, a.ref, stage, text)
      }
    })
  }
  return {
    observeQuestions(answered, open, outcomes = []) {
      const valid = ref => typeof ref === 'string' && ref.length <= 64 && /^[\w-]+\.\d+$/.test(ref)
      if (!Array.isArray(answered) || answered.length > 2048 || !answered.every(valid)) throw Error('Invalid question receipts')
      const reopened = new Set(open.filter(valid))
      const at = clock()
      tx(() => {
        db.exec('DELETE FROM source_decisions; DELETE FROM source_reopened')
        db.exec('DELETE FROM review_outcomes')
        const validOutcomes = outcomes.filter(r => !reopened.has(r.ref) && !reopened.has(r.reference))
        sql(`INSERT INTO review_outcomes
          SELECT value->>'batch',value->>'ref',value->>'revision',value FROM json_each(?)`)
          .run(JSON.stringify(validOutcomes))
        sql('INSERT INTO source_reopened SELECT value,? FROM json_each(?)')
          .run(at, JSON.stringify([...reopened]))
        sql(`INSERT INTO source_decisions SELECT DISTINCT value,? FROM json_each(?)
          WHERE value NOT IN (SELECT ref FROM source_reopened)`).run(at, JSON.stringify(answered))
      })
    },
    enqueue,
    move,
    get,
    replay,
    list,
    report,
    retarget: (id, before, after) =>
      tx(() => {
        if (!uuid.test(after)) throw Error('Invalid coordinator')
        if (
          !sql("UPDATE batches SET target=? WHERE id=? AND target=? AND state IN ('recorded','sent')").run(
            after,
            id,
            before
          ).changes
        )
          return false
        return true
      }),
    pending: () => sql("SELECT * FROM batches WHERE state IN ('recording','recorded') ORDER BY created").all(),
    claim: (id, token) =>
      !!sql("INSERT OR IGNORE INTO notices VALUES(?,?,?,'sending')").run(id, token, clock()).changes,
    unclaim: (id, token) =>
      sql("DELETE FROM notices WHERE batch=? AND token=? AND state='sending'").run(id, token),
    notify: (id, token) => sql("UPDATE notices SET state='sent' WHERE batch=? AND token=?").run(id, token),
    notices: (id) => sql('SELECT token,state,at FROM notices WHERE batch=?').all(id),
    deliveryFor(ids) {
      const batches = new Map()
      if (!ids.length) return batches
      const selected = sql(`SELECT b.id,b.target,n.token,n.state,n.at FROM batches b
        LEFT JOIN notices n ON b.id=n.batch WHERE b.id IN (SELECT value FROM json_each(?))
        ORDER BY b.id,n.token`)
      for (const {id,target,token,state,at} of selected.iterate(JSON.stringify(ids))) {
        if (!batches.has(id)) batches.set(id, {target,notices:[]})
        if (token !== null) batches.get(id).notices.push({token,state,at})
      }
      return batches
    },
    generatedFor: (revisions) => new Map(
      sql('SELECT revision,cards,source FROM comparisons WHERE revision IN (SELECT value FROM json_each(?))')
        .all(JSON.stringify(revisions)).map(r => [r.revision, { cards: JSON.parse(r.cards), source: r.source }])),
    save: (rev, cards, source) =>
      sql('INSERT OR REPLACE INTO comparisons VALUES(?,?,?)').run(rev, JSON.stringify(cards), source),
    close: () => db.close()
  }
}
