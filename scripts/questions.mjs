import { reviewOutcomes } from './review-outcomes.mjs'
import { transitionPending } from './continuity.mjs'
import { readFileSync } from 'node:fs'
import { nativeSender } from '../adapters/paseo/signal.mjs'
import { notifyChecks } from './check-digest.mjs'
import { approvedQuestions, reviewReports } from './github-review.mjs'
import { answersAt, uuid } from './answer-store.mjs'
import { questionSource, present } from '../adapters/question-source.mjs'
import { withLocalModel } from '../adapters/interpret/decision.mjs'
import { deliver, follow, steer } from './answer-delivery.mjs'

export function questionService(path, io) {
  const store = answersAt(path)
  let items = [],
    approvals = [],
    warning = '',
    checked = 0,
    target = '',
    error = '',
    timer,
    stopped = false,
    job,
    reading,
    delivery,
    requested = false,
    inference
  const attempted = new Set()
  function generate() {
    if (!io.generate || inference || stopped) return
    const generated = store.generatedFor(items.filter(q => !q.external).map(q => q.revision))
    const todo = items
      .filter(
        (q) =>
          q.kind === 'q' &&
          !q.external &&
          q.choices.length > 1 &&
          !generated.has(q.revision) &&
          !attempted.has(q.revision)
      )
      .slice(0, 5)
    if (!todo.length) return
    for (const q of todo) attempted.add(q.revision)
    inference = io
      .generate(async (render) => {
        for (const q of todo) {
          if (stopped) return
          const cards = await render(q)
          if (!stopped) store.save(q.revision, cards, 'Local model')
        }
      })
      .catch(() => console.warn('Decision explanations unavailable. Original choices retained.'))
      .finally(() => {
        inference = null
      })
  }
  function unavailable() {
    error = io.expired?.()
      ? 'Mac trial ended. Sending is disabled.'
      : 'Cannot refresh owner questions. Sending paused.'
  }
  const recipient = () => (stopped || io.expired?.() || io.holding?.() ? '' : io.recipient())
  const route = {
    ...io,
    recipient,
    send(to, text, event) {
      try {
        if (to !== recipient()) throw Error('Recipient changed')
      } catch (cause) {
        throw Object.assign(Error('Recipient unavailable', { cause }), { code: 'COORD_NOT_SENT' })
      }
      return io.send(to, text, event)
    }
  }
  function push() {
    requested = true
    return delivery ??= Promise.resolve().then(async () => {
      try {
        while (requested) {
          requested = false
          try {
            if (target && target === recipient()) await deliver(store, route, target)
          } catch {
            warning = 'Decision delivery interrupted. Check the timeline before retrying.'
          }
        }
      } finally {
        delivery = null
      }
    })
  }
  async function load() {
    try {
      if (io.expired?.()) throw Error('Session ended')
      const source = await io.source({})
      if (!uuid.test(source.target) || source.target !== io.recipient()) throw Error('Coordinator mismatch')
      const questions = source.items.map(present)
      const open = new Set(questions.map(q => q.ref))
      const [verified, outcomes] = await Promise.all([
        io.approvals?.(questions) ?? [],
        reviewOutcomes(store.list(), source.reviews, open, io.mergedReviews)
      ])
      if (source.target !== io.recipient()) throw Error('Coordinator changed during refresh')
      if (stopped || io.expired?.()) return
      if (source.answered) store.observeQuestions(source.answered, [...open], outcomes)
      approvals = verified
      items = questions.filter(q => !verified.some(a => a.ref === q.ref))
      checked = Date.now()
      target = source.target
      error = ''
      if (!stopped) generate()
    } catch {
      unavailable()
    }
  }
  const readSource = () =>
    (reading ??= load().finally(() => {
      reading = null
    }))
  async function sync() {
    try {
      await readSource()
      if (error || stopped) return
      warning = ''
      await push()
      if (target !== recipient()) return
      try {
        await follow(store, route, target)
      } catch {
        warning = 'Follow-up reminder interrupted. Check the timeline for delivery.'
      }
      if (io.checks && target === recipient()) {
        try {
          await notifyChecks(io.checks, target, route.send)
        } catch {
          console.warn('Workboard check notification uncertain. Inspect the check list before retrying.')
        }
      }
    } catch {
      unavailable()
    }
  }
  const refresh = () =>
    (job ??= sync().finally(() => {
      job = null
    }))
  const view = () => {
    const answers = store.list()
    const batches = store.deliveryFor([...new Set(answers.map(a => a.batch))])
    const history = answers.map((a) => {
      const q = a.question
      if (!q.title?.trim() || q.title === a.ref) {
        const selected = q.choices?.find(([key]) => key === a.choice)?.[1]?.trim()
        q.title = selected ? 'Selected · ' + selected : 'Decision ' + a.ref
      }
      return { ...a, notices: batches.get(a.batch).notices }
    })
    const hidden = new Set(history.filter((a) => a.stage !== 'conflict').map((a) => a.ref + '/' + a.revision))
    const visible = items
      .filter((q) => !hidden.has(q.ref + '/' + q.revision))
    const generated = store.generatedFor(visible.filter(q => !q.external).map(q => q.revision))
    const questions = visible.map(q => ({ ...q, comparison: q.external ? undefined : generated.get(q.revision) }))
    return { target, checked, error, warning, questions, approvals, history }
  }
  return {
    start() {
      void refresh()
      timer = setInterval(() => void refresh(), 45000)
      timer.unref()
    },
    async publication() {
      if (reading) await reading
      if (stopped) throw Error('Question service stopped')
      await readSource()
      if (stopped) throw Error('Question service stopped')
      return view()
    },
    async read() {
      if (!checked || Date.now() - checked > 60000) await readSource()
      return view()
    },
    async act(data) {
      if (data.op === 'refresh') {
        await refresh()
        return view()
      }
      if (data.op === 'verify') {
        store.report(data.id, data.ref, 'verified', 'Owner verified the evidence.')
        return view()
      }
      if (data.op !== 'send' || io.expired?.()) throw Error('Unsupported action')
      if (store.replay(data)) return view()
      if (!checked || error) await readSource()
      if (error || !checked || stopped || io.expired?.() || target !== io.recipient()) throw Error('Cannot send')
      store.enqueue(data, items, target)
      void push()
      return view()
    },
    async close() {
      stopped = true
      clearInterval(timer)
      await Promise.all([job, reading, delivery])
      store.close()
    }
  }
}

export function configuredQuestions(db, config) {
  const host = process.env.COORD_QUESTIONS_HOST
  if (!host || !config?.path || process.env.COORD_INTERNAL === '1') return null
  const until = Number(process.env.COORD_QUESTIONS_UNTIL)
  const recipient = () => readFileSync(config.path, 'utf8').trim()
  const expired = () => !!until && Date.now() >= until
  const holding = () => transitionPending(db)
  const sender = process.env.COORD_PASEO_SENDER
  const send = sender
    ? nativeSender({
        db, sender, directory: process.env.COORD_SIGNAL_DIRECTORY, server: config.server, port: config.port ?? 6767, recipient,
        expired: () => expired() || holding()
      })
    : steer
  return questionService(db + '.answers.sqlite', {
    holding,
    source: questionSource(host),
    recipient,
    send,
    review: reviewReports,
    approvals: approvedQuestions,
    checks: process.env.COORD_CHECKS_PUSH === '1' ? db + '.briefings.sqlite' : undefined,
    feedback: '~/Applications/coord-feedback',
    expired,
    generate: process.env.COORD_QUESTIONS_LOCAL_AI === '1' ? withLocalModel : null
  })
}
