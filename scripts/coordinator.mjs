import { execFileSync } from 'node:child_process'
import { lstatSync } from 'node:fs'
import { dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { parseArgs } from 'node:util'
import { resolveSessions, sessions, sessionOptions } from '../adapters/paseo/coordinator.mjs'
import { privateDirectory } from './board.mjs'

process.umask(0o077)
const { values, positionals } = parseArgs({ allowPositionals: true, options: sessionOptions })
const config = sessions(values)
if (positionals.length !== 1 || !config.path || config.pinned.length) {
  throw Error('coordinator.mjs <db> --coordinator-server srv_id --coordinator-file path')
}
const db = resolve(positionals[0])
privateDirectory(db)
for (const path of [config.path, dirname(resolve(config.path))]) {
  const info = lstatSync(path)
  if (info.isSymbolicLink() || info.uid !== process.getuid() || info.mode & 0o022) {
    throw Error('Use an owner-controlled coordinator pointer and directory')
  }
}
const { coordinator } = resolveSessions(config)
if (!coordinator || coordinator !== 'paseo/' + config.server + '/' + process.env.PASEO_AGENT_ID) {
  throw Error('This session is not the selected coordinator')
}
const bin = resolve(process.env.COORD_BIN ?? fileURLToPath(new URL('../target/debug/coord', import.meta.url)))
const { generation } = JSON.parse(
  execFileSync(bin, [db, 'admin'], {
    input: JSON.stringify({ kind: 'attach', session: coordinator }),
    stdio: 'pipe',
    timeout: 20000
  })
)
process.execve(bin, [bin, db, 'mcp', '--coordinator', coordinator, String(generation)], process.env)
