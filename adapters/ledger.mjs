import { createHash } from 'node:crypto'

export const fingerprint = (value) => createHash('sha256').update(value).digest('hex')

const legacy = /->([a-zA-Z0-9,]*)(main|coord|e9e8|c0ab5e48|034d2c07)/
const skipped = /^(WORKING|PROGRESS|ACK|STARTED|CHECKPOINT|GATE|STACK-TAKEN|STACK-OK)$/
const routed = /(?:^|,)(?:main|coord|e9e8|c0ab5e48|034d2c07)(?:,|$)/i

function routineStatus(kind, body, extra) {
  if (extra.length > 1 || (extra.length === 1 && extra[0] !== '-')) return false
  if (kind === 'STACK-FREE')
    return /^[\w.-]+ app slot free(?: after #\d+(?: delta)? \/verify)?(?: \(stack stopped, browsers closed\))?\.?$/.test(body)
  if (kind === 'STACK-TAKEN')
    return /^[\w.-]+ app slot, \d{1,3}-minute verification window for #\d+ at [a-f0-9]{7,40}\.?$/.test(body)
  if (kind === 'RUNNING' || kind === 'WORKING' || kind === 'STARTED')
    return /^(?:W\d+ )?#\d+ (?:at )?[a-f0-9]{7,40} (?:tests|build|CI) (?:running|started)\.?$/.test(body)
  return false
}

export function ledgerRow(line, agent) {
  const [when, route = '', kind = '', body = ''] = line.split('\t', 4)
  const address = route.split(/\s+/)[0]
  const [sender, to = ''] = address.split('->')
  const receiver = to.split(',').some((id) => id.length >= 8 && agent?.startsWith(id))
  if (!routed.test(to) && !receiver && !legacy.test(route) &&
      !/->[^\t\n]{0,80}\b(main|coord)\b/i.test(route || when)) return
  const time = /^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\d(?:\.\d+)?Z$/.test(when) ? Date.parse(when) : NaN
  const expected = legacy.test(route) && !route.startsWith('main->') && !skipped.test(kind) &&
    !(kind === 'JOB-DONE' && /exit=0 /.test(body))
  const embedded = route.slice(address.length).trim().split(/\s+/)[0]
  const label = /^STALLED [^\s]/.test(kind) ? 'STALLED' : kind || embedded
  const valid = Number.isFinite(time) && (address === route || !kind) && to && sender && /^[A-Z][A-Z0-9_-]*$/.test(label)
  let action = 'immediate'
  const direct = valid && /^[\w.-]+->[\w.-]+(?:,[\w.-]+)*$/.test(route)
  if (direct && route === 'main->main') action = 'echo'
  if (direct && action !== 'echo' && routineStatus(kind, body, line.split('\t').slice(4)))
    action = 'digest'
  if (direct && sender === 'ready-wpr' && kind === 'WATCH' && line.split('\t').length === 4 &&
      /^PR CI watcher started for #\d+ at [a-f0-9]+ \(READY [0-9TZ:-]+ from [A-Za-z0-9_-]+->main\); RED\/GREEN line follows from watch->main$/.test(body))
    action = 'digest'
  return { time: Number.isFinite(time) ? time : null, kind: valid ? label : 'UNKNOWN', expected, action }
}

export function previews(text) {
  const found = []
  let inside = false
  for (const line of text.split('\n')) {
    if (line.startsWith('[ledger] ')) {
      inside = true
      found.push(line.slice(9))
    } else if (inside && /^(?:\d{4}-\d\d-\d\dT[^\t]+\t|[^\t]*\t[^\t]*->)/.test(line)) {
      found.push(line)
    } else inside = false
  }
  return found.filter(Boolean)
}

export function previewKeys(line) {
  return [...new Set([line, Array.from(line).slice(0, 240).join(''),
    Buffer.from(line).subarray(0, 240).toString('utf8')].map((value) => fingerprint(value.trimEnd())))]
}
