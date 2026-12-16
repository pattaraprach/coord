import { thresholds } from './check-policy.mjs'
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  realpathSync,
  renameSync,
  rmSync,
  rmdirSync,
  writeFileSync
} from 'node:fs'
import { dirname, isAbsolute, join, resolve } from 'node:path'
import { randomUUID } from 'node:crypto'

const idPattern = /^[a-z][a-z0-9-]{0,47}$/
const optionalPaths = ['issueCatalog', 'coordinatorFile', 'reports', 'handoff', 'briefs', 'ciBudget', 'ciJournal', 'trainDir']
const allowedProjectKeys = new Set([
  'id',
  'statusThresholds',
  'name',
  'repositories',
  'taskPrefix',
  'issuePrefix',
  'issueCatalog',
  'issueOrigin',
  'agents',
  'coordinatorFile',
  'coordinatorServer',
  'reports',
  'handoff',
  'briefs',
  'ciBudget',
  'ciJournal',
  'trainDir',
  'trainHost',
  'port'
])

function fail(message) {
  throw new Error(message)
}

function privateOwned(path, label) {
  const info = lstatSync(path)
  if (info.isSymbolicLink() || info.uid !== process.getuid() || (info.mode & 0o077) !== 0) {
    fail(`${label} must be owned by this user and private`)
  }
  return info
}

function absolutePath(value, label) {
  if (typeof value !== 'string' || !isAbsolute(value) || value.includes('\0'))
    fail(`${label} must be an absolute path`)
}

function projectConfig(value) {
  if (!value || typeof value !== 'object' || Array.isArray(value)) fail('Invalid project entry')
  for (const key of Object.keys(value)) if (!allowedProjectKeys.has(key)) fail(`Unknown project setting: ${key}`)
  if (typeof value.id !== 'string' || !idPattern.test(value.id)) fail('Invalid project ID')
  if (typeof value.name !== 'string' || !value.name.trim() || value.name.length > 120)
    fail(`Invalid project name: ${value.id}`)
  if (!Array.isArray(value.repositories) || value.repositories.length === 0)
    fail(`Project ${value.id} needs repositories`)
  const repositories = value.repositories.map((repository) => {
    if (!repository || typeof repository !== 'object' || Array.isArray(repository))
      fail(`Invalid repository in ${value.id}`)
    if (Object.keys(repository).some((key) => !['repo', 'workboard'].includes(key)))
      fail(`Unknown repository setting in ${value.id}`)
    if (typeof repository.repo !== 'string' || !/^[a-z0-9_.-]+\/[a-z0-9_.-]+$/.test(repository.repo))
      fail(`Invalid repository name in ${value.id}`)
    if (repository.workboard !== undefined) absolutePath(repository.workboard, 'workboard')
    return {
      repo: repository.repo,
      ...(repository.workboard === undefined ? {} : { workboard: repository.workboard })
    }
  })
  if (new Set(repositories.map((r) => r.repo)).size !== repositories.length)
    fail(`Duplicate repository in ${value.id}`)
  for (const key of ['taskPrefix', 'issuePrefix']) {
    if (
      value[key] !== undefined &&
      (typeof value[key] !== 'string' || !/^[A-Z][A-Z0-9]{0,15}-?$/.test(value[key]))
    )
      fail(`Invalid ${key} in ${value.id}`)
  }
  if (
    value.coordinatorServer !== undefined &&
    (typeof value.coordinatorServer !== 'string' || !/^srv_[\w-]+$/.test(value.coordinatorServer))
  ) {
    fail(`Invalid coordinatorServer in ${value.id}`)
  }
  for (const key of ['trainHost']) {
    if (value[key] !== undefined && (typeof value[key] !== 'string' || !value[key].trim()))
      fail(`Invalid ${key} in ${value.id}`)
  }
  if (value.issueOrigin !== undefined && (typeof value.issueOrigin !== 'string' ||
      !value.issueOrigin.startsWith('https://') || new URL(value.issueOrigin).origin !== value.issueOrigin))
    fail('Invalid issue origin')
  for (const key of optionalPaths) if (value[key] !== undefined) absolutePath(value[key], key)
  if (
    value.agents !== undefined &&
    (!Array.isArray(value.agents) ||
      value.agents.some((agent) => typeof agent !== 'string' || !/^srv_[\w-]+\/[\w-]+$/.test(agent)))
  ) {
    fail(`Invalid agents in ${value.id}`)
  }
  if (value.coordinatorFile && !value.coordinatorServer) fail(`Project ${value.id} needs coordinatorServer`)
  if (value.coordinatorServer && !value.coordinatorFile) fail(`Project ${value.id} needs coordinatorFile`)
  if (value.port !== undefined && (!Number.isInteger(value.port) || value.port < 1 || value.port > 65535))
    fail(`Invalid port in ${value.id}`)
  thresholds(value.statusThresholds)
  return { ...value, repositories }
}

