import assert from 'node:assert/strict'
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { mkdtemp, readFile, rm } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { promisify } from 'node:util'

const check = async (page) => {
  page.setDefaultTimeout(5000)
  const errors = []
  page.on('pageerror', (error) => errors.push(error.message))
  const workers = ['builder', 'checker', 'fixer'].map((role, i) => ({
    role,
    state: i === 2 ? 'idle' : 'working',
    activity: 'Synthetic task ' + i,
  }))
  await page.route('**/api/staff-status', (route) =>
    route.fulfill({
      json: {
        items: [{ id: 'sample', title: 'Synthetic report', kind: 'bug', stage: 'working' }],
        workers,
        generated_at: Math.floor(Date.now() / 1000),
      },
    }),
  )
  const toggle = async () => {
    await page.getByRole('button', { name: 'Appearance', exact: true }).click()
    await page.click('#world-switch')
    await page.keyboard.press('Escape')
  }
  const localTime = (hour) => page.evaluate((h) => new Date(2026, 11, 18, h).getTime(), hour)
  await page.clock.setFixedTime(await localTime(17))
  await page.setViewportSize({ width: 1440, height: 950 })
  await page.reload()
  await page.waitForSelector('#workshop-strip .worker-chip')
  const lazy = await page.evaluate(() => !window.StaffWorld)
  await toggle()
  await page.waitForSelector('.guild-frame[data-sky=sunrise] canvas')
  const full = await page
    .locator('.guild-frame')
    .evaluate((node) => node.offsetWidth === innerWidth && node.offsetHeight === innerHeight)
  const drifting = await page.locator('.guild-sky-window img').first().evaluate(cloud =>
    cloud.getAnimations().some(effect => effect.playState === 'running')
  )
  const skyMotion = () => page.locator('.guild-scenery').evaluate(sky => {
    const active = selector => Array.from(sky.querySelectorAll(selector)).filter(el =>
      el.getAnimations().some(animation => animation.playState === 'running')
    ).length
    return {
      ship: active('.airship .guild-wind'),
      leaves: active('.guild-detail:not(.airship) .guild-wind'),
      sun: active('.guild-sunlight'),
    }
  })
  const morning = await skyMotion()
  const nap = await page.locator('.guild-nap').evaluate(async chair => {
    const bird = chair.querySelector('img')
    await bird.decode()
    const running = el => el.getAnimations().some(effect => effect.playState === 'running')
    const letters = Array.from(chair.querySelectorAll('span'))
    return { breathing: running(bird), drifting: letters.filter(running).map(el => el.textContent).join('') }
  })
  const canvas = await page.locator('.guild canvas').elementHandle()
  const poses = () => page.locator('.guild-worker').evaluateAll((nodes) => nodes.map((n) => n.dataset.pose))
  const titleFits = () => page.locator('.guild-title').evaluate(node => {
    const { width, height, left } = node.getBoundingClientRect()
    return Math.abs(width / height - 580 / 92) < 0.03 && Math.abs(left + width / 2 - innerWidth / 2) < 1
  })
  const desktopTitle = await titleFits()
  const initial = await poses()
  await page.getByRole('button', { name: 'Checker · Checking' }).click()
  await page.waitForSelector('#roster[open]')
  const selected = await page.evaluate(() => document.activeElement.getAttribute('aria-label'))
  await page.waitForSelector('#worker-portrait[data-bird=Owl][data-state=working]')
  await page.waitForSelector('.guild-frame[data-moving=true]')
  await page.locator('#roster-list button').last().click()
  await page.waitForSelector('#worker-portrait[data-bird=Eagle]')
  await page.waitForSelector('#worker-status[data-state=idle]')
  await page.keyboard.press('Escape')
  const eagle = await page.locator('.guild-worker').nth(2).elementHandle()
  const offset = () => eagle.evaluate(node => parseFloat(node.style.translate))
  await page.waitForFunction(node => parseFloat(node.style.translate) < -145, eagle, { timeout: 8000 })
  const beforeSheet = await offset()
  workers[0].state = 'blocked'
  workers[1].state = 'completed'
  workers[2].state = 'working'
  await page.click('.guild-reports')
  await page.waitForSelector('#report-sheet[open] .report-grid')
  await page.waitForSelector('.guild-frame[data-moving=false]')
  await page.waitForSelector('#report-sheet[open] .story-portrait[data-bird=Courier]')
  const coveredSky = await skyMotion()
  const pausedPatrol = await eagle.evaluate(node => node.dataset.motion)
  const held = await offset()
  await page.click('#report-sheet .report-card')
  await page.waitForSelector('#modal-backdrop.is-open #report-portrait[data-bird=Eagle]')
  await page.keyboard.press('Escape')
  await page.waitForSelector('#modal-backdrop.is-open', { state: 'hidden' })
  const stayed = Math.abs(beforeSheet - held) < 35 && Math.abs(held - await offset()) < 4
  await page.click('#refresh-btn')
  await page.click('#world-return')
  await page.waitForSelector('.guild-worker[data-pose=blocked]')
  const changed = await poses()
  // The status must change during the turn, before the walk back to the easel.
  await page.waitForTimeout(450)
  const turning = Math.abs(held - await offset()) < 35
  await page.waitForFunction(node => Math.abs(parseFloat(node.style.translate)) < 1, eagle, { timeout: 6000 })
  await page.click('.guild-appearance')
  await page.waitForSelector('#themes[open] .story-portrait[data-bird=Courier]')
  await page.waitForSelector('.guild-frame[data-moving=false]')
  await page.keyboard.press('Escape')
  await page.waitForSelector('.guild-frame[data-moving=true]')
  const reused = await canvas.evaluate((node) => node.isConnected)
  await page.clock.setFixedTime(await localTime(18))
  await page.evaluate(() => document.dispatchEvent(new Event('visibilitychange')))
  await page.waitForSelector('.guild-frame[data-sky=twilight]')
  const evening = await skyMotion()
  await page.getByLabel('World theme').selectOption('sunrise')
  await page.getByRole('option', {name: 'Auto · Night'}).waitFor({state:'attached'})
  await page.waitForSelector('.guild-frame[data-sky=sunrise]')
  await page.evaluate(() => {
    const start = AudioBufferSourceNode.prototype.start
    AudioBufferSourceNode.prototype.start = function (...args) {
      window.track = this
      return start.apply(this, args)
    }
  })
  await page.getByLabel('Unmute music').click()
  await page.waitForFunction(() => window.track?.context.state === 'running')
  const track = await page.evaluate(() => window.track.loop && Math.round(window.track.buffer.duration))
  await page.getByLabel('Music volume').fill('12')
  for (const trigger of ['.guild-appearance', '.guild-reports']) {
    await page.click(trigger)
    await page.waitForFunction(() => window.track.context.state === 'suspended')
    await page.keyboard.press('Escape')
    await page.waitForFunction(() => window.track.context.state === 'running')
  }
  await page.getByLabel('Mute music', { exact: true }).click()
  await page.waitForFunction(() => window.track.context.state === 'suspended')
  const volume = await page.getByLabel('Music volume').inputValue()
  await page.emulateMedia({ reducedMotion: 'reduce' })
  await page.waitForSelector('.guild-frame[data-moving=false]')
  await page.setViewportSize({ width: 390, height: 844 })
  await page.reload()
  await page.waitForSelector('.guild canvas')
  const mobileTitle = await titleFits()
  const scenery = await page.evaluate(() => {
    const frame = document.querySelector('.guild-frame')
    const backdrop = frame.querySelector('.guild-scenery')
    const foreground = Array.from(frame.querySelectorAll('.guild-foreground'))
    const canvas = frame.querySelector('.guild-canvas')
    const sky = backdrop.getBoundingClientRect()
    const outlines = foreground.map(layer => layer.getBoundingClientRect())
    const effects = backdrop.getAnimations({ subtree: true }).filter(a => a instanceof CSSAnimation)
    return {
      aligned: outlines.every(rect => ['x', 'y', 'width', 'height'].every(key => sky[key] === rect[key])),
      clipped: foreground.filter(layer => getComputedStyle(layer).clipPath !== 'none').length,
      inFront: foreground.every(layer => canvas.compareDocumentPosition(layer) & Node.DOCUMENT_POSITION_FOLLOWING),
      paused: effects.every(effect => effect.playState === 'paused'),
      canvases: frame.querySelectorAll('canvas').length,
    }
  })
  const fits = await page.evaluate(() => {
    const labels = Array.from(document.querySelectorAll('.guild-tag'), (tag) => tag.getBoundingClientRect())
    return (
      document.documentElement.scrollWidth <= innerWidth &&
      labels.every((box, i) => box.left >= 0 && box.right <= innerWidth && (!i || box.left >= labels[i - 1].right))
    )
  })
  await toggle()
  await page.waitForSelector('#workshop-strip .worker-chip')
  return {
    full,
    titleFits: desktopTitle && mobileTitle,
    track,
    lazy,
    initial,
    selected,
    changed,
    pausedPatrol,
    stayed,
    turning,
    reused,
    volume,
    fits,
    scenery,
    drifting,
    morning,
    evening,
    coveredSky,
    nap,
    remaining: await page.locator('.guild canvas').count(),
    errors,
  }
}

