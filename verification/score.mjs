function labels(items, ids) {
  const kinds = new Map(ids.map(id => [id, new Set()]))
  const pairs = new Set()
  for (const { kind, evidence } of items) {
    const refs = [...new Set(evidence.map(e => e.receipt))].filter(id => kinds.has(id))
    for (const id of refs) {
      kinds.get(id).add(kind)
      for (const other of refs) if (id < other) pairs.add(id + ':' + other)
    }
  }
  return { kinds, pairs }
}

export function score(ids, reference, predicted) {
  const prior = labels(reference, ids)
  const observed = labels(predicted, ids)
  let same = 0
  let decisionAsRequest = 0
  for (const [id, kinds] of prior.kinds) {
    const result = observed.kinds.get(id)
    if (kinds.size === result.size && kinds.isSubsetOf(result)) same++
    if (kinds.has('decision') && !kinds.has('request') && result.has('request')) decisionAsRequest++
  }
  return {
    covered: ids.length, same, decisionAsRequest,
    expectedPairs: prior.pairs.size, groupedPairs: observed.pairs.size,
    sharedPairs: prior.pairs.intersection(observed.pairs).size
  }
}
