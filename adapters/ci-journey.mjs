import { readFileSync, statSync } from 'node:fs'
import { basename } from 'node:path'

const notice =
  /\tci-budget->main\tCI-BUDGET (?:RED|OK)\t24h to ([\dT:Z-]+): (\d+) runner-min, (\d+) merged, (\d+) min\/merged PR \(target \d+\), cancelled ([\d.]+)% \(target <\d+\), backend queue p90 ([\d.]+) min\./
const integer = /^\d{1,10}$/
const decimal = /^\d{1,10}(?:\.\d{1,5})?$/

function parseBudget(text, path) {
  const alerts = basename(path) === 'waiting.tsv'
  const entries = new Map()
  let invalid = 0
  for (const line of text.split(/\r?\n/)) {
    if (!line || (alerts && !line.includes('\tci-budget->main\tCI-BUDGET '))) continue
    const fields = alerts ? (notice.exec(line)?.slice(1) ?? []) : line.split('\t')
    const [end, minutes, merged, perMerge, cancelled, queue] = fields
    if (
      fields.length !== 6 ||
      !/^\d{4}-\d\d-\d\dT\d\d:\d\d:\d\dZ$/.test(end) ||
      !Number.isFinite(Date.parse(end)) ||
      new Date(end).toISOString() !== end.replace('Z', '.000Z') ||
      ![minutes, merged, perMerge].every((x) => integer.test(x)) ||
      ![cancelled, queue].every((x) => decimal.test(x)) ||
      +cancelled > 100
    ) {
      invalid++
      continue
    }
    entries.set(end, {
      end,
      minutes: +minutes,
      merged: +merged,
      perMerge: +merged ? +perMerge : null,
      cancelled: +cancelled,
      queue: +queue
    })
  }
  const sorted = [...entries.values()].sort((a, b) => a.end.localeCompare(b.end))
  return {
    days: sorted.filter((r) => r.end.endsWith('T00:30:00Z')),
    other: sorted.filter((r) => !r.end.endsWith('T00:30:00Z')),
    invalid
  }
}

function reader(maxBytes, parse) {
  let cached
  return (path) => {
    if (!path) return
    try {
      const stat = statSync(path)
      if (!stat.isFile() || stat.size > maxBytes) return null
      const key = [path, stat.ino, stat.size, stat.mtimeMs, stat.ctimeMs].join('\0')
      if (cached?.key !== key) cached = { key, value: parse(readFileSync(path, 'utf8'), path) }
      return cached.value
    } catch (error) {
      if (!error.code) throw error
      return null
    }
  }
}

const budget = reader(64 * 1024 * 1024, parseBudget)
const journal = reader(512 * 1024, (text) => text.trim())

export function ciJourney({ COORD_CI_BUDGET, COORD_CI_JOURNAL } = process.env) {
  if (!COORD_CI_BUDGET && !COORD_CI_JOURNAL) return
  return { budget: budget(COORD_CI_BUDGET), journal: journal(COORD_CI_JOURNAL) }
}