const checkCrew = async (page) => {
  page.setDefaultTimeout(6000)
  const workers = Array.from({ length: 20 }, (_, i) => ({
    role: ['builder', 'fixer', 'checker'][i % 3],
    state: 'working',
    activity: 'Workshop task ' + (i + 1),
  }))
  await page.route('**/api/staff-status', route => route.fulfill({ json: { workers, items: [] } }))
  await page.setViewportSize({width: 1280, height: 760})
  await page.reload()
  await page.click('#appearance')
  await page.click('#world-switch')
  await page.keyboard.press('Escape')
  const actors = page.locator('.guild-worker')
  const tagText = async () => {
    const tag = actors.first().locator('.guild-tag')
    await tag.waitFor()
    return (await tag.innerText()).replace(/\s+/g, ' ')
  }
  const activeTag = await tagText()
  await page.getByRole('button', { name: 'All 20 artisans' }).click()
  const stations = await actors.count()
  await page.locator('#roster-list button').last().click()
  await page.waitForSelector('#worker-portrait[data-state=working]')
  await page.waitForFunction(() => {
    const roster = document.querySelector('#roster').getBoundingClientRect()
    const portrait = document.querySelector('#worker-portrait').getBoundingClientRect()
    return Math.abs(roster.bottom - innerHeight) < 1 && portrait.bottom >= innerHeight
  })
  const animation = () => page.locator('#worker-portrait').evaluate(node =>
    node.getAnimations({subtree:true}).some(a => a.playState === 'running' && a.effect.getTiming().iterations === Infinity)
  )
  const working = await animation()
  const pulse = () => page.locator('#worker-status').evaluate(node =>
    node.getAnimations({subtree:true}).some(a => a.playState === 'running' && a.effect.getTiming().iterations === Infinity)
  )
  const glowing = await pulse()
  const rosterLabels = () => page.evaluate(() => {
    const role = document.querySelector('#roster-list .worker-role')
    const status = document.querySelector('#worker-status span')
    return [role.innerText, status.getBoundingClientRect().width > 1]
  })
  const activeLabels = await rosterLabels()
  const selected = await page.locator('#worker-task').textContent()
  const selectedName = await page.locator('#worker-name').textContent()
  const fourthBuilder = await page.locator('#roster-list .worker-role').nth(9).innerText()
  await page.keyboard.press('ArrowLeft')
  const previous = await page.locator('#worker-task').textContent()
  const fits = () => page.locator('#roster-list').evaluate(list => {
    const buttons = Array.from(list.children)
    return buttons.length === 20 && list.scrollWidth === list.clientWidth &&
      list.scrollHeight > list.clientHeight && buttons.every((button, i) => {
        const task = button.querySelector('.cast-task')
        const role = button.querySelector('.worker-role')
        return task.innerText === 'Workshop task ' + (i + 1) && task.offsetHeight > 0 &&
          role.innerText.includes(['Builder', 'Fixer', 'Checker'][i % 3]) && role.offsetHeight > 0
      })
  })
  const desktop = await fits()
  const layout = await page.evaluate(() => {
    const rect = selector => document.querySelector(selector).getBoundingClientRect()
    const badge = rect('#roster .speaker')
    const portrait = rect('#worker-portrait')
    const list = document.querySelector('#roster-list')
    list.scrollTop = 0
    const visible = Array.from(list.children).filter(button =>
      button.getBoundingClientRect().bottom <= list.getBoundingClientRect().bottom)
    return badge.top > portrait.top + portrait.height / 2 && badge.right < rect('#roster-list').left &&
      rect('#worker-task').top < rect('#roster-summary').bottom && visible.length >= 8
  })
  await page.waitForFunction(() => {
    const frame = document.querySelector('.guild-frame')
    return frame.getBoundingClientRect().top < 0 && !frame.getAnimations().some(a => a.playState === 'running')
  })
  const closing = await page.evaluate(() => {
    const roster = document.querySelector('#roster')
    const frame = document.querySelector('.guild-frame')
    const button = roster.querySelector('button.guild-close')
    button.click()
    button.click()
    return roster.open && roster.getAnimations().some(a => a.playState === 'running') &&
      frame.getAnimations().some(a => a.transitionProperty === 'translate')
  })
  await page.waitForSelector('#roster[open]', {state:'detached'})
  await page.waitForFunction(() => getComputedStyle(document.querySelector('.guild-frame')).translate === 'none')
  await page.getByRole('button', { name: 'All 20 artisans' }).click()
  await page.emulateMedia({reducedMotion:'reduce'})
  await page.waitForSelector('.guild-frame[data-moving=false]')
  const reduced = await animation() || await pulse()
  const reducedLabels = await rosterLabels()
  await page.setViewportSize({width:390, height:844})
  await page.waitForFunction(() => document.querySelector('#worker-portrait').getBoundingClientRect().bottom < innerHeight)
  const mobile = await fits()
  const immediate = await page.locator('#roster').evaluate(roster => {
    roster.querySelector('button.guild-close').click()
    return !roster.open
  })
  return { selectedName, fourthBuilder, activeTag, reducedTag: await tagText(), activeLabels, reducedLabels, layout, closing, immediate, glowing, stations, mobileStations: await actors.count(), selected, previous, desktop, mobile, working, reduced, canvases: await page.locator('.guild canvas').count() }
}

