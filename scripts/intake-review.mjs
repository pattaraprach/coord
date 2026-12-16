import { sanitize } from '../adapters/interpret/input.mjs'
import { looksRelayed } from '../adapters/paseo/relay.mjs'
import { issueIdPattern, referencePattern, taskIdPattern } from '../adapters/identifiers.mjs'

function pullLink(url) {
  const match = /^https:\/\/github\.com\/([\w.-]+\/[\w.-]+)\/pull\/([1-9]\d{0,9})(?:\/files)?\/?$/i.exec(url)
  if (match && match[1].toLowerCase() === process.env.COORD_TRACKER_REPO?.toLowerCase())
    return Number(match[2])
}

function references(text) {
  const body = text.slice(0,8192).replace(/https?:\/\/\S+/gi, url => {
    const n = pullLink(url)
    return n ? ' #' + n + ' ' : ' '
  }).toUpperCase()
  const refs = new Set()
  for (const match of body.matchAll(referencePattern())) {
    refs.add(match[0])
    const tail = body.slice(match.index + match[0].length)
    if (tail.startsWith('/')) {
      for (const part of tail.slice(1).split('/')) {
        const id = part.match(referencePattern())?.[0]
        if (!id || !part.startsWith(id)) break
        refs.add(id)
        if (part !== id) break
      }
    }
  }
  return [...refs]
}

export function requestedTasks(messages) {
  const related = new Set()
  const referencesToFind = new Set()
  for (const message of messages) {
    if (looksRelayed(message)) continue
    const taskId = taskIdPattern()
    for (const ref of references(message.text)) {
      if (taskId.test(ref)) related.add(ref)
      else referencesToFind.add(ref)
    }
  }
  return { related: [...related], references: [...referencesToFind] }
}

function taskIndex(tasks) {
  const index = new Map()
  function add(ref, id) {
    if (!index.has(ref)) index.set(ref, new Set())
    index.get(ref).add(id)
  }
  for (const task of tasks ?? []) {
    if (task.state === 'missing' || !taskIdPattern().test(task.id)) continue
    add(task.id, task.id)
    for (const pr of task.prs ?? []) add('#' + pr.n, task.id)
    const issueId = issueIdPattern()
    for (const ref of references(task.title ?? '')) if (issueId.test(ref)) add(ref, task.id)
  }
  return index
}

export function workReferences(snapshot, tasks) {
  const index = taskIndex(tasks)
  const receipts = new Map()
  const link = (id, receipt) => {
    if (!receipts.has(id)) receipts.set(id, new Set())
    receipts.get(id).add(receipt)
  }
  const pending = new Set()
  for (const message of snapshot.messages) {
    if (looksRelayed(message)) continue
    pending.add(message.id)
    for (const ref of references(message.text)) {
      const matches = index.get(ref)
      if (matches?.size === 1) link([...matches][0], message.id)
    }
  }
  for (const suggestion of snapshot.suggestions) {
    for (const id of suggestion.related ?? []) {
      if (!index.get(id)?.has(id)) continue
      for (const {receipt} of suggestion.evidence) if (pending.has(receipt)) link(id,receipt)
    }
  }
  return Object.fromEntries([...receipts].map(([id,values])=>[id,[...values].sort((a,b)=>b-a)]))
}

