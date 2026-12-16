import { createHash } from 'node:crypto'
import { waitingPr } from '../adapters/identifiers.mjs'

const defaults = {
  triage: [15, 30],
  progress: [60, 120],
  waiting: [180, 360],
  planning: [60, 180],
  pickup: [15, 30],
  review: [30, 60],
  draft: [90, 180],
  approved: [5, 15],
  queued: [15, 30],
  failure: [10, 20],
  resolved: [5, 15],
  owner: [180, 1440]
}

export function thresholds(overrides = {}) {
  if (!overrides || typeof overrides !== 'object' || Array.isArray(overrides))
    throw Error('Expected status thresholds')
  for (const [key, value] of Object.entries(overrides)) {
    if (
      !Object.hasOwn(defaults, key) ||
      !Array.isArray(value) ||
      value.length !== 2 ||
      !value.every(Number.isSafeInteger) ||
      value[0] < 0 ||
      value[1] <= value[0] ||
      value[1] > 525600
    )
      throw Error('Invalid status threshold for ' + key)
  }
  return { ...defaults, ...overrides }
}

const priority = new Set(['now', 'resolved', 'approved', 'failure', 'queued', 'pickup'])
const ownerHold = (task) => task?.state === 'waiting' && /^owner\s*:/i.test(task.waits?.trim() ?? '')

