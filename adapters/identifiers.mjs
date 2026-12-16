const prefixPattern = /^[A-Z][A-Z0-9]{0,15}-?$/

function prefix(name, fallback) {
  const value = process.env[name] ?? fallback
  if (!prefixPattern.test(value)) throw new Error(`Invalid ${name}`)
  return value
}

export function taskPrefix() {
  return prefix('COORD_TASK_PREFIX', 'W')
}

export function issuePrefix() {
  return prefix('COORD_ISSUE_PREFIX', 'ERP-')
}

export function taskIdPattern() {
  return new RegExp(`^${taskPrefix().replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}[1-9]\\d*$`)
}

export function issueIdPattern() {
  return new RegExp(`^${issuePrefix().replace(/[.*+?^${}()|[\]\\]/g, '\\$&')}[1-9]\\d*$`)
}

export function waitingPr(task) {
  if (task.state !== 'waiting') return
  if (!task.waits?.trim()) {
    const waits = [...(task.next ?? '').matchAll(/(?:^|[.;]\s+)waits (?:on |for )?(#[1-9]\d*) (?:merge|merges|lands)(?=$|[.;]|\s+\([^#()]*\)\.?$)/gi)]
    return waits.length === 1 ? waits[0][1] : undefined
  }
  return /^(#[1-9]\d*)(?:\s+(?:lands|merges)(?:;\s*then\s+.+)?)?$/i.exec(task.waits?.trim())?.[1]
}

export function referencePattern({ legacy = false } = {}) {
  const task = taskPrefix().replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const issue = issuePrefix().replace(/[.*+?^${}()|[\]\\]/g, '\\$&')
  const older = legacy ? '|ADR[ -]?[1-9]\\d*|T\\d{4}\\.[1-9]\\d*' : ''
  return new RegExp(`(?<![\\w/-])(?:${task}[1-9]\\d*|#[1-9]\\d*|${issue}[1-9]\\d*${older})\\b`, 'g')
}

export function repositories(workboard) {
  const raw = process.env.COORD_REPOSITORIES
  if (raw === undefined) {
    const repo = process.env.COORD_TRACKER_REPO
    return repo ? [{ repo, workboard }] : []
  }
  let entries
  try {
    entries = JSON.parse(raw)
  } catch {
    throw new Error('Invalid COORD_REPOSITORIES')
  }
  if (
    !Array.isArray(entries) ||
    entries.some(
      (entry) =>
        !entry ||
        typeof entry !== 'object' ||
        Array.isArray(entry) ||
        typeof entry.repo !== 'string' ||
        !/^[A-Za-z0-9_.-]+\/[A-Za-z0-9_.-]+$/.test(entry.repo) ||
        ('workboard' in entry && typeof entry.workboard !== 'string') ||
        Object.keys(entry).some((key) => !['repo', 'workboard'].includes(key))
    ) ||
    new Set(entries.map((entry) => entry.repo)).size !== entries.length
  )
    throw new Error('Invalid COORD_REPOSITORIES')
  return entries
}
