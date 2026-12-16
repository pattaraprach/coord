import { createServer } from 'node:http'
import { randomBytes, timingSafeEqual } from 'node:crypto'
import { staffReader } from './staff-publication.mjs'
import { staffBoard } from './staff-projection.mjs'
import { page } from './staff-page.mjs'

export function preview({ password, member, board, clock = Date.now }) {
  if (typeof password !== 'string' || !password.trim()) throw new Error('Preview password required')
  const expected = Buffer.from('Basic ' + Buffer.from('staff:' + password).toString('base64'))
  return listen(board, (req, project) => {
    const supplied = Buffer.from(req.headers.authorization || '')
    if (supplied.length !== expected.length || !timingSafeEqual(supplied, expected)) return 401
    return member(project) === true ? 200 : 403
  }, clock)
}

export function serveStaff({ policy, project, member }) {
  if (typeof member !== 'function') throw new Error('Membership check required')
  return listen(staffReader(policy, project), async (req, id) =>
    await member(req, id) === true ? 200 : 403, Date.now)
}

function listen(board, authorize, clock) {
  const { project } = board
  const server = createServer(async (req, res) => {
    const finish = (code, html = '') => {
      res.writeHead(code, {
        'Content-Type': 'text/html; charset=utf-8',
        'Cache-Control': 'private, no-store',
        'Referrer-Policy': 'no-referrer',
        'X-Content-Type-Options': 'nosniff',
        'Content-Security-Policy': "default-src 'none'; style-src 'unsafe-inline'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
        ...(code === 401 ? { 'WWW-Authenticate': 'Basic realm="Synthetic staff preview"' } : {})
      })
      res.end(html)
    }
    try {
      if (req.headers.host !== '127.0.0.1:' + req.socket.localPort) return finish(403)
      if (req.method !== 'GET') return finish(405)
      const [path, query] = req.url.split(/\?(.*)/s)
      if (path !== '/staff/' + project) return finish(404)
      const status = await authorize(req, project)
      if (status !== 200) return finish(status)
      const params = new URLSearchParams(query)
      for (const key of params.keys()) {
        if (!['view', 'area', 'status'].includes(key) || params.getAll(key).length !== 1) return finish(400)
      }
      const snapshot = board.read(clock())
      if (!snapshot) return finish(503)
      const html = page(snapshot, params)
      return html ? finish(200, html) : finish(400)
    } catch { return finish(503) }
  })
  return server.listen(0, '127.0.0.1')
}

if (import.meta.main) {
  const demo = await import('../fixtures/staff.mjs')
  const { project, sample } = demo
  const board = staffBoard(demo)
  const now = Date.now()
  board.refresh(sample(now, false), now - 86400000)
  board.refresh(sample(now, true), now)
  const password = randomBytes(18).toString('hex')
  const server = preview({ password, board, member: id => id === project })
  server.once('listening', () => {
    console.log(`http://127.0.0.1:${server.address().port}/staff/${project}\nUser staff\nTemporary password ${password}`)
  })
}
