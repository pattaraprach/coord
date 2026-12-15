import { readFileSync } from 'node:fs'
import { eligible } from '../adapters/interpret/input.mjs'
import { relatedTopics } from '../scripts/related.mjs'
import { followUps } from '../scripts/follow-ups.mjs'

const board = JSON.parse(readFileSync(0, 'utf8'))
const source = process.argv[2]
const through = Number(process.argv[3])
if (!source || !Number.isSafeInteger(through))
  throw Error('Use <source> <last receipt> with a board snapshot on stdin')
const rows = eligible(board, source, true).filter((m) => m.id <= through)
const reference = board.suggestions.filter((t) => t.source === source)
const prior = new Set()
const result = { messages: rows.length, recurring: 0, first: 0, topThree: 0, hints: 0, agreeingHints: 0 }
for (let i = 0; i < rows.length; i += 15) {
  const messages = rows.slice(i, i + 15).map((m) => ({ ...m, source }))
  const suggestions = reference
    .map((t) => ({
      source,
      key: t.key,
      related: [],
      evidence: t.evidence.filter((e) => prior.has(e.receipt))
    }))
    .filter((t) => t.evidence.length)
  const ranked = relatedTopics({ messages, suggestions })
  const hints = followUps({ messages, suggestions })
  for (const { id } of messages) {
    const expected = new Set(
      reference
        .filter((t) => t.evidence.some((e) => e.receipt === id) && t.evidence.some((e) => prior.has(e.receipt)))
        .map((t) => t.key)
    )
    if (expected.size) result.recurring++
    if (expected.has(ranked[id]?.[0])) result.first++
    if (ranked[id]?.some((t) => expected.has(t))) result.topThree++
    const hit = hints.find((h) => h.receipt === id)
    if (hit) result.hints++
    if (hit && expected.has(hit.topic)) result.agreeingHints++
  }
  for (const { id } of messages) prior.add(id)
}
console.log(JSON.stringify(result))
