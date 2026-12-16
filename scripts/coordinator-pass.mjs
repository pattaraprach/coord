import { passStatus } from './continuity.mjs'
import { heartbeat } from '../adapters/paseo/heartbeat.mjs'
import { recordReport, reportKey } from './topic-reports.mjs'
import { sanitize } from '../adapters/interpret/input.mjs'
import { looksRelayed } from '../adapters/paseo/relay.mjs'
import { existsSync } from 'node:fs'
import { checkList } from './check-digest.mjs'
import { readHealth } from './operations.mjs'
import { spawn, execFileSync } from 'node:child_process'
import { once } from 'node:events'
import { boundCoordinator } from './handoff.mjs'
import { connectTools } from './mcp-client.mjs'

function priority([reason, ids]) {
  if (/^(Answer recorded · |Review ended · |Still blocked · |Pickup or progress interrupted|CI failed |Reviewed draft |Unrouted decision|Repeated check )/.test(reason)) return 0
  return ids.some((id) => id.startsWith('host/') || id.startsWith('message/')) ? 1 : 2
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
      const { total, groups, escalated } = checkList(digest, { all: true })
      const first = Object.entries(groups)
        .sort((a, b) => priority(a) - priority(b))
        .slice(0, 4)
        .map(([reason, ids]) => [reason, ids.slice(0, 3)])
      return { capture, overdueOrFlagged: total, escalated, first, detail: escalated ? 'checks --stalled, checks ID' : 'checks ID' }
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
    heartbeat: state === 'active' ? passStatus(db, generation) ?? heartbeat(db, view.rotation.active.session, view.rotation.active.since) : undefined,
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

async function activeMessage(db, task) {
  const [, id] = /^message\/([1-9]\d*)$/.exec(task) ?? []
  if (!id || !Number.isSafeInteger(Number(id))) throw Error('Invalid message reference')
  const { bin, session, generation } = boundCoordinator(db)
  const view = await coordinatorPass(db, 'resume')
  if (view.state !== 'active' || view.generation !== generation) throw Error('Accept the handoff before reviewing')
  const snapshot = JSON.parse(
    execFileSync(bin, [db, 'board'], {
      encoding: 'utf8',
      timeout: 10000,
      maxBuffer: 8 * 1024 * 1024,
      stdio: 'pipe'
    })
  )
  const message = snapshot.messages.find((m) => m.id === Number(id))
  if (!message || looksRelayed(message)) throw Error('Message unavailable. Refresh checks.')
  const topics = snapshot.suggestions.filter(
    (s) => s.source === message.source && s.evidence.some((e) => e.receipt === message.id)
  )
  const current = boundCoordinator(db)
  if (current.session !== session || current.generation !== generation) throw Error('Coordinator changed')
  return { session, message, topics }
}

export async function reportTopic(db, task, key, revision, reference, summary) {
  const { session, topics } = await activeMessage(db, task)
  const [, version, fingerprint] = /^([1-9]\d*)(?:@([a-f0-9]{24}))?$/.exec(revision) ?? []
  const item = topics.find((t) => t.key === key && String(t.revision) === version)
  if (!item || !reference || !summary || !sanitize(reference) || !sanitize(summary))
    throw Error('Use a current topic revision, evidence reference and non-sensitive summary')
  return recordReport(db + '.briefings.sqlite', item, { actor: session, reference, summary, fingerprint })
}

export async function messageCheck(db, task) {
  const { message, topics } = await activeMessage(db, task)
  const text = sanitize(message.text)
  const results = topics.some(t => t.related.length) ? checkList(db + '.briefings.sqlite', { task }).results : []
  function resultRevision(item) {
    const match = results?.find(r => reportKey(item, r.fingerprint) === r.digest)
    return match ? item.revision + '@' + match.fingerprint : undefined
  }
  const first = topics.map(s => ({ s, revision: resultRevision(s) }))
    .sort((a, b) => Number(!!b.revision) - Number(!!a.revision)).slice(0, 6)
  return {
    text:
      text === null
        ? '[sensitive content withheld]'
        : text.length > 600
          ? text.slice(0, 300) + ' … ' + text.slice(-300)
          : text,
    truncated: text !== null && text.length > 600,
    topics: first.map(({ s, revision }) => ({
      key: sanitize(s.key)?.slice(0, 80),
      revision: s.revision,
      resultRevision: revision,
      outcomes: revision ? s.outcomes?.map(outcome => sanitize(outcome)?.slice(0, 200) ?? '[withheld]') : undefined,
      title: sanitize(s.title)?.slice(0, 120),
      context: s.depends ? sanitize(s.depends)?.slice(0, 320) : undefined,
      related: s.related.slice(0, 12)
    })),
    total: topics.length
  }
}
