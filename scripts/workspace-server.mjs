import { createServer, request as httpRequest } from 'node:http'
import { timingSafeEqual } from 'node:crypto'
import { ownerKey } from './owner.mjs'

function unauthorized(req, expected) {
  const actual = Buffer.from(req.headers.authorization ?? '')
  return actual.length !== expected.length || !timingSafeEqual(actual, expected)
}

function send(res, status, body) {
  res.writeHead(status, { 'Content-Type': 'application/json' })
  res.end(JSON.stringify(body))
}

function projectPath(pathname, projects) {
  const match = /^\/p\/([a-z][a-z0-9-]{0,47})(\/.*)?$/.exec(pathname)
  if (!match) return null
  const project = projects.get(match[1])
  if (!project) return { unknown: true }
  return { project, path: match[2] ?? '' }
}

export function ownerWorkspaceServer(workspace, prepared, requestedPort) {
  const key = ownerKey(workspace.directory + '/workspace')
  const expected = Buffer.from('Bearer ' + key)
  const projects = new Map(
    prepared.map((entry) => [
      entry.project.id,
      {
        ...entry,
        authorization: 'Bearer ' + ownerKey(entry.db),
        port: entry.internalPort
      }
    ])
  )
  const first = prepared[0].project.id
  const server = createServer({ requestTimeout: 15000, headersTimeout: 8000 }, (req, res) => {
    const host = '127.0.0.1:' + server.address()?.port
    res.setHeader('Cache-Control', 'no-store')
    res.setHeader('Content-Security-Policy', "frame-ancestors 'none'")
    res.setHeader('X-Content-Type-Options', 'nosniff')
    res.setHeader('Referrer-Policy', 'no-referrer')
    if (req.headers.host !== host || (req.headers.origin && req.headers.origin !== 'http://' + host))
      return send(res, 403, {})
    if (req.method === 'GET' && req.url === '/') {
      res.writeHead(302, { Location: '/p/' + first + '/' })
      return res.end()
    }
    const target = req.url ?? '/'
    if (!target.startsWith('/') || target.includes('#')) return send(res, 400, {})
    const queryAt = target.indexOf('?')
    const pathname = queryAt === -1 ? target : target.slice(0, queryAt)
    const search = queryAt === -1 ? '' : target.slice(queryAt)
    const route = projectPath(pathname, projects)
    if (!route || route.unknown) return send(res, 404, {})
    if (req.method === 'GET' && route.path === '') {
      res.writeHead(308, { Location: '/p/' + route.project.project.id + '/' })
      return res.end()
    }
    const shell = route.path === '/' && req.method === 'GET'
    if (!shell && !route.path.startsWith('/api/')) return send(res, 404, {})
    if (!shell && unauthorized(req, expected)) return send(res, 401, {})
    if (
      req.method === 'POST' &&
      (req.headers.origin !== 'http://' + host || req.headers['content-type'] !== 'application/json')
    )
      return send(res, 403, {})

    const upstreamHost = '127.0.0.1:' + route.project.port
    const headers = { host: upstreamHost }
    if (!shell) headers.authorization = route.project.authorization
    if (req.headers['content-type']) headers['content-type'] = req.headers['content-type']
    if (req.headers['content-length']) headers['content-length'] = req.headers['content-length']
    if (req.headers.origin) headers.origin = 'http://' + upstreamHost
    const upstream = httpRequest(
      {
        host: '127.0.0.1',
        port: route.project.port,
        method: req.method,
        path: route.path + search,
        headers,
        timeout: 15000
      },
      (reply) => {
        res.writeHead(reply.statusCode ?? 502, reply.headers)
        reply.pipe(res)
      }
    )
    upstream.on('timeout', () => upstream.destroy(new Error('Project app timed out')))
    upstream.on('error', () => {
      if (!res.headersSent) send(res, 502, { error: 'Project app unavailable.' })
      else res.destroy()
    })
    req.pipe(upstream)
  })
  server.listen(requestedPort, '127.0.0.1')
  return { server, key }
}
