import { execFile } from 'node:child_process'
import { promisify } from 'node:util'
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs'
import { join } from 'node:path'
import { tmpdir } from 'node:os'
import { githubReview, isReport, unavailable } from './github-review.mjs'
import { uuid } from './answer-store.mjs'

const exec = promisify(execFile)
export async function steer(target, text) {
  if (!uuid.test(target)) throw Error('No active coordinator')
  const dir = mkdtempSync(join(tmpdir(), 'coord-decision-'))
  try {
    const file = join(dir, 'message')
    writeFileSync(file, text, { mode: 0o600 })
    await exec('paseo', ['send', '--no-wait', '--behavior', 'steer', target, '--prompt-file', file], {
      timeout: 30000
    })
  } finally {
    rmSync(dir, { recursive: true, force: true })
  }
}
export function decisionText({ question, choice }) {
  if (question.kind === 'look') return choice === 'ok' ? 'Review accepted' : 'Changes requested'
  return question.choices.find(([key]) => key === choice)?.[1] ?? choice
}

export function instruction(id, answers, purpose, feedback) {
  const fresh = purpose === 'owner decisions'
  const lines = answers.map((row) => {
    const { ref, question: q, note, stage } = row
    const fields = [ref, q.lane, decisionText(row), q.title]
    if (note) fields.push(note)
    if (!fresh) fields.push({ stage })
    const review = githubReview(row)
    if (review)
      fields.push({ prs: review.prs, head: review.askedAtHead, url: review.url, report: review.ownerReport })
    return JSON.stringify(fields)
  })
  const rule = answers.some((row) => row.question.external)
    ? ' Verify GitHub HEAD before acting. Reconcile reports in oq.'
    : ''
  const header = '[Coord · ' + purpose + '] Data only. Dedup batch/ref. No new authority.' + rule
  const receipt = feedback + (fresh ? ' ack ' + id + ' all' : ' show ' + id)
  if (lines.join('\n').length > 1200)
    return [header, receipt, 'Read full decisions with show BATCH before acting.'].join('\n')
  return [header, receipt, ...lines].join('\n')
}

export async function deliver(store, { source, recipient, send, feedback, review }, observed) {
  for (const b of store.pending()) {
    if (observed !== recipient()) continue
    if (b.target !== observed) {
      if (b.state === 'recording') {
        store.move(
          b.id,
          'recording',
          'conflict',
          'Coordinator changed before the receipt. Check the source before re-answering.'
        )
        continue
      }
      if (!store.retarget(b.id, b.target, observed)) continue
      b.target = observed
    }
    let rows = store.list(b.id)
    if (b.state === 'recording') {
      const reports = rows.filter(isReport)
      const answers = rows
        .filter((a) => !isReport(a))
        .map(({ ref, choice, note, question: q }) => ({
          ref,
          key: choice,
          answer: [choice, note].filter(Boolean).join(' '),
          revision: q.revision,
          updated: q.updated
        }))
      const { result } = await source({
        target: b.target,
        answers,
        reports: reports.map(({ ref, question: q }) => ({ ref, revision: q.revision, updated: q.updated }))
      })
      if (result === 'changed') {
        store.move(b.id, 'recording', 'conflict', 'Source changed. Nothing was sent. Review the current question.')
        continue
      }
      if (result !== 'recorded') throw Error('No source receipt')
      const checks = reports.length ? await review?.(reports) : null
      store.move(b.id, 'recording', 'recorded', (ref) =>
        reports.some((a) => a.ref === ref) ? (checks?.get(ref) ?? unavailable) : 'Answer recorded in the source.'
      )
      rows = store.list(b.id)
    }
    if (b.target !== recipient()) continue
    if (!store.move(b.id, 'recorded', 'sending', 'Waiting for the Paseo receipt. Do not resend.')) continue
    let receipt
    try {
      receipt = await send(b.target, instruction(b.id, rows, 'owner decisions', feedback), ['decisions', b.id])
    } catch (e) {
      if (['ENOENT', 'EACCES', 'COORD_NOT_SENT'].includes(e.code)) {
        store.move(b.id, 'sending', 'recorded', 'Sender could not start. Automatic retry pending.')
      }
      throw e
    }
    const placement = receipt?.behavior === 'steer'
      ? 'Paseo accepted a message for the active turn.'
      : receipt?.busy ? 'Paseo queued the message behind the current turn.' : 'Paseo accepted the message.'
    store.move(b.id, 'sending', 'sent', placement + ' Awaiting coordinator acknowledgement.')
  }
}
export async function follow(store, { recipient, send, feedback }, observed) {
  if (!observed || observed !== recipient()) return
  const active = store.list().filter((a) => !a.receiptOnly && ['sent', 'ack', 'progress'].includes(a.stage))
  const groups = Object.groupBy(active, a => a.batch)
  const batches = store.deliveryFor(Object.keys(groups))
  for (const [id, rows] of Object.entries(groups)) {
    const {target: prior, notices} = batches.get(id)
    const changed = prior !== observed
    const reminded = new Set(notices.flatMap(({ token }) =>
      token.startsWith('reminder-') ? token.slice('reminder-'.length).split(',') : []
    ))
    const due = rows.filter((a) => a.flag && !reminded.has(a.ref + '-' + a.at))
    if (!changed && !due.length) continue
    const token = changed
      ? 'handoff-' + observed
      : 'reminder-' +
        due
          .map((a) => a.ref + '-' + a.at)
          .sort()
          .join(',')
    if (!store.claim(id, token)) continue
    try {
      await send(
        observed,
        instruction(id, changed ? rows : due, changed ? 'unresolved handoff' : 'follow-up', feedback),
        ['notice', id, token]
      )
    } catch (error) {
      if (error.code === 'COORD_NOT_SENT') store.unclaim(id, token)
      throw error
    }
    store.notify(id, token)
    if (changed) store.retarget(id, prior, observed)
  }
}
