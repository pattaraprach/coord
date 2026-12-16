export const stages = ['In progress', 'In review', 'Awaiting rollout', 'Available']
const fields = 'project id staff title stage update started delayed conflict target confirmed merged deployment'
function check(ok) {
  if (!ok) throw new Error('Invalid staff snapshot')
}
function exact(value, allowed) {
  check(value && Object.getPrototypeOf(value) === Object.prototype)
  check(Object.keys(value).every(key => allowed.split(' ').includes(key)))
}
function date(value) {
  check(typeof value === 'string' && /^\d{4}-\d\d-\d\d$/.test(value))
  check(new Date(value).toISOString().slice(0, 10) === value)
  return value
}

function projectRow(row, today, { catalog, project, updates }) {
  exact(row, fields)
  check(row.project === project && typeof row.id === 'string' && Object.hasOwn(catalog, row.id))
  check(typeof row.staff === 'boolean')
  if (!row.staff) return null
  const [area, type, ...titles] = catalog[row.id]
  check(titles.includes(row.title))
  for (const key of ['delayed', 'conflict', 'confirmed']) {
    if (Object.hasOwn(row, key)) check(typeof row[key] === 'boolean')
  }
  if ('started' in row) check(date(row.started) <= today)
  if ('target' in row) date(row.target)
  const stage = ['working', 'review', 'merged'].indexOf(row.stage)
  check(stage >= 0)
  if (stage === 2) check(typeof row.merged === 'string' && row.merged.trim().length > 0)
  else check(!('merged' in row || 'deployment' in row))
  let available
  if ('deployment' in row) {
    const proof = row.deployment
    exact(proof, 'environment build date')
    check(typeof proof.build === 'string' && typeof proof.environment === 'string')
    check(date(proof.date) <= today && (!row.started || proof.date >= row.started))
    if (proof.environment === 'staff' && proof.build === row.merged && !row.conflict) available = proof.date
  }
  if ('update' in row) check(typeof row.update === 'string' && Object.hasOwn(updates, row.update))
  const status = stages[available ? 3 : stage]
  return {
    area, type, title: row.title, status, available, started: row.started,
    target: row.confirmed ? row.target : undefined,
    delayed: row.delayed === true, conflict: row.conflict === true,
    next: available ? updates.ready : row.conflict ? 'Wait for status confirmation.'
      : row.update && row.update !== 'ready' ? updates[row.update] : 'Check again after the next sync.'
  }
}

// Each refresh is a complete permission set. Only a source outage keeps the old view.
export function staffBoard(policy) {
  const { name, project } = policy
  let current, baseline, failed = false
  return {
    project,
    refresh(rows, now) {
      try {
        const day = new Date(now).toISOString().slice(0, 10)
        check(Array.isArray(rows) && Number.isSafeInteger(now) && (!current || now > current.now))
        const seen = new Set()
        const items = new Map()
        for (const row of rows) {
          const item = projectRow(row, day, policy)
          check(!seen.has(row.id))
          seen.add(row.id)
          if (!item) continue
          const prior = current?.items.get(row.id)
          const history = prior?.history.slice() ?? []
          if (!prior || prior.status !== item.status || prior.title !== item.title || prior.delayed !== item.delayed || prior.conflict !== item.conflict) {
            history.push({ day, title: item.title, status: item.status, delayed: item.delayed, conflict: item.conflict })
          }
          items.set(row.id, { ...item, history })
        }
        if (current?.day !== day) baseline = current?.items
        current = { items, day, now }
        failed = false
      } catch {
        current = baseline = undefined
        throw new Error('Staff publication suspended')
      }
    },
    outage() { failed = true },
    read(now) {
      if (!current) return null
      const items = Array.from(current.items, ([id, item]) => {
        const old = baseline?.get(id)
        const changes = []
        if (baseline) {
          if (item.available && !old?.available) changes.push('Newly available')
          if (item.delayed && !old?.delayed) changes.push('New delay')
          if (!changes.length && !old) changes.push('Added')
          else if (!changes.length && old && JSON.stringify(item) !== JSON.stringify(old)) changes.push('Updated')
        }
        return { ...item, changes }
      })
      return structuredClone({ name, items, synced: new Date(current.now).toISOString(), failed,
        stale: now - current.now >= 1800000, compared: !!baseline })
    }
  }
}
