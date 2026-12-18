import assert from 'node:assert/strict'
import test from 'node:test'
import { writeFileSync } from 'node:fs'
import { dirname,join } from 'node:path'
import { database } from './mcp-fixture.mjs'
import { releaseWindow } from '../adapters/release-window.mjs'
import { landing, releaseSignal } from '../mockup/src/lib/landing.ts'

const now=Date.parse('2026-12-16T20:00:00+07:00')
const plan={name:'December',updated:'2026-12-16T19:55:00+07:00',source:'Test',reason:'Repair first',
  gates:[{label:'Merge',pr:3,done:true},{label:'Approval',done:false}],
  items:[{scope:'candidate',id:'W1',title:'Repair',stage:'Review',next:'Run tests',pr:3,target:'merge',eta:'2026-12-16T20:45:00+07:00'},
    {scope:'later',id:'W2',title:'Search',stage:'Review',next:'Check',eta:'2026-12-16T19:45:00+07:00'}]}
function fixture(state='checks passed') {
  return { modified:now, releaseWindow:plan, tasks:[{id:'W1',title:'Repair',state:'building',prs:[{n:3,state}]}] }
}
test('green checks cannot complete a gate or supply a production time',()=>{
  const view=landing(fixture(),now)
  assert.equal(view.gates[0].done,false)
  assert.equal(view.plan.eta,undefined)
  assert.match(view.items[0].estimate,/20:45/)
  assert.equal(view.items[1].missed,true)
  assert.equal(view.items[1].scope,'later')
  const merged=landing(fixture('merged on main'),now)
  assert.deepEqual(merged.gates.map(g=>g.done),[true,false])
  assert.equal(merged.items[0].status,'Merged')
  assert.equal(merged.items[0].estimate,'Merged')
})
test('a missing, stale, conflicting or malformed plan cannot invent release scope',t=>{
  const db=database(t)
  const path=join(dirname(db),'work-release.json')
  assert.equal(releaseWindow(db),undefined)
  writeFileSync(path,'{')
  assert.equal(landing({...fixture(),releaseWindow:releaseWindow(db)},now).invalid,true)
  writeFileSync(path,JSON.stringify({...plan,items:[plan.items[0],plan.items[0]]}))
  assert.equal(landing({...fixture(),releaseWindow:releaseWindow(db)},now).plan,null)
  const stale=landing(fixture('merged on main'),now+4*3600000)
  assert.equal(stale.gates[0].done,false)
  assert.equal(stale.items[0].status,'Unverified')
  assert.equal(stale.outdated,true)
})

test('a fresh tracker advances a single release without new manual stage notes', () => {
  const releaseWindow = {
    ...plan,
    eta: '2026-12-16T23:30:00+07:00',
    items: [{...plan.items[0], pr: undefined, stage: 'On staging'}],
    gates: [plan.gates[0], {label: 'Approval', done: true}]
  }
  const view = (state, extra = {}) => landing({
    modified: now,
    releaseWindow,
    tasks: [{id: 'W1', title: 'Repair', state: 'review', prs: [{n: 3, state, ...extra}]}]
  }, now)
  const open = view('checks passed')
  assert.equal(open.items[0].status, 'checks passed')
  assert.match(open.production, /23:30/)
  assert.equal(open.items[0].target, 'merge')
  assert.deepEqual(open.gates.map(g => g.done), [false, false])
  assert.equal(open.gates[1].reported, true)
  const failure = view('conflict', {rawState:'open', checks:'failure'})
  assert.match(failure.items[0].status, /CI failed · Merge conflict/)
  assert.match(failure.production, /Last target/)
  const branch = view('merged on branch', {base: 'topic'})
  assert.equal(branch.gates[0].done, false)
  assert.equal(branch.items[0].next, 'Follow topic to main')
  const main = view('merged on main')
  assert.equal(main.items[0].next, 'Verify deployment')
  assert.equal(main.delivered, false)
  const live = view('deployed')
  assert.equal(live.items[0].scope, 'live')
  assert.equal(live.delivered, true)
  assert.equal(live.production, 'Not scheduled')
  assert.equal(live.items[0].missed, false)
})

