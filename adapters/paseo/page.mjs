export class HistoryGap extends Error {}

export function normalize(page, target, prior, observedAt, agent) {
  const after = prior?.through ?? 0
  const { epoch, startCursor, endCursor, entries } = page
  if (page.error) throw new Error('timeline unavailable')
  if (page.agentId !== target.agent || !epoch || page.reset || page.gap || page.staleCursor ||
      (prior?.epoch && epoch !== prior.epoch) || page.retirements?.length ||
      !Array.isArray(entries) || typeof page.hasNewer !== 'boolean') {
    throw new HistoryGap('history discontinuity')
  }
  if (entries.length && (startCursor?.epoch !== epoch || startCursor.seq !== after + 1 ||
      endCursor?.epoch !== epoch || !Number.isSafeInteger(endCursor.seq))) {
    throw new HistoryGap('unverified history boundary')
  }
  if (!entries.length && (page.hasNewer || (endCursor && endCursor.seq !== after))) {
    throw new HistoryGap('empty page advanced')
  }
  const through = entries.length ? endCursor.seq : after
  const messages = []
  let latest = prior?.activity_at ?? null
  for (const { seqStart, seqEnd = seqStart, item, timestamp } of entries) {
    if (!Number.isSafeInteger(seqStart) || !Number.isSafeInteger(seqEnd) ||
        seqStart < 1 || seqEnd < seqStart || seqEnd <= after || seqStart > through ||
        !item?.type || ['rewind', 'replacement'].includes(item.type)) {
      throw new HistoryGap('invalid event')
    }
    const at = Math.floor(Date.parse(timestamp) / 1000)
    if (Number.isFinite(at) && at <= observedAt) latest = Math.max(latest ?? 0, at)
    if (item.type !== 'user_message') continue
    if (seqStart <= after || seqEnd > through) throw new HistoryGap('ambiguous user message')
    if (typeof item.text !== 'string' || !item.text.trim()) throw new HistoryGap('unreadable message')
    messages.push({ seq: seqStart, text: item.text })
  }
  messages.sort((a, b) => a.seq - b.seq)
  const state = agent.pendingPermissions?.length ? 'permission' :
    ['idle', 'running', 'error', 'stopped'].includes(agent.status) ? agent.status : 'unknown'
  return { source: target.source, epoch, after, through, observed_at: observedAt,
    activity_at: latest, state, backlog: page.hasNewer, messages }
}
