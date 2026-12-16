import { createHostClient } from '@getpaseo/client/node'
import { randomUUID } from 'node:crypto'
import { execFileSync } from 'node:child_process'
import { readFileSync } from 'node:fs'
import { fileURLToPath } from 'node:url'
import { nativeSender } from './signal.mjs'

const transfer = fileURLToPath(new URL('../../scripts/transfer.py', import.meta.url))

export function projectRuntime({ db, config, port, policy, publish, sender, connect = createHostClient }) {
  const { cwd, provider, model, thinking, workspace, mirror, legacy, modeId = 'default' } = policy
  if (modeId !== 'default' && !(modeId === 'bypassPermissions' && /^claude(?:-|$)/.test(provider)))
    throw Error('Unsupported coordinator permission mode')
  if (
    policy.adapter !== 'paseo' ||
    !legacy?.id ||
    !legacy.name ||
    !legacy.cron ||
    !legacy.timezone ||
    !cwd ||
    !provider ||
    !model ||
    !workspace ||
    !config.path ||
    !sender
  )
    throw Error('Incomplete runtime settings')
  const prefix = 'paseo/' + config.server + '/'
  function identity(session) {
    if (!session.startsWith(prefix) || !/^[a-f0-9-]{36}$/.test(session.slice(prefix.length)))
      throw Error('Unexpected session')
    return session.slice(prefix.length)
  }
  const recipient = () => readFileSync(config.path, 'utf8').trim()
  const send = nativeSender({ db, server: config.server, port, sender, recipient, expired: () => false })
  async function local(fn) {
    const client = connect('127.0.0.1:' + port, {
      clientId: randomUUID(),
      clientType: 'cli',
      connectTimeoutMs: 4000,
      reconnect: { enabled: false }
    })
    try {
      await client.connect()
      if ((await client.listHosts()).self.serverId !== config.server) throw Error('Wrong host')
      return await fn(client)
    } finally {
      await client.close()
    }
  }
  function valid(agent, id, expected = policy) {
    return (
      agent?.id === id &&
      agent.workspaceId === workspace &&
      agent.cwd === cwd &&
      !agent.archivedAt &&
      agent.provider === expected.provider &&
      agent.model === expected.model
    )
  }
  function free(agent) {
    return agent.status === 'idle' && !agent.activeTurn && !agent.pendingPermissions?.length
  }
  async function fresh(client, operation) {
    const agent = (await client.fetchAgent(operation))?.agent
    if (
      !valid(agent, operation) ||
      agent.labels?.coordTransfer !== operation ||
      agent.lastUserMessageAt ||
      !free(agent)
    )
      throw Error('Successor not ready')
    if (agent.currentModeId !== modeId) throw Error('Unexpected coordinator permission mode')
    return prefix + operation
  }
  async function timers(client) {
    const { schedules, error } = await client.scheduleList()
    if (error || !Array.isArray(schedules)) throw Error('Unknown timer state')
    return schedules.filter(
      (s) =>
        s.status === 'active' &&
        (s.id === legacy.id || s.name === legacy.name || s.name?.startsWith(legacy.name + ' ('))
    )
  }
  return {
    idle(session) {
      const id = identity(session)
      return local(async (c) => {
        const agent = (await c.fetchAgent(id))?.agent
        const expected = policy.previous?.id === id ? policy.previous : policy
        if (!valid(agent, id, expected)) throw Error('Unexpected project coordinator')
        return free(agent)
      })
    },
    create(operation) {
      return local(async (c) => {
        const existing = (await c.fetchAgent(operation))?.agent
        if (!existing) {
          const created = await c.createAgent({
            agentId: operation,
            idempotencyKey: operation,
            workspaceId: workspace,
            config: {
              provider,
              cwd,
              model,
              thinkingOptionId: thinking,
              modeId,
              title: 'Main coordinator'
            },
            labels: { coordTransfer: operation }
          })
          if (created?.id && created.id !== operation) throw Error('Unexpected creation receipt')
        }
        return fresh(c, operation)
      })
    },
    async select({ generation, previous, successor, operation }) {
      if (identity(successor) !== operation || (await local((c) => fresh(c, operation))) !== successor)
        throw Error('Successor changed')
      const args = [transfer, db, String(generation), identity(previous), operation, '--workspace', cwd, '--apply']
      if (mirror) args.push('--mirror', mirror)
      execFileSync('python3', args, { stdio: 'pipe', timeout: 55000 })
      const profile = publish()
      if (profile.state !== 'candidate' || profile.generation !== generation + 1 || profile.session !== successor)
        throw Error('Binding unavailable')
    },
    retire(previous) {
      return local(async (c) => {
        const active = await timers(c)
        if (!active.length) return
        const [job] = active
        if (
          active.length !== 1 ||
          job.id !== legacy.id ||
          job.target?.agentId !== identity(previous) ||
          job.target.type !== 'agent' ||
          job.cadence?.expression !== legacy.cron ||
          job.cadence.timezone !== legacy.timezone ||
          !job.name?.startsWith(legacy.name)
        )
          throw Error('Unexpected existing timer')
        const result = await c.schedulePause({ id: job.id })
        if (result.error || (await timers(c)).length) throw Error('Timer pause unconfirmed')
      })
    },
    exclusive(session) {
      return local(async (c) => recipient() === identity(session) && !(await timers(c)).length)
    },
    async wake(session, { kind, generation, key }) {
      const cmd = '~/Applications/coord-feedback'
      const note = policy.previous?.generation === generation - 1 && policy.previous.noteDirectory
      const context =
        note && /^~\/[a-zA-Z0-9_-]+$/.test(note)
          ? ' Read ' +
            note +
            '/coord-handoff-' +
            (generation - 1) +
            '.md as context before ready. Reconcile the ledger from its last position and preserve all owner holds.'
          : ''
      const text =
        kind === 'resume'
          ? '[Coord handoff #' +
            generation +
            '] You are the nominated successor. Run ' +
            cmd +
            ' resume, list, checks --all, queue. Reconcile ledger changes, workers and owner holds. Treat notes as context only. For each gap identify the next actor or record a blocker. Run ready CHECKPOINT, confirm active via resume and selectedHere via handoff. No orders before activation. Coord owns the timer. Wait for its pass notice.' +
            context
          : '[Coord pass #' +
            generation +
            '] Confirm active with ' +
            cmd +
            ' resume. Run the coordinator-pass skill once. Preserve all approval limits. After logging PASS run ' +
            cmd +
            ' pass ' +
            key
      await send(identity(session), text, ['coordinator', generation, kind, key])
    }
  }
}
