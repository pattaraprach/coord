// From the repo root: (cd mockup && npm run build) && node verification/theme-browser.mjs
import { execFile } from 'node:child_process'
import { once } from 'node:events'
import { mkdtemp, readFile, rm, writeFile } from 'node:fs/promises'
import { createServer } from 'node:http'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { promisify } from 'node:util'
import assert from 'node:assert/strict'

function populatedOverview() {
  const now = Date.now()
  const at = Math.floor(now / 1000)
  const updated = new Date(now).toISOString()
  const titles = [
    'Reconcile orders received before the catalogue refresh across all regional warehouses',
    'Remember the preferred courier when changing multiple delivery windows on one order',
    'Compare pending and completed shipments without losing an active customer filter',
    'Show the original fee when a supplier changes its minimum delivery quantity',
    'Run a separate order export after correcting the warehouse allocation',
  ]
  const tasks = Array.from({ length: 45 }, (_, i) => {
    const state = ['waiting-owner', 'building', 'review', 'review', 'merged'][i % 5]
    const pr = {
      n: 5101 + i, title: titles[i % 5], base: 'main', draft: false, kind: 'Feature',
      rawState: state === 'merged' ? 'merged' : 'open', live: null,
      state: ['conflict', 'failed checks', 'checks passed', 'checks passed', 'merged on main'][i % 5],
      checks: i % 5 === 1 ? 'failure' : 'success', merge: i % 5 === 0 ? 'DIRTY' : 'CLEAN',
    }
    return {
      id: 'W' + (1001 + i), title: pr.title, state, prs: [pr], touched: updated,
      who: 'BUILD' + (i + 1), waits: '', quiet: false, eta: '',
      next: 'Decide how to handle pending orders after the new delivery rules take effect.',
    }
  })
  const trains = titles.map((title, i) => ({
    title, id: 'train-' + i, source: 'plan', updatedAt: at * 1000 - 3600000,
    stages: tasks.slice(i * 9, i * 9 + 9).map(t => ({
      task: t.id, label: t.title, state: t.state, prs: [t.prs[0].n],
    })),
  }))
  const latest = {
    readAt: now, modified: now, comparedAt: now - 3600000, total: tasks.length,
    nextSteps: tasks.filter(t => t.state !== 'merged'), counts: { building: 9, review: 18, 'waiting-owner': 9 },
    blockers: tasks.filter(t => t.prs[0].merge === 'DIRTY' || t.prs[0].checks === 'failure').map(t => t.prs[0].n),
    merged: tasks.filter(t => t.state === 'merged').map(t => t.prs[0].n),
    changed: Array.from({ length: 192 }, (_, i) => ({ id: "W" + i, before: "review", state: i < 49 ? "building" : "review" })), missing: [], dropped: [], needsAttention: [], drafts: [], openChecksPassed: [],
    deployed: [], unknownBase: [], dependent: [], unmatched: 0,
  }
  const workers = ['east', 'west', 'north'].map(host => ({
    host, status: 'ok', at,
    agents: Array.from({ length: 6 }, (_, i) => ({
      id: host + i, label: host.toUpperCase() + i, status: i ? 'running' : 'idle', provider: 'test',
    })),
  }))
  return {
    checked_at: at, history: [], related: {}, links: [], suggestions: [], relays: [], work: [], messages: [],
    monitor: { coordinator: 'Fixture', watching: ['Fixture'] },
    requests: [], feeds: [{ source: 'Fixture', signal: 'running', observed_at: at, position: 142, activity_at: at }],
    operations: { workers, alerts: [], intake: { pending: 0, relays: 0, unresolved: 0 } },
    briefing: {
      latest, tasks, hours:[9,12,15,18], next: now + 3600000, history: [{ ...latest, slot: now }], modified: now,
      unavailable: false, releasePlan: { pins: ['W1001','W1002','W1003','W1004'], trains, invalid: false, overlap: false },
      releaseWindow: {
        name: 'Delivery scheduling and warehouse capacity', updated, source: 'Test', reason: 'Review pending',
        gates: [{ label: 'Resolve conflicts', pr: 5101, done: false }, { label: 'Approval', done: false }],
        items: tasks.slice(0, 8).map(t => ({ id: t.id, title: t.title, scope: 'candidate', pr: t.prs[0].n })),
      },
    },
  }
}

