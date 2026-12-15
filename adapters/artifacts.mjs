import { createHash } from 'node:crypto'
import { closeSync, constants, fstatSync, lstatSync, openSync, opendirSync, readSync, realpathSync } from 'node:fs'
import { basename, dirname, extname, isAbsolute, join, resolve } from 'node:path'
import { referencePattern } from './identifiers.mjs'

const types = {
  '.html': 'text/html',
  '.png': 'image/png',
  '.jpg': 'image/jpeg',
  '.jpeg': 'image/jpeg',
  '.webp': 'image/webp',
  '.gif': 'image/gif'
}
const maxBytes = 12 * 1024 * 1024
const digest = (data) => createHash('sha256').update(data).digest('hex')
const text = (value) =>
  typeof value === 'string' &&
  !/(?:bearer\s+|(?:api[-_ ]?key|password|token|secret)\s*[:=]|-----BEGIN [A-Z ]*PRIVATE KEY)/i.test(value)
    ? value
        .replace(/[\x00-\x1f]+/g, ' ')
        .trim()
        .slice(0, 200)
    : ''
const refs = (value) =>
  [...new Set((value.toUpperCase().match(referencePattern({ legacy: true })) ?? []).map((r) => r.toUpperCase()))].slice(
    0,
    12
  )
const allowed = (path) =>
  typeof path === 'string' &&
  path.length <= 380 &&
  !/[\\:\x00-\x1f?#%]/.test(path) &&
  path
    .split('/')
    .every((s) => s && !s.startsWith('.') && !['node_modules', 'private', 'secrets'].includes(s.toLowerCase())) &&
  !/^(?:owner-questions|work)\.html$/i.test(basename(path))
let cache

function inspect(root, path) {
  if (path !== 'owner-questions.html' && !allowed(path)) return null
  const file = join(root, path)
  const stat = lstatSync(file, { throwIfNoEntry: false })
  if (!stat || !stat.isFile() || stat.nlink !== 1 || stat.size > maxBytes || realpathSync(file) !== file)
    return null
  return stat
}

function bytes(root, path, limit, expected) {
  const stat = inspect(root, path)
  if (
    !stat ||
    stat.size > limit ||
    (expected && (expected.ino !== stat.ino || expected.mtimeMs !== stat.mtimeMs || expected.size !== stat.size))
  )
    return null
  const fd = openSync(join(root, path), constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
  try {
    const actual = fstatSync(fd)
    if (
      actual.dev !== stat.dev ||
      actual.ino !== stat.ino ||
      actual.size !== stat.size ||
      actual.mtimeMs !== stat.mtimeMs
    )
      return null
    const data = Buffer.alloc(actual.size)
    let offset = 0
    while (offset < data.length) {
      const read = readSync(fd, data, offset, data.length - offset, offset)
      if (!read) return null
      offset += read
    }
    const end = fstatSync(fd)
    return end.size === stat.size && end.mtimeMs === stat.mtimeMs ? data : null
  } finally {
    closeSync(fd)
  }
}

function scan(root, visit) {
  const queue = ['']
  let remaining = 12000
  for (const dir of queue) {
    const folder = join(root, dir)
    if (realpathSync(folder) !== folder) continue
    const stream = opendirSync(folder)
    try {
      let entry
      while ((entry = stream.readSync())) {
        if (--remaining < 0) return false
        const path = dir ? dir + '/' + entry.name : entry.name
        if (!allowed(path)) continue
        if (
          entry.isDirectory() &&
          !['node_modules', 'archive', 'target', 'dist', 'private', 'reference'].includes(entry.name) &&
          path.split('/').length < 7
        )
          queue.push(path)
        if (entry.isFile()) visit(path)
      }
    } finally {
      stream.closeSync()
    }
  }
  return true
}

function ownerQuestions(root, add) {
  const file = 'owner-questions.html'
  if (!lstatSync(join(root, file), { throwIfNoEntry: false })) return
  const data = bytes(root, file, 6 * 1024 * 1024)?.toString()
  const raw = data?.match(/(?:^|\n)\s*const D=(\[.*?\]);const S=/)?.[1]
  if (!raw) throw Error('Missing question export')
  const items = JSON.parse(raw)
  if (!Array.isArray(items)) throw Error('Invalid question export')
  for (const item of items.slice(0, 2500)) {
    if (!item || typeof item !== 'object') continue
    const prs = String(item.prs ?? '')
      .split(/[ ,]+/)
      .filter((s) => /^#?\d+$/.test(s))
      .map((s) => '#' + s.replace(/^#/, ''))
    const detail = {
      refs: refs([text(item.ref), ...prs, text(item.title), text(item.th)].join(' ')),
      group: text(item.th) || text(item.title) || text(item.ref),
      answer: item.status === 'answered' ? text(item.answer) : '',
      linked: true
    }
    if (Array.isArray(item.imgs))
      for (const pair of item.imgs.slice(0, 24)) {
        if (Array.isArray(pair)) add('reports', pair[0], { ...detail, caption: text(pair[1]) })
      }
    for (const match of String(item.body ?? '')
      .slice(0, 16000)
      .matchAll(/(?:^|[\s(`])((?:[\w.-]+\/)+[\w.-]+\.html)\b/gi)) {
      add('reports', match[1], detail)
    }
  }
}

function index(config) {
  const warnings = new Set()
  let metadataBudget = 32 * 1024 * 1024
  const roots = {}
  const found = new Map()
  const files = new Map()
  for (const [name, path] of Object.entries(config)) {
    if (!path) continue
    try {
      if (!isAbsolute(path) || !lstatSync(path).isDirectory()) throw Error('Invalid directory')
      roots[name] = realpathSync(path)
    } catch {
      warnings.add('Cannot read ' + name + ' folder.')
    }
  }
  function add(source, path, detail = {}) {
    if (!allowed(path) || !roots[source]) return
    const suffix = extname(path).toLowerCase()
    if (!Object.hasOwn(types, suffix)) return
    const key = source + '/' + path
    const old = found.get(key)
    if (old && !detail.linked) return
    if (!old && found.size >= 4800) {
      warnings.add('Artifact index limit reached.')
      return
    }
    let stat
    try {
      stat = inspect(roots[source], path)
    } catch {
      return
    }
    if (!stat && (!detail.linked || lstatSync(join(roots[source], path), { throwIfNoEntry: false }))) return
    const title = basename(path, extname(path)).replace(/[-_]/g, ' ')
    const group = dirname(path) === '.' ? source : basename(dirname(path)).replace(/[-_]/g, ' ')
    const item = old?.item ?? {
      path: key,
      kind: suffix === '.html' ? 'html' : 'image',
      title,
      group,
      refs: refs(path),
      updated: stat?.mtimeMs ?? 0,
      approved: false,
      ...(!stat && { missing: true })
    }
    if (detail.linked) {
      item.refs = [...new Set([...(old?.linked ? item.refs : []), ...(detail.refs ?? [])])].slice(0, 16)
      if (!old?.linked && detail.group) item.group = detail.group
      if (detail.caption && !item.caption) item.caption = detail.caption
      if (detail.answer && !item.answer) item.answer = detail.answer
    }
    if (detail.sha && stat) {
      const data = bytes(roots[source], path, maxBytes, stat)
      if (data && digest(data) === detail.sha) item.approved = true
      else warnings.add('An approved preview changed. Verify the current file.')
    }
    found.set(key, {
      item,
      source,
      path,
      stat,
      type: types[suffix],
      linked: detail.linked || old?.linked,
      sha: item.approved ? (old?.sha ?? detail.sha) : null
    })
  }

  function linked(path, detail) {
    for (const [source, root] of Object.entries(roots)) {
      if (source === 'briefs') continue
      const prefix = [root, resolve(config[source])].find((base) => path.startsWith(base + '/'))
      if (prefix) add(source, path.slice(prefix.length + 1), { ...detail, linked: true })
    }
  }
  function markdown(source, path) {
    if (metadataBudget <= 0) {
      warnings.add('Document scan limit reached.')
      return
    }
    const content = bytes(roots[source], path, 192 * 1024)
    if (!content) return
    metadataBudget -= content.length
    const data = content.toString()
    if (!/\.(?:html|png|jpe?g|webp|gif)\b/i.test(data)) return
    let header = ''
    let group = ''
    for (const line of data.split('\n')) {
      if (line.length > 12000) continue
      if (line.startsWith('# ')) header = line.slice(2)
      if (line.startsWith('## ')) group = line.slice(3)
      const info = { group: text(group) || text(header), refs: refs([header, group, basename(path)].join(' ')) }
      if (source === 'briefs') {
        const approved = line.match(
          /^(?:The )?owner approved [^`\n]{0,110}`([^`]+)`,? SHA-?256[: ]+\s*`([a-f0-9]{64})`/i
        )
        if (approved) linked(approved[1], { ...info, group: text(header), sha: approved[2].toLowerCase() })
      }
      for (const match of line.matchAll(/\[([^\]]{1,100})\]\((\/[^)\n]{1,512})\)/g)) {
        linked(match[2], { ...info, caption: text(match[1]) })
      }
    }
  }
  if (roots.reports) {
    try {
      ownerQuestions(roots.reports, add)
    } catch {
      warnings.add('Owner question export unavailable.')
    }
  }
  for (const source of ['briefs', 'handoff', 'reports']) {
    if (!roots[source]) continue
    try {
      const complete = scan(roots[source], (path) => {
        if (path.endsWith('.md') && /^(main|flows)\//.test(path)) markdown(source, path)
        else if (
          source !== 'briefs' &&
          (source === 'handoff' || /mock|(?:^|[\/_-])plan|preview|\.html$/i.test(path))
        )
          add(source, path)
      })
      if (!complete) warnings.add('Directory scan limit reached.')
    } catch {
      warnings.add('Could not finish scanning ' + source + '.')
    }
  }
  const approvedFolders = new Map()
  for (const { item, source, path } of found.values()) {
    if (source === 'handoff' && item.approved && dirname(path) !== '.') {
      const folder = dirname(path)
      approvedFolders.set(folder, approvedFolders.has(folder) ? null : item)
    }
  }
  for (const { item, source, path, linked } of found.values()) {
    const preview = approvedFolders.get(dirname(path))
    if (source === 'handoff' && !linked && item.kind === 'image' && preview) {
      item.group = preview.group
      item.refs = [...new Set([...item.refs, ...preview.refs])]
    }
  }
  const sorted = [...found.values()].sort(
    (a, b) =>
      Number(b.item.approved) - Number(a.item.approved) ||
      b.item.updated - a.item.updated ||
      a.item.path.localeCompare(b.item.path)
  )
  if (sorted.length > 1800) warnings.add('Showing the latest 1,800 artifacts.')
  const items = sorted.slice(0, 1800).map((entry) => {
    const { stat, source, item } = entry
    item.id = digest(JSON.stringify([roots[source], item.path, stat?.ino, stat?.size, stat?.mtimeMs, entry.sha]))
    if (stat) files.set(item.id, { ...entry, root: roots[source] })
    return entry.item
  })
  return { files, view: { items, warnings: [...warnings] } }
}

export function artifacts() {
  const config = {
    reports: process.env.COORD_REPORTS,
    handoff: process.env.COORD_HANDOFF,
    briefs: process.env.COORD_BRIEFS
  }
  if (!Object.values(config).some(Boolean)) {
    cache = undefined
    return undefined
  }
  const key = JSON.stringify(config)
  if (!cache || cache.key !== key || Date.now() >= cache.expires)
    cache = { ...index(config), key, expires: Date.now() + 30000 }
  return cache.view
}

export function readArtifact(id) {
  if (typeof id !== 'string' || !/^[a-f0-9]{64}$/.test(id) || !artifacts()) return null
  const entry = cache.files.get(id)
  if (!entry) return null
  try {
    const data = bytes(entry.root, entry.path, maxBytes, entry.stat)
    if (!data || (entry.sha && digest(data) !== entry.sha)) return null
    return { data, type: entry.type, name: basename(entry.path) }
  } catch {
    return null
  }
}
