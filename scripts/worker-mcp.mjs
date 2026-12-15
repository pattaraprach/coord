import { execFileSync } from 'node:child_process'
import { fileURLToPath } from 'node:url'
import { resolve } from 'node:path'

const [db, host, worker] = process.argv.slice(2)
const binding = /^coord-attempt ([1-9]\d{0,15}) ([1-9]\d{0,15})(?: ([a-z][a-z0-9-]{0,47}))?$/.exec(process.env.SSH_ORIGINAL_COMMAND ?? '')
if (!db || !host || !worker || !binding) throw Error('Restricted attempt binding required')
const bin = resolve(process.env.COORD_BIN ?? fileURLToPath(new URL('../target/debug/coord', import.meta.url)))
const [, attempt, generation, project] = binding
const view = JSON.parse(
  execFileSync(bin, [db, 'dispatch'], {
    input: '{"kind":"status"}',
    timeout: 8000,
    stdio: 'pipe',
    maxBuffer: 8 * 1024 * 1024
  })
)
const active = view.queue.some(
  (row) =>
    row.host === host &&
    row.worker === worker &&
    String(row.attempt) === attempt &&
    String(row.generation) === generation &&
    ['claimed', 'running'].includes(row.state)
)
if (!active || project !== view.project) throw Error('Inactive assignment')
process.execve(bin, [bin, db, 'mcp', '--attempt', worker, attempt, generation], process.env)
