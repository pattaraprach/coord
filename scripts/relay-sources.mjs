import { execFile } from 'node:child_process'
import { promisify } from 'node:util'
import { join } from 'node:path'
import { readFileSync, lstatSync, chmodSync } from 'node:fs'
import { sample } from './host-observer.mjs'
import { fingerprint } from '../adapters/ledger.mjs'

const exec = promisify(execFile)

function snapshot(path) {
  const info = lstatSync(path)
  if (!info.isFile() || !info.size || info.size > 64 * 1024 * 1024) throw Error('Invalid ledger size or type')
  const data = readFileSync(path)
  const after = lstatSync(path)
  if (info.ino !== after.ino || info.mtimeMs !== after.mtimeMs || data.length !== info.size ||
      data.at(-1) !== 10 || data.includes(0)) throw Error('Incomplete ledger')
  const body = new TextDecoder('utf-8', { fatal: true }).decode(data)
  if (!body.includes('\t') || !body.includes('->')) throw Error('Unrecognized ledger')
  return { body, hash: fingerprint(data) }
}

export async function sources(folder, hosts, local, routes) {
  const read = async (host, jump) => {
    const path = join(folder, host + '.tsv')
    const ssh = 'ssh -T -oBatchMode=yes -oStrictHostKeyChecking=yes -oConnectTimeout=4'
    await exec('rsync', [
      '-ct', '--timeout=12', '-e', jump ? ssh + ' -J ' + jump : ssh, host + ':coord/waiting.tsv', path
    ], { timeout: 17000, killSignal: 'SIGKILL', maxBuffer: 8192 })
    chmodSync(path, 0o600)
    return snapshot(path)
  }
  return Promise.all([...hosts, 'local'].map(async (host) => {
    try {
      const value = host === 'local' ? snapshot(local) : await sample(host, routes, read)
      return { host, ...value }
    } catch {
      return { host, failed: true }
    }
  }))
}
