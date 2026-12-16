import { githubReview } from './github-review.mjs'
import { answersAt } from './answer-store.mjs'
import { existsSync } from 'node:fs'
process.umask(0o077)
const [path, cmd, id, ref, ...note] = process.argv.slice(2)
if (!cmd || ['--help', '-h', 'help'].includes(cmd)) {
  console.log(
    [
      'Coord feedback · Main receives new answers by Paseo. Use list for recovery and handoff.',
      'coord-feedback list',
      'coord-feedback ack BATCH REF|all',
      'coord-feedback progress BATCH REF "what changed"',
      'coord-feedback proof BATCH REF "evidence or link"'
    ].join('\n')
  )
  process.exit(0)
}
if (!path || !existsSync(path)) throw Error('Answer store unavailable at ' + path)
const store = answersAt(path)
try {
  if (cmd === 'list') {
    const rows = store.list().filter((a) => !['verified', 'conflict'].includes(a.stage))
    console.log(
      JSON.stringify({
        openBatches: new Set(rows.map((a) => a.batch)).size,
        openAnswers: rows.length,
        database: path
      })
    )
    for (const a of rows) {
      console.log(
        JSON.stringify({
          message: a.batch,
          ref: a.ref,
          status: a.stage,
          flag: a.flag,
          question: a.question.title,
          choice: a.choice,
          meaning: a.question.choices.find(([key]) => key === a.choice)?.[1] ?? a.choice,
          githubReview: githubReview(a),
          awaitingDelivery: ['recording', 'recorded', 'sending'].includes(a.stage),
          note: a.note,
          latest: a.history.at(-1).detail
        })
      )
    }
  } else {
    if (!['ack', 'progress', 'proof'].includes(cmd))
      throw Error('Use list, ack ID REF|all, progress ID REF "update", or proof ID REF "evidence"')
    store.report(id, ref, cmd, note.join(' ').trim())
    console.log(JSON.stringify({ message: id, ref, status: cmd }))
  }
} finally {
  store.close()
}
