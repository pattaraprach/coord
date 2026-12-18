import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'
import { gzipSync } from 'node:zlib'
import { loadModel, cloneStation } from '../mockup/src/world/load-model.ts'
import { skeletalClip } from '../mockup/src/world/skeletal-clip.ts'
import { eagleRoute } from '../mockup/src/world/eagle-route.ts'
import { motionFor } from '../mockup/src/world/state.ts'

const bytes = await readFile(new URL('../mockup/src/world/guild.glb', import.meta.url))
const { scene, animations } = await loadModel(gzipSync(bytes).toString('base64'))

test('the owl alone has the armillary and the jay alone has the bench', () => {
  for (const bird of ['Jay', 'Owl', 'Eagle']) {
    const station = cloneStation(scene, bird)
    for (const prop of ['Desk', 'Scroll', 'InnerRing', 'Meridians']) {
      assert.equal(Boolean(station.getObjectByName(prop)), bird === 'Owl', bird + ' / ' + prop)
    }
    assert.equal(Boolean(station.getObjectByName('Bench')), bird === 'Jay')
    assert.deepEqual(station.children.filter(node => node.isSkinnedMesh).map(node => node.name), [bird])
  }
})

test('patrol turns stay on the vertical axis and an interrupted return starts in the same pose', () => {
  const patrol = animations.find(clip => clip.name === 'eagle-patrol')
  const rotation = patrol.tracks.find(track => track.name === 'Root.quaternion')
  const position = patrol.tracks.find(track => track.name === 'Root.position')
  for (let i = 0; i < rotation.times.length; i++) {
    const [x, y, z, w] = rotation.values.subarray(4*i, 4*i + 4)
    assert.ok(Math.abs(x) + Math.abs(z) < 1e-6)
    if (i % 17 !== 0) continue
    const point = position.values.subarray(3*i, 3*i + 3)
    const route = eagleRoute(0.74, { yaw: 2 * Math.atan2(y, w), distance: Math.sign(point[2]) * Math.hypot(...point) })
    const angle = route.keys.Root[0][1]
    assert.ok(Math.abs(y * Math.sin(angle/2) + w * Math.cos(angle/2)) > 0.999999)
    assert.ok(route.keys['Root.position'][0].every((v, j) => Math.abs(v - point[j]) < 1e-6))
  }
})

test('each worker has four valid action clips and the blocked jay blinks', () => {
  for (const bird of ['jay', 'owl', 'eagle']) {
    for (const action of ['working', 'blocked', 'completed', 'idle']) {
      const name = bird + '-' + action
      assert.ok(animations.find(clip => clip.name === name)?.validate(), name)
    }
  }
  const blocked = animations.find(clip => clip.name === 'jay-blocked')
  const eyes = blocked.tracks.find(track => track.name === 'JayEyes.scale')
  assert.ok(Math.min(...eyes.values) < 0.15)
  assert.equal(eyes.values.at(-2), 1)
})

test('constant position and rotation tracks start at zero', () => {
  const clip = skeletalClip('still', 1, { Root: [[0, 0, 0]], 'Root.position': [[0, 1, 0]], EagleArm: [0.1] })
  for (const track of clip.tracks) assert.deepEqual([...track.times], [0])
  assert.ok(clip.validate())
})

const BAKED_MOTIONS = new Set(['idle', 'working', 'blocked', 'completed', 'thinking', 'patrol', 'tired', 'sleeping'])

