import { requestReplacement, setAutomatic } from './continuity.mjs'
import { startQuestionReceipts } from './question-receipt.mjs'
import { questionEvents } from './question-events.mjs'
import { configuredQuestions } from './questions.mjs'
import { fileReferences } from '../adapters/workboard.mjs'
import { trainReader } from '../adapters/merge-train.mjs'
import { artifacts, readArtifact } from '../adapters/artifacts.mjs'
import { resolveSessions } from '../adapters/paseo/coordinator.mjs'
import { createServer } from 'node:http'
import { randomBytes, timingSafeEqual } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import { existsSync, lstatSync, readFileSync, writeFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { ownerView, privateDirectory } from './board.mjs'

const bin = process.env.COORD_BIN ?? fileURLToPath(new URL('../target/debug/coord', import.meta.url))
const template = new URL('../mockup/dist-board/board.html', import.meta.url)
const limit = 128 * 1024
const uuid = /^[\da-f]{8}-(?:[\da-f]{4}-){3}[\da-f]{12}$/i

export function ownerKey(db) {
  privateDirectory(db)
  const path = db + '.owner-key'
  if (!existsSync(path)) writeFileSync(path, randomBytes(32).toString('hex'), { flag: 'wx', mode: 0o600 })
  const info = lstatSync(path)
  if (!info.isFile() || info.uid !== process.getuid() || info.mode & 0o077) throw Error('Unsafe key file')
  const key = readFileSync(path, 'utf8').trim()
  if (!/^[a-f0-9]{64}$/.test(key)) throw Error('Invalid owner key')
  return key
}

function call(db, command, input, id) {
  const args = [db, command]
  if (id !== undefined) args.push(String(id))
  return JSON.parse(
    execFileSync(bin, args, {
      input: JSON.stringify(input),
      encoding: 'utf8',
      stdio: 'pipe',
      timeout: 20000,
      env: { ...process.env, COORD_CRASH: '' },
      maxBuffer: 8 * 1024 * 1024
    })
  )
}

function action(db, path, data) {
  if (path === '/api/automatic') return setAutomatic(db, call(db, 'rotation'), data)
  if (path === '/api/replace') return requestReplacement(db, call(db, 'rotation'), data)
  if (path === '/api/rotate' && Number.isSafeInteger(data.generation) && data.generation > 0) {
    return call(db, 'admin', { kind: 'signal', generation: data.generation, reason: 'owner' })
  }
  if (path === '/api/inspect' && Number.isSafeInteger(data.id) && data.id > 0) {
    return call(db, 'inspect', undefined, data.id)
  }
  if (path === '/api/capture' && uuid.test(data.id) && typeof data.text === 'string' && data.text.trim()) {
    return call(db, 'capture', { source: 'owner/' + data.id, position: 1, id: data.id, text: data.text })
  }
  if (path === '/api/link') {
    const board = call(db, 'board')
    const message = board.messages.find((m) => m.id === data.id)
    const prior = board.suggestions.find((t) => t.source === message?.source && t.key === data.key)
    if (!prior || !prior.evidence.some((e) => e.receipt < data.id)) throw Error('Unknown topic')
    if (prior.evidence.some((e) => e.receipt === data.id)) return { saved: 0 }
    if (prior.revision !== data.revision) throw Error('Topic changed')
    const { source, ...item } = prior
    item.evidence.push({ receipt: data.id, quote: message.text, role: 'follow_up' })
    item.revision++
    return call(db, 'suggest', { source, items: [item] })
  }
  if (path === '/api/track' && ['import', 'confirm', 'approve', 'revoke'].includes(data.kind)) {
    return call(db, 'track', { ...data, actor: 'owner' })
  }
  if (path === '/api/dispatch' && ['enqueue', 'reconcile'].includes(data.kind)) {
    return call(db, 'dispatch', data)
  }
  if (path === '/api/resolve' && uuid.test(data.change_id)) {
    return call(db, 'resolve', { ...data, actor: 'owner' })
  }
  if (path === '/api/review' && ['accept', 'waive', 'withdraw', 'cancel'].includes(data.kind)) {
    return call(db, 'review', { ...data, actor: 'owner' })
  }
  throw Error('Unsupported action')
}

export function ownerServer(db, workboard, key, config, reopen, questions = configuredQuestions(db, config)) {
  privateDirectory(db)
  if (!existsSync(db)) call(db, 'tick', undefined, Math.floor(Date.now() / 1000))
  const updates = questionEvents(db)
  const train = trainReader()
  const expected = Buffer.from('Bearer ' + key)
  const shell = readFileSync(template, 'utf8')
    .replace("default-src 'none';", "default-src 'none'; connect-src 'self'; frame-src blob:;")
    .replace('img-src data:;', 'img-src data: blob:;')
    .replace(
      '<script id="snapshot" type="application/json">"COORD_BOARD_DATA"</script>',
      '<script id="snapshot" type="application/json">null</script>'
    )
  if (!shell.includes('application/json">null</script>')) throw Error('Build the owner UI first')
  const server = createServer({ requestTimeout: 12000, headersTimeout: 8000 }, async (req, res) => {
    const host = '127.0.0.1:' + req.socket.localPort
    res.setHeader('Cache-Control', 'no-store')
    res.setHeader('Content-Security-Policy', "frame-ancestors 'none'")
    res.setHeader('X-Content-Type-Options', 'nosniff')
    res.setHeader('Referrer-Policy', 'no-referrer')
    const send = (code, body) => {
      res.writeHead(code, { 'Content-Type': 'application/json' })
      res.end(JSON.stringify(body))
    }
    if (req.headers.host !== host || (req.headers.origin && req.headers.origin !== 'http://' + host))
      return send(403, {})
    if (req.url === '/' && req.method === 'GET') {
      res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' })
      res.end(shell)
      return
    }
    if (reopen && req.method === 'POST' && req.url === '/api/reopen') {
      try {
        const proof = reopen(req.headers)
        if (!proof) return send(403, {})
        res.writeHead(204, { 'X-Coord-Proof': proof })
        return res.end()
      } catch {
        return send(503, { error: 'Unable to reopen workspace.' })
      }
    }
    const auth = Buffer.from(req.headers.authorization ?? '')
    if (auth.length !== expected.length || !timingSafeEqual(auth, expected)) return send(401, {})
    if (questions && req.method === 'GET' && req.url === '/api/question-events') return updates.listen(res)
    if (req.method === 'GET' && req.url === '/api/questions') {
      try { return send(200, questions ? await questions.read() : null) }
      catch { return send(503, {error: 'Questions unavailable.'}) }
    }
    if (req.method === 'GET' && req.url === '/api/train') return send(200, await train())
    if (req.method === 'GET' && req.url.startsWith('/api/files')) {
      try {
        if (req.url === '/api/files') {
          const catalog = artifacts()
          const roots = { reports: process.env.COORD_REPORTS, handoff: process.env.COORD_HANDOFF }
          if (!catalog) return send(200, null)
          try {
            return send(200, { ...catalog, roots, references: fileReferences(workboard) })
          } catch {
            return send(200, {
              ...catalog,
              roots,
              references: {},
              warnings: [...catalog.warnings, 'Task note links unavailable.']
            })
          }
        }
        const id = /^\/api\/files\/([a-zA-Z0-9_-]+)$/.exec(req.url)?.[1]
        const file = id && (id.startsWith('question-') ? questions?.attachment?.(id) : readArtifact(id))
        if (!file) return send(404, {})
        res.writeHead(200, {
          'Content-Type': file.type,
          'Content-Security-Policy': "default-src 'none'; sandbox; frame-ancestors 'none'",
          'Content-Disposition': 'attachment'
        })
        return res.end(file.data)
      } catch {
        return send(503, { error: 'Feature files unavailable.' })
      }
    }
    if (req.method === 'GET' && req.url === '/api/board') {
      try {
        const view = ownerView(db, call(db,'board'), workboard, resolveSessions(config))
        const cutoff = Number(process.env.COORD_QUESTIONS_UNTIL)
        return send(200, questions ? {...view, questionsEnabled:true,
          questionsUntil: Number.isSafeInteger(cutoff) && cutoff > 0 ? cutoff : undefined } : view)
      } catch {
        return send(503, { error: 'Board unavailable. Check the monitor and database.' })
      }
    }
    if (
      req.method !== 'POST' ||
      req.headers.origin !== 'http://' + host ||
      req.headers['content-type'] !== 'application/json'
    )
      return send(403, {})
    try {
      let size = 0
      const chunks = []
      for await (const chunk of req) {
        size += chunk.length
        if (size > limit) return send(413, {})
        chunks.push(chunk)
      }
      const data = JSON.parse(Buffer.concat(chunks).toString('utf8'))
      if (questions && req.url === '/api/questions') return send(200, await questions.act(data))
      return send(200, action(db, req.url, data))
    } catch {
      return send(409, {
        error: 'Check the current revision, the exact wording and all required fields before retrying.'
      })
    }
  })
  if (questions) {
    let stopReceipts
    server.once('listening', () => {
      questions.start()
      if (config?.path && process.env.COORD_QUESTIONS_HOST)
        stopReceipts = startQuestionReceipts(db, questions, updates.notify)
    })
    server.once('close', () => {
      stopReceipts?.()
      updates.close()
      void questions.close()
    })
  }
  return server
}
