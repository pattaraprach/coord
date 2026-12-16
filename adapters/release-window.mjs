import { lstatSync, readFileSync } from 'node:fs'
import { dirname, join } from 'node:path'

export function releaseWindow(workboard) {
  const path = join(dirname(workboard), 'work-release.json')
  try {
    const info = lstatSync(path, {throwIfNoEntry:false})
    if (!info) return
    if (!info.isFile() || info.size > 32768) throw Error('Invalid release window')
    return JSON.parse(readFileSync(path, 'utf8'))
  } catch {
    return {invalid:true}
  }
}
