import { randomUUID } from 'node:crypto'
import { Readable, Writable } from 'node:stream'
import { agent, methods, ndJsonStream, PROTOCOL_VERSION } from '@agentclientprotocol/sdk'

const sender = agent({ name: 'coord-signal' })
sender.onRequest(methods.agent.initialize, () => ({
  protocolVersion: PROTOCOL_VERSION,
  agentCapabilities: { loadSession: true },
  agentInfo: { name: 'coord-signal', version: '1' }
}))
sender.onRequest(methods.agent.session.new, () => ({ sessionId: randomUUID() }))
sender.onRequest(methods.agent.session.load, () => ({}))
sender.onRequest(methods.agent.session.prompt, () => {
  throw Error('Coord sends notices only. Use coord-feedback for replies.')
})
const stream = ndJsonStream(Writable.toWeb(process.stdout), Readable.toWeb(process.stdin))
await sender.connect(stream).closed