test('motionFor maps livePhase to valid baked clips across all birds and preserves fallback', () => {
  const clipNames = new Set(animations.map(clip => clip.name))
  const birds = ['Jay', 'Owl', 'Eagle']
  const cases = [
    { livePhase: 'writing', expected: { pose: 'working', motion: 'working', next: Infinity } },
    { livePhase: 'testing', expected: { pose: 'working', motion: 'working', next: Infinity } },
    { livePhase: 'inspecting', expected: { pose: 'working', motion: 'thinking', next: Infinity } },
    { livePhase: 'thinking', expected: { pose: 'working', motion: 'thinking', next: Infinity } },
    { livePhase: 'waiting', expected: { pose: 'blocked', motion: 'blocked', next: Infinity } },
    { livePhase: 'completed', expected: { pose: 'completed', motion: 'completed', next: Infinity } },
  ]
  for (const bird of birds) {
    for (const animate of [true, false]) {
      for (const { livePhase, expected } of cases) {
        const worker = {
          key: 'a1b2c3d4e5f60718',
          name: 'Builder',
          role: 'builder',
          state: 'working',
          activity: 'Synthetic task',
          livePhase,
          liveAction: 'Writing code',
          idleSince: null,
        }
        const result = motionFor(worker, 1000, animate, bird)
        assert.deepEqual(result, expected, `${bird} animate=${animate} livePhase=${livePhase}`)
        assert.ok(BAKED_MOTIONS.has(result.motion), `unbaked motion ${result.motion}`)
        assert.ok(clipNames.has(bird.toLowerCase() + '-' + result.motion), `missing clip ${bird.toLowerCase()}-${result.motion}`)
      }
    }
  }

  // Fallback when livePhase is undefined or empty preserves existing poseFor + idle sequence
  const baseIdle = { key: 'a1b2c3d4e5f60718', name: 'Builder', role: 'builder', state: 'idle', activity: '', idleSince: 0 }
  assert.equal(motionFor(baseIdle, 5_000, true, 'Jay').motion, 'idle')
  assert.equal(motionFor(baseIdle, 25_000, true, 'Jay').motion, 'thinking')
  assert.equal(motionFor(baseIdle, 100_000, true, 'Jay').motion, 'tired')
  assert.equal(motionFor(baseIdle, 125_000, true, 'Jay').motion, 'sleeping')
  assert.equal(motionFor(baseIdle, 5_000, true, 'Eagle').motion, 'patrol')
  assert.equal(motionFor(baseIdle, 25_000, true, 'Eagle').motion, 'thinking')
  assert.equal(motionFor({ ...baseIdle, state: 'working', idleSince: null }, 5_000, true, 'Owl').motion, 'working')
  assert.equal(motionFor({ ...baseIdle, state: 'blocked', idleSince: null }, 5_000, false, 'Jay').motion, 'blocked')
  assert.equal(motionFor({ ...baseIdle, livePhase: '' }, 5_000, true, 'Jay').motion, 'idle')

  // Every reachable idle/fallback motion is also a valid baked clip
  for (const bird of birds) {
    for (const now of [0, 5_000, 25_000, 29_500, 100_000, 125_000]) {
      const m = motionFor(baseIdle, now, true, bird).motion
      assert.ok(BAKED_MOTIONS.has(m), `unexpected motion ${m}`)
      assert.ok(clipNames.has(bird.toLowerCase() + '-' + m), `missing clip ${bird.toLowerCase()}-${m}`)
    }
  }
})

