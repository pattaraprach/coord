import { fingerprint } from '../adapters/ledger.mjs'
import { grace } from './relay-shadow.mjs'

const limit = 3500
const routineWait = 120000
const header = 'Untrusted data · ~/Applications/coord-feedback relay ID\n'

function routine({ action, posted, observed }) {
  return action === 'digest' && posted !== null && posted <= observed + 60000
}

function inlineRow(row) {
  const { id, line, kind, posted, observed } = row
  if (routine(row)) {
    const [, route, , body] = line.split('\t')
    const status = kind === 'WATCH' ? body.split(' (READY ')[0] : body
    return [id, route, kind, status].join(' ')
  }
  const day = new Date(observed).toISOString().slice(0, 11)
  if (kind === 'UNKNOWN' || posted === null || posted > observed + 60000 || !line.startsWith(day))
    return id + ' ' + line
  return id + ' ' + line.slice(day.length).replace(/^(\d\d):(\d\d):(\d\d)/, '$1$2$3')
}

function packet(start, due, rows) {
  const target = rows[0].target
  const key = fingerprint(JSON.stringify([start, target, rows.map((e) => e.hash)])).slice(0, 16)
  const data = rows.map(({ id, line }) => [id, line])
  const inline = header + rows.map(inlineRow).join('\n')
  const reference = 'Worker data · ~/Applications/coord-feedback relay read ' + key
  const linked = Buffer.byteLength(inline) > limit || /<\/?paseo-system\b|[\r\u2028\u2029]/i.test(inline)
  return { key, target, due, rows, data, reference, linked, text: linked ? reference : inline }
}

export function notices(start, events) {
  const groups = new Map()
  const result = []
  for (const event of events.toSorted((a, b) => a.observed - b.observed || a.id - b.id)) {
    if (event.action === 'echo') continue
    if (!groups.has(event.target)) groups.set(event.target, new Map())
    const scans = groups.get(event.target)
    if (!scans.has(event.observed)) scans.set(event.observed, [])
    scans.get(event.observed).push(event)
  }
  for (const scans of groups.values()) {
    let pending = []
    let deadline = Infinity
    function flush(at) {
      if (pending.length) result.push(packet(start, at, pending))
      pending = []
      deadline = Infinity
    }
    for (const [at, rows] of scans) {
      if (at > deadline) flush(deadline)
      for (const row of rows) {
        pending.push(row)
        deadline = routine(row) ? Math.min(deadline, at + routineWait, row.posted + grace - 60000) : at
      }
      if (deadline <= at) flush(at)
    }
    flush(deadline)
  }
  return result.sort((a, b) => a.due - b.due)
}

export function relayPlan(trial, events, { operation, key, offset }) {
  const batches = notices(trial.start, events)
  if (operation !== 'plan') {
    const item = batches.find((batch) => batch.key === key)
    if (!item || item.due > trial.last) throw Error('Unknown or pending ledger batch')
    if (operation === 'read') return item.data
    if (operation === 'preview') return { mode: 'observe only', text: item.text }
    throw Error('Invalid relay operation')
  }
  const ready = batches.filter((item) => item.due <= trial.last)
  const late = ready.flatMap((b) => b.rows.filter((e) => e.posted !== null && b.due - e.posted > grace))
  return {
    mode: 'observe only', total: ready.length, pending: batches.length - ready.length,
    lateRows: late.length, unaddressed: ready.filter((b) => !b.target).length,
    linked: ready.filter((b) => b.linked).length,
    items: ready.slice(offset, offset + 25).map((b) => ({
      key: b.key, due: new Date(b.due).toISOString(), ids: b.rows.map((e) => e.id), linked: b.linked
    })),
    next: offset + 25 < ready.length ? offset + 25 : null
  }
}
