import { lstatSync, readFileSync, readdirSync } from 'node:fs'
import { homedir } from 'node:os'
import { join } from 'node:path'

function read(path) {
  const file = lstatSync(path)
  if (!file.isFile() || file.size > 8 * 1024 * 1024) throw Error('Schedule unavailable')
  return JSON.parse(readFileSync(path, 'utf8'))
}

export function heartbeat(db, session, since, now = Date.now()) {
  const config = db + '.heartbeat.json'
  try {
    if (!lstatSync(config, { throwIfNoEntry: false })) return undefined
    const { name, cron, timezone } = read(config)
    if (!name?.trim() || !cron?.trim() || !timezone?.trim()) throw Error('Incomplete monitor settings')
    const [, server, agent] = session.split('/')
    const home = join(homedir(), '.paseo')
    if (readFileSync(join(home, 'server-id'), 'utf8').trim() !== server) return { state: 'wrong-server' }
    const directory = join(home, 'schedules')
    const jobs = readdirSync(directory)
      .filter((file) => file.endsWith('.json'))
      .map((file) => read(join(directory, file)))
      .filter((job) => job.status === 'active' && (job.name === name || job.name?.startsWith(name + ' (')))
    if (jobs.length !== 1) return { state: jobs.length ? 'duplicate' : 'missing' }
    const job = jobs[0]
    if (job.target?.type !== 'agent' || job.target.agentId !== agent) return { state: 'wrong-session' }
    const info = { id: job.id, next: job.nextRunAt }
    if (job.cadence?.type !== 'cron' || job.cadence.expression !== cron || job.cadence.timezone !== timezone)
      return { ...info, state: 'wrong-cadence' }
    const last = job.runs.at(-1)
    if (last && Date.parse(last.scheduledFor) >= since * 1000) {
      info.last = last.scheduledFor
      if (last.status === 'failed')
        return { ...info, state: last.error?.includes('already has an active run') ? 'busy' : 'failed' }
      if (last.status === 'running') return { ...info, state: 'running' }
      if (last.status !== 'succeeded' || last.agentId !== agent || !(Date.parse(last.endedAt) <= now))
        return { ...info, state: 'unconfirmed' }
    }
    if (!(Date.parse(info.next) > now - 60000)) return { ...info, state: 'overdue' }
    return { ...info, state: info.last ? 'succeeded' : 'scheduled' }
  } catch {
    return { state: 'unavailable' }
  }
}
