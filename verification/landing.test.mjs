import assert from 'node:assert/strict'
import test from 'node:test'
import { writeFileSync } from 'node:fs'
import { dirname,join } from 'node:path'
import { database } from './mcp-fixture.mjs'
import { releaseWindow } from '../adapters/release-window.mjs'
import { landing } from '../mockup/src/lib/landing.ts'

const now=Date.parse('2026-12-16T20:00:00+07:00')
const plan={name:'December',updated:'2026-12-16T19:55:00+07:00',source:'Test',reason:'Repair first',
  gates:[{label:'Merge',pr:3,done:true},{label:'Approval',done:false}],
  items:[{scope:'candidate',id:'W1',title:'Repair',stage:'Review',next:'Run tests',pr:3,target:'merge',eta:'2026-12-16T20:45:00+07:00'},
    {scope:'later',id:'W2',title:'Search',stage:'Review',next:'Check',eta:'2026-12-16T19:45:00+07:00'}]}
function fixture(state='checks passed') {
  return { modified:now, releaseWindow:plan, tasks:[{id:'W1',state:'building',prs:[{n:3,state}]}] }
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
