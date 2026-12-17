import { createHash } from 'node:crypto'
import { artifacts } from './artifacts.mjs'

function format(bytes) {
  if (bytes.subarray(0,8).toString('hex') === '89504e470d0a1a0a') return 'image/png'
  if (bytes.subarray(0,3).toString('hex') === 'ffd8ff') return 'image/jpeg'
  if (/^GIF8[79]a$/.test(bytes.subarray(0,6).toString('latin1'))) return 'image/gif'
  if (bytes.subarray(0,4).toString('latin1') === 'RIFF' && bytes.subarray(8,12).toString('latin1') === 'WEBP')
    return 'image/webp'
}

export function questionImages(source, questions, cached) {
  const next = new Map()
  let left = 16 * 1024 * 1024
  const paths = new Set(artifacts()?.items.filter(f => !f.missing).map(f => f.path))
  for (const [i,q] of questions.entries()) {
    if (q.kind !== 'q' && q.kind !== 'look') continue
    for (const [j,image] of q.images.entries()) {
      const [path,,hash] = source.items[i].imgs[j]
      if (image.id || paths.has('reports/' + path) || !/^[a-f0-9]{64}$/.test(hash)) continue
      if (!Object.hasOwn(source.previews ?? {},hash)) continue
      let file = cached.get(hash)
      const encoded = source.previews?.[hash]
      if (!file && typeof encoded === 'string' && encoded.length <= 16 * 1024 * 1024) {
        const data = Buffer.from(encoded,'base64')
        const type = format(data)
        if (type && createHash('sha256').update(data).digest('hex') === hash) file = {data,type}
      }
      if (!file || (!next.has(hash) && file.data.length > left)) continue
      if (!next.has(hash)) left -= file.data.length
      next.set(hash,file)
      image.id = 'question-' + hash
      image.remote = true
    }
  }
  return next
}