async function measure(page, width, height) {
  await page.setViewportSize({ width, height })
  await page.emulateMedia({ reducedMotion: 'reduce' })
  const appearance = page.getByRole('button', { name: 'Appearance', exact: true })
  const picks = page.locator('[data-pick-theme]')
  await appearance.click({ timeout: 5000 })
  await picks.first().waitFor({ state: 'visible', timeout: 3000 })
  const themes = await picks.evaluateAll(nodes => nodes.map(el => el.dataset.pickTheme))
  if (new Set(themes).size !== 10 || themes.length !== 10 || themes.some(t => !t))
    throw Error('Expected ten distinct theme buttons, got ' + JSON.stringify(themes))
  const results = []
  for (const [index, theme] of themes.entries()) {
    if (index) await appearance.click()
    await page.locator('[data-pick-theme="' + theme + '"]').click()
    await page.keyboard.press('Escape')
    await picks.first().waitFor({ state: 'hidden', timeout: 3000 })
    const selected = await page.locator('html').getAttribute('data-theme')
    if (selected !== theme) throw Error(theme + ' did not apply immediately, got ' + selected)
    await page.reload()
    await page.locator('.coord-panel:visible').first().waitFor({ timeout: 4000 })
    const metrics = await page.evaluate(async () => {
      await document.fonts.ready
      const root = document.documentElement
      const panel = [...document.querySelectorAll('.coord-panel')].find(el => el.getClientRects().length)
      const skin = [document.body, panel].map(el => {
        const css = getComputedStyle(el)
        return [css.backgroundColor, css.backgroundImage, css.color, css.fontFamily, css.borderRadius, css.boxShadow]
      })
      return {
        saved: root.dataset.theme,
        height: root.scrollHeight,
        overflow: root.scrollWidth - root.clientWidth,
        skin: JSON.stringify(skin),
      }
    })
    results.push({ theme, ...metrics })
  }
  const skins = new Set(results.map(r => r.skin)).size
  return { skins, rows: results.map(({ skin, ...row }) => row) }
}

async function checkPins(page) {
  const section = page.getByRole('region', {name:'Pinned work'})
  const task = section.getByRole('button',{name:/W1001/})
  await task.click({timeout:2500})
  await page.getByRole('button',{name:'Unpin',exact:true}).click({timeout:2500})
  await page.keyboard.press('Escape')
  await page.reload()
  await section.getByRole('button',{name:'Pinned 3'}).click({timeout:2500})
  await page.getByRole('button',{name:'Restore workboard pins'}).click({timeout:2500})
  await page.keyboard.press('Escape')
  await task.waitFor({timeout:2500})
  await page.getByRole('group',{name:'Overview sections'}).getByRole('button',{name:/Blockers/}).click({timeout:2500})
  await page.getByText('1h ago',{exact:false}).first().waitFor({timeout:2500})
}
async function checkCoordinator(page) {
  await page.setViewportSize({ width: 1280, height: 800 })
  await page.emulateMedia({ reducedMotion: 'reduce' })
  const url = page.url().split('?')[0]
  const button = page.getByRole('button', { name: /Coordinator/ }).filter({ has: page.locator('canvas') })
  const canvas = button.locator('canvas')
  const pixels = () => canvas.evaluate(c => c.toDataURL())
  const drawn = async () => {
    await canvas.waitFor({ state: 'visible', timeout: 3000 })
    await page.waitForFunction(c => c.getContext('2d').getImageData(0,0,c.width,c.height).data.some(v=>v),
      await canvas.elementHandle(), {timeout: 3000})
  }
  await page.goto(url)
  await drawn()
  const running = await pixels()
  await page.mouse.move(500, 250)
  await page.goto(url + '?idle')
  await drawn()
  const sleeping = await pixels()
  await button.hover()
  const awake = await pixels()
  if (new Set([running, sleeping, awake]).size !== 3) throw Error('Coordinator poses must differ')
  await button.focus()
  await page.mouse.move(500, 250)
  if (await pixels() !== awake) throw Error('Focus should keep the coordinator awake')
  await button.blur()
  if (await pixels() !== sleeping) throw Error('Coordinator did not go back to sleep')
  await page.goto(url)
}

