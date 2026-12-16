import { createHmac, randomUUID, timingSafeEqual } from 'node:crypto'

const lifetime = 10000

export function reopen(key, port, args) {
  const scope = JSON.stringify([
    'coord-reopen-v1',
    port,
    args,
    process.env.COORD_BIN ?? null,
    process.env.COORD_TRACKER_MAX_AGE,
    process.env.COORD_STATUS_THRESHOLDS,
    process.env.COORD_HANDOFF_AUTO,
    process.env.COORD_TRACKER_REPO,
    process.env.COORD_REPOSITORIES,
    process.env.COORD_TASK_PREFIX,
    process.env.COORD_ISSUE_PREFIX,
    process.env.COORD_ISSUE_PROJECT,
    process.env.COORD_ISSUE_CATALOG,
    process.env.COORD_ISSUE_ORIGIN,
    process.env.COORD_CI_BUDGET,
    process.env.COORD_CI_JOURNAL,
    process.env.COORD_TRAIN_DIR,
    process.env.COORD_TRAIN_HOST,
    process.env.COORD_REPORTS,
    process.env.COORD_HANDOFF,
    process.env.COORD_QUESTIONS_REPO,
    process.env.COORD_QUESTIONS_HOST,
    process.env.COORD_QUESTIONS_UNTIL,
    process.env.COORD_QUESTIONS_LOCAL_AI,
    process.env.COORD_BRIEFS
  ])
  const sign = (direction, nonce) =>
    createHmac('sha256', key).update(scope).update(direction).update(nonce).digest('hex')
  const matches = (given, expected) =>
    typeof given === 'string' &&
    /^[a-f0-9]{64}$/.test(given) &&
    timingSafeEqual(Buffer.from(given), Buffer.from(expected))
  const used = new Set()

  return {
    accept(headers) {
      const nonce = headers['x-coord-nonce']
      if (headers.origin || !/^\d{13}-[a-f0-9-]{36}$/.test(nonce) || used.has(nonce)) return null
      const age = Date.now() - Number(nonce.slice(0, 13))
      if (age < 0 || age >= lifetime || !matches(headers['x-coord-proof'], sign('request', nonce))) return null
      used.add(nonce)
      setTimeout(() => used.delete(nonce), lifetime).unref()
      return sign('response', nonce)
    },

    async request() {
      const nonce = Date.now() + '-' + randomUUID()
      let reply
      try {
        reply = await fetch('http://127.0.0.1:' + port + '/api/reopen', {
          method: 'POST',
          headers: { 'x-coord-nonce': nonce, 'x-coord-proof': sign('request', nonce) },
          redirect: 'error',
          signal: AbortSignal.timeout(2500)
        })
      } catch (error) {
        if (error instanceof TypeError || error.name === 'TimeoutError') return false
        throw error
      }
      await reply.body?.cancel()
      return reply.status === 204 && matches(reply.headers.get('x-coord-proof'), sign('response', nonce))
    }
  }
}
