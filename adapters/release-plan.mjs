import { readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'

const kinds = ['Bug', 'Feature', 'CI', 'Maintenance', 'Other']
const object = (value) => value && typeof value === 'object' && !Array.isArray(value)

export function readPlan(path) {
  try {
    const input = JSON.parse(readFileSync(join(dirname(path), 'work-features.json'), 'utf8'))
    const { pins = [], stacks = {}, kinds: overrides = {} } = input
    if (
      !object(input) ||
      !Array.isArray(pins) ||
      pins.some((p) => typeof p !== 'string' || !p) ||
      !object(stacks) ||
      !object(overrides) ||
      !Object.values(overrides).every((k) => kinds.includes(k)) ||
      Object.values(stacks).some(
        (stages) =>
          !Array.isArray(stages) ||
          stages.some(
            (stage) =>
              !object(stage) ||
              ['task', 'label', 'issue', 'state', 'after'].some(
                (key) => key in stage && typeof stage[key] !== 'string'
              )
          )
      )
    ) {
      return { roots: [], invalid: true }
    }
    const roots = [...new Set([...pins, ...Object.keys(stacks)])].map((id) => ({
      id,
      entries: Object.hasOwn(stacks, id) ? stacks[id] : []
    }))
    return { roots, overrides, pins: [...new Set(pins)] }
  } catch (error) {
    if (error.code === 'ENOENT') return { roots: [] }
    if (error instanceof SyntaxError || error.code) return { roots: [], invalid: true }
    throw error
  }
}

export function workKind(task, pr, plan) {
  const assigned = plan.overrides?.[task.id]
  if (kinds.includes(assigned)) return { kind: assigned, kindSource: 'Plan' }
  for (const text of [pr.title, pr.branch, task.title]) {
    if (!text) continue
    if (/\b(?:ci|github actions|ci workflow|pipeline|ci-required|actions runner)\b/i.test(text))
      return { kind: 'CI', kindSource: 'Inferred' }
    if (/\b(?:bug|bugfix|fix(?:es)?|hotfix|regression|defect|repair|crash)\b/i.test(text))
      return { kind: 'Bug', kindSource: 'Inferred' }
    if (/\b(?:chore|refactor|docs?|tests?|upgrade|deps|dependabot|cleanup|maintenance)\b/i.test(text))
      return { kind: 'Maintenance', kindSource: 'Inferred' }
    if (/\b(?:feat|feature|implement|introduce|enable|add|build|allow|support|create)\b/i.test(text))
      return { kind: 'Feature', kindSource: 'Inferred' }
  }
  return { kind: 'Other', kindSource: 'Unclassified' }
}

export function branchParents(prs) {
  const heads = new Map()
  for (const pr of prs) if (pr.branch) heads.set(pr.branch, heads.has(pr.branch) ? null : pr.n)
  const parents = new Map()
  for (const pr of prs) {
    const parent = pr.base !== 'main' && heads.get(pr.base)
    if (parent && pr.state === 'open') parents.set(pr.n, parent)
  }
  const safe = new Map()
  for (const [id, parent] of parents) {
    let cursor = parent
    const seen = new Set([id])
    while (cursor && !seen.has(cursor)) {
      seen.add(cursor)
      cursor = parents.get(cursor)
    }
    if (!cursor) safe.set(id, parent)
  }
  return safe
}

export function releasePlan(tasks, plan) {
  const byTask = new Map(tasks.map((t) => [t.id, t]))
  const byPR = new Map(tasks.flatMap((t) => t.prs.map((pr) => [pr.n, { pr, task: t }])))
  const claimed = new Set()
  const trains = []
  const children = new Map()
  for (const { pr } of byPR.values()) {
    if (!pr.parent) continue
    if (!children.has(pr.parent)) children.set(pr.parent, [])
    children.get(pr.parent).push(pr.n)
  }
  const rootIds = new Set(plan.roots.map((root) => root.id))
  const assigned = new Set()
  let overlap = false
  for (const { id, entries } of plan.roots) {
    const stages = []
    for (const entry of [{ task: id }, ...entries]) {
      const key = entry.task
      if (key && (assigned.has(key) || (key !== id && rootIds.has(key)))) {
        if (!stages.some((stage) => stage.task === key)) overlap = true
        continue
      }
      if (key) assigned.add(key)
      const task = byTask.get(key)
      const prs = task?.prs.map((p) => p.n) ?? []
      prs.forEach((n) => claimed.add(n))
      stages.push({
        task: key,
        label: entry.label || task?.title || key || 'Planned stage',
        issue: entry.issue,
        after: entry.after,
        state: task?.state || (key ? 'Missing task' : entry.state || 'Planned'),
        prs
      })
    }
    trains.push({ id, title: byTask.get(id)?.title || id, source: 'plan', stages })
  }

  function includeChildren(stages) {
    for (const stage of [...stages]) {
      const pending = [...stage.prs]
      for (const n of pending) {
        for (const child of children.get(n) ?? []) {
          if (claimed.has(child)) continue
          claimed.add(child)
          pending.push(child)
          const { task, pr } = byPR.get(child)
          stages.push({
            task: task.id,
            label: pr.title || task.title,
            after: '#' + n,
            state: task.state,
            prs: [child]
          })
        }
      }
    }
  }
  for (const train of trains) includeChildren(train.stages)

  for (const { task, pr } of byPR.values()) {
    if (claimed.has(pr.n) || byPR.has(pr.parent) || !children.get(pr.n)?.some((n) => !claimed.has(n))) continue
    claimed.add(pr.n)
    const stages = [{ task: task.id, label: pr.title || task.title, state: task.state, prs: [pr.n] }]
    includeChildren(stages)
    trains.push({ id: '#' + pr.n, title: pr.title || task.title, source: 'branch', stages })
  }
  for (const task of tasks) {
    const free = task.prs.filter((pr) => !claimed.has(pr.n))
    if (free.length < 2) continue
    const stages = free.map((pr) => ({
      task: task.id,
      label: pr.title || '#' + pr.n,
      state: task.state,
      prs: [pr.n]
    }))
    trains.push({ id: task.id, title: task.title, source: 'task', stages })
  }
  for (const train of trains) {
    let latest = 0
    for (const stage of train.stages) {
      const task = byTask.get(stage.task)
      if (task) latest = Math.max(latest, Date.parse(task.touched) || Date.parse(task.created) || 0)
      for (const n of stage.prs) {
        const { pr } = byPR.get(n)
        latest = Math.max(latest, Date.parse(pr.pushed) || 0, Date.parse(pr.mergedAt) || 0)
      }
    }
    train.updatedAt = latest || null
    if (train.source !== 'plan') continue
    for (const stage of train.stages) {
      for (const n of stage.prs) {
        const { pr } = byPR.get(n)
        if (pr.kindSource === 'Unclassified') {
          pr.kind = 'Feature'
          pr.kindSource = 'Feature train'
        }
      }
    }
  }
  return { trains, pins: plan.pins ?? [], invalid: !!plan.invalid, overlap }
}
