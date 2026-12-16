import test from 'node:test'
import assert from 'node:assert/strict'
import { once } from 'node:events'
import { staffBoard } from '../scripts/staff-projection.mjs'
import { preview } from '../scripts/staff.mjs'
import * as demo from '../fixtures/staff.mjs'
import { sample } from '../fixtures/staff.mjs'

const now = Date.parse('2026-12-16T12:00:00Z')
const rows = () => sample(now, true)

test('daily comparison, stable identity, outage and complete replacement', () => {
  const board = staffBoard(demo)
  board.refresh(sample(now, false), now - 86400000)
  assert.equal(board.read(now).compared, false)
  board.refresh(rows(), now)
  board.refresh(rows(), now + 1)
  const snapshot = board.read(now + 1)
  assert.deepEqual(snapshot.items[0].changes, ['Newly available'])
  assert.deepEqual(snapshot.items[0].history.map(h => h.title), ['Bed reservations', 'Reserve a garden bed'])
  assert.deepEqual(snapshot.items[1].changes, ['New delay'])
  snapshot.items.length = 0
  board.outage()
  const stale = board.read(now + 1800001)
  assert.ok(stale.stale && stale.failed)
  assert.equal(stale.items.length, 9)
  const reduced = rows().slice(1)
  reduced[0].staff = false
  board.refresh(reduced, now + 1800002)
  assert.equal(board.read(now + 1800002).items.length, 7)
})

test('only a matching deployment enables availability and a ready message', () => {
  const board = staffBoard(demo)
  for (const change of [{ environment: 'test' }, { build: 'other' }, null]) {
    const [row] = rows()
    if (change) Object.assign(row.deployment, change)
    else delete row.deployment
    const view = staffBoard(demo)
    view.refresh([row], now)
    const [item] = view.read(now).items
    assert.equal(item.status, 'Awaiting rollout')
    assert.doesNotMatch(item.next, /use this now/)
  }
  const data = rows()
  data[0].conflict = true
  data[1].confirmed = false
  board.refresh(data, now)
  assert.equal(board.read(now).items[0].available, undefined)
  assert.equal(board.read(now).items[1].target, undefined)
})

test('unapproved values and unknown fields suspend the entire publication', () => {
  for (const patch of [{ title: 'PRIVATE' }, { project: 'other' }, { staff: 1 }, { notes: 'PRIVATE' },
    { update: 'constructor' }, { started: '2026-02-30' }, { issue: 'PRIVATE' },
    { deployment: { ...rows()[0].deployment, url: 'PRIVATE' } }]) {
    const board = staffBoard(demo)
    board.refresh(rows(), now)
    assert.throws(() => board.refresh([{ ...rows()[0], ...patch }], now + 1), /suspended/)
    assert.equal(board.read(now), null)
  }
  assert.throws(() => staffBoard(demo).refresh([...rows(), rows()[0]], now))
})

test('every view authenticates, checks current membership and serves only projected data', async t => {
  const board = staffBoard(demo)
  const data = rows()
  data[0].merged = data[0].deployment.build = 'PRIVATE'
  board.refresh(data, now)
  let allowed = true
  const password = 'synthetic-test'
  const server = preview({ board, password, member: id => id === 'garden' && allowed, clock: () => now })
  t.after(() => new Promise(resolve => server.close(resolve)))
  await once(server, 'listening')
  const base = 'http://127.0.0.1:' + server.address().port
  const auth = { authorization: 'Basic ' + Buffer.from('staff:' + password).toString('base64') }
  const get = (suffix = '', headers = auth, method = 'GET') => fetch(base + '/staff/garden' + suffix, { headers, method })
  assert.equal((await get('', {})).status, 401)
  assert.equal((await get('', { authorization: 'Bearer fake' })).status, 401)
  assert.equal((await get('', auth, 'POST')).status, 405)
  assert.equal((await fetch(base + '/staff/other', { headers: auth })).status, 404)
  assert.equal((await get('/issues/1')).status, 404)
  assert.equal((await get('?area=PRIVATE')).status, 400)
  assert.equal((await get('?view=List&view=Board')).status, 400)
  for (const view of ['Board', 'List', 'Gantt']) {
    const response = await get('?view=' + view)
    assert.equal(response.status, 200)
    assert.match(response.headers.get('cache-control'), /no-store/)
    const html = await response.text()
    assert.doesNotMatch(html, /PRIVATE|synthetic-test|<script|localStorage|build-1/)
    assert.match(html, /Status disputed/)
    assert.match(html, /No planned date/)
    for (const row of data) assert.equal(html.split('<h3>' + row.title + '</h3>').length, 2)
    const filtered = await (await get('?view=' + view + '&area=Plots&status=In+review')).text()
    assert.match(filtered, /Swap requests/)
    assert.equal(filtered.match(/<article/g).length, 1)
  }
  board.outage()
  assert.match(await (await get()).text(), /Sync failed/)
  allowed = false
  assert.equal((await get()).status, 403)
  allowed = true
  assert.throws(() => board.refresh([{ private: true }], now + 1))
  assert.equal((await get()).status, 503)
})
