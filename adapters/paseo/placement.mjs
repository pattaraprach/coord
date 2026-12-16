import { z } from 'zod'
import { execFile } from 'node:child_process'
import { createInterface } from 'node:readline'
import { promisify } from 'node:util'
import { createHash } from 'node:crypto'
import { isAbsolute, join } from 'node:path'
import { lstatSync, readFileSync, realpathSync, writeFileSync } from 'node:fs'

const exec = promisify(execFile)
const alias = z.string().regex(/^[a-zA-Z0-9][\w.-]{0,62}$/)
const count = z.int().min(0).max(65536)
const busy = z.enum(['CPU busy', 'worker cap', 'RAM below 14', 'disk below 40', 'heavy slots busy'])
const reading = z.union([
  z.strictObject({ reasons: z.tuple([z.literal('capacity unknown')]) }),
  z.strictObject({ active: count, cap: count.positive(), heavy: count, slots: count.positive(), cores: count.positive(),
    reasons: z.array(busy).max(5) })
])
const report = z.record(alias, reading)
const digest = (data) => createHash('sha256').update(data).digest('hex')
const text = z.string().trim().min(1).max(256)
const binding = z.strictObject({
  id: text, request: z.int().positive(), revision: z.int().positive(), repo: text, deliverable: text,
  subject: z.string().regex(/^[a-f0-9]{64}$/), title: z.string().regex(/^[A-Z][A-Z0-9_-]{1,31}[a-z]?$/),
  brief: text, model: z.enum(['gpt-6.2-sol', 'gpt-6.3-astra']), thinking: z.enum(['high', 'medium', 'xhigh'])
})
const policy = z.strictObject({
  project: alias.optional(), proofs: text, jobs: z.array(binding).min(1).max(64)
})
function trusted(path, directory = false) {
  const s = lstatSync(path)
  if (!isAbsolute(path) || realpathSync(path) !== path || s.uid !== process.getuid() ||
      (s.mode & 0o077) || (directory ? !s.isDirectory() : !s.isFile() || s.size > 1024 * 1024 || !s.size))
    throw Error('Use a private, bounded file or proof directory')
}
export function sessionPolicy(file) {
  trusted(file)
  const cfg = policy.parse(JSON.parse(readFileSync(file, 'utf8')))
  trusted(cfg.proofs, true)
  if (new Set(cfg.jobs.map(j => j.id)).size !== cfg.jobs.length ||
      new Set(cfg.jobs.map(j => j.title)).size !== cfg.jobs.length) throw Error('Duplicate session binding')
  return { ...cfg, jobs: cfg.jobs.map(j => ({ ...j, operation: 'session' })) }
}

export async function placement(launcher) {
  if (!isAbsolute(launcher)) throw Error('Use an absolute launcher path')
  const { stdout } = await exec(launcher, ['--capacity-json'], { timeout: 15000, maxBuffer: 65536 })
  return report.parse(JSON.parse(stdout))
}

export function sessionSubject(job, content) {
  return digest(JSON.stringify([job.id, job.request, job.revision, job.repo, job.deliverable,
    job.title, job.model, job.thinking, digest(content)]))
}

export async function startSession(launcher, target, proofs, job, assignment, pickup) {
  trusted(job.brief)
  const content = readFileSync(job.brief)
  if (sessionSubject(job, content) !== assignment.subject) throw Error('Different launch subject')
  const file = join(proofs, assignment.action + '.md')
  writeFileSync(file, content, { mode: 0o600, flag: 'wx', flush: true })
  let output
  try {
    const args = ['--coord-pickup', String(assignment.deadline), '--host', alias.parse(target), '--title', job.title,
      '--brief', file, '--class', 'codex', '--model', job.model, '--thinking', job.thinking]
    const pending = exec(launcher, args, { timeout: 105000, maxBuffer: 65536 })
    const child = pending.child
    child.stdin.on('error', () => child.kill())
    createInterface({ input: child.stdout }).once('line', line => {
      try {
        if (line === 'COORD_READY' && pickup()) return child.stdin.end('START\n')
      } catch {
        child.kill()
      }
      child.stdin.end()
    })
    output = (await pending).stdout
  } catch (err) {
    if (err.code === 3 && err.stdout === 'COORD_REFUSED_BEFORE_PICKUP\n') return { refused: true }
    throw Error('Unconfirmed session')
  }
  const [ready, session, host, provider, ...rest] = output.trim().split(/\s+/)
  if (ready !== 'COORD_READY' || host !== target || provider !== 'codex-m' || rest.length || !z.uuid().safeParse(session).success)
    throw Error('Unknown launcher receipt')
  writeFileSync(file + '.receipt', JSON.stringify({ session, host, provider, action: assignment.action }),
    { mode: 0o600, flag: 'wx', flush: true })
  return { session }
}
