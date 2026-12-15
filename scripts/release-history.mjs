const retention = 14 * 86400000
const perPull = 12

function observation(pr) {
  return JSON.stringify({
    state: pr.state,
    checks: pr.checks || null,
    draft: Boolean(pr.draft),
    merge: pr.merge || null,
    base: pr.base || null,
    live: pr.live || null
  })
}

export function releaseJourneys(db, { tasks, readAt }) {
  db.exec(`CREATE TABLE IF NOT EXISTS release_history (
    pr INTEGER NOT NULL, at INTEGER NOT NULL, body TEXT NOT NULL, PRIMARY KEY(pr, at)
  ) WITHOUT ROWID`)
  const pulls = new Map()
  for (const task of tasks) {
    for (const pr of task.prs) {
      if (Number.isSafeInteger(pr.n) && pr.n > 0) pulls.set(pr.n, observation(pr))
    }
  }
  const cutoff = readAt - retention
  const keys = JSON.stringify([...pulls.keys()])
  const select = db.prepare(`SELECT pr,at,body FROM release_history
    WHERE pr IN (SELECT value FROM json_each(?)) AND at >= ? ORDER BY pr,at DESC`)
  const read = () => {
    const groups = new Map()
    for (const row of select.all(keys, cutoff)) {
      if (!groups.has(row.pr)) groups.set(row.pr, [])
      groups.get(row.pr).push(row)
    }
    return groups
  }
  const changed = (rows, pr, body) => {
    const last = rows.get(pr)?.[0]
    return !last || (last.at < readAt && last.body !== body)
  }
  let rows = read()
  if (
    [...pulls].some(([pr, body]) => changed(rows, pr, body)) ||
    db.prepare('SELECT 1 FROM release_history WHERE at < ? LIMIT 1').get(cutoff)
  ) {
    db.exec('BEGIN IMMEDIATE')
    try {
      rows = read()
      db.prepare('DELETE FROM release_history WHERE at < ?').run(cutoff)
      const insert = db.prepare('INSERT INTO release_history(pr,at,body) VALUES(?,?,?)')
      const trim = db.prepare('DELETE FROM release_history WHERE pr=? AND at<=?')
      for (const [pr, body] of pulls) {
        if (!changed(rows, pr, body)) continue
        insert.run(pr, readAt, body)
        const events = rows.get(pr) ?? []
        events.unshift({ at: readAt, body })
        if (events.length > perPull) trim.run(pr, events.pop().at)
        rows.set(pr, events)
      }
      db.exec('COMMIT')
    } catch (error) {
      db.exec('ROLLBACK')
      throw error
    }
  }
  return Object.fromEntries(
    [...rows].map(([pr, events]) => [pr, events.map(({ at, body }) => ({ at, ...JSON.parse(body) }))])
  )
}
