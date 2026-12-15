import { createPaseoClient } from '@getpaseo/client'
import { readFileSync } from 'node:fs'
import { HistoryGap, normalize } from './page.mjs'

const { target, prior, url } = JSON.parse(readFileSync(0, 'utf8'))
const now = () => Math.floor(Date.now() / 1000)
const client = createPaseoClient({ url, connectTimeoutMs: 4000, reconnect: { enabled: false } })
let result
try {
  await client.connect()
  const directory = await client.hosts.list()
  const local = directory.self.serverId === target.server
  if (!local && !directory.hosts.some(h => h.serverId === target.server && h.status === 'online')) {
    throw new Error('host unavailable')
  }
  const api = local ? client : await client.hosts.client(target.server)
  const agent = api.agents.ref(target.agent)
  await agent.refresh()
  const cursor = prior?.epoch ? { epoch: prior.epoch, seq: prior.through } : undefined
  const page = await agent.timeline.refetch({ direction: 'after', cursor, limit: 100 })
  result = normalize(page, target, prior, now(), agent)
} catch (error) {
  result = { source: target.source, observed_at: now(),
    state: error instanceof HistoryGap ? 'gap' : 'unavailable' }
} finally {
  await client.close()
}
process.stdout.write(JSON.stringify(result))