export function loadWorkspace(manifestPath) {
  absolutePath(manifestPath, 'workspace manifest')
  const fullPath = resolve(manifestPath)
  const parent = realpathSync(dirname(fullPath))
  privateOwned(parent, 'Workspace directory')
  const info = privateOwned(fullPath, 'Workspace manifest')
  if (!info.isFile() || info.nlink !== 1) fail('Workspace manifest must be a regular file')
  let parsed
  try {
    parsed = JSON.parse(readFileSync(fullPath, 'utf8'))
  } catch {
    fail('Workspace manifest is not valid JSON')
  }
  if (
    !parsed ||
    typeof parsed !== 'object' ||
    Array.isArray(parsed) ||
    Object.keys(parsed).some((key) => key !== 'projects')
  ) {
    fail('Workspace manifest must contain only projects')
  }
  if (!Array.isArray(parsed.projects) || parsed.projects.length < 1 || parsed.projects.length > 32)
    fail('Workspace needs 1 to 32 projects')
  const projects = parsed.projects.map(projectConfig)
  const ids = projects.map((project) => project.id)
  if (new Set(ids).size !== ids.length) fail('Project IDs must be unique')
  const registryPath = join(parent, 'workspace.registry.json')
  let registered = new Set()
  try {
    const registryInfo = privateOwned(registryPath, 'Workspace registry')
    if (!registryInfo.isFile() || registryInfo.nlink !== 1) fail('Workspace registry must be a regular file')
    const registry = JSON.parse(readFileSync(registryPath, 'utf8'))
    if (
      !Array.isArray(registry.projects) ||
      registry.projects.some((id) => typeof id !== 'string' || !idPattern.test(id)) ||
      new Set(registry.projects).size !== registry.projects.length ||
      registry.projects.some((id, i) => i > 0 && registry.projects[i - 1] >= id)
    ) {
      fail('Invalid workspace registry')
    }
    registered = new Set(registry.projects)
  } catch (error) {
    if (error.code !== 'ENOENT') throw error
  }
  for (const entry of readdirSync(parent, { withFileTypes: true }))
    if (
      entry.isDirectory() &&
      idPattern.test(entry.name) &&
      existsSync(join(parent, entry.name, 'project.coord.sqlite'))
    )
      registered.add(entry.name)
  for (const oldId of registered) if (!ids.includes(oldId)) fail(`Cannot remove registered project: ${oldId}`)
  for (const oldId of registered) {
    const projectDirectory = join(parent, oldId)
    const oldInfo = privateOwned(projectDirectory, `Project ${oldId} directory`)
    if (!oldInfo.isDirectory()) fail(`Registered project ${oldId} directory is unavailable`)
    const dbInfo = privateOwned(join(projectDirectory, 'project.coord.sqlite'), `Project ${oldId} database`)
    if (!dbInfo.isFile()) fail(`Registered project ${oldId} database is unavailable`)
  }
  return { path: fullPath, directory: parent, registryPath, projects, ids: [...ids].sort() }
}

export function prepareProjects(workspace) {
  const candidates = workspace.projects.map((project) => {
    const directory = join(workspace.directory, project.id)
    let existing = false
    try {
      const info = privateOwned(directory, `Project ${project.id} directory`)
      if (!info.isDirectory()) fail(`Project ${project.id} path is not a directory`)
      existing = true
    } catch (error) {
      if (error.code !== 'ENOENT') throw error
    }
    const db = join(directory, 'project.coord.sqlite')
    if (existing) {
      const info = privateOwned(db, `Project ${project.id} database`)
      if (!info.isFile()) fail(`Project ${project.id} database is unavailable`)
    }
    return {
      project,
      directory,
      db,
      existing,
      workboard: project.repositories.find((repository) => repository.workboard)?.workboard
    }
  })
  const created = []
  try {
    for (const candidate of candidates) {
      if (!candidate.existing) {
        mkdirSync(candidate.directory, { mode: 0o700 })
        created.push(candidate.directory)
      }
    }
  } catch (error) {
    for (const directory of created.reverse()) {
      try {
        rmdirSync(directory)
      } catch {}
    }
    throw error
  }
  return candidates.map(({ existing, ...entry }) => ({ ...entry, isNew: !existing }))
}

export function persistWorkspaceRegistry(workspace) {
  const temp = workspace.registryPath + '.' + randomUUID()
  try {
    writeFileSync(temp, JSON.stringify({ projects: workspace.ids }) + '\n', { flag: 'wx', mode: 0o600 })
    renameSync(temp, workspace.registryPath)
  } finally {
    rmSync(temp, { force: true })
  }
}

export function projectEnvironment(project, workspaceInfo, original = process.env) {
  const env = Object.fromEntries(Object.entries(original).filter(([key]) => !key.startsWith('COORD_')))
  if (original.COORD_BIN) env.COORD_BIN = original.COORD_BIN
  const mappings = {
    issueCatalog: 'COORD_ISSUE_CATALOG',
    issueOrigin: 'COORD_ISSUE_ORIGIN',
    reports: 'COORD_REPORTS',
    handoff: 'COORD_HANDOFF',
    briefs: 'COORD_BRIEFS',
    ciBudget: 'COORD_CI_BUDGET',
    ciJournal: 'COORD_CI_JOURNAL',
    trainDir: 'COORD_TRAIN_DIR',
    trainHost: 'COORD_TRAIN_HOST'
  }
  for (const [property, key] of Object.entries(mappings))
    if (project[property] !== undefined) env[key] = project[property]
  if (project.statusThresholds) env.COORD_STATUS_THRESHOLDS = JSON.stringify(thresholds(project.statusThresholds))
  env.COORD_REPOSITORIES = JSON.stringify(project.repositories)
  if (project.taskPrefix !== undefined) env.COORD_TASK_PREFIX = project.taskPrefix
  if (project.issuePrefix !== undefined) env.COORD_ISSUE_PREFIX = project.issuePrefix
  env.COORD_WORKSPACE = JSON.stringify(workspaceInfo)
  return env
}

export function bindInput(project, ids) {
  return {
    kind: 'bind',
    project: project.id,
    members: [...ids].sort(),
    repositories: project.repositories.map(({ repo }) => repo).sort()
  }
}
