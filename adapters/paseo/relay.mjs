// Only for grouping the private review queue. A message can imitate a relay header.
export function looksRelayed({ source, text }) {
  if (!source.startsWith('paseo/')) return false
  const body = text.trimStart()
  return /^(?:\[pat-dev jobs: \d+ messages?\]\s+)?--- \[pat-dev \d{8}T\d{6}\]\s+\[[\w-]+\]/.test(body)
    || /^\[(?:runner24-watch|mac-permit|outbox-bridge|coord-followup)\]\s/.test(body)
    || /^\[Coord(?: alpha)? · (?:owner decisions|unresolved handoff|follow-up)\]\s/.test(body)
    || /^\[Coord alpha\] \d+ (?:overdue workboard|work and host) checks\./.test(body)
    || /^<paseo-system(?:\s|>)/.test(body)
}
