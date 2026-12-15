import { DatabaseSync } from 'node:sqlite'
import { looksRelayed } from '../adapters/paseo/relay.mjs'

const common = new Set(
  (
    'this have that what why please about when those the is it of and you to do my your questions answers how ' +
    'on be all in for me from we or us by are with an as work can should was will any would been these has had but so got not ' +
    'they them also where again there more just our at here only their then'
  ).split(' ')
)

function query(text) {
  const words = text.toLowerCase().match(/[\p{L}\d]+/gu) ?? []
  const terms = words.filter((w) => w.length >= 2 && !common.has(w))
  return [...new Set(terms)]
    .slice(0, 64)
    .map((w) => '"' + w + '"')
    .join(' OR ')
}

function rank(messages, topics) {
  const db = new DatabaseSync(':memory:')
  try {
    db.exec("CREATE VIRTUAL TABLE docs USING fts5(body, tokenize='porter unicode61')")
    const insert = db.prepare('INSERT INTO docs(rowid,body) VALUES(?,?)')
    const remove = db.prepare('DELETE FROM docs WHERE rowid=?')
    const search = db.prepare('SELECT rowid FROM docs(?) ORDER BY rank,rowid LIMIT 4')
    const rows = [...Map.groupBy(topics, (t) => t.key)].map(([key, group]) => ({
      key,
      evidence: group.flatMap((t) => t.evidence),
      text: ''
    }))
    const events = rows
      .flatMap((row, index) => row.evidence.map((e) => ({ ...e, index })))
      .sort((a, b) => a.receipt - b.receipt)
    const ranked = {}
    let cursor = 0
    for (const { id, text } of messages) {
      while (cursor < events.length && events[cursor].receipt < id) {
        const { index, quote } = events[cursor++]
        const row = rows[index]
        if (row.text) remove.run(index + 1)
        row.text += ' ' + quote
        insert.run(index + 1, row.text)
      }
      const terms = query(text)
      if (!terms) continue
      const hits = search
        .all(terms)
        .map((r) => rows[r.rowid - 1])
        .filter((row) => !row.evidence.some((e) => e.receipt === id))
        .slice(0, 3)
        .map((row) => row.key)
      if (hits.length) ranked[id] = hits
    }
    return ranked
  } finally {
    db.close()
  }
}

export function relatedTopics(board) {
  const ranked = {}
  const history = (board.history ?? [])
    .filter((h) => h.request != null)
    .map((h) => ({ source: h.source, key: h.request, evidence: [h] }))
  const groups = Map.groupBy([...board.suggestions, ...history], (t) => t.source)
  for (const [source, topics] of groups) {
    const messages = board.messages
      .filter((m) => m.source === source && !looksRelayed(m))
      .sort((a, b) => a.id - b.id)
    Object.assign(ranked, rank(messages, topics))
  }
  return ranked
}
