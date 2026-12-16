import { existsSync, mkdirSync, lstatSync, realpathSync, writeFileSync, renameSync, rmSync } from 'node:fs'
import { randomUUID } from 'node:crypto'
import { relayReport } from './relay-report.mjs'
import { join } from 'node:path'
import { day, grace, recordTrial } from './relay-shadow.mjs'
import { DatabaseSync } from 'node:sqlite'
import { sources } from './relay-sources.mjs'

let finished
export function finishTrial(path, start) {
  if (finished === path && existsSync(path + '.summary.json')) return true
  const db = new DatabaseSync(path, { readOnly: true })
  try {
    const trial = db.prepare('SELECT start,last FROM trial').get()
    if (trial?.start !== start) throw Error('Relay trial scope changed')
    if (trial.last < start + day + grace) return false
  } finally {
    db.close()
  }
  const report = relayReport(path)
  const { total, pending, linked, lateRows, unaddressed } = relayReport(path, { operation: 'plan', offset: 0 })
  const summary = { ...report, simulation: { total, pending, linked, lateRows, unaddressed }, cutover: 'disabled' }
  const temp = path + '.' + randomUUID()
  try {
    writeFileSync(temp, JSON.stringify(summary) + '\n', { flag: 'wx', mode: 0o600 })
    renameSync(temp, path + '.summary.json')
    finished = path
    return true
  } finally {
    rmSync(temp, { force: true })
  }
}

export async function compareRelay(db, target, messages, healthy) {
  const start = Number(process.env.COORD_RELAY_START)
  const hosts = process.env.COORD_RELAY_HOSTS.split(',')
  const local = process.env.COORD_RELAY_FILE
  if (!Number.isSafeInteger(start) || start <= 0 || !local || hosts.length > 12 || hosts.includes('local') || hosts.includes('main-feed') ||
      new Set(hosts).size !== hosts.length ||
      hosts.some((h) => !/^[a-zA-Z0-9][\w.-]{0,62}$/.test(h))) throw Error('Invalid comparison settings')
  const folder = db + '.relay'
  const path = join(folder, 'shadow.sqlite')
  if (Date.now() < start) return
  mkdirSync(folder, { recursive: true, mode: 0o700 })
  const info = lstatSync(folder)
  if (!info.isDirectory() || info.uid !== process.getuid() || info.mode & 0o077 || realpathSync(folder) !== folder)
    throw Error('Expected a private comparison directory')
  if (Date.now() >= start + day + grace && existsSync(path) && finishTrial(path, start)) return
  const routes = JSON.parse(process.env.COORD_OBSERVER_JUMPS ?? '{}')
  const samples = await sources(folder, hosts, local, routes)
  const at = Date.now()
  recordTrial(path, { start, at, samples, target, messages, healthy })
  if (at >= start + day + grace) finishTrial(path, start)
}
