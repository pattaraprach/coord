import { createHash, randomUUID } from 'node:crypto'
import { existsSync, lstatSync, readFileSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'

const file = (db) => db + '.continuity.sqlite'
const minute = 60000

export function policyFor(db) {
  const path = db + '.continuity.json'
  const info = lstatSync(path, { throwIfNoEntry: false })
  if (!info) return
  if (!info.isFile() || info.uid !== process.getuid() || info.mode & 0o077 || info.size > 16384)
    throw Error('Unsafe handoff policy')
  const content = readFileSync(path, 'utf8')
  const policy = JSON.parse(content)
  const { minutes, offset, label } = policy
  if (
    !Number.isInteger(minutes) ||
    minutes < 5 ||
    minutes > 1440 ||
    !Number.isInteger(offset) ||
    offset < 0 ||
    offset >= minutes ||
    typeof label !== 'string' ||
    !label.trim() ||
    label.length > 80
  )
    throw Error('Invalid handoff policy')
  return { ...policy, fingerprint: createHash('sha256').update(content).digest('hex') }
}

function transaction(db, fn) {
  const sql = new DatabaseSync(file(db), { timeout: 1500 })
  try {
    sql.exec(`CREATE TABLE IF NOT EXISTS transfers(
      generation INTEGER PRIMARY KEY, previous TEXT NOT NULL, policy TEXT NOT NULL, operation TEXT UNIQUE NOT NULL,
      successor TEXT, phase TEXT NOT NULL, requested INTEGER NOT NULL, changed INTEGER NOT NULL,
      lease TEXT, expires INTEGER, problem TEXT
    ) STRICT;
    CREATE TABLE IF NOT EXISTS passes(
      generation INTEGER NOT NULL, slot INTEGER NOT NULL, ticket TEXT UNIQUE NOT NULL, state TEXT NOT NULL,
      sent INTEGER NOT NULL, confirmed INTEGER, PRIMARY KEY(generation,slot)
    ) STRICT;
    CREATE TABLE IF NOT EXISTS recurring (
      id INTEGER PRIMARY KEY CHECK(id=1), policy TEXT NOT NULL, generation INTEGER NOT NULL, session TEXT NOT NULL
    ) STRICT;
    BEGIN IMMEDIATE`)
    const current = sql.prepare('SELECT * FROM transfers ORDER BY generation DESC LIMIT 1').get()
    const value = fn(sql, current)
    sql.exec('COMMIT')
    return value
  } finally {
    if (sql.isTransaction) sql.exec('ROLLBACK')
    sql.close()
  }
}

function passFor(sql, generation) {
  return sql.prepare('SELECT * FROM passes WHERE generation=? ORDER BY slot DESC LIMIT 1').get(generation)
}

export function requestReplacement(db, rotation, input, now = Date.now()) {
  const policy = policyFor(db)
  const { active, candidate, latest } = rotation
  if (
    !policy ||
    Object.keys(input).length !== 2 ||
    input.policy !== policy.fingerprint ||
    !active ||
    active.reason === 'expired' ||
    active.generation !== input.generation ||
    latest !== active.generation ||
    candidate
  )
    throw Error('Refresh the current coordinator')
  return transaction(db, (sql, current) => {
    if (current?.generation === latest && current.previous === active.session && current.policy === input.policy) {
      if (current.phase === 'queued' && current.problem === 'Request expired')
        sql
          .prepare('UPDATE transfers SET requested=?,changed=?,problem=NULL WHERE generation=?')
          .run(now, now, latest)
      return { queued: true, generation: latest }
    }
    if (current?.expires > now) throw Error('Coordinator busy')
    if (current && (current.generation >= latest || current.phase !== 'active')) throw Error('Unresolved transfer')
    return enqueue(sql, active, policy, now)
  })
}

function enqueue(sql, active, policy, now) {
  sql
    .prepare(
      "INSERT INTO transfers(generation,previous,policy,operation,phase,requested,changed) VALUES(?,?,?,?,'queued',?,?)"
    )
    .run(active.generation, active.session, policy.fingerprint, randomUUID(), now, now)
  return { queued: true, generation: active.generation }
}

export function setAutomatic(db, rotation, input) {
  const policy = policyFor(db)
  const { active, candidate, latest } = rotation
  if (
    !policy ||
    !active ||
    candidate ||
    latest !== active.generation ||
    input.generation !== latest ||
    input.policy !== policy.fingerprint ||
    typeof input.enabled !== 'boolean' ||
    Object.keys(input).length !== 3
  )
    throw Error('Refresh the current coordinator')
  return transaction(db, (sql, row) => {
    if (input.enabled) {
      if (
        active.reason === 'expired' ||
        row?.phase !== 'active' ||
        row.successor !== active.session ||
        row.generation + 1 !== latest ||
        row.policy !== policy.fingerprint
      )
        throw Error('Handoff unavailable')
      sql.prepare('INSERT OR REPLACE INTO recurring VALUES(1,?,?,?)').run(row.policy, latest, active.session)
    } else sql.exec('DELETE FROM recurring')
    return { enabled: input.enabled }
  })
}

export function rotationDue(active, now) {
  const at = now / 1000
  if (!(active?.expires_at > at && at >= active.since + 1800)) return false
  return (active.reason === 'age' && at >= active.rotate_at) || active.reason === 'compaction'
}

function permitted(sql, row) {
  return !!sql
    .prepare('SELECT 1 FROM recurring WHERE policy=? AND generation=? AND session=?')
    .get(row.policy, row.generation + 1, row.successor)
}

async function scheduleDue(db, rotation, policy, runtime, now) {
  const { active, latest, candidate } = rotation()
  if (!policy || !rotationDue(active, now) || candidate || latest !== active.generation) return
  const allowed = (sql, row) =>
    row?.phase === 'active' &&
    !(row.expires > now) &&
    row.policy === policy.fingerprint &&
    row.successor === active.session &&
    row.generation + 1 === latest &&
    permitted(sql, row) &&
    passFor(sql, latest)?.state === 'confirmed'
  if (!transaction(db, allowed) || !(await runtime.idle(active.session))) return
  const current = rotation()
  if (
    current.latest !== latest ||
    current.candidate ||
    current.active?.session !== active.session ||
    !rotationDue(current.active, now) ||
    policyFor(db)?.fingerprint !== policy.fingerprint
  )
    return
  transaction(db, (sql, row) => {
    if (allowed(sql, row)) enqueue(sql, active, policy, now)
  })
}

function slotAt(policy, now) {
  const interval = policy.minutes * minute
  const offset = policy.offset * minute
  return Math.floor((now - offset) / interval) * interval + offset
}

export function continuityView(db, now = Date.now()) {
  const policy = policyFor(db)
  if (!policy) return
  const view = { label: policy.label, minutes: policy.minutes, policy: policy.fingerprint, phase: 'available' }
  if (!existsSync(file(db))) return view
  return transaction(db, (sql, row) => {
    if (!row) return view
    const pass = passFor(sql, row.generation + 1)
    const problem =
      row.policy !== policy.fingerprint
        ? 'Policy changed'
        : row.problem ||
          (row.phase !== 'active' && now - row.changed > 5 * minute
            ? 'Handoff delayed'
            : pass && !pass.confirmed && now - pass.sent > 5 * minute
              ? 'Pass unconfirmed'
              : undefined)
    return {
      ...view,
      automatic: row.phase === 'active' && row.policy === policy.fingerprint && permitted(sql, row),
      phase: row.phase,
      generation: row.generation + 1,
      problem,
      next: row.phase === 'active' ? slotAt(policy, now) + policy.minutes * minute : undefined,
      pass: pass && { state: pass.state, sent: pass.sent, confirmed: pass.confirmed }
    }
  })
}

export function confirmPass(db, binding, ticket, now = Date.now()) {
  if (!existsSync(file(db))) throw Error('No scheduled pass')
  return transaction(db, (sql, row) => {
    const pass = passFor(sql, binding.generation)
    if (
      row?.phase !== 'active' ||
      row.successor !== binding.session ||
      row.generation + 1 !== binding.generation ||
      !pass ||
      pass.ticket !== ticket
    )
      throw Error('Stale pass')
    sql
      .prepare("UPDATE passes SET state='confirmed', confirmed=COALESCE(confirmed,?) WHERE ticket=?")
      .run(now, ticket)
    return { confirmed: true, generation: binding.generation }
  })
}

export function transitionPending(db) {
  return existsSync(file(db)) && transaction(db, (_, row) => !!row && !['active', 'queued'].includes(row.phase))
}

export async function runContinuity(db, rotation, runtime, now = Date.now()) {
  if (!existsSync(file(db))) return
  const policy = policyFor(db)
  await scheduleDue(db, rotation, policy, runtime, now)
  const lease = randomUUID()
  const row = transaction(db, (sql, current) => {
    if (!current || current.expires > now) return
    sql
      .prepare('UPDATE transfers SET lease=?, expires=? WHERE operation=?')
      .run(lease, now + 90000, current.operation)
    return current
  })
  if (!row) return
  const owned = (fn) =>
    transaction(db, (sql, current) => {
      if (current?.lease !== lease) throw Error('Transfer changed')
      return fn(sql)
    })
  function save(phase, successor = row.successor) {
    owned((sql) => {
      sql
        .prepare('UPDATE transfers SET phase=?, successor=?, changed=? WHERE lease=?')
        .run(phase, successor, now, lease)
      if (phase === 'active') {
        sql
          .prepare('UPDATE recurring SET generation=?,session=? WHERE generation=? AND session=? AND policy=?')
          .run(generation, successor, row.generation, row.previous, row.policy)
      }
    })
    Object.assign(row, { phase, successor })
  }
  const generation = row.generation + 1
  function state() {
    const { active, candidate, latest } = rotation()
    if (!active || active.reason === 'expired') return 'conflict'
    if (
      row.successor &&
      active.session === row.successor &&
      active.generation === generation &&
      latest === generation &&
      !candidate
    )
      return 'accepted'
    if (active.session !== row.previous || active.generation !== row.generation) return 'conflict'
    if (!candidate && latest === row.generation) return 'old'
    if (
      candidate &&
      !candidate.expired &&
      candidate.session === row.successor &&
      candidate.generation === generation &&
      latest === generation
    )
      return 'candidate'
    return 'conflict'
  }
  let problem = null
  function wait(reason) {
    problem = reason
  }
  try {
    if (policy?.fingerprint !== row.policy) return wait('Policy changed')
    const initial = state()
    if (row.phase === 'active' && initial === 'accepted') {
      const prior = owned((sql) => passFor(sql, generation))
      if (prior?.slot >= slotAt(policy, now)) return
    }
    if (initial === 'conflict') return wait('Coordinator changed')
    if (row.phase === 'queued') {
      if (now - row.requested > 30 * minute) return wait('Request expired')
      if (!(await runtime.idle(row.previous))) return wait('Waiting for current pass')
      if (state() !== 'old') return wait('Coordinator changed')
      const successor = await runtime.create(row.operation)
      if (!successor || successor === row.previous) throw Error('Invalid successor')
      save('routing', successor)
    }
    if (row.phase === 'routing' && initial !== 'accepted') {
      if (!['old', 'candidate'].includes(state())) throw Error('Rotation changed')
      if (!(await runtime.idle(row.previous))) return wait('Waiting for current pass')
      await runtime.select(row)
      if (state() !== 'candidate') throw Error('Nomination missing')
      save('starting')
    }
    if (row.phase === 'starting' && state() === 'candidate') {
      save('awaiting')
      try {
        await runtime.wake(row.successor, { kind: 'resume', key: row.operation, generation })
      } catch (error) {
        if (error.code === 'COORD_NOT_SENT') save('starting')
        else save('uncertain')
        throw error
      }
    }
    if (state() === 'candidate') {
      if (row.phase === 'uncertain') problem = 'Delivery uncertain'
      return
    }
    if (state() !== 'accepted') throw Error('Acceptance missing')
    if (row.phase !== 'active') {
      await runtime.retire(row.previous)
      if (state() !== 'accepted') throw Error('Coordinator changed')
      save('active')
    }
    const slot = slotAt(policy, now)
    const prior = owned((sql) => passFor(sql, generation))
    if (prior?.slot >= slot) return
    if (prior?.confirmed && prior.confirmed >= slot) return
    if (!(await runtime.idle(row.successor))) return wait('Waiting for current pass')
    if (!(await runtime.exclusive(row.successor)) || state() !== 'accepted') throw Error('Scheduling conflict')
    const key = randomUUID()
    owned((sql) =>
      sql.prepare("INSERT INTO passes VALUES(?,?,?,'uncertain',?,NULL)").run(generation, slot, key, now)
    )
    try {
      await runtime.wake(row.successor, { kind: 'pass', key, generation })
      owned((sql) => sql.prepare("UPDATE passes SET state='sent' WHERE ticket=? AND confirmed IS NULL").run(key))
    } catch (error) {
      if (error.code === 'COORD_NOT_SENT')
        owned((sql) => sql.prepare('DELETE FROM passes WHERE ticket=? AND confirmed IS NULL').run(key))
      throw error
    }
  } catch {
    problem = 'Check ' + row.phase + ' before retrying'
  } finally {
    transaction(db, (sql) =>
      sql.prepare('UPDATE transfers SET lease=NULL,expires=NULL,problem=? WHERE lease=?').run(problem, lease)
    )
  }
}

export function outgoingFeed(db, coordinator, feeds, now = Date.now()) {
  if (!coordinator || !existsSync(file(db))) return
  return transaction(db, (_, row) => {
    if (!row || row.successor !== coordinator || row.previous === coordinator) return
    const prior = feeds.find((feed) => feed.source === row.previous)
    if (!prior || now - row.changed > 30 * minute) return
    if (
      row.phase === 'active' &&
      !prior.backlog &&
      prior.observed_at * 1000 >= row.changed + 2 * minute &&
      !['gap', 'unavailable'].includes(prior.state)
    )
      return
    return row.previous
  })
}

export function passStatus(db, generation) {
  if (!existsSync(file(db))) return
  const view = continuityView(db)
  if (view?.generation !== generation) return
  return {
    source: 'Coord',
    state: view.problem ? 'attention' : (view.pass?.state ?? 'scheduled'),
    next: view.next,
    last: view.pass?.sent,
    confirmed: view.pass?.confirmed
  }
}
