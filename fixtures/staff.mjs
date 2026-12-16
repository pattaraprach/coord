// The catalog is the complete set of publication approvals for this demo.
export const project = 'garden'
export const name = 'Community garden'
export const catalog = {
  beds: ['Plots', 'Feature', 'Bed reservations', 'Reserve a garden bed'],
  swaps: ['Plots', 'Fix', 'Swap requests'],
  water: ['Plots', 'Improvement', 'Watering rota'],
  seeds: ['Supplies', 'Feature', 'Seed exchange'],
  stock: ['Supplies', 'Fix', 'Stock counts'],
  tools: ['Supplies', 'Improvement', 'Tool checkout'],
  shifts: ['Volunteers', 'Feature', 'Weekend shifts'],
  reminders: ['Volunteers', 'Fix', 'Shift reminders'],
  welcome: ['Volunteers', 'Improvement', 'Welcome guide']
}
export const updates = {
  testing: 'Try the revised form after testing finishes.',
  waiting: 'We need another round of checks before release.',
  ready: 'You can use this now.',
  planning: 'The team is gathering feedback.',
  rollout: 'Check again after the next release.'
}

const day = (now, offset) => new Date(now + offset * 86400000).toISOString().slice(0, 10)
export function sample(now, today) {
  const row = (id, stage, update, offset, extra = {}) => ({
    project, id, staff: true, title: catalog[id][2], stage, update,
    ...(offset == null ? {} : { started: day(now, offset) }), ...extra
  })
  const released = { merged: 'build-1', deployment: { environment: 'staff', build: 'build-1', date: day(now, -3) } }
  return [
    row('beds', 'merged', today ? 'ready' : 'rollout', -8, today
      ? { ...released, title: catalog.beds[3], deployment: { ...released.deployment, date: day(now, 0) } }
      : { merged: 'build-1' }),
    row('swaps', 'review', 'waiting', -4, { delayed: today, target: day(now, 3), confirmed: true }),
    row('water', 'working', 'planning', -2),
    row('seeds', 'merged', 'rollout', -6, { merged: 'build-2' }),
    row('stock', 'merged', 'ready', -7, released),
    row('tools', 'review', 'testing', -3),
    row('shifts', 'working', 'planning', null),
    row('reminders', 'working', 'waiting', -2, { conflict: true }),
    row('welcome', 'merged', 'ready', -9, released)
  ]
}
