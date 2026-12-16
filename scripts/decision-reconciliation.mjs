import { existsSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import { taskIdPattern } from '../adapters/identifiers.mjs'
import { staleTracker } from './operations.mjs'

const recorded = new Set(['recorded', 'sending', 'sent', 'ack', 'progress', 'proof', 'verified'])
const reference = /^[\w-]+\.\d+$/

function evidence(path, now) {
  const db = new DatabaseSync(path, { readOnly: true, timeout: 500 })
  try {
    db.exec('PRAGMA query_only=ON; BEGIN')
    const tables = new Set(db.prepare("SELECT name FROM sqlite_master WHERE type='table'").all().map(r => r.name))
    const known = new Map()
    const links = new Map()
    const taskId = taskIdPattern()
    if (tables.has('answers')) {
      const answers = db.prepare(`SELECT a.ref, a.stage, a.at, b.created,
          json_extract(a.question, '$.refs') AS refs,
          json_extract(a.question, '$.prs') AS prs,
          json_extract(a.question, '$.kind') = 'q'
            AND json_extract(a.question, '$.ref') = a.ref
            AND json_extract(a.question, '$.revision') = a.revision
            AND a.choice IS NOT json_extract(a.question, '$.external.report') AS ordinary
        FROM answers a LEFT JOIN batches b ON b.id=a.batch`)
      for (const { ref, stage, at, created, refs, prs, ordinary } of answers.iterate()) {
        const current = Number.isSafeInteger(created) && Number.isSafeInteger(at) && created <= at && at <= now
        known.set(ref, !known.has(ref) && ordinary && recorded.has(stage) && current)
        const references = JSON.parse(refs ?? '[]')
        if (/^[1-9]\d*$/.test(prs) && references.includes('#' + prs)) {
          const key = '#' + prs
          if (!links.has(key)) links.set(key, [])
          links.get(key).push({ref, created, unique:true})
        }
        const ids = references.filter(id => taskId.test(id))
        for (const id of ids) {
          if (!links.has(id)) links.set(id, [])
          links.get(id).push({ ref, created, unique: ids.length === 1 })
        }
      }
    }
    if (tables.has('source_decisions')) {
      for (const { ref, observed } of db.prepare('SELECT ref, observed FROM source_decisions').iterate()) {
        const fresh = Number.isSafeInteger(observed) && observed <= now && now - observed < 180000
        if (!known.has(ref)) known.set(ref, fresh)
      }
    }
    if (tables.has('source_reopened')) {
      for (const { ref } of db.prepare('SELECT ref FROM source_reopened').iterate()) known.set(ref, false)
    }
    return { known, links }
  } finally {
    db.close()
  }
}

function match(task, { known, links }, releaseRef) {
  const text = [task.waits, task.next].join(' ')
  if (/\b(?:superseded|unrelated|prior|previous|old|ignore|ignored|replaced|reopened|obsolete|instead|not)\b/i.test(text)) return
  let ref
  for (const token of text.match(/[\w./-]+/g) ?? []) {
    if (!/\.\d/.test(token)) continue
    const id = token.replace(/\.$/, '')
    if (!reference.test(id) || (ref && ref !== id)) return
    ref = id
  }
  if (!ref) {
    if (!/^\d{4}-\d\d-\d\d[T ]\d\d:\d\d(:\d\d(\.\d+)?)?(Z|[+-]\d\d:?\d\d)$/.test(task.touched)) return
    const touched = Date.parse(task.touched)
    const matches = (links.get(task.id) ?? []).filter(a => a.created > touched)
    if (task.releasePr && releaseRef) {
      const release = links.get('#' + task.releasePr)?.filter(a => a.created > touched)
      if (release?.length === 1 && release[0].ref === releaseRef && !matches.length) matches.push(release[0])
    }
    if (matches?.length !== 1 || !matches[0].unique) return
    ref = matches[0].ref
  }
  if (known.get(ref) && ref.length <= 64 && reference.test(ref)) return { ref }
}

export function reconcileDecisions(dbPath, scan, releaseRef) {
  if (!dbPath.endsWith('.briefings.sqlite') || staleTracker(scan.modified, scan.readAt)) return
  const holds = scan.tasks.filter(t => t.state === 'waiting-owner' ||
    (t.state === 'waiting' && /^owner\s*:/i.test(t.waits?.trim())))
  if (!holds.length) return
  const path = dbPath.slice(0, -'.briefings.sqlite'.length) + '.answers.sqlite'
  if (!existsSync(path)) return
  let decisions
  try {
    decisions = evidence(path, scan.readAt)
  } catch {
    console.warn('Owner decision lookup unavailable. Keeping owner holds.')
    return
  }
  for (const task of holds) {
    const review = match(task, decisions, releaseRef)
    if (review) task.decisionReview = review
  }
}
