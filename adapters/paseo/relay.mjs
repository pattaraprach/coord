// Only for grouping the private review queue. A message can imitate a relay header.
export function looksRelayed({ source, text }) {
  if (!source.startsWith('paseo/')) return false
  const body = text.trimStart()
  return /^(?:\[pat-dev jobs: \d+ messages?\]\s+)?--- \[pat-dev \d{8}T\d{6}\]\s+\[[\w-]+\]/.test(body)
    || /^\[(?:runner24-watch|mac-permit|outbox-bridge|coord-followup)\]\s/.test(body)
    || /^\[Coord(?: alpha)? · (?:owner decisions|unresolved handoff|follow-up)\]\s/.test(body)
    || /^\[Coord alpha\] \d+ (?:overdue workboard|work and host) checks\./.test(body)
    || /^<paseo-system(?:\s|>)/.test(body)
}

export async function relayTimeline(source, receipts, port, connect) {
  const [scheme, server, agent, ...rest] = source.split('/')
  if (scheme !== 'paseo' || !server || !agent || rest.length || !Number.isInteger(port) || port < 1 || port > 65535)
    throw Error('Invalid local Paseo session')
  const { normalize } = await import('./page.mjs')
  const open = connect ?? (await import('@getpaseo/client')).createPaseoClient
  const client = open({ url: 'ws://127.0.0.1:' + port + '/ws', connectTimeoutMs: 4000, reconnect: { enabled: false } })
  try {
    await client.connect()
    if ((await client.hosts.list()).self.serverId !== server) throw Error('Wrong Paseo server')
    const session = client.agents.ref(agent)
    const wanted = new Map(receipts.map(r => [r.text, []]))
    let prior, position = 0
    for (let n = 0; n < 500; n++) {
      const cursor = prior && { epoch: prior.epoch, seq: prior.through }
      const page = await session.timeline.refetch({ direction: 'after', cursor, limit: 100 })
      prior = normalize(page, { agent }, prior, Math.floor(Date.now() / 1000), session)
      let through = prior.after
      let lastUser = through
      for (const entry of page.entries.toSorted((a, b) => a.seqStart - b.seqStart)) {
        if (entry.seqStart > through + 1) throw Error('Incomplete Paseo history')
        through = Math.max(through, entry.seqEnd ?? entry.seqStart)
        if (entry.item.type !== 'user_message') continue
        if (entry.seqStart <= lastUser) throw Error('Ambiguous message sequence')
        lastUser = entry.seqStart
        position++
        wanted.get(entry.item.text)?.push({ position, at: Date.parse(entry.timestamp) })
      }
      if (through < prior.through) throw Error('Incomplete Paseo page')
      if (!page.hasNewer) return wanted
    }
    throw Error('Paseo timeline exceeds the audit limit')
  } finally {
    await client.close()
  }
}
