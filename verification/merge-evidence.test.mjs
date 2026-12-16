import { test } from 'node:test'
import assert from 'node:assert/strict'
import { mkdtempSync, rmSync } from 'node:fs'
import { execFileSync } from 'node:child_process'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import { recoverBases } from '../adapters/merge-evidence.mjs'

test('missing PR bases require the same project, full merge SHA and PR on the first-parent main path', t => {
  const checkout = mkdtempSync(join(tmpdir(),'coord-merge-'))
  t.after(()=>rmSync(checkout,{recursive:true,force:true}))
  const git = (...args) => execFileSync('git',['-C',checkout,'-c','user.name=Test','-c','user.email=test@example.invalid',
    '-c','commit.gpgsign=false',...args],{encoding:'utf8',stdio:'pipe'}).trim()
  git('init','-q')
  git('remote','add','origin','git@github.com:example/team.git')
  const tree = git('write-tree')
  const initial = git('commit-tree',tree,'-m','Initial')
  const other = git('commit-tree',tree,'-p',initial,'-m','Side branch (#12)')
  const direct = git('commit-tree',tree,'-p',initial,'-m','Order changes (#13)')
  const merge = git('commit-tree',tree,'-p',direct,'-p',other,'-m','Merge pull request #14 from example/topic')
  const ref = 'refs/remotes/origin/main'
  git('update-ref',ref,merge)
  const sample = () => [[12,other],[13,direct],[14,merge],[15,direct],[13,direct.slice(0,12)],[14,merge,'topic'],[13,direct,null,'open']]
    .map(([n,merged_sha,base,state])=>({n,merged_sha,base,state:state??'merged'}))
  const prs = sample()
  recoverBases(prs,checkout,'example/different')
  assert.ok(prs.every(p=>!p.recoveredMerge))
  recoverBases(prs,checkout,'example/team')
  assert.deepEqual(prs.filter(p=>p.base==='main').map(p=>p.n),[13,14])
  assert.equal(prs[1].recoveredMerge,direct)
  assert.equal(prs[5].base,'topic')
  git('update-ref',ref,initial)
  const fresh = sample()
  recoverBases(fresh,checkout,'example/team')
  assert.ok(fresh.every(p=>!p.recoveredMerge))
})
