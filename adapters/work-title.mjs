import { issueIdPattern, referencePattern, taskIdPattern } from './identifiers.mjs'
import { workKind } from './release-plan.mjs'

const prefixes = new Map([
  ['Bug', 'fix'],
  ['Feature', 'feat'],
  ['CI', 'ci'],
  ['Maintenance', 'chore'],
  ['Performance', 'perf'],
  ['Testing', 'test']
])
const labels = new Map(
  [...prefixes].flatMap(([kind, prefix]) => [
    [prefix, kind],
    [kind.toLowerCase(), kind]
  ])
)
const header = /^(\w+)(?:(?:\([^()]+\))?!?:| ·)\s+(.+)$/u
const limit = 80

function shortTitle(text) {
  const chars = Array.from(text)
  if (chars.length <= limit) return text
  const start = chars.slice(0, limit - 1).join('')
  const at = chars[limit - 1] === ' ' ? -1 : start.lastIndexOf(' ')
  return (at > 0 ? start.slice(0, at) : start) + '…'
}

function branchKind(branch, id) {
  if (!branch || !id) return undefined
  const [prefix, name, extra] = branch.split('/')
  if (!name || extra !== undefined || !taskIdPattern().test(id)) return undefined
  if (!name.startsWith(id + '-')) {
    const at = name.indexOf('-' + id + '-')
    if (at <= 0 || !issueIdPattern().test(name.slice(0, at))) return undefined
  }
  return labels.get(prefix)
}

export function displayWork(task) {
  const text = (task.title ?? '').trim().replace(/\s+/gu, ' ')
  const match = header.exec(text)
  const explicit = match && labels.get(match[1].toLowerCase())
  const prs = task.prs ?? []
  const planned = prs.find((pr) => pr.kindSource === 'Plan')?.kind
  const declared = new Set(prs.map((pr) => branchKind(pr.branch, task.id)).filter(Boolean))
  const kinds = new Set(prs.map((pr) => pr.kind).filter((kind) => prefixes.has(kind)))
  const inferred = workKind(task, {}, {}).kind
  const fallback = kinds.size === 1 ? [...kinds][0] : 'Other'
  const branch = declared.size === 1 ? [...declared][0] : undefined
  const kind = planned ?? explicit ?? branch ?? (inferred !== 'Other' ? inferred : fallback)
  return { kind, title: shortTitle(explicit ? match[2] : text) }
}

export function nameWork(input) {
  if (
    !input ||
    typeof input !== 'object' ||
    Array.isArray(input) ||
    Object.keys(input).some((key) => !['id', 'kind', 'title', 'issue', 'branch'].includes(key))
  )
    throw Error('Expected id, kind, title and optional issue and branch')
  const { id, kind, title, issue, branch } = input
  if (typeof id !== 'string' || !taskIdPattern().test(id)) throw Error('Invalid project work ID')
  if (issue !== undefined && (typeof issue !== 'string' || !issueIdPattern().test(issue)))
    throw Error('Invalid project issue key')
  const prefix = prefixes.get(kind)
  if (!prefix) throw Error('Choose Bug, Feature, CI, Maintenance, Performance or Testing')
  if (
    typeof title !== 'string' ||
    !/\p{L}/u.test(title) ||
    Array.from(title).length > limit ||
    title !== title.trim().replace(/\s+/gu, ' ') ||
    /[\p{C}#]|:\/\//u.test(title) ||
    referencePattern().test(title) ||
    labels.has(header.exec(title)?.[1].toLowerCase())
  )
    throw Error('Use a plain title of up to 80 characters. Keep work type, links and IDs separate.')
  const slug = title
    .normalize('NFC')
    .toLowerCase()
    .replace(/[^\p{L}\p{M}\p{N}]+/gu, '-')
    .replace(/^-|-$/g, '')
  const expected = prefix + '/' + [issue, id, slug].filter(Boolean).join('-')
  if (Buffer.byteLength(expected) > 240) throw Error('Shorten the work ID or title to fit a Git branch')
  if (branch !== undefined && branch !== expected) throw Error('Expected branch ' + expected)
  return { id, kind, title, ...(issue && { issue }), branch: expected }
}

export function assignmentName(work, name, policy = process.env.COORD_REQUIRE_WORK_NAME) {
  if (policy !== undefined && !['0', '1'].includes(policy)) throw Error('COORD_REQUIRE_WORK_NAME must be 0 or 1')
  if (name === undefined && policy !== '1') return undefined
  if (!name || typeof name !== 'object' || Array.isArray(name) || (name.id !== undefined && name.id !== work.id))
    throw Error('Supply a work name for this work ID')
  if (typeof work.note !== 'string' || !work.note.trim()) throw Error('Keep the work note with the name')
  return nameWork({ ...name, id: work.id })
}
