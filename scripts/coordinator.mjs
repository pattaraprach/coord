import { resolve } from 'node:path'
import { parseArgs } from 'node:util'
import { sessions, sessionOptions } from '../adapters/paseo/coordinator.mjs'
import { binding } from './handoff.mjs'

process.umask(0o077)
const { values, positionals } = parseArgs({
  allowPositionals: true,
  options: { ...sessionOptions, session: { type: 'string' }, generation: { type: 'string' }, binary: { type: 'string' } }
})
const config = sessions(values)
if (positionals.length !== 1 || !config.path || config.pinned.length) {
  throw Error('coordinator.mjs <db> --coordinator-server srv_id --coordinator-file path')
}
const db = resolve(positionals[0])
const { bin, session, generation } = binding(db, config, values)
process.execve(bin, [bin, db, 'mcp', '--coordinator', session, String(generation)], process.env)