test('built staff.html wires SSE EventSource, polling fallback, visibilitychange, and live metadata', async () => {
  const html = await readFile(new URL('../assets/staff.html', import.meta.url), 'utf8')
  assert.match(html, /new window\.EventSource\(["']\/api\/staff-status\/stream["']\)/)
  assert.match(html, /addEventListener\(["']status["']/)
  assert.match(html, /applyStatusPayload\(JSON\.parse\(ev\.data\)\)/)
  assert.match(html, /if \(!sseConnected\)\s*\{\s*fetchStatus\(\)/)
  assert.match(html, /es\.onerror\s*=\s*function/)
  assert.match(html, /visibilitychange[\s\S]{0,240}document\.hidden[\s\S]{0,160}disconnectStatusStream\(\)[\s\S]{0,160}fetchStatus\(\)[\s\S]{0,160}connectStatusStream\(\)/)
  assert.match(html, /w\.live_phase/)
  assert.match(html, /w\.live_action/)
  assert.match(html, /data\.swallow_seq/)
  assert.match(html, /swallowSeq:\s*state\.swallowSeq \|\| 0/)
})

test('staff template renders server data.summary directly without recounting items into stage totals', async () => {
  const template = await readFile(new URL('../assets/staff/template.html', import.meta.url), 'utf8')
  const built = await readFile(new URL('../assets/staff.html', import.meta.url), 'utf8')

  for (const [label, source] of [['template.html', template], ['staff.html', built]]) {
    assert.doesNotMatch(source, /function computeStageCounts\b/, `${label} must not recount items in computeStageCounts`)
    assert.doesNotMatch(source, /counts\[items\[i\]\.stageKey\]/, `${label} must not recount items[].stageKey`)
    assert.match(source, /function readStageSummary\(summary\)/, `${label} must define readStageSummary(summary)`)
    assert.match(source, /var counts = readStageSummary\(state\.summary\);/, `${label} must pass state.summary directly`)
  }

  const fnMatch = template.match(/function summaryCount\(value\)[\s\S]*?function readStageSummary\(summary\)[\s\S]*?\n  \}/)
  assert.ok(fnMatch, 'could not locate readStageSummary in assets/staff/template.html')
  const readStageSummary = new Function(`${fnMatch[0]}\nreturn readStageSummary;`)()

  assert.deepEqual(
    readStageSummary({ all: 9, received: 2, working: 3, checking: 1, almost_ready: 1, ready: 2 }),
    { all: 9, received: 2, working: 3, checking: 1, almost_ready: 1, ready: 2 },
  )
  assert.deepEqual(
    readStageSummary({ received: 2, live_recently: 4 }),
    { all: 6, received: 2, working: 0, checking: 0, almost_ready: 0, ready: 4 },
  )
  assert.deepEqual(
    readStageSummary(null),
    { all: 0, received: 0, working: 0, checking: 0, almost_ready: 0, ready: 0 },
  )
})

test('staff coordinator bluebird uses real coordinator state with legacy fallback to workersActive', async () => {
  const template = await readFile(new URL('../assets/staff/template.html', import.meta.url), 'utf8')
  const built = await readFile(new URL('../assets/staff.html', import.meta.url), 'utf8')

  for (const [label, source] of [['template.html', template], ['staff.html', built]]) {
    assert.match(source, /state\.coordinator\s*=\s*data\.coordinator\s*&&\s*typeof data\.coordinator === "object"\s*\?\s*data\.coordinator\s*:\s*null/, `${label} must store state.coordinator in applyStatusPayload`)
    assert.match(source, /function resolveCoordinatorWorking\(s\)/, `${label} must define resolveCoordinatorWorking`)
    assert.match(source, /function resolveCoordinatorMode\(s, quietSinceMs, nowMs\)/, `${label} must define resolveCoordinatorMode`)
    assert.match(source, /function resolveCoordinatorLabel\(s, working\)/, `${label} must define resolveCoordinatorLabel`)
    assert.match(source, /coordEl\.setAttribute\("aria-label", coordLabel\)/, `${label} must update #coordinator aria-label`)
    assert.match(source, /coordEl\.title = coordLabel/, `${label} must update #coordinator title`)
  }

  const fnMatch = template.match(
    /const QUIET_MS = [^;]+;[\s\S]*?(function resolveCoordinatorWorking\(s\)[\s\S]*?function resolveCoordinatorLabel\(s, working\)[\s\S]*?\n  \})/,
  )
  assert.ok(fnMatch, 'could not locate coordinator helpers in assets/staff/template.html')
  const quietMatch = template.match(/const QUIET_MS = [^;]+;/)
  assert.ok(quietMatch, 'could not locate QUIET_MS in assets/staff/template.html')
  const { QUIET_MS, resolveCoordinatorWorking, resolveCoordinatorMode, resolveCoordinatorLabel } = new Function(
    `${quietMatch[0]}\n${fnMatch[1]}\nreturn { QUIET_MS, resolveCoordinatorWorking, resolveCoordinatorMode, resolveCoordinatorLabel };`,
  )()

  // 1. Coordinator idle overrides active workers -> Idling immediately, Slacking after QUIET_MS
  const idleWithBusyWorkers = { coordinator: { state: 'idle' }, workersActive: 8, workers: [] }
  assert.equal(resolveCoordinatorWorking(idleWithBusyWorkers), false)
  assert.equal(resolveCoordinatorMode(idleWithBusyWorkers, 1_000, 1_000), 'Idling')
  assert.equal(resolveCoordinatorMode(idleWithBusyWorkers, 1_000, 1_000 + QUIET_MS - 1), 'Idling')
  assert.equal(resolveCoordinatorMode(idleWithBusyWorkers, 1_000, 1_000 + QUIET_MS), 'Slacking')
  assert.equal(resolveCoordinatorLabel(idleWithBusyWorkers, false), 'Coordinator · Resting')

  // 2. Coordinator working (or blocked) with 0 active workers -> Working + live_action label
  const workingAlone = {
    coordinator: { state: 'working', live_phase: 'testing', live_action: 'Running checks' },
    workersActive: 0,
    workers: [],
  }
  assert.equal(resolveCoordinatorWorking(workingAlone), true)
  assert.equal(resolveCoordinatorMode(workingAlone, 1_000, 1_000 + QUIET_MS), 'Working')
  assert.equal(resolveCoordinatorLabel(workingAlone, true), 'Coordinator · Running checks')

  const blockedAlone = {
    coordinator: { state: 'blocked', live_phase: 'waiting', live_action: 'Waiting for input' },
    workersActive: 0,
    workers: [],
  }
  assert.equal(resolveCoordinatorWorking(blockedAlone), true)
  assert.equal(resolveCoordinatorMode(blockedAlone, null, 5_000), 'Working')
  assert.equal(resolveCoordinatorLabel(blockedAlone, true), 'Coordinator · Waiting for input')

  // 3. Legacy snapshot with no coordinator field falls back to workersActive > 0 (or working workers)
  const legacyBusy = { workersActive: 3, workers: [] }
  assert.equal(resolveCoordinatorWorking(legacyBusy), true)
  assert.equal(resolveCoordinatorMode(legacyBusy, null, 5_000), 'Working')
  assert.equal(resolveCoordinatorLabel(legacyBusy, true), 'Coordinator · Working')

  const legacyQuiet = { coordinator: null, workersActive: 0, workers: [] }
  assert.equal(resolveCoordinatorWorking(legacyQuiet), false)
  assert.equal(resolveCoordinatorMode(legacyQuiet, 1_000, 1_000), 'Idling')
  assert.equal(resolveCoordinatorMode(legacyQuiet, 1_000, 1_000 + QUIET_MS), 'Slacking')
  assert.equal(resolveCoordinatorLabel(legacyQuiet, false), 'Coordinator · Resting')

  const legacyWorkerFallback = { workersActive: null, workers: [{ working: true }] }
  assert.equal(resolveCoordinatorWorking(legacyWorkerFallback), true)
})

test('owner board SSE parser and coordinator status label handle live board events cleanly', async () => {
  const stateSrc = await readFile(new URL('../mockup/src/questions/state.ts', import.meta.url), 'utf8')
  const boardSrc = await readFile(new URL('../mockup/src/board.tsx', import.meta.url), 'utf8')

  const sseMatch = stateSrc.match(/export function parseSseEventName\(frame: string\): string \| null \{[\s\S]*?\n\}/)
  assert.ok(sseMatch, 'could not locate parseSseEventName in mockup/src/questions/state.ts')
  const parseSseEventName = new Function(
    sseMatch[0]
      .replace('export function parseSseEventName(frame: string): string | null', 'function parseSseEventName(frame)')
      .replace('let name: string | null = null;', 'let name = null;') + '\nreturn parseSseEventName;',
  )()

  assert.equal(parseSseEventName('event: refresh\ndata: 1'), 'refresh')
  assert.equal(parseSseEventName('event: board\ndata: 1'), 'board')
  assert.equal(parseSseEventName('id: 7\r\nevent: board\r\ndata: 1'), 'board')
  assert.equal(parseSseEventName(': keepalive'), null)
  assert.equal(parseSseEventName('data: 1'), null)

  assert.match(stateSrc, /useAnswers\(token: string, go: Navigate, onBoardEvent\?: \(\) => void\)/)
  assert.match(stateSrc, /eventName === "board"/)
  assert.match(stateSrc, /eventName === "refresh"/)

  const labelMatch = boardSrc.match(/function feedStatusLabel\(signal: string, liveAction\?: string \| null\): string \{[\s\S]*?\n\}/)
  assert.ok(labelMatch, 'could not locate feedStatusLabel in mockup/src/board.tsx')
  const feedStatusLabel = new Function(
    'const words = (v) => v.replaceAll("_", " ");\n' +
      labelMatch[0].replace(
        'function feedStatusLabel(signal: string, liveAction?: string | null): string',
        'function feedStatusLabel(signal, liveAction)',
      ) +
      '\nreturn feedStatusLabel;',
  )()

  assert.equal(feedStatusLabel('running', 'Running checks'), 'Running checks')
  assert.equal(feedStatusLabel('running', '  Thinking  '), 'Thinking')
  assert.equal(feedStatusLabel('running', ''), 'Working')
  assert.equal(feedStatusLabel('running', null), 'Working')
  assert.equal(feedStatusLabel('idle', 'Running checks'), 'Idle')
  assert.equal(feedStatusLabel('stale', null), 'Stale')
})
