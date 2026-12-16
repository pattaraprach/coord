import assert from 'node:assert/strict'
import { spawn, spawnSync } from 'node:child_process'
import { mkdtempSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import { createInterface } from 'node:readline'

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
  const lines = createInterface({ input: child.stdout })[Symbol.asyncIterator]()
  let id = 0
  const send = (data) => child.stdin.write(JSON.stringify({ jsonrpc: '2.0', ...data }) + '\n')
  async function rpc(method, params) {
    send({ id: ++id, method, params })
    const line = await lines.next()
    assert.equal(line.done, false)
    const response = JSON.parse(line.value)
    assert.equal(response.id, id)
    return response
  }
  const init = await rpc('initialize', {
    protocolVersion: '2025-06-18',
    capabilities: {},
    clientInfo: { name: 'fixture', version: '1' }
  })
  assert.ok(init.result.capabilities.tools)
  send({ method: 'notifications/initialized' })
  const tools = (await rpc('tools/list', {})).result.tools
  const names = tools.map((tool) => tool.name).sort()
  return { child, tools, names, call: (name, args = {}) => rpc('tools/call', { name, arguments: args }) }
}

const refused = (r) => assert.ok(r.error || r.result.isError)
function body(r) {
  assert.ok(!r.error && !r.result.isError, JSON.stringify(r))
  return JSON.parse(r.result.content[0].text)
}

export { cli, database, run, connect, connectWith, refused, body }
