import { z } from 'zod'

const field = z.string().trim().min(1).max(195)
const card = z.object({ key: field, benefit: field, cost: field }).strict()
const comparison = z.object({ cards: z.array(card).min(1).max(10) }).strict()

export function validateComparison(q, raw) {
  const { cards } = comparison.parse(raw)
  if (cards.length !== q.choices.length || new Set(cards.map(c => c.key)).size !== cards.length ||
      cards.some((c, i) => c.key !== q.choices[i][0] || c.benefit.toLowerCase() === c.cost.toLowerCase()))
    throw Error('Choice mismatch')
  return cards
}

export function authorComparison(q) {
  if (!q.tradeoffs || q.kind !== 'q') return
  try {
    return { source: 'Asker', cards: validateComparison(q, JSON.parse(q.tradeoffs)) }
  } catch {
    return undefined
  }
}
