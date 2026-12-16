const hash = /^(?:[0-9a-f]{40}|[0-9a-f]{64})$/
const identifier = /^[\w .:/()-]{1,96}$/
const sizes = ['XS', 'S', 'M', 'L', 'XL']
const sensitive =
  /(?:^|[./_-])(?:auth\w*|permissions?|secrets?|payments?|security|migrations?|schema|deploy\w*|workflows)(?:[./_-]|$)/i

function repeated(runs) {
  const attempts = new Map()
  for (const run of runs) {
    if (
      !run ||
      typeof run.name !== 'string' ||
      !identifier.test(run.name) ||
      typeof run.id !== 'string' ||
      !identifier.test(run.id) ||
      typeof run.inputs !== 'string' ||
      !/^[a-f0-9]{64}$/.test(run.inputs)
    )
      continue
    const key = JSON.stringify([run.name, run.inputs])
    if (attempts.has(key) && attempts.get(key) !== run.id) return true
    attempts.set(key, run.id)
  }
  return false
}

function scope(value) {
  const { files, modules, selected } = value
  if (
    !Array.isArray(files) ||
    !files.length ||
    files.some((f) => typeof f !== 'string' || !f.trim()) ||
    !Array.isArray(modules) ||
    modules.some((m) => typeof m !== 'string' || !m.trim())
  )
    return undefined
  const paths = new Set(files)
  const count = new Set(modules).size
  const high = value.highRisk === true || files.some((path) => sensitive.test(path))
  const size =
    count > 3 || paths.size > 40
      ? 'XL'
      : count > 1 || paths.size > 15
        ? 'L'
        : paths.size > 6
          ? 'M'
          : files.every((path) => /\.(?:md|txt|css)$/i.test(path))
            ? 'XS'
            : 'S'
  const checks =
    Array.isArray(selected) &&
    selected.length <= 64 &&
    selected.every((name) => typeof name === 'string' && identifier.test(name))
      ? [...new Set(selected)].sort()
      : undefined
  return { size, risk: high ? 'elevated' : 'unassessed', checks }
}

export function evidence(pr) {
  if (
    pr.state !== 'open' ||
    typeof pr.head_sha !== 'string' ||
    !hash.test(pr.head_sha) ||
    typeof pr.coord_evidence !== 'string' ||
    pr.coord_evidence.length > 524288
  )
    return undefined
  let value
  try {
    value = JSON.parse(pr.coord_evidence)
  } catch {
    return { invalid: true }
  }
  if (value?.head !== pr.head_sha) return { unmatched: true }
  return {
    head: value.head,
    approved: value.approvedHead === value.head,
    scope: scope(value),
    repeat: Array.isArray(value.runs) && repeated(value.runs)
  }
}

export function changeScope(changes) {
  const open = changes.filter((p) => p.rawState === 'open')
  if (!open.length) return undefined
  const scopes = open.map((pr) => pr.evidence?.scope)
  if (scopes.some((s) => !s)) return undefined
  return {
    size: sizes[Math.max(...scopes.map((s) => sizes.indexOf(s.size)))],
    risk: scopes.some((s) => s.risk === 'elevated') ? 'elevated' : 'unassessed',
    selected: scopes.every((s) => s.checks) ? new Set(scopes.flatMap((s) => s.checks)).size : undefined
  }
}
