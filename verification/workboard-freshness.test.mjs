import assert from 'node:assert/strict'
import { utimesSync } from 'node:fs'
import { DatabaseSync } from 'node:sqlite'
import test from 'node:test'
import { reconcile } from '../adapters/workboard.mjs'
import { briefings } from '../scripts/briefings.mjs'
import { intakeCycle } from '../scripts/intake-cycle.mjs'
import { refreshEvidence } from '../scripts/observations.mjs'
import { operations } from '../scripts/operations.mjs'
import { cli, database, run } from './mcp-fixture.mjs'

const repo = 'team/app'
const now = Date.parse('2026-12-17T09:30:00+07:00')
const iso = (ms) => new Date(ms).toISOString()

function createTracker(t) {
  const path = database(t)
  const db = new DatabaseSync(path)
  t.after(() => db.close())
  db.exec(`
    CREATE TABLE tasks(id TEXT PRIMARY KEY, title TEXT, state TEXT, who TEXT, "next" TEXT, waits TEXT, eta TEXT, touched TEXT);
    CREATE TABLE prs(n INTEGER PRIMARY KEY, state TEXT, draft INTEGER, "merge" TEXT, checks TEXT, base TEXT, live TEXT, pushed TEXT, task TEXT);
    CREATE TABLE sync_state(
      project TEXT PRIMARY KEY,
      last_success_at TEXT,
      last_attempt_at TEXT,
      last_status TEXT,
      last_error TEXT DEFAULT '',
      open_pr_count INTEGER DEFAULT 0,
      updated_at TEXT
    );
    INSERT INTO tasks VALUES('W42', 'Verify sync freshness', 'building', 'Worker', 'Check', '', NULL, '2026-12-17T02:00:00Z');
    INSERT INTO prs VALUES(215, 'merged', 0, 'CLEAN', 'success', 'main', '', '2026-12-17T02:00:00Z', 'W42');
  `)
  return { path, db }
}

test('unchanged sync_state success stays fresh even with an old file mtime, and local edits cannot revive stale sync_state', (t) => {
  const { path, db } = createTracker(t)
  const previousRepo = process.env.COORD_TRACKER_REPO
  process.env.COORD_TRACKER_REPO = repo
  t.after(() => {
    if (previousRepo === undefined) delete process.env.COORD_TRACKER_REPO
    else process.env.COORD_TRACKER_REPO = previousRepo
  })

  db.prepare("INSERT INTO sync_state VALUES(?,?,?,'ok','',1,?)").run(repo, iso(now - 60000), iso(now - 60000), iso(now - 60000))
  utimesSync(path, 1, 1)
  const fresh = reconcile(path, [], now)
  assert.equal(fresh.modified, now - 60000)
  assert.equal(fresh.freshness.source, 'sync_state')
  assert.equal(fresh.freshness.state, 'fresh')

  // Age sync_state past 30m, then simulate a local-only edit that refreshes file mtime to now.
  const staleAt = iso(now - 31 * 60000)
  db.prepare('UPDATE sync_state SET last_success_at=?, updated_at=? WHERE project=?').run(staleAt, staleAt, repo)
  db.prepare("UPDATE tasks SET next='Local edit' WHERE id='W42'").run()
  utimesSync(path, now / 1000, now / 1000)
  const stale = reconcile(path, [], now)
  assert.equal(stale.modified, now - 31 * 60000)
  assert.equal(stale.freshness.state, 'stale')

  // observations.mjs must also reject PR evidence when sync_state is stale despite fresh file mtime.
  const observed = []
  const obs = refreshEvidence([{ repo, workboard: path }], [{ repo, status: 'waiting', links: [{ pr: 215, state: 'open' }] }], (fact) =>
    observed.push(fact), now
  )
  assert.deepEqual(obs, { saved: 0, failed: true })
  assert.deepEqual(observed, [])
})

