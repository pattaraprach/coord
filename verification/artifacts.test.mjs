import assert from 'node:assert/strict'
import { createHash } from 'node:crypto'
import { mkdirSync, mkdtempSync, rmSync, writeFileSync, symlinkSync, unlinkSync, linkSync } from 'node:fs'
import { tmpdir } from 'node:os'
import { join } from 'node:path'
import test from 'node:test'
import { artifacts, readArtifact } from '../adapters/artifacts.mjs'

function fixture(t) {
  const base = mkdtempSync(join(tmpdir(), 'coord-artifacts-'))
  const env = ['COORD_HANDOFF', 'COORD_REPORTS', 'COORD_BRIEFS']
  const old = env.map((name) => process.env[name])
  for (const name of env) delete process.env[name]
  t.after(() => {
    rmSync(base, { force: true, recursive: true })
    for (const [i, name] of env.entries()) {
      if (old[i] === undefined) delete process.env[name]
      else process.env[name] = old[i]
    }
  })
  assert.equal(artifacts(), undefined)
  for (const name of env) {
    const root = join(base, name)
    mkdirSync(join(root, 'main'), { recursive: true })
    process.env[name] = root
  }
  return {
    base,
    handoff: process.env.COORD_HANDOFF,
    reports: process.env.COORD_REPORTS,
    briefs: process.env.COORD_BRIEFS
  }
}

const sha = (body) => createHash('sha256').update(body).digest('hex')
function questions(reports, entries) {
  writeFileSync(
    join(reports, 'owner-questions.html'),
    '<script>\nconst D=' + JSON.stringify(entries) + ';const S=k=>localStorage.getItem(k);\n</script>'
  )
}

test('owner links carry references and answers, and approvals require a matching file digest', (t) => {
  const { handoff, reports, briefs } = fixture(t)
  const html = '<h1>Preview</h1>'
  const file = join(handoff, 'preview.html')
  writeFileSync(file, html)
  writeFileSync(join(handoff, 'work-plan.html'), '<p>Plan</p>')
  writeFileSync(join(reports, 'main', 'index.html'), '<h1>Mockup</h1>')
  writeFileSync(
    join(briefs, 'main', 'w205.md'),
    '# ERP-42 · W205\n\n## Approved preview\nThe owner approved the interactive preview on the Mac at `' +
      file +
      '`, SHA-256 `' +
      sha(html) +
      '`.'
  )
  questions(reports, [
    {
      ref: 'T1214.2',
      title: 'Choose the direction',
      status: 'answered',
      answer: 'A',
      prs: '41,42',
      body: 'Review main/index.html',
      imgs: [['main/missing.png', 'Missing caption']]
    }
  ])
  const { items, warnings } = artifacts()
  assert.deepEqual(warnings, [])
  assert.equal(items.length, 4)
  const approved = items.find((i) => i.approved)
  assert.deepEqual(approved.refs, ['ERP-42', 'W205'])
  assert.equal(approved.path, 'handoff/preview.html')
  assert.deepEqual(readArtifact(approved.id), { name: 'preview.html', type: 'text/html', data: Buffer.from(html) })
  const mock = items.find((i) => i.path === 'reports/main/index.html')
  assert.deepEqual(mock.refs, ['T1214.2', '#41', '#42'])
  assert.equal(mock.answer, 'A')
  assert.equal(mock.approved, false)
  const missing = items.find((i) => i.missing)
  assert.equal(missing.caption, 'Missing caption')
  assert.equal(readArtifact(missing.id), null)
  writeFileSync(file, '<h1>Changed version</h1>')
  assert.equal(readArtifact(approved.id), null)
  delete process.env.COORD_REPORTS
  const replacement = artifacts().items.find((i) => i.path === approved.path)
  assert.equal(replacement.approved, false)
  assert.notEqual(replacement.id, approved.id)
  assert.equal(readArtifact(approved.id), null)
})