function simpleKind(text) {
  if (
    text.length > 400 ||
    !sanitize(text) ||
    /https?:\/\/|[<>`"“”]|\b(?:if|unless|or|maybe|instead|not|never|except|without|cancel|undo|approve|reject|revoke|deploy|merge|publish|delete|stop|pause)\b/i.test(
      text
    )
  )
    return
  if (/^(?:who|what|when|where|why|how|which|is|are|has|have|does|did)\s+\S[^?]+\?$/i.test(text))
    return 'question'
  if (/^should we [a-z]+ [a-z0-9][a-z0-9 -]*\??$/i.test(text) &&
      !/\b(?:this|that|it|those|these|again|more)\b/i.test(text))
    return 'question'
  const imperative = text.replace(/^(?:can|could|would) you (.+)\?$/i, '$1')
  if (
    /^(?:please\s+)?(?:add|build|check|compare|create|design|evaluate|explain|fix|implement|investigate|measure|prepare|review|run|show|summarize|test|update|write)\s+\S[^?]+$/i.test(
      imperative
    ) &&
    !/^(?:please\s+)?\w+\s+(?:this|it|that|again|these|those|more)[.!]?$/i.test(imperative)
  )
    return 'request'
}

function covers(text, quotes) {
  if (!quotes) return false
  if (quotes.includes(text)) return true
  const spans = []
  for (const quote of quotes) {
    const start = text.indexOf(quote)
    if (start < 0 || !quote.trim() || start !== text.lastIndexOf(quote)) continue
    spans.push([start, start + quote.length])
  }
  let end = 0
  for (const [start, through] of spans.sort((a, b) => a[0] - b[0])) {
    if (start > end && text.slice(end, start).trim()) return false
    end = Math.max(end, through)
  }
  return end > 0 && !text.slice(end).trim()
}

function renderDiagnostic(text) {
  const lines = text.split(/\r?\n/).filter(Boolean)
  if (lines.shift() !== '[genui] Your last reply has ```ui blocks the user sees as errors:' ||
      lines.pop() !== 'Send the corrected blocks only, using components from the Inline UI reference. Do not explain the fix.') return false
  if (lines.shift() !== 'Block 1:' || lines.shift() !== 'The block does not compile:') return false
  return lines.length > 0 && lines.every(line =>
    /^\d+:\d+ error: (?:unexpected character `.`|expected (?:a new line or `;` after the statement|`,` or `\]` to close `\[` from \d+:\d+), found `[^`\r\n]{1,60}`(?:; wrap multi-line expressions in brackets)?)$/.test(line))
}

function classify(message, quotes, touched, link, index, firstLink) {
  const receipt = message.id
  const related = []
  const row = (reason, action) => ({ receipt, reason, action, related })
  if (looksRelayed(message)) return row('relay', 'Check the sender before treating this report as an ask.')
  if (message.reviewed || touched)
    return row('review', 'Review the remaining passage without changing earlier decisions.')
  if (covers(message.text, quotes)) return
  const text = message.text.trim()
  if (text.length > 8192)
    return row('review', 'Check the complete message in sections before grouping outcomes.')
  if (/^\/(?:compound-engineering:)?ce-handoff(?: resume \/tmp\/compound-engineering-\d+\/ce-handoff\/(?:[\w.-]+\/)*[\w.-]+\.md)?$/.test(text))
    return row('context', 'Handoff command. Check the session before inferring any work.')
  if (!quotes && renderDiagnostic(text))
    return row('context', 'Inline UI compilation diagnostic. The original response may need repair.')
  const refs = references(text)
  const missing = []
  for (const ref of refs) {
    const matches = index.get(ref)
    if (!matches) missing.push(ref)
    else for (const id of matches) if (!related.includes(id)) related.push(id)
  }
  if (quotes) return row('review', 'Check the words outside the quoted passage for another ask.')
  if (!link && firstLink !== undefined && firstLink < receipt)
    return row('context', 'Repeated link from #' + firstLink + '. Check the earlier message for context.')
  if (!link && !refs.length) {
    if (
      /^\[genui\] Your last reply has ```ui blocks the user sees as errors:\s*Block \d+: The block does not [^.!?,;\r\n]+\.?$/.test(text) &&
      !/\b(?:and|also|then|please|fix|check|review)\b/i.test(text)
    )
      return row('context', 'GenUI rendering error. Check the original response for the affected content.')
  }
  if (
    /^(?:(?:yes|ok(?:ay)?)[, ]+)?(?:please\s+)?(?:stop|pause|hold|cancel|undo|revoke|instead|do not|don[’']t|continue|keep going|use|switch to|change)\b/i.test(text)
  )
    return row('steering', 'Check which earlier request this changes before acting.')
  if (/^(?:please\s+)?(?:yes|ok(?:ay)?|go ahead|go(?=[!.]?$)|proceed|approved?|i approve|looks good|do it)\b/i.test(text))
    return row('approval', 'Confirm the intended action, scope and version. This reply grants no authority.')
  if (
    related.length > 1 ||
    (refs.length > 1 && text.includes('/')) ||
    (refs.length > 1 && missing.length) ||
    /[;\n]|[.?!,]\s+\S|\b(?:and|also|then|plus)\b|\s[&+]\s/i.test(text)
  ) {
    return row('multiple', 'Check each outcome separately and keep any prerequisites.')
  }
  if (
    /\b(?:proof|evidence|screenshots?|benchmarks?|reports?|results?)\b/i.test(text) &&
    /\b(?:missing|lost|where|awaiting|need|still|no)\b/i.test(text)
  ) {
    return row('missing_evidence', 'Find the requested result and check it against the original ask.')
  }
  if (link)
    return {
      ...row(
        'follow_up',
        link.topicSource
          ? 'Compare the earlier session before deciding if this changes the request.'
          : 'Compare the earlier topic and choose whether to attach this message.'
      ),
      topic: String(link.topic)
    }
  if (missing.length)
    return row(
      'missing_evidence',
      'Check ' + missing[0].slice(0, 30) + ' against the tracker before linking.'
    )
  const kind = simpleKind(text)
  if (!kind) return row('ambiguous', 'Check the surrounding conversation before deciding what was requested.')
  const review = related.length
    ? row('matched', 'Confirm the proposed link to ' + related[0] + '.')
    : row('review', 'Check the requested outcome against the original wording.')
  return {
    ...review,
    draft: {
      key: 'local-' + receipt,
      revision: 1,
      kind,
      title: text,
      outcomes: [text],
      related,
      evidence: [{ receipt, quote: message.text, role: 'ask' }]
    }
  }
}

export function candidateFor(snapshot, tasks) {
  const index = taskIndex(tasks)
  const dropped = new Set(tasks?.filter(t => t.state === 'dropped').map(t => t.id))
  const messages = new Map((snapshot.messages ?? []).map(m => [m.id, m]))
  const used = new Set((snapshot.history ?? []).map(h => h.receipt))
  const claims = new Set()
  for (const item of snapshot.suggestions ?? []) {
    for (const {receipt} of item.evidence ?? []) {
      if (claims.has(receipt)) used.add(receipt)
      claims.add(receipt)
    }
  }
  return item => {
    if (item.related.length || item.evidence.length !== 1) return
    const evidence = item.evidence[0]
    const message = messages.get(evidence.receipt)
    if (!message || used.has(evidence.receipt) || message.source !== item.source || message.text !== evidence.quote ||
        (evidence.role && evidence.role !== 'ask')) return
    const proposal = classify(message, null, false, null, index)
    if (proposal?.draft?.kind === 'request' && proposal.related.length === 1 && !dropped.has(proposal.related[0]))
      return proposal.related[0]
  }
}

function compareReferences(row, message, tasks) {
  if (row.related.length !== 1 || row.draft || ['review', 'context', 'relay'].includes(row.reason)) return
  const task = tasks.get(row.related[0])
  if (task?.state === 'dropped') {
    row.action = task.id + ' was dropped. Check for a replacement before acting. ' + row.action
    return
  }
  if (!task) return
  const text = message.text.trim()
  const link = pullLink(text)
  const matches = (task.prs ?? []).filter(p => p.n === link)
  if (matches.length === 1 && row.reason === 'ambiguous' && ['done', 'merged', 'live'].includes(task.state)) {
    const [pr] = matches
    const sha = pr.mergedSha ?? pr.recoveredMerge
    if (pr.rawState === 'merged' && pr.base === 'main' && /^[a-f0-9]{40}$/i.test(sha)) {
      row.reason = 'context'
      row.action = 'PR link only. #' + link + ' merged on main at ' + sha.slice(0, 8) + ' for ' + task.id + '.'
      return
    }
  }
  if (['done', 'merged', 'live'].includes(task.state))
    row.action = task.id + ' is marked ' + task.state + '. Check for a new request. ' + row.action
}

export function reviewQueue(snapshot, tasks, links = [], plan) {
  const index = taskIndex(tasks)
  const work = new Map(tasks?.map(task => [task.id, task]))
  const messages = new Map(snapshot.messages.map(m => [m.id, m]))
  const hints = contextHints(work, plan)
  const touched = new Set(snapshot.history.map((h) => h.receipt))
  const follow = new Map(links.map((link) => [link.receipt, link]))
  const quotes = new Map()
  const earliest = new Map()
  const key = (source, value) => JSON.stringify([source, value])
  function remember(source, { receipt, quote }, related = []) {
    const exact = quote.length <= 400 ? [quote.trim().toLowerCase()] : []
    for (const value of [...exact, ...related, ...references(quote)]) {
      const name = key(source, value)
      if (!earliest.has(name) || receipt < earliest.get(name)) earliest.set(name, receipt)
    }
  }
  for (const h of snapshot.history) if (h.request != null) remember(h.source, h, h.related)
  for (const item of snapshot.suggestions) {
    for (const e of item.evidence) {
      remember(item.source, e, item.related)
      if (!quotes.has(e.receipt)) quotes.set(e.receipt, [])
      quotes.get(e.receipt).push(e.quote)
    }
  }
  const rows = []
  const firstLinks = new Map()
  for (const { id, source, text } of snapshot.messages) {
    const url = text.trim()
    if (url.length > 8192 || !/^https?:\/\/\S+$/i.test(url)) continue
    const name = key(source, url)
    firstLinks.set(name, Math.min(id, firstLinks.get(name) ?? id))
  }
  for (const message of snapshot.messages) {
    const id = message.id
    const firstLink = firstLinks.get(key(message.source, message.text.trim()))
    const row = classify(message, quotes.get(id), touched.has(id), follow.get(id), index, firstLink)
    if (!row) continue
    compareReferences(row, message, work)
    if (!row.draft) advise(row, message, messages.get(id - 1), hints, work, index)
    if (
      row.draft &&
      [row.draft.title.toLowerCase(), ...row.related].some(
        (value) => earliest.get(key(message.source, value)) < id
      )
    ) {
      rows.push({
        receipt: id,
        related: row.related,
        reason: 'ambiguous',
        action: 'Compare the earlier references before starting a separate request.'
      })
    } else rows.push(row)
  }
  return rows
}

function contextHints(tasks, plan) {
  const hints = []
  function add(task, literal, reason) {
    const pattern = new RegExp('(?<![\\p{L}\\p{N}_-])' + RegExp.escape(literal) + '(?![\\p{L}\\p{N}_-]|\\.\\d)', 'iu')
    hints.push({ id: task.id, pattern, reason })
  }
  for (const task of tasks.values()) {
    const agent = task.agent
    if (agent?.status === 'running' && ['building','review','waiting-worker'].includes(task.state) &&
        /^[a-z][a-z0-9_-]{2,47}$/i.test(agent.label) && /\d/.test(agent.label))
      add(task, agent.label, 'running worker')
  }
  if (Array.isArray(plan?.trains) && !plan.invalid && !plan.overlap) {
    for (const train of plan.trains) {
      const task = tasks.get(train?.id)
      const title = typeof train?.title === 'string' && train.title.trim()
      if (title && task?.title === title && title.length >= 7 && title.length <= 150 &&
          /[\p{L}\p{N}]\s+[\p{L}\p{N}]/u.test(title)) add(task, title, 'feature train')
    }
  }
  return hints
}

function advise(row, message, previous, hints, tasks, index) {
  if (!['ambiguous', 'multiple'].includes(row.reason) || row.related.length) return
  const text = message.text.trim()
  if (sanitize(text) !== text || /[<>`"“”]/.test(text) || references(text).length) return
  const shortStatus = /^(?:status|eta|progress|how long|is it ready|is it done|what about (?:it|that one))\?$/i.test(text)
  if (row.reason === 'ambiguous') {
    if (/^(?:merged|deployed|finished|done|blocked)\.?$/i.test(text)) {
      row.reason = 'update'
      row.action = 'Check the reported state and version. A status alone does not prove the outcome.'
      return
    }
    if (shortStatus || (/^(?:what|where|when|why|how|is|are|has|have|did|does) [^?!;\n]+\?$/i.test(text) &&
        /\b(?:progress|eta|status|stalled|stuck|late|delayed|blocked|waiting|pending|ready|finished|remaining|merged|deployed)\b/i.test(text) &&
        !/\b(?:please|or|if|fix|change|approve|reject|merge|deploy|stop|ship|start|hold)\b/i.test(text))) {
      row.reason = 'status'
      row.action = 'Answer from current evidence. This question grants no authority.'
    }
  }
  const found = new Map()
  for (const { id, pattern, reason } of hints) if (pattern.test(text)) found.set(id, reason)
  if (shortStatus && previous?.source && previous.source === message.source && !looksRelayed(previous)) {
    const prior = previous.text.trim()
    const [ref, other] = references(prior)
    if (ref && !other && (prior.toUpperCase() === ref || pullLink(prior)))
      for (const id of index.get(ref) ?? []) found.set(id, 'previous message #' + previous.id)
  }
  if (found.size !== 1) return
  const [[id, reason]] = found
  if (!taskIdPattern().test(id) || ['missing', 'dropped'].includes(tasks.get(id)?.state)) return
  row.candidate = id
  row.action = 'Possible ' + id + ' (' + reason + '). ' + row.action
}

export function intakeReview(snapshot, tasks, links, plan) {
  return reviewQueue(snapshot, tasks, links, plan).map(({ draft, ...review }) => review)
}
