import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { connectTools } from '../scripts/mcp-client.mjs'

const cli = resolve(process.env.COORD_BIN ?? 'target/debug/coord')
function database(t) {
  const dir = mkdtempSync(join(tmpdir(), 'coord-watch-'))
  t.after(() => rmSync(dir, { recursive: true, force: true }))
  return join(dir, 'demo.sqlite')
}
function run(cmd, args, input) {
  const p = spawnSync(cmd, args, { encoding: 'utf8', input: JSON.stringify(input), timeout: 18000 })
  assert.equal(p.status, 0, p.error?.message ?? (p.stderr || p.stdout))
  return JSON.parse(p.stdout)
}

async function connect(t, db, ...flags) {
  return connectWith(t, db, {}, ...flags)
}

async function connectWith(t, db, env, ...flags) {
  const child = spawn(cli, [db, 'mcp', ...flags], { env: { ...process.env, ...env } })
  return client(t, child)
}

export async function client(t, child) {
  t.after(() => child.kill())
  return connectTools(child)
}

const refused = (r) => assert.ok(r.error || r.result.isError)
function body(r) {
  assert.ok(!r.error && !r.result.isError, JSON.stringify(r))
  return JSON.parse(r.result.content[0].text)
}

export { cli, database, run, connect, connectWith, refused, body }
