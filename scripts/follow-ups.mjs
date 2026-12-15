import { looksRelayed } from '../adapters/paseo/relay.mjs'

function identifiers(text) {
  return new Set(text.toUpperCase().match(/(?<![\w/])(?:W\d+|[A-Z]{2,8}-\d+|#\d+|ADR[ -]?\d+)\b/g) ?? [])
}

function phrases(text) {
  const clean = text
    .toLowerCase()
    .replace(/https?:\/\/\S+/g, '')
    .replace(/^answers to your questions:/, '')
  const words = clean.match(/\p{L}[\p{L}\d]*/gu) ?? []
  const result = new Set()
  for (const [i, word] of words.entries()) {
    if (['summary', 'release'].includes(word)) result.add(word)
    if (i && /^(?:[\p{L}\d]{4,}|ci|uat)$/u.test(word) && words[i - 1].length >= 4) {
      const pair = words[i - 1] + ' ' + word
      if (
        !/\b(?:your|with|when|this|that|have|what|from|they|there|will|work|should|which|about|would|please|after|before|where|need|question|questions|answers|until|tomorrow|sure|make)\b/.test(
          pair
        )
      )
        result.add(pair)
    }
  }
  return result
}

function add(index, key, topic) {
  if (!index.has(key)) index.set(key, new Set())
  index.get(key).add(topic)
}

function unique(index, tokens) {
  const choices = new Set()
  const reasons = []
  for (const token of tokens) {
    const topics = index.get(token)
    if (!topics) continue
    for (const topic of topics) choices.add(topic)
    reasons.push(token)
  }
  if (choices.size === 1) return { topic: [...choices][0], reason: reasons.slice(0, 2).join(', ') }
}

export function followUps(board, tasks = []) {
  const results = []
  const byTask = new Map(tasks.map((task) => [task.id, task.prs]))
  const history = (board.history ?? [])
    .filter((h) => h.request !== null)
    .map((h) => ({
      source: h.source,
      key: h.request,
      related: h.related ?? [],
      evidence: [h]
    }))
  for (const [source, topics] of Map.groupBy([...board.suggestions, ...history], (t) => t.source)) {
    const ids = new Map()
    const wording = new Map()
    const events = topics
      .flatMap((t) => t.evidence.map((e) => ({ ...e, t })))
      .sort((a, b) => a.receipt - b.receipt)
    const linked = new Set(events.map((e) => e.receipt))
    const first = new Set(topics.map((t) => Math.min(...t.evidence.map((e) => e.receipt))))
    let cursor = 0
    const messages = board.messages
      .filter((m) => m.source === source && !looksRelayed(m))
      .sort((a, b) => a.id - b.id)
    for (const message of messages) {
      while (cursor < events.length && events[cursor].receipt < message.id) {
        const { t, quote } = events[cursor++]
        for (const id of t.related) {
          add(ids, id, t.key)
          for (const pr of byTask.get(id) ?? []) add(ids, '#' + pr.n, t.key)
        }
        for (const id of identifiers(quote)) add(ids, id, t.key)
        for (const pair of phrases(quote)) add(wording, pair, t.key)
      }
      if (linked.has(message.id) && !first.has(message.id)) continue
      const keys = identifiers(message.text)
      const match = keys.size ? unique(ids, keys) : unique(wording, phrases(message.text))
      if (
        match &&
        !topics.some((t) => t.key === match.topic && t.evidence.some((e) => e.receipt === message.id))
      ) {
        results.push({ receipt: message.id, ...match })
      }
    }
  }
  return results
}