const checkRosterSprites = async (page) => {
  page.setDefaultTimeout(5000)
  const workers = [
    { role: 'builder', state: 'working', activity: 'Prepare an itinerary' },
    { role: 'checker', state: 'idle', activity: 'Ready' },
    { role: 'fixer', state: 'blocked', activity: 'Waiting for details' },
  ]
  await page.route('**/api/staff-status', route => route.fulfill({ json: { workers, items: [] } }))
  await page.clock.install()
  await page.setViewportSize({ width: 1440, height: 900 })
  await page.reload()
  await page.click('#appearance')
  await page.click('#world-switch')
  await page.keyboard.press('Escape')
  const open = async () => {
    await page.getByRole('button', { name: 'All 3 artisans' }).click()
    await page.waitForSelector('#roster-list .cast-sprite[data-phase]')
  }
  const cards = page.locator('#roster-list button')
  const phases = () => cards.locator('canvas').evaluateAll(nodes => nodes.map(node => node.dataset.phase))
  await open()
  await page.mouse.move(0, 0)
  await page.waitForSelector('#roster-list .worker-chip:nth-child(2) [data-phase=Idling]')
  const initial = await phases()
  await cards.first().hover()
  const proud = (await phases())[0]
  await cards.nth(1).hover()
  const wave = (await phases())[1]
  await page.mouse.move(0, 0)
  await page.clock.fastForward(121000)
  await page.waitForSelector('#roster-list .cast-sprite[data-phase=Slacking]')
  const sleeping = (await phases()).slice(1)
  await cards.nth(1).hover()
  const startled = (await phases())[1]
  await page.mouse.move(0, 0)
  const resumed = (await phases())[1]
  await page.keyboard.press('Escape')
  await page.getByRole('button', { name: 'Static', exact: true }).click()
  await open()
  await cards.nth(1).hover()
  const still = await phases()
  await cards.last().click()
  await page.waitForSelector('#worker-portrait[data-bird=Eagle]')
  workers.shift()
  workers[1].state = 'working'
  workers[1].activity = 'Updated assignment'
  await page.clock.fastForward(31000)
  await cards.first().filter({ hasText: 'Updated assignment' }).waitFor()
  await page.waitForSelector('#worker-portrait[data-bird=Jay]')
  const refreshed = await page.evaluate(() => [
    document.activeElement.getAttribute('aria-label'),
    document.querySelector('#worker-task').textContent,
  ])
  await page.keyboard.press('ArrowRight')
  const adjacent = await page.locator('#worker-name').textContent()
  await page.keyboard.press('Escape')
  await page.evaluate(() => {
    AudioContext.prototype.decodeAudioData = function () {
      window.failedContext = this
      return Promise.reject(new Error('Synthetic decoding failure'))
    }
  })
  await page.getByLabel('Unmute music').click()
  await page.getByText('Music unavailable').waitFor()
  await page.waitForFunction(() => window.failedContext.state === 'closed')
  await page.waitForSelector('#roster-list canvas', {state:'detached'})
  await page.click('.guild-appearance')
  await page.click('#world-switch')
  await page.keyboard.press('Escape')
  await page.waitForSelector('#workshop-strip canvas[data-phase=Slacking]')
  const oldIdle = page.locator('#workshop-strip canvas[data-phase=Slacking]').first()
  await oldIdle.hover()
  const oldReaction = await page.locator('#workshop-strip canvas').nth(1).getAttribute('data-phase')
  await page.mouse.move(0, 0)
  const oldResumed = await page.locator('#workshop-strip canvas').nth(1).getAttribute('data-phase')
  return { initial, proud, wave, sleeping, startled, resumed, still, refreshed, adjacent, oldReaction, oldResumed }
}

