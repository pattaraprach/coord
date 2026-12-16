import { watch } from 'node:fs'

// No decision text crosses the stream. Clients re-read the authenticated snapshot.
export function questionEvents(db) {
  const listeners = new Set()
  let timer, watcher
  const wal = db + '.answers.sqlite-wal'
  function notify() {
    if (timer || !listeners.size) return
    timer = setTimeout(() => {
      timer = null
      for (const res of listeners) {
        if (!res.writableNeedDrain) res.write('event: refresh\ndata: 1\n\n')
      }
    }, 80)
  }
  function stop() {
    watcher?.close()
    watcher = null
    clearTimeout(timer)
    timer = null
  }
  function close() {
    stop()
    for (const res of listeners) res.end()
    listeners.clear()
  }
  function listen(res) {
    if (!watcher) {
      try {
        watcher = watch(wal, { persistent: false }, notify)
        watcher.on('error', close)
      } catch {
        res.writeHead(503).end()
        return
      }
    }
    listeners.add(res)
    res.once('close', () => {
      listeners.delete(res)
      if (!listeners.size) stop()
    })
    res.writeHead(200, { 'Content-Type': 'text/event-stream', 'Cache-Control': 'no-store' })
    res.write(': ready\n\n')
  }
  return { listen, close, notify }
}