test('a new task estimate replaces an old merge estimate without scheduling production', () => {
  const data = fixture()
  Object.assign(data.tasks[0], {eta: '21:15', touched: new Date(now).toISOString()})
  const current = landing(data, now)
  assert.equal(current.items[0].estimate, 'Task · 21:15')
  assert.equal(current.items[0].target, undefined)
  assert.equal(current.production, 'Not scheduled')
  const later = now + 4 * 3600000
  const last = landing({...data, modified:later}, later)
  assert.equal(last.stale, false)
  assert.equal(last.outdated, true)
  assert.equal(last.items[0].estimate, 'Last report · 21:15')
  assert.equal(last.items[0].status, 'checks passed')
})

test('unplanned work stays visible without borrowing release intent or deployment proof', () => {
  const tasks = [
    {id:'A', title:'Repair', state:'review', prs:[{n:3, state:'deployed', rawState:'merged'}, {n:4, state:'draft', rawState:'open', draft:true}]},
    {id:'B', title:'Search', state:'done', prs:[{n:5, state:'merged on main', rawState:'merged'}]},
  ]
  const unplanned = landing({modified:now, tasks}, now)
  assert.deepEqual(unplanned.items.map(i => [i.scope, i.status]), [['unassigned','draft'], ['unassigned','Merged']])
  const linked = landing({modified:now, tasks, releaseWindow:plan}, now)
  assert.equal(linked.items[0].status, 'PR link unverified')
  assert.equal(linked.delivered, false)
  assert.equal(linked.atRisk, true)
  const selected = landing({modified:now, tasks, releaseWindow:{...plan, items:[{...plan.items[0],id:'A'}]}}, now)
  assert.deepEqual(selected.items.map(i => [i.scope,i.prs]), [['live',[3]],['unassigned',[4]],['unassigned',[5]]])
})

test('past dates, stale data and newer pushes never show a current production estimate', () => {
  const releaseWindow = {...plan, eta:'2026-12-16T23:30:00+07:00'}
  const input = {...fixture(), releaseWindow}
  const past = landing({...input, releaseWindow:{...plan, eta:'2026-12-16T19:30:00+07:00'}}, now)
  assert.match(past.production, /Past target/)
  assert.match(landing({...input, modified:now-1800001}, now).production, /Last target/)
  assert.match(landing({...input, modified:now+60001}, now).production, /Last target/)
  input.tasks[0].prs[0].pushed = new Date(now).toISOString()
  const changed = landing(input, now)
  assert.match(changed.items[0].estimate, /Last target/)
  assert.match(changed.production, /Last target/)
})

test('explicit release updates keep corrections ahead of older estimates without approving a gate', () => {
  const input = fixture()
  input.releaseWindow = { ...plan, version:'1.2.3', decisionRef:'D1', estimate:'About 2h after #3 merges' }
  const view = landing(input, now)
  const event = (at, detail) => ({at, stage:'progress', detail})
  const {updates} = releaseSignal(input, view.plan, [
    {ref:'D1',history:[event(1, 'first'),event(2,'correction'),{at:3,stage:'ack',detail:'received'}]},
    {ref:'D2',history:[event(4,'unrelated')]}
  ])
  assert.deepEqual(updates.map(e=>e.detail), ['correction','first'])
  assert.equal(view.production, 'About 2h after #3 merges')
  assert.equal(view.gates[0].done,false)
  assert.equal(view.delivered,false)
  assert.match(landing(input,now + 4*3600000).production,/Last estimate/)
})
test('open release notes surface a version without an approved plan or a matching decision', () => {
  const input={tasks:[{prs:[
    {n:1,title:'Release notes 1.2.4 (draft)',rawState:'open'},
    {n:2,title:'Release notes 1.2.3',rawState:'merged'},
    {n:3,title:'Fix release notes 2.0.0',rawState:'open'}]}]}
  assert.deepEqual(releaseSignal(input,null,[]),{notes:[{n:1,version:'1.2.4'}],updates:[]})
})

test('a current expected deployment keeps its condition and cannot outlive a correction', async () => {
  const {reportedTiming} = await import('../mockup/src/lib/landing.ts')
  const report = {stage:'progress',at:now,detail:'Testing. Expected deploy around 03:30 +07 if checks pass.'}
  assert.equal(reportedTiming(report,now),'Expected deploy around 03:30 +07 if checks pass.')
  assert.equal(reportedTiming(report,now + 10800001),undefined)
  assert.equal(reportedTiming({...report,detail:report.detail+' Delayed.'},now),undefined)
})
