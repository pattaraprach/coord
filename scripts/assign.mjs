import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { assignmentName } from '../adapters/work-title.mjs'
import { privateDirectory } from './board.mjs'

process.umask(0o077)
const [db] = process.argv.slice(2)
const cli = process.env.COORD_BIN ?? fileURLToPath(new URL('../target/debug/coord', import.meta.url))
const usage = 'assign.mjs <private-db> reads one explicit owner authorization on stdin'
if (!db || process.argv.length !== 3) throw Error(usage)
privateDirectory(db)
const { work, prs, budget, approve, name } = JSON.parse(readFileSync(0, 'utf8'))
if (
  !work ||
  !budget ||
  !Array.isArray(prs) ||
  typeof approve !== 'string' ||
  approve !== work.subject ||
  !approve.trim() ||
  !work.id ||
  !work.request ||
  !work.revision ||
  !work.deliverable
)
  throw Error(usage)
const { id, revision, repo, subject } = work
const naming = assignmentName(work, name)
if (naming) work.note = `${naming.kind} · ${naming.title}\nBranch ${naming.branch}\n${work.note}`
const run = (cmd, input) =>
  JSON.parse(
    execFileSync(cli, [db, cmd], {
      input: JSON.stringify(input),
      timeout: 20000,
      stdio: 'pipe',
      env: { ...process.env, COORD_CRASH: '' }
    })
  )
const owner = (kind, input) => run('track', { ...input, actor: 'owner', kind })
try {
  owner('import', work)
  owner('confirm', { id, repo, prs })
  run('dispatch', { ...budget, kind: 'enqueue', id })
  owner('approve', { id, revision, subject })
  process.stdout.write(
    JSON.stringify({ id, request: work.request, revision, authorized: true, name: naming }) + '\n'
  )
} catch {
  process.stderr.write(
    'Assignment incomplete. Inspect the work and queue before retrying the same authorization.\n'
  )
  process.exitCode = 1
}
