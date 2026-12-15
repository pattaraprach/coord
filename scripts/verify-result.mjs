#!/usr/bin/env node
import { execFileSync } from 'node:child_process'
import { createHash } from 'node:crypto'
import { closeSync, constants, fstatSync, lstatSync, openSync, readSync, realpathSync } from 'node:fs'
import { isAbsolute, join, sep } from 'node:path'
import { fileURLToPath } from 'node:url'
import { isDeepStrictEqual, parseArgs } from 'node:util'
import { privateDirectory } from './board.mjs'

const root = realpathSync(fileURLToPath(new URL('../', import.meta.url)))
const cli = process.env.COORD_BIN ?? join(root, 'target/debug/coord')
const usage =
  'verify-result.mjs <db> <attempt> <absolute-proof-file> [--accept --sha256 <digest> --criteria <JSON-array>]'
process.umask(0o077)

class Refusal extends Error {}
function requireThat(valid, reason) {
  if (!valid) throw new Refusal(reason)
}

function digest(file) {
  const invalid =
    'Choose an owner-controlled regular file outside Coord, up to 64 MiB. Links are not allowed.'
  requireThat(isAbsolute(file), invalid)
  const path = realpathSync(file)
  const named = lstatSync(file, { bigint: true })
  requireThat(
    !path.startsWith(root + sep) &&
      named.isFile() &&
      named.nlink === 1n &&
      named.uid === BigInt(process.getuid()) &&
      !(named.mode & 0o022n) &&
      named.size <= 64n * 1024n * 1024n,
    invalid
  )
  const fd = openSync(path, constants.O_RDONLY | constants.O_NOFOLLOW | constants.O_NONBLOCK)
  try {
    const same = (stat) =>
      stat.dev === named.dev &&
      stat.ino === named.ino &&
      stat.ctimeNs === named.ctimeNs &&
      stat.mtimeNs === named.mtimeNs &&
      stat.size === named.size
    const changed = 'The file changed during verification. Check the intended copy and retry.'
    requireThat(same(fstatSync(fd, { bigint: true })), changed)
    const hash = createHash('sha256')
    const buf = Buffer.alloc(65536)
    let left = Number(named.size)
    while (left) {
      const count = readSync(fd, buf, 0, Math.min(left, buf.length), null)
      requireThat(count > 0, changed)
      hash.update(buf.subarray(0, count))
      left -= count
    }
    requireThat(same(fstatSync(fd, { bigint: true })) && same(lstatSync(file, { bigint: true })), changed)
    return hash.digest('hex')
  } finally {
    closeSync(fd)
  }
}

function call(db, command, data) {
  return JSON.parse(
    execFileSync(cli, [db, command], {
      input: JSON.stringify(data),
      encoding: 'utf8',
      stdio: 'pipe',
      maxBuffer: 8 * 1024 * 1024,
      timeout: 20000,
      env: { ...process.env, COORD_CRASH: '' }
    })
  )
}

function verify() {
  const { values, positionals, tokens } = parseArgs({
    allowPositionals: true,
    tokens: true,
    options: { accept: { type: 'boolean' }, sha256: { type: 'string' }, criteria: { type: 'string' } }
  })
  const [file, number, proof] = positionals
  const attempt = Number(number)
  const accept = values.accept === true
  requireThat(
    positionals.length === 3 &&
      /^[1-9]\d*$/.test(number) &&
      Number.isSafeInteger(attempt) &&
      tokens.filter((t) => t.kind === 'option').length === (accept ? 3 : 0),
    usage
  )
  if (accept) requireThat(/^[a-f0-9]{64}$/.test(values.sha256) && values.criteria, usage)
  const db = realpathSync(file)
  privateDirectory(db)
  const sha256 = digest(proof)
  const { requests } = call(db, 'board')
  const { queue } = call(db, 'dispatch', { kind: 'status' })
  const result = queue.find((row) => row.attempt === attempt)
  requireThat(result?.state === 'result', 'No current result for that attempt.')
  const { id, request, revision, deliverable, generation, environment } = result
  requireThat(
    [request, revision, generation].every(Number.isSafeInteger),
    'The target identifiers are outside the supported range.'
  )
  const current = requests.find((r) => r.id === request && r.revision === revision)
  const target = current?.deliverables.find((d) => d.name === deliverable)
  requireThat(
    current?.status === 'open' && target?.status === 'open',
    'The target is no longer open for review.'
  )
  requireThat(sha256 === result.sha256, 'The supplied file does not match the reported digest.')
  const criteria = target.criteria
  if (accept) {
    requireThat(values.sha256 === sha256, 'The confirmed digest does not match the file.')
    requireThat(
      isDeepStrictEqual(JSON.parse(values.criteria), criteria),
      'Confirm every current criterion in order.'
    )
    const reply = call(db, 'review', {
      kind: 'accept',
      actor: 'owner',
      submission: { attempt, generation },
      request,
      revision,
      deliverable,
      criteria,
      sha256,
      environment
    })
    requireThat(reply.recorded === true, 'Check the owner record before retrying.')
  }
  return {
    id,
    request,
    revision,
    deliverable,
    attempt,
    generation,
    environment,
    sha256,
    criteria,
    matched: true,
    accepted: accept
  }
}

try {
  console.log(JSON.stringify(verify()))
} catch (error) {
  console.error(
    error instanceof Refusal
      ? error.message
      : 'Verification failed. Check local inputs and current owner records.'
  )
  process.exitCode = 1
}
