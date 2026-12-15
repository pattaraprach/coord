import { execFile } from 'node:child_process'
import { readFile, stat } from 'node:fs/promises'
import { join } from 'node:path'
import { promisify } from 'node:util'

const run = promisify(execFile)
const files = ['merge-train.txt', 'merge-held.txt', 'migration-line.txt']
const limit = 128 * 1024
const separator = '\n--coord-section--\n'

async function readQueue(host, dir) {
  if (dir)
    return Promise.all(
      files.map(async (name) => {
        const path = join(dir, name)
        const info = await stat(path)
        if (!info.isFile() || info.size > limit) throw Error('Invalid train file')
        return readFile(path, 'utf8')
      })
    )
  if (!/^[a-zA-Z0-9][a-zA-Z0-9_.-]{0,126}$/.test(host)) throw Error('Invalid host')
  const command =
    'set -e; cd "$HOME/coord-run"; ' +
    files.map((name) => 'cat ' + name).join("; printf '\\n--coord-section--\\n'; ")
  const { stdout } = await run(
    'ssh',
    [
      '-T',
      '-oBatchMode=yes',
      '-oStrictHostKeyChecking=yes',
      '-oConnectTimeout=4',
      '-oClearAllForwardings=yes',
      host,
      command
    ],
    { timeout: 6500, killSignal: 'SIGKILL', maxBuffer: limit }
  )
  return stdout.split(separator)
}

function rows(text, format) {
  return text
    .split(/\r?\n/)
    .filter((line) => line.trim())
    .map((line) => {
      const match = format.exec(line.trim())
      if (!match) throw Error('Unknown merge queue entry')
      return {
        n: Number(match[1]),
        ...(match.groups.head
          ? { head: match.groups.head }
          : match.groups.after
            ? { after: Number(match.groups.after) }
            : {})
      }
    })
}

export function trainReader({ COORD_TRAIN_HOST: host, COORD_TRAIN_DIR: dir } = process.env) {
  if (!host && !dir) return () => null
  let pending,
    expires = 0
  return () => {
    if (Date.now() < expires) return pending
    expires = Date.now() + 60000
    pending = readQueue(host, dir)
      .then((parts) => {
        if (parts.length !== 3 || parts.some((s) => s.length > limit)) throw Error('Incomplete merge queue')
        const queued = /^([1-9]\d{0,9}):(?<head>[a-f0-9]{40})$/
        return {
          at: Date.now(),
          queue: rows(parts[0], queued),
          held: rows(parts[1], queued),
          migrations: rows(parts[2], /^([1-9]\d{0,9})(?:\s+dep=(?<after>[1-9]\d{0,9}))?$/)
        }
      })
      .catch(() => ({ unavailable: true }))
    return pending
  }
}
