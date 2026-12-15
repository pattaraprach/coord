import { looksRelayed } from '../paseo/relay.mjs'

export function eligible(board, source, includeLinked = false) {
  const linked = new Set(board.suggestions.filter(s => s.source === source).flatMap(s => s.evidence.map(e => e.receipt)))
  return board.messages.filter(row => row.source === source && !looksRelayed(row) && (includeLinked || !linked.has(row.id)))
    .map(({ id, text }) => ({ id, text })).reverse()
}

export function sanitize(text) {
  const cleaned = text.replace(/https?:\/\/\S+/gi, '[link]').replace(/\/(?:Users|home|tmp|var|private)\/[^\s)]+/g, '[path]')
  if (/(?:-----BEGIN .*PRIVATE KEY|(?:sk-|ghp_|gho_|github_pat_|xox[baprs]-)[\w-]{10,}|bearer\s+\S+|(?:password|secret|token|api[_ -]?key)\s*[:=]\s*\S+|[A-Za-z0-9+/=_-]{60,})/i.test(cleaned)) return null
  return cleaned
    .replace(/\b[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}\b/gi, '[id]')
    .replace(/[\w.+-]+@[\w.-]+\.\w+/g, '[email]')
}