test('failed sync surfaces degraded state while within expiry, becomes stale on expiry, and recovers without duplicate work', (t) => {
  const { path: workboard, db: tracker } = createTracker(t)
  const coordDb = database(t)
  const previousRepo = process.env.COORD_TRACKER_REPO
  process.env.COORD_TRACKER_REPO = repo
  t.after(() => {
    if (previousRepo === undefined) delete process.env.COORD_TRACKER_REPO
    else process.env.COORD_TRACKER_REPO = previousRepo
  })

  run(cli, [coordDb, 'capture'], { source: 'owner/demo', id: 'm1', position: 1, text: 'Fix W42' })
  const snapshot = run(cli, [coordDb, 'board'])

  // Prior success 10m ago, latest attempt failed -> degraded (still within 30m expiry).
  const goodAt = now - 10 * 60000
  tracker
    .prepare("INSERT INTO sync_state VALUES(?,?,?,'failed','gh pr list: error connecting to api.github.com',1,?)")
    .run(repo, iso(goodAt), iso(now - 60000), iso(now - 60000))
  const degradedBriefing = briefings(coordDb + '.briefings.sqlite', workboard, [], now)
  assert.equal(degradedBriefing.freshness.state, 'degraded')
  const degradedOps = operations(coordDb, snapshot, { ...degradedBriefing, modified: Date.now() - 10 * 60000 }, [])
  const degradedAlert = degradedOps.alerts.find((a) => a.kind === 'sync degraded')
  assert.ok(degradedAlert)
  assert.match(degradedAlert.detail, /api\.github\.com/)
  assert.ok(!degradedOps.alerts.some((a) => a.kind === 'stale source'))

  // Once last_success_at expires (>30m), intake refuses to draft and stale source alert carries the failure reason.
  const expiredAt = now - 35 * 60000
  tracker.prepare('UPDATE sync_state SET last_success_at=? WHERE project=?').run(iso(expiredAt), repo)
  const expiredBriefing = briefings(coordDb + '.briefings.sqlite', workboard, [], now)
  assert.equal(expiredBriefing.freshness.state, 'stale')
  assert.equal(expiredBriefing.latest.coordinatorChecks, undefined)
  const expiredOps = operations(coordDb, snapshot, expiredBriefing, [])
  const staleAlert = expiredOps.alerts.find((a) => a.kind === 'stale source')
  assert.ok(staleAlert)
  assert.match(staleAlert.detail, /api\.github\.com/)
  const staleIntake = intakeCycle({ db: coordDb, cli, workboard, now })
  assert.equal(staleIntake.failed, true)
  assert.equal(staleIntake.saved, 0)

  // Recovery: sync succeeds -> degraded/stale clear, catch-up runs once without duplicate work.
  tracker
    .prepare("UPDATE sync_state SET last_success_at=?, last_attempt_at=?, last_status='ok', last_error='' WHERE project=?")
    .run(iso(now), iso(now), repo)
  const recoveredBriefing = briefings(coordDb + '.briefings.sqlite', workboard, [], now)
  assert.equal(recoveredBriefing.freshness.state, 'fresh')
  const recoveredOps = operations(coordDb, snapshot, { ...recoveredBriefing, modified: Date.now() }, [])
  assert.ok(!recoveredOps.alerts.some((a) => ['sync degraded', 'stale source'].includes(a.kind)))

  const firstCatchup = intakeCycle({ db: coordDb, cli, workboard, now })
  assert.equal(firstCatchup.failed, false)
  assert.equal(firstCatchup.saved, 1)
  const secondCatchup = intakeCycle({ db: coordDb, cli, workboard, now: now + 1000 })
  assert.equal(secondCatchup.failed, false)
  assert.equal(secondCatchup.saved, 0)

  const prFacts = []
  const obs1 = refreshEvidence([{ repo, workboard }], [{ repo, status: 'waiting', links: [{ pr: 215, state: 'open' }] }], (fact) =>
    prFacts.push(fact), now
  )
  assert.deepEqual(obs1, { saved: 1, failed: false })
  assert.equal(prFacts[0].seq, now)
  const obs2 = refreshEvidence([{ repo, workboard }], [{ repo, status: 'waiting', links: [{ pr: 215, state: 'merged' }] }], (fact) =>
    prFacts.push(fact), now + 1000
  )
  assert.deepEqual(obs2, { saved: 0, failed: false })
  assert.equal(prFacts.length, 1)
})

test('wrong project, never-synced, invalid timestamp and future clock skew fail closed', (t) => {
  const { path, db } = createTracker(t)
  const previousRepo = process.env.COORD_TRACKER_REPO
  process.env.COORD_TRACKER_REPO = repo
  t.after(() => {
    if (previousRepo === undefined) delete process.env.COORD_TRACKER_REPO
    else process.env.COORD_TRACKER_REPO = previousRepo
  })

  // Empty sync_state table -> never synced -> stale even with fresh file mtime.
  utimesSync(path, now / 1000, now / 1000)
  const never = reconcile(path, [], now)
  assert.equal(never.modified, 0)
  assert.equal(never.freshness.status, 'never')
  assert.equal(never.freshness.state, 'stale')

  // Wrong project row -> stale.
  db.prepare("INSERT INTO sync_state VALUES('other/repo',?,?,'ok','',1,?)").run(iso(now), iso(now), iso(now))
  const wrong = reconcile(path, [], now)
  assert.equal(wrong.modified, 0)
  assert.equal(wrong.freshness.status, 'wrong-project')
  assert.equal(wrong.freshness.state, 'stale')

  // Future timestamp (>60s skew) -> stale.
  db.prepare("INSERT INTO sync_state VALUES(?,?,?,'ok','',1,?)").run(repo, iso(now + 120000), iso(now), iso(now))
  const future = reconcile(path, [], now)
  assert.equal(future.freshness.state, 'stale')

  // Malformed timestamp -> stale.
  db.prepare("UPDATE sync_state SET last_success_at='not-a-date' WHERE project=?").run(repo)
  const invalid = reconcile(path, [], now)
  assert.equal(invalid.modified, 0)
  assert.equal(invalid.freshness.state, 'stale')
})
