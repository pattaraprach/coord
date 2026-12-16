import { answersAt } from './answer-store.mjs'
import { existsSync } from 'node:fs'
process.umask(0o077)
const [path, cmd = 'list', id, ref, ...note] = process.argv.slice(2)
if (!path || !existsSync(path)) throw Error('Answer store unavailable')
const store = answersAt(path)
try {
  if (cmd === 'list') {
    for (const a of store.list().filter((a) => !['verified', 'conflict'].includes(a.stage))) {
      console.log(
        JSON.stringify({
          message: a.batch,
          ref: a.ref,
          status: a.stage,
          flag: a.flag,
          question: a.question.title,
          choice: a.choice,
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
