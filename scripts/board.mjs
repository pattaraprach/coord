import { intakeChecks } from './reconciliation.mjs'
import { roster } from './worker-roster.mjs'
import { checkAttention, excludedLanes, mainChecks, recoveryChecks } from './check-digest.mjs'
import { operations, readHealth, staleTracker } from './operations.mjs'
import { requestedTasks, workReferences } from './intake-review.mjs'
import { ciJourney } from '../adapters/ci-journey.mjs'
import { relatedTopics } from './related.mjs'
import { followUps, handoffLeads } from './follow-ups.mjs'
import { briefings } from './briefings.mjs'
import { looksRelayed } from '../adapters/paseo/relay.mjs'
import { readFileSync, statSync, writeFileSync, renameSync, rmSync, realpathSync, existsSync } from 'node:fs'
import { dirname, join, sep } from 'node:path'
import { randomUUID } from 'node:crypto'
import { fileURLToPath } from 'node:url'

const root = realpathSync(fileURLToPath(new URL('../', import.meta.url)))
const marker = '"COORD_BOARD_DATA"'
const tag = '<script id="snapshot" type="application/json">'

export function ownerView(db, snapshot, workboard, selection) {
  const workers = roster(readHealth(db))
  const relays = snapshot.messages.filter(looksRelayed).map((row) => row.id)
  const retained = snapshot.history.filter((h) => h.related?.length)
  const briefing = workboard
    ? briefings(
        db + '.briefings.sqlite',
        workboard,
        [...snapshot.suggestions, ...retained, requestedTasks(snapshot.messages)],
        Date.now(),
        workers,
        snapshot
      )
    : null
  if (briefing) briefing.references = workReferences(snapshot, briefing.tasks)
  const links = followUps(snapshot, briefing?.tasks)
  const monitor = selection && {
    coordinator: selection.coordinator,
    missing: selection.missing,
    watching: selection.targets.map((t) => t.source)
  }
  const leads = handoffLeads(snapshot, monitor, links, relays)
  const status = operations(db, snapshot, briefing, [...links, ...leads])
  const active = snapshot.rotation?.active
  const now = Date.now()
  if (active && active.session === monitor?.coordinator && !monitor.missing &&
      active.reason !== 'expired' && active.expires_at * 1000 > now &&
      briefing?.latest?.coordinatorChecks && !staleTracker(briefing.modified, now)) {
    status.stalled = checkAttention(db + '.briefings.sqlite', active.session.split('/').at(-1), now, [
      ...mainChecks(briefing, excludedLanes()),
      ...intakeChecks(status.intake),
      ...recoveryChecks(snapshot.dispatch)
    ])
  }
  return {
    ...snapshot,
    workspace: process.env.COORD_WORKSPACE ? JSON.parse(process.env.COORD_WORKSPACE) : undefined,
    operations: status,
    monitor,
    relays,
    briefing,
    ciJourney: ciJourney(),
    links: [...links, ...leads],
    related: relatedTopics(snapshot)
  }
}

export function privateDirectory(db) {
  const dir = realpathSync(dirname(db))
  const stat = statSync(dir)
  if (dir === root || dir.startsWith(root + sep) || (stat.mode & 0o077) !== 0 || stat.uid !== process.getuid()) {
    throw new Error('The owner board needs a private directory outside the repo')
  }
  return dir
}

export function saveBoard(db, snapshot, workboard, selection) {
  const dir = privateDirectory(db)
  const output = join(dir, 'Coord.html')
  if (realpathSync(db) === output || (existsSync(output) && !readFileSync(output, 'utf8').includes(tag))) {
    throw new Error('Refusing to replace a different file')
  }
  const template = readFileSync(join(root, 'mockup/dist-board/board.html'), 'utf8')
  if (!template.includes(tag + marker + '</script>')) throw new Error('Build the board template first')
  const view = ownerView(db, snapshot, workboard, selection)
  const data = JSON.stringify(view).replaceAll('<', '\\u003c')
  const temp = join(dir, '.coord-' + randomUUID())
  try {
    writeFileSync(
      temp,
      template.replace(tag + marker, () => tag + data),
      { flag: 'wx', mode: 0o600 }
    )
    renameSync(temp, output)
  } finally {
    rmSync(temp, { force: true })
  }
  return view.briefing && { ...view.briefing, intakeChecks: intakeChecks(view.operations.intake) }
}
