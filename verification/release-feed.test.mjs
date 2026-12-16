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
    '# 2.4.1\n<!--\n## Draft\n- **Omitted** (#1)\n-->\n## Fixes\n- **Save orders** [Store] (#41, #42)\n')
  git('add','src')
  const tree=git('write-tree').toString().trim()
  const commit=git('-c','user.name=Test','-c','user.email=test@example.invalid','-c','commit.gpgsign=false',
    'commit-tree',tree,'-m','test').toString().trim()
  git('update-ref','refs/remotes/origin/coord/release-2.4.1',commit)
  const window=reportedWindow(manual,now,ledger,dir)
  assert.equal(manual.name,'Older')
  assert.equal(window.version,'2.4.1')
  assert.deepEqual(window.notes.changes,[{group:'Fixes',title:'Save orders',prs:[41,42]}])
  const view=landing({modified:now,releaseWindow:window,tasks:[{id:'X',prs:[{n:21,state:'merged on main'}]}]},now)
  assert.deepEqual(view.gates.map(g=>g.done),[true,false,false])
  assert.equal(view.delivered,false)
  assert.equal(view.production,'2h after #21 merges')
  assert.deepEqual(reportedWindow(manual,now,undefined,dir),manual)
  assert.equal(reportedWindow(manual,now,ledger,join(dir,'bad')).version,'2.4.1')
  assert.equal(reportedWindow({...manual,updated:new Date(now).toISOString()},now,ledger,dir).name,'Older')
})
