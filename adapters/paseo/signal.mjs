import { createHash } from 'node:crypto'
import { realpathSync } from 'node:fs'
import { pathToFileURL } from 'node:url'
import { createPaseoClient } from '@getpaseo/client'

const provider = 'coord-signal'
const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i
const hash = (parts) => createHash('sha256').update(JSON.stringify(parts)).digest('hex')

export function messageId(server, sender, target, event) {
  const h = hash([server, sender, target, event])
  return [h.slice(0, 8), h.slice(8, 12), '8' + h.slice(13, 16), 'a' + h.slice(17, 20), h.slice(20, 32)].join('-')
}

async function local(server, port, run) {
  if (!Number.isInteger(port) || port < 1 || port > 65535) throw Error('Invalid Paseo port')
  const client = createPaseoClient({
    url: 'ws://127.0.0.1:' + port + '/ws',
    connectTimeoutMs: 4000,
    reconnect: { enabled: false }
  })
  try {
    await client.connect()
    if ((await client.hosts.list()).self.serverId !== server) throw Error('Unexpected Paseo server')
    return await run(client)
  } finally {
    await client.close()
  }
}

function binding(db) {
  return hash([provider, realpathSync(db)])
}

export async function resolveSender(agents, db, sender, directory) {
  const coord = binding(db)
  const visited = new Set()
  for (;;) {
    if (!uuid.test(sender) || visited.has(sender) || visited.size >= 16) throw Error('Invalid Coord sender chain')
    visited.add(sender)
    const { agent } = await agents.ref(sender).refresh()
    if (agent.id !== sender || agent.provider !== provider || !agent.background || agent.labels?.coord !== coord)
      throw Error('Wrong Coord notification identity')
    if (!agent.archivedAt) return sender
    if (!directory || realpathSync(agent.cwd) !== realpathSync(directory)) throw Error('Archived Coord sender')
    sender = await createSignal(agents, coord, directory, hash([coord, sender]))
  }
}

async function createSignal(agents, coord, cwd, idempotencyKey) {
  const agent = await agents.create({
    config: { provider: provider + '/signal' },
    background: true,
    ...(coord === idempotencyKey ? {} : { autoArchive: false }),
    title: 'Coord notifications',
    labels: { coord },
    idempotencyKey,
    cwd: realpathSync(cwd)
  })
  return agent.id
}

export function register(db, server, port, cwd) {
  return local(server, port, async (client) => {
    const coord = binding(db)
    const id = await createSignal(client.agents, coord, cwd, coord)
    return resolveSender(client.agents, db, id, cwd)
  })
}

export function turnBehavior(agent, event) {
  const liveClaude = ['claude', 'claude-m', 'claude-p'].includes(agent.provider)
    && agent.status === 'running' && agent.activeTurn?.turnId?.startsWith('foreground-turn-')
    && agent.pendingPermissions?.length === 0
  return event[0] === 'decisions' && liveClaude ? 'steer' : 'queue'
}

export function nativeSender({ db, server, port, sender, recipient, expired, directory }) {
  if (!uuid.test(sender)) throw Error('Invalid Coord sender')
  return async (target, text, event) => {
    let sending = false
    try {
      if (!uuid.test(target) || target === sender || !event || !text) throw Error('Invalid notice')
      return await local(server, port, async (client) => {
        if (expired() || target !== recipient()) throw Error('No current recipient')
        const active = await resolveSender(client.agents, db, sender, directory)
        if (active === target) throw Error('Invalid recipient')
        sender = active
        const agent = client.agents.ref(target)
        const { agent: current } = await agent.refresh()
        if (current.id !== target || current.archivedAt || target !== recipient() || expired())
          throw Error('No current recipient')
        const behavior = turnBehavior(current, event)
        sending = true
        await agent.send(text, {
          sourceAgentId: active,
          sourceAgentServerId: server,
          activeTurnBehavior: behavior,
          messageId: messageId(server, active, target, event)
        })
        return { behavior, busy: !!current.activeTurn }
      })
    } catch (cause) {
      const error = new Error(sending ? 'Paseo receipt uncertain' : 'Paseo unavailable before send', { cause })
      if (!sending) error.code = 'COORD_NOT_SENT'
      throw error
    }
  }
}

if (process.argv[1] && pathToFileURL(process.argv[1]).href === import.meta.url) {
  const [cmd, db, server, port, cwd] = process.argv.slice(2)
  if (cmd !== 'register' || !db || !server || !port || !cwd)
    throw Error('signal.mjs register DB SERVER PORT PRIVATE_DIRECTORY')
  console.log(await register(db, server, Number(port), cwd))
}
