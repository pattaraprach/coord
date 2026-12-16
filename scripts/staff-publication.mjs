import { createHash, randomUUID } from 'node:crypto'
import { dirname, isAbsolute, resolve } from 'node:path'
import { lstatSync, readFileSync, renameSync, unlinkSync, writeFileSync } from 'node:fs'
import { staffBoard } from './staff-projection.mjs'

function requireValid(ok) {
  if (!ok) throw new Error('Staff publication unavailable')
}

function fields(value, keys) {
  requireValid(value && Object.getPrototypeOf(value) === Object.prototype &&
    Object.keys(value).every(key => keys.split(' ').includes(key)))
}

function label(value) {
  requireValid(typeof value === 'string' && /^[\p{L}\p{M}\p{N} ,.()!?–-]{1,120}$/u.test(value) && value.trim())
  return value
}

function privateFile(path, optional = false) {
  const stat = lstatSync(path, { throwIfNoEntry: false })
  if (!stat && optional) return null
  requireValid(stat?.isFile() && !(stat.mode & 0o077) && stat.uid === process.getuid())
  return JSON.parse(readFileSync(path, 'utf8'))
}

function manifest(path) {
  requireValid(isAbsolute(path))
  const dir = lstatSync(dirname(path))
  requireValid(dir.isDirectory() && !(dir.mode & 0o077) && dir.uid === process.getuid())
  const config = privateFile(path)
  fields(config, 'project source name items')
  const { project, source, name, items } = config
  requireValid(typeof project === 'string' && /^[a-z][a-z0-9-]{0,47}$/.test(project) && isAbsolute(source))
  requireValid(Array.isArray(items))
  const catalog = Object.create(null)
  const updates = { ready: 'You can use this now.' }
  for (const [index, item] of items.entries()) {
    fields(item, 'id title area type update staff staffDeployment')
    requireValid(item.staff === true && typeof item.id === 'string' && item.id.trim() && !Object.hasOwn(catalog, item.id))
    catalog[item.id] = [label(item.area), label(item.type), label(item.title)]
    if ('update' in item) updates[index] = label(item.update)
    if ('staffDeployment' in item) {
      const proof = item.staffDeployment
      fields(proof, 'pr build date')
      requireValid(Number.isSafeInteger(proof.pr) && proof.pr > 0 && typeof proof.build === 'string' &&
        /^[a-f0-9]{40,64}$/.test(proof.build) && typeof proof.date === 'string' &&
        new Date(proof.date).toISOString().slice(0, 10) === proof.date)
    }
  }
  return { project, source, name: label(name), items, catalog, updates,
    file: path + '.' + project + '.snapshot',
    digest: createHash('sha256').update(JSON.stringify(config)).digest('hex') }
}

// Persist only manifest indexes, finite states and flags. Never serialize a monitor task.
const stages = ['working', 'review', 'merged']
function select(policy, tasks) {
  requireValid(Array.isArray(tasks))
  const active = new Map()
  for (const task of tasks) {
    if (!Object.hasOwn(policy.catalog, task.id)) continue
    requireValid(typeof task.id === 'string' && !active.has(task.id))
    active.set(task.id, task)
  }
  const rows = []
  for (const [index, item] of policy.items.entries()) {
    const task = active.get(item.id)
    if (!task || !['building', 'waiting', 'waiting-owner', 'waiting-worker', 'review', 'merged', 'live', 'done'].includes(task.state)) continue
    const prs = task.prs ?? []
    requireValid(Array.isArray(prs))
    const conflict = prs.some(pr => pr.state === 'conflict')
    const delayed = prs.some(pr => pr.state === 'failed checks') || task.state.startsWith('waiting')
    const merged = ['merged', 'live', 'done'].includes(task.state)
    const proof = item.staffDeployment
    const verified = merged && !!proof && prs.length === 1 && prs[0].n === proof.pr &&
      prs[0].state === 'deployed' && prs[0].base === 'main' && prs[0].live === proof.build
    rows.push([index, merged ? 2 : task.state === 'review' ? 1 : 0, conflict, delayed, verified])
  }
  return rows
}

function replay(policy, record) {
  fields(record, 'digest failed samples')
  requireValid(record.digest === policy.digest && typeof record.failed === 'boolean' && Array.isArray(record.samples))
  const board = staffBoard(policy)
  const observed = new Map()
  for (const [now, rows] of record.samples) {
    requireValid(Number.isSafeInteger(now) && now >= 0)
    board.refresh(rows.map(([index, state, conflict, delayed, verified]) => {
      requireValid(Number.isInteger(index) && Number.isInteger(state) && typeof verified === 'boolean')
      const { id, title, staffDeployment } = policy.items[index]
      const row = { project: policy.project, id, title, staff: true, stage: stages[state], conflict, delayed }
      if (!observed.has(index)) observed.set(index, new Date(now).toISOString().slice(0, 10))
      if (!verified || staffDeployment.date >= observed.get(index)) row.started = observed.get(index)
      if (Object.hasOwn(policy.updates, index)) row.update = String(index)
      if (state === 2) row.merged = 'confirmed'
      if (verified) row.deployment = { environment: 'staff', build: 'confirmed', date: staffDeployment.date }
      return row
    }), now)
  }
  if (record.failed) board.outage()
  return board
}

function replace(file, record) {
  const tmp = file + '.' + randomUUID()
  try {
    writeFileSync(tmp, JSON.stringify(record), { mode: 0o600, flag: 'wx', flush: true })
    renameSync(tmp, file)
  } finally {
    try { unlinkSync(tmp) } catch (error) { if (error.code !== 'ENOENT') throw error }
  }
}

export function publishStaff(path, tasks, { source, failed = false, now = Date.now() } = {}) {
  if (!path) return 'disabled'
  try {
    const policy = manifest(path)
    requireValid(typeof source === 'string' && source && resolve(source) === policy.source)
    const prior = privateFile(policy.file, true)
    const samples = prior?.digest === policy.digest ? prior.samples : []
    const record = { digest: policy.digest, failed, samples }
    if (!failed) {
      const rows = select(policy, tasks)
      const last = samples.at(-1)
      if (last) requireValid(now > last[0])
      const day = time => Math.floor(time / 86400000)
      if (last && day(last[0]) === day(now) && JSON.stringify(last[1]) === JSON.stringify(rows)) samples.pop()
      samples.push([now, rows])
      // Retain the previous successful day and today's transitions.
      const previous = samples.findLast(([time]) => day(time) < day(now))
      if (previous) samples.splice(0, samples.indexOf(previous))
    }
    replay(policy, record)
    replace(policy.file, record)
    return failed ? 'failed' : 'published'
  } catch {
    return 'unavailable'
  }
}

export function staffReader(path, project) {
  requireValid(manifest(path).project === project)
  return {
    project,
    read(now = Date.now()) {
      try {
        const policy = manifest(path)
        requireValid(policy.project === project)
        const record = privateFile(policy.file)
        requireValid(record.samples.at(-1)?.[0] <= now)
        return replay(policy, record).read(now)
      } catch { return null }
    }
  }
}