async function checkWorkers(page) {
  await page.emulateMedia({ reducedMotion: 'no-preference' })
  await page.reload()
  const strip = page.getByRole('button', { name: /Worker activity · 15 running · 3 idle/ })
  const art = strip.locator('img:visible').first()
  const appearance = page.getByRole('button', { name: 'Appearance', exact: true })
  const orc = await art.evaluate(async img => { await img.decode(); return img.naturalWidth })
  if (orc <= 1) throw Error('Missing running worker artwork')
  await strip.click()
  await page.getByRole('dialog', { name: 'Worker activity' }).waitFor({ state: 'visible' })
  const sleepers = await page.getByRole('dialog').locator('canvas[aria-label="Idle"]').count()
  if (sleepers !== 3) throw Error('Idle workers missing sleeping artwork: ' + sleepers)
  await page.keyboard.press('Escape')
  await appearance.click()
  for (const pose of ['Running', 'Idle']) {
    await page.getByLabel(pose + ' worker image', { exact: true }).setInputFiles('replacement.gif')
    await page.getByRole('button', { name: 'Reset ' + pose.toLowerCase() + ' worker image' }).waitFor({ state: 'visible' })
  }
  await page.keyboard.press('Escape')
  await page.reload()
  const custom = await art.evaluate(async img => { await img.decode(); return img.naturalWidth })
  if (custom !== 1) throw Error('The running image was lost on reload')
  const current = await page.locator("html").getAttribute("data-theme")
  await appearance.click()
  await page.locator('[data-pick-theme="studio"]').click()
  const preview = page.getByRole('dialog').locator('img[alt="Running"]')
  if (await preview.evaluate(async img => { await img.decode(); return img.naturalWidth }) !== orc)
    throw Error("Worker art crossed into another theme")
  await page.locator('[data-pick-theme="' + current + '"]').click()
  for (const pose of ['running', 'idle']) {
    await page.getByRole('button', { name: 'Reset ' + pose + ' worker image' }).click()
  }
  await page.getByRole('dialog').locator('canvas[aria-label="Idle"]').waitFor({ state: 'visible' })
  await page.keyboard.press('Escape')
  const restored = await art.evaluate(async img => { await img.decode(); return img.naturalWidth })
  if (restored !== orc) throw Error('Reset did not restore the running worker image')
}

const board = await readFile(new URL('../mockup/dist-board/board.html', import.meta.url), 'utf8')
const marker = '"COORD_BOARD_DATA"'
assert.ok(board.includes(marker), 'Build the single-file board before running this check')
function draftSnapshot() {
  const snapshot = populatedOverview()
  const plan = snapshot.briefing.releaseWindow
  plan.version = '2.1.0'
  plan.reported = true
  plan.items = []
  plan.notes = {
    hash: 'a'.repeat(40), previous: '2.0.1',
    changes: Array.from({length: 9}, (_,i) => ({
      group: i < 5 ? 'New' : 'Fixes', area: i % 2 ? 'Orders' : 'Invoices',
      title: 'Warehouse change ' + i, detail: 'Keep the quantity in sync across warehouses.',
      prs: [5101+i], earlier: i === 8
    }))
  }
  return snapshot
}

