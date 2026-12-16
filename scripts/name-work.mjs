import { readFileSync } from 'node:fs'
import { nameWork } from '../adapters/work-title.mjs'

try {
  if (process.argv.length !== 2) throw Error('name-work.mjs reads a JSON work name from stdin')
  const input = JSON.parse(readFileSync(0, 'utf8'))
  console.log(JSON.stringify(nameWork(input)))
} catch (error) {
  console.error(error instanceof SyntaxError ? 'Expected one JSON work name' : error.message)
  process.exitCode = 1
}
