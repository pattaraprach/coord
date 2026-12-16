import { createHash } from 'node:crypto'
import { HistoryGap, normalize } from './page.mjs'

function contiguous(page, after) {
  let covered = after
  for (const entry of [...page.entries].sort((a, b) => a.seqStart - b.seqStart)) {
    if (entry.seqStart > covered + 1) throw new HistoryGap('incomplete replay')
    covered = Math.max(covered, entry.seqEnd ?? entry.seqStart)
  }
  if (covered < page.endCursor.seq) throw new HistoryGap('incomplete replay')
}

export async function readPage(agent, target, prior, now) {
  const fetch = (cursor) => agent.timeline.refetch({ direction: 'after', cursor, limit: 100 })
  const cursor = prior?.epoch ? { epoch: prior.epoch, seq: prior.through } : undefined
  const first = await fetch(cursor)
  if (
    !cursor ||
    first.epoch === prior.epoch ||
    !first.epoch ||
    first.error ||
    first.gap ||
    first.agentId !== target.agent ||
    first.retirements?.length ||
    !(first.reset || first.staleCursor)
  ) {
    return normalize(first, target, prior, now(), agent)
  }
  if (!Number.isSafeInteger(prior.position) || prior.position < 1) throw new HistoryGap('no saved prefix')
  const digest = createHash('sha256')
  let matched = 0
  let previous
  for (let n = 0; n < 500; n++) {
    const raw = await fetch(previous && { epoch: previous.epoch, seq: previous.through })
    if (raw.epoch !== first.epoch) throw new HistoryGap('replay changed')
    const page = normalize(raw, target, previous, now(), agent)
    if (!raw.entries.length || page.through <= page.after) throw new HistoryGap('replay stopped')
    contiguous(raw, page.after)
    let after = page.after
    for (const [i, message] of page.messages.entries()) {
      if (message.seq <= after) throw new HistoryGap('ambiguous replay')
      after = message.seq
      const size = Buffer.alloc(8)
      size.writeBigUInt64BE(BigInt(Buffer.byteLength(message.text)))
      digest.update(size).update(message.text)
      if (++matched === prior.position) {
        const replay = {
          epoch: prior.epoch,
          through: prior.through,
          position: matched,
          sha256: digest.digest('hex')
        }
        return { ...page, replay, after, messages: page.messages.slice(i + 1) }
      }
    }
    if (!page.backlog) break
    previous = page
  }
  throw new HistoryGap('incomplete replay')
}
