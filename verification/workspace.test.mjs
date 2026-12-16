import assert from 'node:assert/strict'
import { createServer, request as httpRequest } from 'node:http'
import { mkdtempSync, rmSync, writeFileSync, chmodSync, readdirSync, readFileSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { once } from 'node:events'
import test from 'node:test'
import {
  loadWorkspace,
  prepareProjects,
  projectEnvironment,
  bindInput,
  persistWorkspaceRegistry
} from '../scripts/workspace-config.mjs'
import { ownerWorkspaceServer } from '../scripts/workspace-server.mjs'

function fixture(t, projects) {
  const directory = mkdtempSync(join(tmpdir(), 'coord-workspace-'))
  chmodSync(directory, 0o700)
  const manifest = join(directory, 'workspace.json')
  const write = (entries) => writeFileSync(manifest, JSON.stringify({ projects: entries }), { mode: 0o600 })
  write(projects)
  t.after(() => rmSync(directory, { recursive: true, force: true }))
  return { directory, manifest, write }
}

const alpha = {
  id: 'alpha',
  name: 'Alpha',
  repositories: [{ repo: 'org/alpha', workboard: '/private/alpha.sqlite' }],
  reports: '/private/alpha-reports',
  taskPrefix: 'W',
  agents: ['srv_local/agent-a']
}
const beta = {
  id: 'beta',
  name: 'Beta',
  repositories: [{ repo: 'org/beta' }],
  handoff: '/private/beta-handoff',
  issuePrefix: 'ERP-'
}

test('manifest rejects unsafe identities and validates before creating project directories', (t) => {
  const { directory, manifest, write } = fixture(t, [alpha, beta])
  const workspace = loadWorkspace(manifest)
  assert.deepEqual(workspace.ids, ['alpha', 'beta'])
  const entries = prepareProjects(workspace)
  assert.deepEqual(
    entries.map((entry) => entry.project.id),
    ['alpha', 'beta']
  )
  for (const entry of entries) writeFileSync(entry.db, '', { mode: 0o600 })
  persistWorkspaceRegistry(workspace)
  write([alpha])
  assert.throws(() => loadWorkspace(manifest), /Cannot remove registered project: beta/)
  write([alpha, beta])
  rmSync(join(directory, 'beta'), { recursive: true, force: true })
  assert.throws(
    () => loadWorkspace(manifest),
    (error) => error.code === 'ENOENT'
  )
  const invalidRoot = mkdtempSync(join(tmpdir(), 'coord-invalid-'))
  chmodSync(invalidRoot, 0o700)
  t.after(() => rmSync(invalidRoot, { recursive: true, force: true }))
  const invalid = join(invalidRoot, 'workspace.json')
  writeFileSync(invalid, JSON.stringify({ projects: [{ ...alpha, id: 'Alpha' }] }), { mode: 0o600 })
  assert.throws(() => loadWorkspace(invalid), /Invalid project ID/)
  assert.deepEqual(readdirSync(invalidRoot), ['workspace.json'])
  assert.ok(directory)
})

test('project environments keep integrations local and bind inputs are sorted', () => {
  const env = projectEnvironment(
    alpha,
    { current: 'alpha', projects: [{ id: 'alpha', name: 'Alpha' }] },
    {
      PATH: '/usr/bin',
      COORD_BIN: '/private/coord',
      COORD_REPORTS: '/wrong/reports',
      COORD_TASK_PREFIX: 'BAD'
    }
  )
  assert.equal(env.COORD_BIN, '/private/coord')
  assert.equal(env.COORD_REPORTS, '/private/alpha-reports')
  assert.equal(env.COORD_TASK_PREFIX, 'W')
  assert.deepEqual(JSON.parse(env.COORD_REPOSITORIES), alpha.repositories)
  assert.equal(
    env.COORD_WORKSPACE,
    JSON.stringify({ current: 'alpha', projects: [{ id: 'alpha', name: 'Alpha' }] })
  )
  assert.equal(env.COORD_HANDOFF, undefined)
  assert.deepEqual(
    bindInput({ id: 'beta', repositories: [{ repo: 'z/repo' }, { repo: 'a/repo' }] }, ['zeta', 'alpha']),
    {
      kind: 'bind',
      project: 'beta',
      members: ['alpha', 'zeta'],
      repositories: ['a/repo', 'z/repo']
    }
  )
})

test('workspace proxy selects only allowlisted project paths and requires workspace authentication', async (t) => {
  const { directory, manifest } = fixture(t, [alpha, beta])
  const workspace = loadWorkspace(manifest)
  const prepared = prepareProjects(workspace)
  const upstreams = []
  for (const entry of prepared) {
    const upstream = createServer((req, res) => {
      res.writeHead(200, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify({ path: req.url, auth: req.headers.authorization, host: req.headers.host }))
    })
    upstream.listen(0, '127.0.0.1')
    await once(upstream, 'listening')
    entry.internalPort = upstream.address().port
    upstreams.push(upstream)
  }
  t.after(() =>
    upstreams.forEach((server) => {
      server.closeAllConnections()
      server.close()
    })
  )
  const { server } = ownerWorkspaceServer(workspace, prepared, 0)
  await once(server, 'listening')
  t.after(() => {
    server.closeAllConnections()
    server.close()
  })
  const origin = 'http://127.0.0.1:' + server.address().port
  const root = await fetch(origin + '/', { redirect: 'manual' })
  assert.equal(root.status, 302)
  assert.equal(root.headers.get('location'), '/p/alpha/')
  assert.equal((await fetch(origin + '/p/missing/api/board')).status, 404)
  assert.equal((await fetch(origin + '/p/alpha/api/board')).status, 401)
  const key = readFileSync(join(directory, 'workspace.owner-key'), 'utf8').trim()
  assert.equal(
    (
      await fetch(origin + '/p/alpha/api/capture', {
        method: 'POST',
        headers: {
          Authorization: 'Bearer ' + key,
          Origin: 'https://outside.invalid',
          'Content-Type': 'application/json'
        },
        body: '{}'
      })
    ).status,
    403
  )
  const alphaResponse = await fetch(origin + '/p/alpha/api/board?view=all', {
    headers: { Authorization: 'Bearer ' + key }
  })
  const betaResponse = await fetch(origin + '/p/beta/api/board', { headers: { Authorization: 'Bearer ' + key } })
  const alphaBody = await alphaResponse.json()
  const betaBody = await betaResponse.json()
  assert.equal(alphaBody.path, '/api/board?view=all')
  assert.equal(betaBody.path, '/api/board')
  assert.notEqual(alphaBody.auth, betaBody.auth)
  assert.match(alphaBody.host, /^127\.0\.0\.1:\d+$/)
  const traversal = await new Promise((resolve, reject) => {
    const request = httpRequest(
      {
        host: '127.0.0.1',
        port: server.address().port,
        path: '/p/alpha/../beta/api/board',
        headers: { Authorization: 'Bearer ' + key }
      },
      resolve
    )
    request.on('error', reject)
    request.end()
  })
  assert.equal(traversal.statusCode, 404)
  traversal.resume()
})

test('check intervals are project-local and invalid boundaries fail before startup',t=>{
 const {manifest,write}=fixture(t,[{...alpha,statusThresholds:{review:[2,1]}}])
 assert.throws(()=>loadWorkspace(manifest),/threshold/)
 write([{...alpha,statusThresholds:{typo:[5,20]}}])
 assert.throws(()=>loadWorkspace(manifest),/threshold/)
 const a=projectEnvironment({...alpha,statusThresholds:{review:[10,30]}},{},{})
 assert.deepEqual(JSON.parse(a.COORD_STATUS_THRESHOLDS).review,[10,30])
 assert.equal(projectEnvironment(beta,{},a).COORD_STATUS_THRESHOLDS,undefined)
})