export function check(task, clock, index, prior, now, limits) {
  const { state, waits } = task
  const dependency = state === 'waiting' && index.tasks.get(waits?.trim())
  const reference = waitingPr(task)
  const prerequisite = index.prs.get(reference)
  const draft = clock.drafts[0]
  const name = draft && 'Draft #' + draft.n
  const conditions = []
  const priorityDue = []
  const add = (key, reason, action, from, actor = 'coordinator') => {
    const [warn, red] = limits[key] ?? [0, 0]
    const since = from ?? prior?.conditions?.find((c) => c.reason === reason)?.since ?? now
    const condition = { reason, action, actor, since, warnAt: since + warn * 60000, dueAt: since + red * 60000 }
    if (key === 'resolved') condition.reconciled = true
    if (['pickup', 'progress', 'resolved', 'approved', 'failure'].includes(key) || reason.startsWith('Worker '))
      condition.recheck = true
    conditions.push(condition)
    if (priority.has(key) && condition.dueAt <= now) priorityDue.push(condition)
    return condition
  }
  if (task.decisionReview && (state === 'waiting-owner' || ownerHold(task))) {
    add('now', 'Answer recorded · ' + task.decisionReview.ref,
      'Check the answer against this hold. Update the workboard or identify the remaining decision before asking again.').reconciled = true
  } else if (state === 'waiting-owner') {
    add(
      'owner',
      'Owner decision',
      'Keep the decision with the owner. Check for an answer before asking again.',
      clock.since,
      'owner'
    )
  } else if (!['merged', 'live', 'done', 'parked', 'dropped'].includes(state)) {
    if (state === 'building' && task.agent && task.agent.status !== 'running') {
      const idle = task.agent.status === 'idle'
      add(
        idle ? 'pickup' : 'now',
        'Worker ' + task.agent.id + ' ' + task.agent.status,
        'Check the worker report and unblock or update the task before considering a retry.'
      )
    }
    if (state === 'missing') add('now', 'Missing from workboard', task.next, clock.since)
    if (ownerHold(task))
      add('now', 'Unrouted decision', 'Resolve within scope or move one question and recommendation to Needs you.')
    if (dependency && ['done', 'merged', 'live'].includes(dependency.state))
      add(
        'resolved',
        dependency.id + ' marked ' + dependency.state,
        'Verify the prerequisite and advance or name the remaining blocker.'
      )
    if (['merged on main', 'deployed'].includes(prerequisite?.state))
      add(
        'resolved',
        reference + ' ' + prerequisite.state,
        'Verify the prerequisite and any deployment requirement before advancing.'
      )
    if (prerequisite?.rawState === 'closed')
      add('now', reference + ' closed without merge', 'Check for a replacement PR or record the remaining blocker.').reconciled = true
    if (draft && dependency && ownerHold(dependency))
      add(
        'now',
        name + ' · decision on ' + dependency.id,
        'Check the linked hold and resolve the decision once for both tasks.'
      )
    if (draft && state === 'waiting' && !reference && !waits?.trim())
      add('now', name + ' · no recorded hold', 'Verify review and scope. Advance or record the exact hold.')
    if (draft)
      add(
        'draft',
        name,
        'Verify review and hold. Advance within scope or name the blocker, next actor and recheck time.',
        draft.since
      )
    if (state === 'review' && task.prs?.length && task.prs.every(p =>
      p.rawState === 'closed' || ['merged on main', 'deployed'].includes(p.state))) {
      const landed = task.prs.filter(p => ['merged on main', 'deployed'].includes(p.state))
      const closed = task.prs.filter(p => p.rawState === 'closed')
      const refs = rows => rows.map(p => '#' + p.n).join(', ')
      const outcomes = [landed.length && 'merged ' + refs(landed), closed.length && 'closed ' + refs(closed)].filter(Boolean)
      add('now', 'Review ended · ' + outcomes.join(' · '),
        landed.length && closed.length
          ? 'Check whether these PRs belong to the same work. A sibling merge cannot resolve a closed PR.'
          : 'Compare the PR outcome with the workboard before requesting another review.').reconciled = true
    } else if (state === 'review')
      add('review', 'Review', 'Check the review outcome and assign the next action.', clock.since)
    if (state === 'untriaged') add('triage', 'Triage', 'Check scope and assign a responsible person.', clock.since)
    if (state === 'waiting-worker')
      add('pickup', 'Worker pickup', 'Confirm assignment and capacity before retrying.', clock.since)
    for (const pr of task.prs ?? []) {
      if (pr.rawState !== 'open') continue
      const id = '#' + pr.n
      if (pr.checks === 'queued') add('queued', 'CI queued ' + id, 'Check runner availability before retrying.')
      if (pr.checks === 'failure') add('failure', 'CI failed ' + id, 'Identify the failed check and its owner.')
      if (pr.draft && pr.evidence?.approved)
        add(
          'approved',
          'Reviewed draft ' + id,
          'Check current approval and authorization. Advance or name the hold.',
          clock.reviews[pr.n].since
        )
      if (pr.evidence?.repeat)
        add('now', 'Repeated check ' + id, 'Check why the same inputs ran again before scheduling more work.')
    }
    if (state !== 'missing') {
      const marker = createHash('sha256')
        .update(
          JSON.stringify([state, task.next, task.waits, (task.prs ?? []).map((p) => [p.n, p.pushed, p.rawState])])
        )
        .digest('hex')
      clock.activity = { marker, since: prior?.activity?.marker === marker ? prior.activity.since : now }
      if (!conditions.length) {
        if (!task.who?.trim() || !task.next?.trim())
          add(
            'triage',
            !task.who?.trim() ? 'Missing assignee' : 'Missing next action',
            'Name the next actor and action. Check existing work before assigning.'
          )
        else if (state === 'waiting')
          add(
            'waiting',
            'Waiting without progress',
            'Verify the dependency and set the next check.',
            clock.activity.since
          )
        else if (state === 'planned')
          add(
            'planning',
            'Plan awaiting pickup',
            'Check scope, priority and available capacity.',
            clock.activity.since
          )
        else
          add(
            'progress',
            'No observed progress',
            'Check for output or a blocker. Do not start a duplicate worker.',
            clock.activity.since
          )
      }
      const eta = task.eta?.trim()
      if (/^\d{4}-\d\d-\d\dT\d\d:\d\d(:\d\d)?(Z|[+-]\d\d:\d\d)$/.test(eta) && Number.isFinite(Date.parse(eta))) {
        add(
          'now',
          'Recorded deadline',
          'Confirm delivery or record a blocker and a revised estimate.',
          Date.parse(eta)
        )
      }
    }
  }
  clock.conditions = conditions
  return (priorityDue.length ? priorityDue : conditions).toSorted((a, b) => a.dueAt - b.dueAt)[0]
}
