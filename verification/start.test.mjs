import assert from 'node:assert/strict'
import { execFile, spawn } from 'node:child_process'
import { once } from 'node:events'
import { mkdtempSync, readFileSync, realpathSync, rmSync, writeFileSync } from 'node:fs'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join, resolve } from 'node:path'
import test from 'node:test'
import { setTimeout as wait } from 'node:timers/promises'
import { promisify } from 'node:util'
import { reopen } from '../scripts/reopen.mjs'

const exec = promisify(execFile)
const script = resolve(process.env.COORD_START ?? 'scripts/start')

async function fixture(t, handler) {
  const dir = mkdtempSync(join(tmpdir(), 'coord-launch-'))
  const db = join(dir, 'sample.sqlite')
  const log = join(dir, 'opened')
  writeFileSync(log, '')
  writeFileSync(join(dir, 'open'), '#!/bin/sh\necho "$PPID" >> "$OPEN_LOG"\n', { mode: 0o700 })
  const server = createServer(handler)
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const port = server.address().port
  if (!handler) {
    server.close()
    await once(server, 'close')
  }
  t.after(() => {
    server.closeAllConnections()
    server.close()
    rmSync(dir, { recursive: true, force: true })
  })
  const env = { ...process.env, PATH: dir + ':' + process.env.PATH, OPEN_LOG: log }
  const args = [script, db, '--listen', String(port), '--open']
  const run = (...extra) => exec(process.execPath, [...args, ...extra], { env, timeout: 8000 })
  return { db, port, env, args, run, opened: () => readFileSync(log, 'utf8').trim().split('\n').filter(Boolean) }
}

test(
  'double open reuses the original owner process and rejects changed settings',
  { timeout: 15000 },
  async (t) => {
    const { db, port, env, args, run, opened } = await fixture(t)
    const app = spawn(process.execPath, args, { env })
    const done = once(app, 'exit')
    try {
      await Promise.race([
        once(app.stdout, 'data'),
        done.then(() => {
          throw Error('launcher stopped')
        })
      ])
      const result = await run()
      assert.match(result.stdout, /Reopened the running Coord workspace/)
      await assert.rejects(
        run('--interval', '30'),
        (e) => e.code === 1 && /in use/.test(e.stderr) && !e.stderr.includes('EADDRINUSE')
      )
      const other = args.map((s) => (s === db ? db + '.other' : s))
      await assert.rejects(
        exec(process.execPath, other, { env, timeout: 8000 }),
        (e) => e.code === 1 && /in use/.test(e.stderr)
      )
      const forged = await fetch('http://127.0.0.1:' + port + '/api/reopen', { method: 'POST' })
      assert.equal(forged.status, 403)
      for (let n = 0; n < 50 && opened().length < 2; n++) await wait(20)
      assert.deepEqual(opened(), [String(app.pid), String(app.pid)])
      assert.equal(app.exitCode, null)
    } finally {
      app.kill('SIGTERM')
      await done
    }
  }
)

test('a foreign listener cannot collect the owner key, reflect or replay a launch', async (t) => {
  let seen
  const { db, port, run, opened, args } = await fixture(t, (request, response) => {
    seen = request.headers
    response.writeHead(204, { 'X-Coord-Proof': seen['x-coord-proof'] })
    response.end()
  })
  await assert.rejects(run(), (e) => e.code === 1 && /in use/.test(e.stderr))
  const key = readFileSync(db + '.owner-key', 'utf8')
  assert.equal(seen.authorization, undefined)
  assert.ok(!JSON.stringify(seen).includes(key))
  assert.deepEqual(opened(), [])
  const accept = reopen(key, port, [
    resolve(realpathSync(args[0]), '../watch'),
    db,
    '--board',
    '--interval',
    '60',
    '--port',
    '6767'
  ])
  assert.equal(accept.accept({ ...seen, origin: 'http://127.0.0.1:' + port }), null)
  assert.ok(accept.accept(seen))
  assert.equal(accept.accept(seen), null)
})

test('reopen refuses redirects and times out on a silent listener', async (t) => {
  let calls = 0
  const { run, opened } = await fixture(t, (request, response) => {
    if (++calls === 1) {
      response.writeHead(307, { Location: '/elsewhere' })
      response.end()
    }
  })
  for (let i = 1; i <= 2; i++) {
    await assert.rejects(run(), (e) => e.code === 1 && /in use/.test(e.stderr))
    assert.equal(calls, i)
  }
  assert.deepEqual(opened(), [])
})