test('a superseded digest, a recommended choice and a folder name cannot grant approval', (t) => {
  const { handoff, reports, briefs } = fixture(t)
  const file = join(handoff, 'w200-mockup.html')
  writeFileSync(file, 'changed')
  writeFileSync(
    join(briefs, 'main', 'w200.md'),
    'The owner approved the preview at `' + file + '`, SHA-256 `' + sha('original') + '`.'
  )
  writeFileSync(join(reports, 'main', 'requests.md'), '## W207 · Preview\n[Chosen mockup](' + file + ')')
  questions(reports, [
    { ref: 'T100.1', status: 'open', answer: 'not decided', rec: 'choose', imgs: [['main/a.png', 'A']] }
  ])
  const { items, warnings } = artifacts()
  assert.ok(warnings.some((w) => w.includes('changed')))
  assert.equal(
    items.some((i) => i.approved || i.answer),
    false
  )
  assert.ok(items.find((i) => i.path.endsWith('w200-mockup.html')).refs.includes('W207'))
})

test('index and reader reject arbitrary file access, symlinks, unsafe extensions, oversized files and stale IDs', (t) => {
  const { base, handoff, reports } = fixture(t)
  const external = join(base, 'private.png')
  writeFileSync(external, 'secret')
  symlinkSync(external, join(handoff, 'link.png'))
  linkSync(external, join(handoff, 'linked.png'))
  symlinkSync(base, join(reports, 'escape'))
  const path = join(handoff, 'real.png')
  writeFileSync(path, Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]))
  writeFileSync(join(handoff, 'large.png'), Buffer.alloc(13 * 1024 * 1024))
  writeFileSync(join(handoff, 'active.svg'), '<svg/>')
  writeFileSync(join(handoff, 'work.html'), 'private dashboard')
  questions(reports, [
    {
      imgs: [
        '../private.png',
        'escape/private.png',
        'file:///private.png',
        'owner-questions.html',
        '%2e%2e/private.png'
      ].map((p) => [p, 'private'])
    }
  ])
  const { items } = artifacts()
  assert.deepEqual(
    items.map((i) => i.path),
    ['handoff/real.png']
  )
  assert.equal(readArtifact(items[0].id).type, 'image/png')
  assert.equal(readArtifact('../private.png'), null)
  assert.equal(readArtifact(sha('handoff/link.png')), null)
  unlinkSync(path)
  symlinkSync(external, path)
  assert.equal(readArtifact(items[0].id), null)
  delete process.env.COORD_HANDOFF
  assert.equal(readArtifact(items[0].id), null)
})

test('malformed owner export cannot execute or disable other valid artifacts', (t) => {
  const { handoff, reports } = fixture(t)
  writeFileSync(join(handoff, 'plan.html'), 'plan')
  writeFileSync(join(reports, 'owner-questions.html'), 'const D=[invalid];const S=1;')
  const { items, warnings } = artifacts()
  assert.deepEqual(
    items.map((i) => i.path),
    ['handoff/plan.html']
  )
  assert.equal(warnings.length, 1)
})

test('a screenshot beside the approved HTML is grouped with the preview but has no approval', (t) => {
  const { handoff, briefs } = fixture(t)
  const file = join(handoff, 'main', 'preview.html')
  const html = '<h1>Demo</h1>'
  writeFileSync(file, html)
  writeFileSync(join(handoff, 'main', 'mobile.png'), 'sample')
  writeFileSync(
    join(briefs, 'main', 'w602.md'),
    '# Design for W602\nThe owner approved `' + file + '`, SHA-256 `' + sha(html) + '`.'
  )
  const { items } = artifacts()
  const image = items.find((item) => item.kind === 'image')
  assert.equal(image.group, 'Design for W602')
  assert.deepEqual(image.refs, ['W602'])
  assert.equal(image.approved, false)
})

test('only exact decision references leave private workboard notes', async (t) => {
  const { base } = fixture(t)
  const { DatabaseSync } = await import('node:sqlite')
  const { fileReferences } = await import('../adapters/workboard.mjs')
  const file = join(base, 'work.sqlite')
  const db = new DatabaseSync(file)
  db.exec("CREATE TABLE notes(task,at,text); INSERT INTO notes VALUES ('W21',1,'private T0302.4 T0302.4'), ('W23',2,'XT0302.4 T0302.7foo')")
  db.close()
  assert.deepEqual(fileReferences(file), { W21: ['T0302.4'] })
})
