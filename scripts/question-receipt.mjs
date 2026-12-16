import { createHash } from 'node:crypto'
import { chmodSync, lstatSync, unlinkSync } from 'node:fs'
import { createServer, request } from 'node:http'
import { createConnection } from 'node:net'
import { basename, join } from 'node:path'
import { privateDirectory } from './board.mjs'
import { uuid } from './answer-store.mjs'
import { handoffStatus } from './handoff.mjs'

const reference = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/
const deadline = 8000
const stages = new Set(['recording', 'recorded', 'sending', 'sent', 'ack', 'progress', 'proof', 'verified', 'conflict'])
const unavailable = 'Question visibility unconfirmed. Check Coord before publishing again.'

function endpoint(db) {
  const name = createHash('sha256').update(basename(db)).digest('hex').slice(0, 20)
  const path = join(privateDirectory(db), '.oq-' + name)
  if (Buffer.byteLength(path) > 103) throw Error('Private path too long for the question socket')
  return path
}

function activeGeneration(db, agent) {
  if (!uuid.test(agent)) return null
  const status = handoffStatus(db, agent)
  return status.selectedHere && status.state === 'active' ? status.generation : null
}

function receipt(view, ref) {
  const { checked } = view
  if (view.questions.some((q) => q.ref === ref)) return { ref, state: 'open', checked }
  if (view.approvals?.some(a => a.ref === ref)) return { ref, state: 'github-approved', checked }
  const answer = view.history.find((row) => row.ref === ref)
  if (!answer) return { ref, state: 'not-found', checked }
  return { ref, state: 'batch', batch: answer.batch, stage: answer.stage, checked }
}

export function startQuestionReceipts(db, questions, notify = () => {}) {
  const failed = () => console.warn('Question receipt socket unavailable.')
  let path
  try {
    path = endpoint(db)
  } catch {
    failed()
    return () => {}
  }
  let stopped = false
  const server = createServer({ maxHeaderSize: 1024 }, async (req, res) => {
    const ref = req.url.slice(1)
    const agent = req.headers['x-coord-agent']
    if (req.method !== 'POST' || req.url[0] !== '/' || !reference.test(ref)) return res.writeHead(400).end()
    try {
      const generation = activeGeneration(db, agent)
      if (!generation) return res.writeHead(403).end()
      const start = Date.now()
      const view = await questions.publication()
      if (stopped || res.destroyed) return
      if (
        view.error ||
        view.target !== agent ||
        !Number.isSafeInteger(view.checked) ||
        view.checked < start ||
        activeGeneration(db, agent) !== generation
      )
        return res.writeHead(503).end()
      const result = receipt(view, ref)
      notify()
      res.end(JSON.stringify(result))
    } catch {
      res.writeHead(503).end()
    }
  })
  server.setTimeout(deadline)
  server.maxConnections = 8
  server.on('listening', () => {
    try {
      chmodSync(path, 0o600)
    } catch {
      server.close()
      failed()
    }
  })
  let probed = false
  server.on('error', (error) => {
    if (stopped) return
    if (probed || error.code !== 'EADDRINUSE') return failed()
    probed = true
    // A killed process can leave its socket behind. Never unlink a live listener or a different inode.
    let original
    try {
      original = lstatSync(path)
    } catch {
      return failed()
    }
    if (!original.isSocket() || original.uid !== process.getuid()) return failed()
    const probe = createConnection(path, () => {
      probe.destroy()
      failed()
    })
    probe.setTimeout(1000, () => {
      probe.destroy()
      failed()
    })
    probe.on('error', (e) => {
      if (stopped) return
      try {
        if (e.code !== 'ECONNREFUSED' || lstatSync(path).ino !== original.ino) return failed()
        unlinkSync(path)
        server.listen(path)
      } catch {
        failed()
      }
    })
  })
  server.listen(path)
  return () => {
    stopped = true
    if (server.listening) server.close()
    server.closeAllConnections()
  }
}

export async function questionReceipt(db, ref) {
  if (!ref || !reference.test(ref)) throw Error('Use coord-feedback question REF')
  const agent = process.env.PASEO_AGENT_ID
  if (!uuid.test(agent)) throw Error('Only the active coordinator can check a question')
  const socketPath = endpoint(db)
  return new Promise((resolve, reject) => {
    const fail = () => reject(Error(unavailable))
    const req = request(
      {
        socketPath,
        path: '/' + ref,
        method: 'POST',
        agent: false,
        headers: { 'x-coord-agent': agent },
        signal: AbortSignal.timeout(deadline + 1000)
      },
      (res) => {
        if (res.statusCode === 403) return reject(Error('Only the active coordinator can check a question'))
        if (res.statusCode !== 200) return fail()
        let raw = ''
        res.on('error', fail)
        res.on('data', (chunk) => {
          raw += chunk
          if (raw.length > 512) res.destroy(Error(unavailable))
        })
        res.on('end', () => {
          try {
            const { ref: returned, state, checked, batch, stage } = JSON.parse(raw)
            if (returned !== ref || !Number.isSafeInteger(checked)) return fail()
            if (state === 'open' || state === 'github-approved' || state === 'not-found') return resolve({ ref, state, checked })
            if (state === 'batch' && uuid.test(batch) && stages.has(stage))
              return resolve({ ref, state, batch, stage, checked })
            fail()
          } catch {
            fail()
          }
        })
      }
    )
    req.on('error', fail)
    req.end()
  })
}
