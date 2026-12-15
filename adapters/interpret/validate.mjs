import { z } from 'zod'
import { createHash } from 'node:crypto'

const id = z.number().int().positive()
const label = z.string().trim().min(1).max(500)
const group = z.strictObject({
  kind: z.enum(['request', 'question', 'operating_rule', 'decision']),
  title: label, outcomes: z.array(label).min(1).max(24),
  refs: z.array(z.tuple([id, z.enum(['ask', 'amendment', 'follow_up', 'context', 'answer'])])).min(1).max(128)
})
const response = z.strictObject({ groups: z.array(group).max(128), deferred: z.array(id).max(128) })

export function validate(answer, rows, source) {
  const { groups, deferred } = response.parse(answer)
  const originals = new Map(rows.map(row => [row.id, row.text]))
  const used = new Set()
  const items = groups.map(({ refs, ...fields }) => {
    const evidence = refs.map(([receipt, role]) => {
      if (!originals.has(receipt)) throw new Error('outside batch')
      used.add(receipt)
      return { receipt, role, quote: originals.get(receipt) }
    })
    const key = 'model-' + createHash('sha256').update(JSON.stringify([source, fields, refs])).digest('hex')
    return { key, revision: 1, ...fields, evidence }
  })
  if (new Set(items.map(item => item.key)).size !== items.length) throw new Error('duplicate group')
  for (const receipt of deferred) {
    if (!originals.has(receipt) || used.has(receipt)) throw new Error('invalid deferral')
    used.add(receipt)
  }
  if (used.size !== rows.length) throw new Error('unclassified receipts')
  return { batch: { source, items }, deferred }
}