async function checkScope(page) {
  await page.setViewportSize({width:375, height:720})
  await page.goto(page.url().split('?')[0] + '?draft')
  await page.getByRole('group',{name:'Overview sections'}).getByRole('button',{name:/Release/}).click({timeout:3000})
  await page.getByRole('button',{name:'See all 8 changes'}).click({timeout:3000})
  const dialog = page.getByRole('dialog')
  await dialog.getByRole('button',{name:'Next changes'}).click({timeout:3000})
  await dialog.getByText('Warehouse change 7',{exact:true}).waitFor({timeout:3000})
  await dialog.getByRole('button',{name:'Orders · 4'}).click()
  if (await dialog.locator('li').count() !== 4) throw Error('Area pagination did not reset')
  await dialog.getByRole('button',{name:'Earlier · 1'}).click()
  await dialog.getByText('Warehouse change 8',{exact:true}).waitFor({timeout:3000})
  await dialog.getByRole('button',{name:'All · 8',exact:true}).click()
  await dialog.getByLabel('Find a release change').fill('#5103')
  if (await dialog.locator('li').count() !== 1 || !(await dialog.innerText()).includes('Warehouse change 2'))
    throw Error('Draft search did not isolate a single PR')
  await page.keyboard.press('Escape')
  await page.setViewportSize({width:1440, height:900})
  await page.getByRole('button',{name:/^Releases/}).first().click()
  await page.getByRole('button',{name:'Scope',exact:true,pressed:true}).waitFor({timeout:3000})
  await page.getByRole('button',{name:'Trains',exact:true}).click()
  if (await page.getByRole('region',{name:'Release outlook'}).count()) throw Error('Duplicate scope in trains')
}

const html = url => {
  const snapshot = url === '/?draft' ? draftSnapshot() : populatedOverview()
  if (url === '/?idle') snapshot.feeds[0].signal = 'idle'
  return board.replace(marker, () => JSON.stringify(snapshot).replaceAll('<', '\\u003c'))
}
const server = createServer((req, res) => {
  if (!['/','/?draft','/?idle'].includes(req.url)) return res.writeHead(404).end()
  res.writeHead(200, { 'Content-Type': 'text/html; charset=utf-8' }).end(html(req.url))
})
const dir = await mkdtemp(join(tmpdir(), 'coord-themes-'))
const cli = async (...args) => {
  try {
    const { stdout } = await promisify(execFile)('playwright-cli', ['-s=themes-' + process.pid, '--raw', ...args], { cwd: dir })
    return stdout
  } catch (error) {
    throw Error(error.stdout || error.stderr || error.message)
  }
}
try {
  server.listen(0, '127.0.0.1')
  await once(server, 'listening')
  const failures = []
  try {
    await writeFile(join(dir, 'replacement.gif'), Buffer.from('R0lGODlhAQABAIAAAAAAAP///ywAAAAAAQABAAACAUwAOw==', 'base64'))
    await cli('open', 'http://127.0.0.1:' + server.address().port)
    for (const [w, h] of [[1440, 900], [1280, 720], [768, 768], [390, 844], [375, 720]]) {
      const { skins, rows } = JSON.parse(await cli('run-code', 'async page => (' + measure + ')(page,' + w + ',' + h + ')'))
      console.log(w + '×' + h, rows.map(r => r.theme + '=' + r.height).join(' '))
      if (skins !== 10) failures.push(w + 'px: only ' + skins + ' distinct body/panel styles')
      for (const row of rows) {
        if (row.theme !== row.saved || row.height > h * 2 || row.overflow > 0)
          failures.push(w + 'px: ' + JSON.stringify(row))
      }
    }
    await cli('run-code', checkPins.toString())
    await cli('run-code', checkCoordinator.toString())
    console.log('Coordinator running, idle, hover and focus passed')
    await cli('run-code', checkWorkers.toString())
    await cli('run-code', checkScope.toString())
    console.log('Release filters, search, revision grouping and tabs passed')
    console.log('Worker roster, artwork persistence and reset passed')
  } finally {
    await cli('close')
  }
  assert.deepEqual(failures, [])
} finally {
  server.close()
  await rm(dir, { recursive: true, force: true })
}
