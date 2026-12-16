import { closeSync, constants, fstatSync, openSync, readFileSync } from 'node:fs'
import { isAbsolute } from 'node:path'
import { issuePrefix } from './identifiers.mjs'

const defaultOrigin = 'https://plan.royalsilkbooking.com'
const positiveId = (n) => Number.isSafeInteger(n) && n > 0

function readCatalog(path) {
  if (!isAbsolute(path)) throw Error('Expected absolute catalog path')
  const descriptor = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
  try {
    const info = fstatSync(descriptor)
    if (!info.isFile() || info.size > 4 * 1024 * 1024 || info.uid !== process.getuid() || info.mode & 0o077)
      throw Error('Expected private catalog file')
    return JSON.parse(readFileSync(descriptor, 'utf8'))
  } finally {
    closeSync(descriptor)
  }
}

function calendarDay(value) {
  if (value == null) return undefined
  if (
    typeof value !== 'string' ||
    !/^\d{4}-\d{2}-\d{2}$/.test(value) ||
    new Date(value).toISOString().slice(0, 10) !== value
  )
    throw Error('Invalid issue date')
  return value
}

function index(catalog, project, origin) {
  const { projectKey, projectId, teamRef, issues } = catalog
  if (
    typeof project !== 'string' ||
    !project ||
    catalog.project !== project ||
    catalog.source !== 'itsaplan' ||
    typeof teamRef !== 'string' ||
    !/^[a-z0-9][a-z0-9-]*$/.test(teamRef) ||
    typeof projectKey !== 'string' ||
    projectKey + '-' !== issuePrefix() ||
    !positiveId(projectId) ||
    !Array.isArray(issues) ||
    catalog.origin !== origin ||
    new URL(origin).origin !== origin ||
    !origin.startsWith('https://')
  )
    throw Error('Wrong issue source or project')

  const identifiers = new Map()
  const ids = new Set()
  for (const row of issues) {
    const { id, identifier, sequenceNumber } = row
    if (
      row.projectId !== projectId ||
      !positiveId(id) ||
      !positiveId(sequenceNumber) ||
      identifier !== projectKey + '-' + sequenceNumber ||
      identifiers.has(identifier) ||
      ids.has(id)
    )
      throw Error('Invalid issue identity')
    ids.add(id)
    if (row.archivedAt != null || row.archived === true) {
      identifiers.set(identifier, null)
      continue
    }
    const link = { identifier, url: origin + '/issue/' + id }
    const startDate = calendarDay(row.startDate)
    const dueDate = calendarDay(row.dueDate)
    if (startDate && dueDate && startDate > dueDate) throw Error('Invalid issue interval')
    if (startDate) link.startDate = startDate
    if (dueDate) link.dueDate = dueDate
    identifiers.set(identifier, link)
  }
  return identifiers
}

export function issueLinks() {
  const path = process.env.COORD_ISSUE_CATALOG
  if (!path) return () => []
  try {
    const project = process.env.COORD_WORKSPACE
      ? JSON.parse(process.env.COORD_WORKSPACE).current
      : process.env.COORD_ISSUE_PROJECT
    const byKey = index(readCatalog(path), project, process.env.COORD_ISSUE_ORIGIN ?? defaultOrigin)
    const key = /(?<![\p{L}\p{N}_-])[A-Z][A-Z0-9]*-[1-9]\d*(?![\p{L}\p{N}_])/gu
    return (task) => {
      const fields = [task.title, ...(task.prs ?? []).flatMap((pr) => [pr.title, pr.branch])]
      const matched = new Set()
      for (const text of fields) {
        if (typeof text !== 'string') continue
        const references = text.replace(/https?:\/\/\S+/gi, ' ').toUpperCase()
        for (const token of references.match(key) ?? []) {
          const issue = byKey.get(token)
          if (issue) matched.add(issue)
        }
      }
      return [...matched]
    }
  } catch {
    console.warn("It's a Plan links disabled. Check the private catalog, source and project binding.")
    return () => []
  }
}
