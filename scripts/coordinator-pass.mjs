import { existsSync } from 'node:fs'
import { checkList } from './check-digest.mjs'
import { readHealth } from './operations.mjs'
import { spawn } from 'node:child_process'
import { once } from 'node:events'
import { boundCoordinator } from './handoff.mjs'
import { connectTools } from './mcp-client.mjs'

function priority([reason, ids]) {
  if (/^(CI failed |Reviewed draft |Unrouted decision|Repeated check )/.test(reason)) return 0
  return ids.some((id) => id.startsWith('host/')) ? 1 : 2
}

function focus(db) {
  const health = readHealth(db)
  const digest = db + '.briefings.sqlite'
  const capture =
    health.intake && !health.intake.failed && Math.abs(Date.now() / 1000 - health.at) < 180
      ? { relays: health.intake.relays, unresolved: health.intake.unresolved }
      : 'unavailable'
  if (existsSync(digest)) {
    try {
      const { total, groups } = checkList(digest, { all: true })
      const first = Object.entries(groups)
        .sort((a, b) => priority(a) - priority(b))
        .slice(0, 4)
        .map(([reason, ids]) => [reason, ids.slice(0, 3)])
      return { capture, overdueOrFlagged: total, first, detail: 'checks ID' }
    } catch {
      return { capture, checks: 'unavailable' }
    }
  }
  return { capture }
}

function summary(view, db) {
  const { state, generation, checkpoint, tracker_available, guidance, sections } = view
  const counts = Object.fromEntries(Object.entries(sections).map(([key, value]) => [key, value.total]))
  const next =
    state === 'candidate'
      ? 'Read checks and any needed resume SECTION, then ready CHECKPOINT.'
      : 'Use checks for current exceptions.'
  return {
    state,
    generation,
    checkpoint,
    tracker_available,
    guidance,
    focus: focus(db),
    counts,
    notes: sections.notes.items,
    next
  }
}

export async function coordinatorPass(db, cmd, arg, offset) {
  const ready = cmd === 'ready'
  if (ready && (!/^[a-f0-9]{64}$/.test(arg ?? '') || offset !== undefined))
    throw Error('Use ready CHECKPOINT from resume')
  if (offset !== undefined && !/^(0|[1-9][0-9]{0,7})$/.test(offset)) throw Error('Invalid section offset')
  const { bin, session, generation } = boundCoordinator(db)
  const child = spawn(bin, [db, 'mcp', '--coordinator', session, String(generation)], {
    timeout: 10000,
    killSignal: 'SIGKILL',
    stdio: ['pipe', 'pipe', 'ignore'],
    env: { ...process.env, COORD_CRASH: '' }
  })
  const closed = new Promise((resolve) => child.once('close', resolve))
  try {
    await once(child, 'spawn')
    const agent = await connectTools(child)
    const call = async (tool, workflow, input) => {
      const { result } = await agent.call(tool, { workflow, input })
      if (!result || result.isError) throw Error('Handoff unavailable or changed. Read resume again.')
      return JSON.parse(result.content[0].text)
    }
    const compact = !ready && arg === 'focus'
    if (compact && offset !== undefined) throw Error('Use resume focus without an offset')
    if (!ready && arg && !compact)
      return await call('coord_read', 'resume', { section: arg, offset: Number(offset ?? 0) })
    const view = await call('coord_read', 'resume', {})
    if (compact) return focus(db)
    if (!ready) return summary(view, db)
    if (view.generation !== generation || arg !== view.checkpoint)
      throw Error('Checkpoint changed. Read resume again.')
    const current = boundCoordinator(db)
    if (current.session !== session || current.generation !== generation) throw Error('Selection changed')
    if (view.state === 'active') return { state: view.state, generation }
    const { active } = await call('coord_write', 'ready', { checkpoint: arg })
    if (active?.generation !== generation || active.session !== session) throw Error('Check handoff with resume')
    return { state: 'active', generation }
  } finally {
    child.stdin.end()
    await closed
  }
}