const checkSessionSwap = async (page) => {
  page.setDefaultTimeout(6000)
  const one = {key:'ab12340000000001', role:'builder', state:'working', activity:'Prepare pickup times'}
  const two = {key:'ab12340000000002', role:'builder', state:'idle', activity:'Ready for next task'}
  const workers = [one, two]
  await page.route('**/api/staff-status', route => route.fulfill({json: {workers, items: []}}))
  await page.clock.install()
  await page.reload()
  await page.click('#appearance')
  await page.click('#world-switch')
  await page.keyboard.press('Escape')
  await page.getByRole('button', {name:'All 2 artisans'}).click()
  await page.mouse.move(0, 0)
  await page.clock.fastForward(121000)
  const cards = page.locator('#roster-list button')
  await cards.last().locator('[data-phase=Slacking]').waitFor()
  await cards.first().click()
  await page.mouse.move(0, 0)
  Object.assign(one, {state:'idle', activity:'Ready for next task'})
  Object.assign(two, {state:'working', activity:'Confirm arrival details'})
  workers.reverse()
  await page.clock.fastForward(31000)
  await cards.first().filter({hasText:'Confirm arrival details'}).waitFor()
  await cards.last().locator('[data-phase=Idling]').waitFor()
  const selected = await page.locator('#worker-name').textContent()
  const status = await page.locator('#worker-status').textContent()
  const first = await cards.first().getAttribute('aria-label')
  Object.assign(one, {state:'completed', role:'checker', activity:'Pickup times confirmed'})
  await page.clock.fastForward(31000)
  await cards.last().locator('[data-phase=Completed]').waitFor()
  return {selected, status, first, updated:await page.locator('#worker-name').textContent(),
    task:await page.locator('#worker-task').textContent()}
}

