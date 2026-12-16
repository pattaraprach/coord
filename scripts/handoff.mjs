import { passStatus } from './continuity.mjs'
import { heartbeat } from '../adapters/paseo/heartbeat.mjs'
import { execFileSync } from 'node:child_process'
import { randomUUID } from 'node:crypto'
import { lstatSync, readFileSync, renameSync, rmSync, writeFileSync } from 'node:fs'
import { basename, dirname, resolve } from 'node:path'
import { fileURLToPath } from 'node:url'
import { resolveSessions } from '../adapters/paseo/coordinator.mjs'
import { privateDirectory } from './board.mjs'

const launcher = fileURLToPath(new URL('./coordinator.mjs', import.meta.url))
const output = (db) => db + '.coordinator.mcp.json'
const unavailable = (state) => ({ state, session: null, generation: null, file: null })

function selected(config) {
  const path = resolve(config.path)
  const parent = lstatSync(dirname(path))
  const pointer = lstatSync(path, { throwIfNoEntry: false })
  if (!pointer) return null
  if (!parent.isDirectory() || !pointer.isFile() || pointer.size > 256 ||
      [parent, pointer].some((info) => info.uid !== process.getuid() || info.mode & 0o022)) {
    throw Error('Use an owner-controlled coordinator pointer and directory')
  }
  const { coordinator } = resolveSessions(config)
  if (!coordinator) return null
  const id = coordinator.split('/').at(-1).toLowerCase()
  return 'paseo/' + config.server + '/' + id
}

function command(bin, db, action, input) {
  return JSON.parse(execFileSync(bin, [db, action], {
    input: JSON.stringify(input), timeout: 20000, stdio: 'pipe', env: { ...process.env, COORD_CRASH: '' }
  }))
}

function attach(bin, db, session) {
  const { generation } = command(bin, db, 'admin', { kind: 'attach', session })
  if (!Number.isSafeInteger(generation) || generation < 1) throw Error('Invalid coordinator generation')
  return generation
}

function stateOf(bin, db, session, generation) {
  const { active, candidate } = command(bin, db, 'rotation')
  if (active?.session === session && active.generation === generation && active.reason !== 'expired') return 'active'
  if (candidate?.session === session && candidate.generation === generation && !candidate.expired) return 'candidate'
  throw Error('Coordinator generation unavailable')
}

function profile(db, config, bin, session, generation) {
  const args = [
    launcher, db, '--coordinator-server', config.server, '--coordinator-file', resolve(config.path),
    '--session', session, '--generation', String(generation), '--binary', bin
  ]
  return JSON.stringify({ mcpServers: { coord: { type: 'stdio', command: process.execPath, args } } }, null, 2) + '\n'
}

function current(db) {
  const path = output(db)
  const info = lstatSync(path, { throwIfNoEntry: false })
  if (!info) return null
  if (!info.isFile() || info.uid !== process.getuid() || info.mode & 0o077 || info.size > 65536) {
    throw Error('Unsafe coordinator config')
  }
  const contents = readFileSync(path, 'utf8')
  const parsed = JSON.parse(contents)
  const args = parsed?.mcpServers?.coord?.args
  if (!Array.isArray(args) || basename(args[0]) !== 'coordinator.mjs' || args[1] !== db ||
      args[6] !== '--session' || args[8] !== '--generation' || Object.keys(parsed.mcpServers).length !== 1) {
    throw Error('Refusing to replace an unrelated file')
  }
  return contents
}

export function prepareHandoff(database, config, binary) {
  if (!config?.path) return unavailable('disabled')
  try {
    const db = resolve(database)
    const bin = resolve(binary)
    privateDirectory(db)
    const session = selected(config)
    if (!session) return unavailable('missing')
    const existing = current(db)
    const generation = attach(bin, db, session)
    const state = stateOf(bin, db, session, generation)
    const next = profile(db, config, bin, session, generation)
    const file = output(db)
    if (next !== existing) {
      const temp = file + '.' + randomUUID()
      try {
        writeFileSync(temp, next, { flag: 'wx', mode: 0o600, flush: true })
        if (selected(config) !== session || current(db) !== existing) throw Error('Selection changed')
        renameSync(temp, file)
      } finally {
        rmSync(temp, { force: true })
      }
    }
    return { state, session, generation, file }
  } catch {
    return unavailable('refused')
  }
}

export function binding(db, config, values) {
  privateDirectory(db)
  const session = selected(config)
  if (!session || session !== 'paseo/' + config.server + '/' + process.env.PASEO_AGENT_ID) {
    throw Object.assign(
      Error(
        'This session is not the selected coordinator. Wait for trusted selection. Do not route work or create a heartbeat. Run coord-feedback handoff to check.'
      ),
      { code: 'NOT_SELECTED' }
    )
  }
  if (values.session === undefined && values.generation === undefined && values.binary === undefined) {
    const bin = resolve(process.env.COORD_BIN ?? fileURLToPath(new URL('../target/debug/coord', import.meta.url)))
    return { bin, session, generation: attach(bin, db, session) }
  }
  const bin = values.binary
  const generation = Number(values.generation)
  if (!bin || session !== values.session || !Number.isSafeInteger(generation) || generation < 1 ||
      current(db) !== profile(db, config, bin, session, generation)) {
    throw Error('Coordinator config is missing or outdated')
  }
  stateOf(bin, db, session, generation)
  return { bin, session, generation }
}

export function boundCoordinator(db) {
  privateDirectory(db)
  const contents = current(db)
  if (!contents) throw Error('Start the Coord monitor with automatic handoff enabled')
  const args = JSON.parse(contents).mcpServers.coord.args
  const config = { server: args[3], path: args[5], pinned: [] }
  const binary = resolve(fileURLToPath(new URL('../target/debug/coord', import.meta.url)))
  return binding(db, config, { session: args[7], generation: args[9], binary })
}

export function handoffStatus(db, caller) {
  privateDirectory(db)
  const contents = current(db)
  if (!contents) return { state: 'unconfigured' }
  const args = JSON.parse(contents).mcpServers.coord.args
  const session = selected({ server: args[3], path: args[5], pinned: [] })
  if (!session) return { state: 'missing' }
  if (session !== args[7]) return { state: 'awaiting-monitor' }
  const bin = resolve(fileURLToPath(new URL('../target/debug/coord', import.meta.url)))
  const { active, candidate } = command(bin, db, 'rotation')
  const generation = Number(args[9])
  const selectedHere = caller ? session === 'paseo/' + args[3] + '/' + caller : undefined
  if (selectedHere === false) return { state: 'not-selected', selectedHere }
  if (candidate?.session === session && candidate.generation === generation && !candidate.expired)
    return { state: 'candidate', generation, selectedHere }
  if (active?.session !== session || active.generation !== generation || active.reason === 'expired' || candidate)
    return { state: 'check-selection', selectedHere }
  return { state: 'active', generation, selectedHere, heartbeat: passStatus(db, generation) ?? heartbeat(db, session, active.since) }
}
