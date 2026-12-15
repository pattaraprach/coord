import { DatabaseSync } from 'node:sqlite'
import { statSync } from 'node:fs'

function prState(pr) {
  if (pr.state === 'merged') {
    if (pr.live && /^[a-f0-9]{7,64}$/i.test(pr.live)) return 'deployed'
    if (!pr.base) return 'unknown base'
    return pr.base === 'main' ? 'merged on main' : 'merged on branch'
  }
  if (pr.state !== 'open') return pr.state
  if (pr.merge === 'DIRTY') return 'conflict'
  if (pr.checks === 'failure') return 'failed checks'
  if (pr.draft) return 'draft'
  if (pr.base !== 'main') return 'dependent PR'
  return pr.checks === 'success' ? 'checks passed' : 'checks unconfirmed'
}

function readTask(task, prs, now) {
  const changes = prs.map(pr => ({ n: pr.n, base: pr.base, live: pr.live, state: prState(pr) }))
  const last = Math.max(Date.parse(task.touched) || 0,
    ...prs.filter(p => p.state === 'open').map(p => Date.parse(p.pushed) || 0))
  const quiet = !['waiting', 'waiting-owner', 'dropped', 'live', 'done', 'parked', 'merged'].includes(task.state)
    && last > 0 && now - last > 12 * 3600000
  return { ...task, quiet, prs: changes }
}

export function reconcile(path, items, now) {
  const ids = [...new Set(items.flatMap(item => item.related))].sort()
  const db = new DatabaseSync(path, { readOnly: true, timeout: 3000 })
  try {
    db.exec('PRAGMA query_only=ON; BEGIN')
    const getTask = db.prepare('SELECT id,title,state,who,"next",waits,eta,touched FROM tasks WHERE id=?')
    const droppedNote = db.prepare("SELECT 1 FROM sqlite_master WHERE type='table' AND name='notes'").get()
      ? db.prepare('SELECT text FROM notes WHERE task=? ORDER BY at DESC LIMIT 1') : null
    const getPrs = db.prepare('SELECT n,state,draft,"merge",checks,base,live,pushed FROM prs WHERE task=? ORDER BY n')
    const tasks = []
    const missing = []
    for (const id of ids) {
      const task = getTask.get(id)
      if (!task) {
        missing.push(id)
        continue
      }
      if (task.state === 'dropped') task.note = droppedNote?.get(id)?.text ?? null
      tasks.push(readTask(task, getPrs.all(id), now))
    }
    db.exec('COMMIT')
    const modified = Math.max(...[path, path + '-wal'].map(file => statSync(file, { throwIfNoEntry: false })?.mtimeMs ?? 0))
    return { tasks, missing, modified, readAt: now }
  } finally {
    db.close()
  }
}
