import assert from 'node:assert/strict'
import test from 'node:test'
import { decisionLayout, reportLine } from '../mockup/src/questions/decision-layout.ts'

test('evidence stays separate from the ask and its hold', () => {
  const result = decisionLayout([
    'Three examples reviewed.',
    'TEST BUILD (sandbox): use the private preview',
    'On hold until you test.',
    "ONE CHOICE: The document repeats the name: 'Visit Main. Visit Main again.'"
  ].join('\n'))
  assert.equal(result.example, 'Visit Main. Visit Main again.')
  assert.equal(result.isLong, true)
  assert.deepEqual(result.report, ['Three examples reviewed.'])
  assert.deepEqual(result.holds, ['On hold until you test.'])
  assert.deepEqual(result.builds, ['TEST BUILD (sandbox): use the private preview'])
})

test('ambiguous and unmarked prompts keep all context without selecting a question', () => {
  const lines = ['Question: Proceed?', 'Question: Release?', 'Check all reports first.']
  assert.deepEqual(decisionLayout(lines.join('\n')).report, lines)
  assert.equal(decisionLayout(lines.join('\n')).prompt, undefined)
  assert.equal(decisionLayout('The regular report.').isLong, false)
})

test('only unambiguous example pairs become before and after rows', () => {
  assert.deepEqual(reportLine("Fixed: 2 bugs. Examples: 'A' now reads 'B'; a toast said 'C', now 'D'."),{
    heading:'Fixed',body:'2 bugs.',changes:[
      {context:'',before:'A',after:'B'}, {context:'a toast said ',before:'C',after:'D'}
    ]
  })
  const body = "2 bugs. Examples: 'A' now reads 'B'; the other is still pending"
  assert.deepEqual(reportLine('Fixed: '+body),{heading:'Fixed',body})
})