const checkIdleBirds = async (page) => {
  page.setDefaultTimeout(5000)
  const worker = { role: 'builder', state: 'idle', activity: 'Ready' }
  await page.route('**/api/staff-status', (route) => route.fulfill({ json: { workers: [worker, { ...worker, role: 'checker' }, { ...worker, role: 'fixer' }], items: [] } }))
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  await page.clock.install({ time: new Date('2026-12-18T03:00:00Z') })
  await page.reload()
  await page.waitForSelector('#workshop-strip .worker-chip')
  const start = await page.evaluate(() => Date.now())
  await page.click('#appearance')
  await page.click('#world-switch')
  await page.keyboard.press('Escape')
  const phases = []
  const checkPhase = async (ms, motion, eagle = "patrol") => {
    if (ms) {
      // Let React schedule the next idle transition before jumping the virtual clock.
      await page.evaluate(() => new Promise(resolve => requestAnimationFrame(() => requestAnimationFrame(() => resolve()))))
      await page.clock.fastForward(start + ms - (await page.evaluate(() => Date.now())))
    }
    const button = page.locator('.guild-worker:first-of-type[data-motion=' + motion + ']')
    await page.locator('.guild-worker:nth-of-type(2)[data-motion=' + motion + ']').waitFor()
    await page.locator('.guild-worker:nth-of-type(3)[data-motion=' + eagle + ']').waitFor()
    await button.waitFor()
    phases.push([await button.getAttribute('data-motion'), await button.getAttribute('aria-label')])
  }
  await checkPhase(0, 'idle')
  await checkPhase(21_500, 'thinking')
  await checkPhase(26_000, 'thinking', 'thinking')
  await checkPhase(34_000, 'idle')
  await checkPhase(98_000, 'tired')
  await checkPhase(116_000, 'tired', 'thinking')
  await checkPhase(122_000, 'sleeping')
  worker.state = 'working'
  await checkPhase(152_000, 'working', 'working')
  worker.state = 'idle'
  await checkPhase(182_000, 'idle')
  return phases
}

