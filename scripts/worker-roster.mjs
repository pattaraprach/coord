const uuid = /^[0-9a-f]{8}-(?:[0-9a-f]{4}-){3}[0-9a-f]{12}$/i

// Filter before crossing SSH. Session titles can contain private prompts.
export const listing = `
export PATH="$HOME/.local/bin:$PATH"
if ! command -v paseo >/dev/null; then
  echo unavailable
else
  timeout 6 paseo ls -g --background --json | python3 -c '
import json, re, sys
items=json.load(sys.stdin)
if not isinstance(items,list): raise ValueError()
def label(row):
    m=re.match(r"^[A-Z][A-Z0-9_-]{1,31}[a-z]?(?=\\s|$)",row.get("name") or "")
    return m.group() if m else None
print(json.dumps([[r["id"],label(r),r["status"],(r.get("provider") or "").split("/")[0]]
    for r in items if r["status"]!="closed"]))' || echo error
fi`

export function parseRoster(host, raw, at) {
  if (raw === 'unavailable') return { host, at, status: 'no-cli' }
  try {
    const data = JSON.parse(raw)
    const seen = new Set()
    const agents = data.map(([id, label, status, provider]) => {
      if (
        typeof id !== 'string' ||
        !uuid.test(id) ||
        typeof status !== 'string' ||
        typeof provider !== 'string' ||
        seen.has(id) ||
        (label !== null && !/^[A-Z][A-Z0-9_-]{1,31}[a-z]?$/.test(label)) ||
        !/^[a-z][a-z_-]{0,35}$/.test(status) ||
        !/^[\w.-]{0,44}$/.test(provider)
      )
        throw Error('Invalid roster')
      seen.add(id)
      return { id, label, status, provider }
    })
    return { host, at, status: 'ok', agents }
  } catch {
    return { host, at, status: 'unknown' }
  }
}

export function roster(health, now = Math.floor(Date.now() / 1000)) {
  return (health.observers?.workers ?? []).map((row) => {
    if (!Number.isSafeInteger(row.at) || now < row.at || now - row.at >= 120)
      return { host: row.host, status: 'stale', at: row.at }
    return row
  })
}

export function workerList(rows, host) {
  if (!rows.length) throw Error('No worker inventory. Check the monitor.')
  if (host) {
    const row = rows.find((r) => r.host === host)
    if (!row) throw Error('Unknown worker host')
    return row
  }
  return Object.fromEntries(
    rows.map((row) => {
      if (row.status !== 'ok') return [row.host, row.status]
      const result = { running: [], idle: 0 }
      for (const a of row.agents) {
        if (a.status === 'idle') result.idle++
        else {
          const group = a.status === 'running' ? 'running' : 'attention'
          const name = (a.label ? a.label + ' ' : '') + a.id.slice(0, 8)
          ;(result[group] ??= []).push(group === 'running' ? name : name + ' ' + a.status)
        }
      }
      return [row.host, result]
    })
  )
}

export function assignedAgent(who, rows) {
  const tokens = new Set((who ?? '').match(/[A-Za-z0-9_-]+/g) ?? [])
  const ids = [...tokens].filter((token) => /^[a-f0-9]{8,32}$|^[a-f0-9]{8}-/i.test(token))
  const matches = []
  for (const { host, agents = [] } of rows) {
    for (const { id, label, status } of agents) {
      if (ids.length ? ids.some((prefix) => id.startsWith(prefix.toLowerCase())) : label && tokens.has(label))
        matches.push({ host, id: id.slice(0, 8), label, status })
    }
  }
  return matches.length === 1 ? matches[0] : undefined
}
