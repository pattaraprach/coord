import assert from 'node:assert/strict'
import test from 'node:test'
import { execFileSync } from 'node:child_process'
import { mkdtempSync, mkdirSync, writeFileSync, rmSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { reportedWindow, releaseReport } from '../adapters/release-feed.mjs'
import { landing } from '../mockup/src/lib/landing.ts'

const now = Date.parse('2026-01-04T12:00:00Z')
const line = (at, kind, text, route='main->all') =>
  [new Date(now - at * 60000).toISOString(), route, kind, text].join('\t')
const plan = line(40, 'PLAN', 'Release 2.4.1 (decision Q4.5).')
const wait = line(35, 'PASS', 'Other #89. Release 2.4.1 waits #21 (review), notes #23, then full backend check. Review #71.')
const eta = line(30, 'PASS', 'Release 2.4.1: deploy at least 2 h after #21 merges.')
test('no version from worker chatter, other lanes, future or old announcements', () => {
  assert.equal(releaseReport([line(1,'PLAN','Release 1.2.3','a->main'),wait,eta,
    line(-1,'PLAN','Release 3.4.5'),line(3000,'PLAN','Release 1.2.2')], now), undefined)
  const report = releaseReport([plan,wait,eta,line(1,'PASS','Release 2.4.0 waits #17.')],now)
  assert.deepEqual(report.waits, [21,23])
  assert.equal(report.decisionRef, 'Q4.5')
  assert.equal(report.estimate,'2h after #21 merges')
  const next = releaseReport([plan,wait,eta,line(1,'PLAN','Release 3.0.0')],now)
  assert.equal(next.estimate,undefined)
  assert.deepEqual(next.waits,[])
})
test('the monitor reads local draft notes and replaces an old plan without changing it or verifying production', t => {
  const dir = mkdtempSync(join(tmpdir(),'coord-notes-'))
  t.after(() => rmSync(dir, { recursive: true, force: true, maxRetries: 4 }))
  const ledger = join(dir,'events.tsv')
  const manual = { name:'Older',updated:new Date(now-3600000).toISOString() }
  writeFileSync(ledger, [plan,wait,eta,line(1,'PLAN','Release 4.0.0')].join('\n'))
  const git = (...args) => execFileSync('git', ['-C',dir,...args],{stdio:'pipe'})
  git('init','-q')
  mkdirSync(join(dir,'src/content/releases'),{recursive:true})
  writeFileSync(join(dir,'src/content/releases/2.4.1.md'),
    '# 2.4.1\n<!--\n## Draft\n- **Omitted** (#1)\n-->\n## Fixes\n- **Save orders** [Store] (#41, #42) Preserve the line order.\n')
  git('add','src')
  const tree=git('write-tree').toString().trim()
  const commit=git('-c','user.name=Test','-c','user.email=test@example.invalid','-c','commit.gpgsign=false',
    'commit-tree',tree,'-m','test').toString().trim()
  git('update-ref','refs/remotes/origin/coord/release-2.4.1',commit)
  const window=reportedWindow(manual,now,ledger,dir)
  assert.equal(manual.name,'Older')
  assert.equal(window.version,'2.4.1')
  assert.deepEqual(window.notes.changes,[{group:'Fixes',title:'Save orders',area:'Store',detail:'Preserve the line order.',prs:[41,42]}])
  const view=landing({modified:now,releaseWindow:window,tasks:[{id:'X',title:'Review notes',prs:[{n:21,state:'merged on main'}]}]},now)
  assert.deepEqual(view.gates.map(g=>g.done),[true,false,false])
  assert.equal(view.delivered,false)
  assert.equal(view.production,'2h after #21 merges')
  assert.deepEqual(reportedWindow(manual,now,undefined,dir),manual)
  assert.equal(reportedWindow(manual,now,ledger,join(dir,'bad')).version,'2.4.1')
  assert.equal(reportedWindow({...manual,updated:new Date(now).toISOString()},now,ledger,dir).name,'Older')
})

test('patch notes distinguish prior work, mixed entries remain, missing evidence never hides changes', t => {
  const dir = mkdtempSync(join(tmpdir(),'coord-patches-'))
  t.after(() => rmSync(dir, { recursive: true, force: true, maxRetries: 4 }))
  const ledger = join(dir,'events.tsv')
  writeFileSync(ledger, plan+'\n')
  const git = (...args) => execFileSync('git', ['-C',dir,...args],{stdio:'pipe'}).toString().trim()
  git('init','-q')
  mkdirSync(join(dir,'src/content/releases'),{recursive:true})
  function save(ref) {
    git('add','src','package.json')
    const commit=git('-c','user.name=Test','-c','user.email=test@example.invalid','-c','commit.gpgsign=false',
      'commit-tree',git('write-tree'),'-m','test')
    git('update-ref','refs/remotes/origin/'+ref,commit)
  }
  const notes = (version,text) => writeFileSync(join(dir,'src/content/releases/'+version+'.md'), '# '+version+'\n'+text+'\n')
  const window = () => landing({tasks:[], modified:now, releaseWindow:reportedWindow(null,now,ledger,dir)},now).plan.notes
  writeFileSync(join(dir,'package.json'),'{"version":"2.3.2"}')
  notes('2.4.1','<!--\nRange: abcdef12 (2.3.0 base) .. 123abcde.\n-->\n## New\n- **Already shipped** [Orders] (#17, #20) Saved together.\n- **Mixed** [Orders] (#20, #22) More options.\n- **New** [Store] (#30) New form.')
  save('coord/release-2.4.1')
  notes('2.3.1','## Fixes\n- **Different name** (#17)')
  save('production')
  assert.equal(window().previous, undefined)
  assert.ok(window().changes.every(c=>!c.earlier))
  notes('2.3.2','## Improvements\n- **Earlier** (#20)')
  save('production')
  assert.equal(window().previous,'2.3.2')
  assert.deepEqual(window().changes.filter(c=>c.earlier).map(c=>c.title),['Already shipped'])
  assert.deepEqual(window().changes.filter(c=>!c.earlier).map(c=>c.detail),['More options.','New form.'])
})

test('only a named prerequisite in the matching plan can report a merge, never verify one', () => {
  const report = releaseReport([plan, wait, eta,
    line(22,'RELEASE','2.4.1 step 1 done: #21 MERGED abcdef12.'),
    line(18,'RELEASE','2.4.1 step 2 done: #99 MERGED abcdef13.'),
    line(16,'RELEASE','2.4.2 step 2 done: #23 MERGED abcdef14.'),
    line(14,'PASS','Release 2.4.1: #23 READY abcdef15.'),
    line(10,'PASS','Release 2.4.1: #21 READY abcdef16.')], now)
  assert.deepEqual(report.merges, {'21':'abcdef12'})
  assert.equal(report.notesHead,'abcdef15')
  assert.equal(report.at,now - 14*60000)
  const planWithReport = {name:'Plan',reason:'Test',source:'Main',updated:new Date(report.at).toISOString(),
    reported:true,gates:[{label:'Merge',pr:21,done:false,reportedMerge:report.merges[21]}],items:[]}
  const view = landing({tasks:[],modified:now,releaseWindow:planWithReport},now)
  assert.equal(view.gates[0].done,false)
  assert.equal(view.delivered,false)
})

test('only a verified merge with a timestamp turns a relative lower bound into Bangkok time', () => {
  const releaseWindow = {name:'Test',reason:'Test',source:'Main',updated:new Date(now).toISOString(),reported:true,
    estimate:'2h after #21 merges',gates:[{label:'Merge',pr:21,done:false}],items:[]}
  const view = (state, clock=now) => landing({releaseWindow,modified:now,tasks:[{id:'W1',title:'Repair',
    prs:[{n:21,state,mergedAt:'2026-01-04T11:15:33Z'}]}]},clock)
  assert.equal(view('merged on branch').production,'2h after #21 merges')
  assert.match(view('merged on main').production,/^0?4 Jan, 20:16 Bangkok$/)
  assert.equal(view('merged on main',now+3600000).production,'Last estimate · 2h after #21 merges')
  assert.equal(view('merged on main').delivered,false)
})
