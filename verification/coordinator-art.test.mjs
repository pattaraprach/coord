import assert from 'node:assert/strict'
import test from 'node:test'
import { createOverlordPlayer } from '../mockup/src/assets/coordinator/orc-overlord-player.mjs'

test('idle pops the current bubble, wakes, and dozes after hover or focus ends', () => {
  const player = createOverlordPlayer(() => {})
  player.advance(450)
  assert.equal(player.getFrame(), 16)
  player.setActive(true)
  assert.equal(player.getFrame(), 28)
  player.advance(470)
  assert.equal(player.getPhase(), 'awake')
  player.setActive(false)
  assert.equal(player.getPhase(), 'doze')
  player.advance(550)
  assert.equal(player.getPhase(), 'idle')
})

test('running completes the clipboard sequence, walks, then returns to work on every loop', () => {
  const player = createOverlordPlayer(() => {})
  player.setState('working')
  const phases = []
  const frames = []
  for (let t = 0; t < 22000; t += 10) {
    if (player.getPhase() !== phases.at(-1)) phases.push(player.getPhase())
    if (player.getFrame() !== frames.at(-1)) frames.push(player.getFrame())
    player.advance(10)
  }
  assert.deepEqual(phases.slice(0, 5), ['working', 'walking', 'working', 'walking', 'working'])
  const walk = frames.indexOf(4)
  assert.deepEqual(frames.slice(walk - 3, walk + 7), [58, 42, 10, 4, 5, 6, 7, 8, 9, 10])
  player.setState('idle')
  assert.equal(player.getFrame(), 14)
})

test('reduced motion keeps a still pose and reacts to focus and status', () => {
  const player = createOverlordPlayer(() => {}, true)
  player.setActive(true)
  assert.equal(player.getFrame(), 0)
  player.setState('working')
  for (let i = 0; i < 20; i++) player.advance(1000)
  assert.equal(player.getFrame(), 10)
  player.setState('idle')
  assert.equal(player.getPhase(), 'awake')
})