const html = await readFile(new URL('../assets/staff.html', import.meta.url))
const server = createServer((req, res) => {
  if (req.url === '/api/staff-status')
    return res.writeHead(200, { 'Content-Type': 'application/json' }).end('{"items":[],"workers":[]}')
  if (req.url !== '/') return res.writeHead(404).end()
  res
    .writeHead(200, {
      'Content-Type': 'text/html; charset=utf-8',
      'Content-Security-Policy':
        "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src data:; frame-ancestors 'none'",
    })
    .end(html)
})
const cwd = await mkdtemp(join(tmpdir(), 'coord-world-'))
const cli = async (...args) =>
  (await promisify(execFile)('playwright-cli', ['-s=world-' + process.pid, '--raw', ...args], { cwd })).stdout
try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  try {
    await cli('open', 'http://127.0.0.1:' + server.address().port)
    const result = await cli('run-code', check.toString())
    assert.ok(result.startsWith('{'), result)
    assert.deepEqual(JSON.parse(result), {
      full: true,
      titleFits: true,
      track: 118,
      lazy: true,
      initial: ['working', 'working', 'idle'],
      selected: 'Checker · Checking',
      changed: ['blocked', 'completed', 'working'],
      pausedPatrol: 'patrol',
      stayed: true,
      turning: true,
      reused: true,
      volume: '12',
      fits: true,
      drifting: true,
      morning: { ship: 1, leaves: 5, sun: 1 },
      evening: { ship: 1, leaves: 5, sun: 0 },
      coveredSky: { ship: 0, leaves: 0, sun: 0 },
      nap: { breathing: true, drifting: 'zZZ' },
      scenery: { aligned: true, clipped: 2, inFront: true, paused: true, canvases: 1 },
      remaining: 0,
      errors: [],
    })
    await cli('close')
    await cli('open', 'http://127.0.0.1:' + server.address().port)
    const phases = await cli('run-code', checkIdleBirds.toString())
    assert.ok(phases.startsWith('['), phases)
    assert.deepEqual(JSON.parse(phases), [
      ['idle', 'Builder · Idle'],
      ['thinking', 'Builder · Idle'],
      ['thinking', 'Builder · Idle'],
      ['idle', 'Builder · Idle'],
      ['tired', 'Builder · Idle'],
      ['tired', 'Builder · Idle'],
      ['sleeping', 'Builder · Idle'],
      ['working', 'Builder · Working'],
      ['idle', 'Builder · Idle'],
    ])
    await cli('close')
    await cli('open', 'http://127.0.0.1:' + server.address().port)
    const crew = await cli('run-code', checkCrew.toString())
    assert.ok(crew.startsWith('{'), crew)
    assert.deepEqual(JSON.parse(crew), {
      stations: 3, mobileStations: 3, selected: 'Workshop task 20', previous: 'Workshop task 19',
      selectedName: 'Fixer VII', fourthBuilder: 'Builder IV',
      activeTag: 'Builder', reducedTag: 'Builder · Working',
      activeLabels: ['Builder', false],
      reducedLabels: ['Builder · Working', true],
      layout: true, closing: true, immediate: true, glowing: true, desktop: true, mobile: true, working: true, reduced: false, canvases: 1,
    })
    await cli('close')
    await cli('open', 'http://127.0.0.1:' + server.address().port)
    const sprites = await cli('run-code', checkRosterSprites.toString())
    assert.ok(sprites.startsWith('{'), sprites)
    assert.deepEqual(JSON.parse(sprites), {
      initial: ['Working', 'Idling', 'Blocked'],
      proud: 'Proud', wave: 'Wave', sleeping: ['Slacking', 'Blocked'],
      startled: 'Startled', resumed: 'Slacking', still: ['Working', 'Slacking', 'Blocked'],
      refreshed: ['Fixer · Working', 'Updated assignment'], adjacent: 'Checker',
      oldReaction: 'Startled', oldResumed: 'Slacking',
    })
    await cli('close')
    await cli('open', 'http://127.0.0.1:' + server.address().port)
    const swap = await cli('run-code', checkSessionSwap.toString())
    assert.ok(swap.startsWith('{'), swap)
    assert.deepEqual(JSON.parse(swap), {
      selected: 'Builder', status: 'Idle', first: 'Builder II · Working',
      updated: 'Checker', task: 'Pickup times confirmed',
    })
    console.log('Staff World browser checks passed')
  } finally {
    await cli('close')
  }
} finally {
  server.close()
  await rm(cwd, { recursive: true, force: true })
}
