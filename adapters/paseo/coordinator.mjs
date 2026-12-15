import { readFileSync } from 'node:fs'

export const sessionOptions = {
  'coordinator-file': { type: 'string' },
  'coordinator-server': { type: 'string' },
  agent: { type: 'string', multiple: true, default: [] }
}

export function sessions(options) {
  const path = options['coordinator-file']
  const server = options['coordinator-server']
  if ((path !== undefined || server !== undefined) && (!path || !/^srv_[\w-]+$/.test(server))) {
    throw Error('Use --coordinator-server srv_id and --coordinator-file path together')
  }
  if (options.agent.some((id) => !/^srv_[\w-]+\/[\w-]+$/.test(id))) throw Error('Expected serverId/agentId')
  return { path, server, pinned: [...new Set(options.agent)] }
}

export function resolveSessions(config) {
  if (!config) return null
  const { path, server, pinned } = config
  let coordinator = null
  if (path) {
    try {
      const id = readFileSync(path, 'utf8').trim()
      if (/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/i.test(id)) coordinator = server + '/' + id
    } catch (error) {
      if (!error.code) throw error
    }
  }
  const keys = coordinator ? [coordinator, ...pinned] : pinned
  const targets = [...new Set(keys)].map((key) => {
    const [server, agent] = key.split('/')
    return { server, agent, source: 'paseo/' + key }
  })
  return {
    targets,
    coordinator: coordinator ? 'paseo/' + coordinator : null,
    missing: Boolean(path && !coordinator)
  }
}
