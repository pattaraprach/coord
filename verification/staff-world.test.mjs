import assert from 'node:assert/strict'
import { readFile } from 'node:fs/promises'
import test from 'node:test'
import { gzipSync } from 'node:zlib'
import { loadModel, cloneStation } from '../mockup/src/world/load-model.ts'
import { skeletalClip } from '../mockup/src/world/skeletal-clip.ts'
import { eagleRoute } from '../mockup/src/world/eagle-route.ts'

const bytes = await readFile(new URL('../mockup/src/world/guild.glb', import.meta.url))
const { scene, animations } = await loadModel(gzipSync(bytes).toString('base64'))

test('the owl alone has the armillary and the jay alone has the bench', () => {
  for (const bird of ['Jay', 'Owl', 'Eagle']) {
    const station = cloneStation(scene, bird)
    for (const prop of ['Desk', 'Scroll', 'InnerRing', 'Meridians']) {
      assert.equal(Boolean(station.getObjectByName(prop)), bird === 'Owl', bird + ' / ' + prop)
    }
    assert.equal(Boolean(station.getObjectByName('Bench')), bird === 'Jay')
    assert.deepEqual(station.children.filter(node => node.isSkinnedMesh).map(node => node.name), [bird])
  }
})

test('patrol turns stay on the vertical axis and an interrupted return starts in the same pose', () => {
  const patrol = animations.find(clip => clip.name === 'eagle-patrol')
  const rotation = patrol.tracks.find(track => track.name === 'Root.quaternion')
  const position = patrol.tracks.find(track => track.name === 'Root.position')
  for (let i = 0; i < rotation.times.length; i++) {
    const [x, y, z, w] = rotation.values.subarray(4*i, 4*i + 4)
    assert.ok(Math.abs(x) + Math.abs(z) < 1e-6)
    if (i % 17 !== 0) continue
    const point = position.values.subarray(3*i, 3*i + 3)
    const route = eagleRoute(0.74, { yaw: 2 * Math.atan2(y, w), distance: Math.sign(point[2]) * Math.hypot(...point) })
    const angle = route.keys.Root[0][1]
    assert.ok(Math.abs(y * Math.sin(angle/2) + w * Math.cos(angle/2)) > 0.999999)
    assert.ok(route.keys['Root.position'][0].every((v, j) => Math.abs(v - point[j]) < 1e-6))
  }
})

test('each worker has four valid action clips and the blocked jay blinks', () => {
  for (const bird of ['jay', 'owl', 'eagle']) {
    for (const action of ['working', 'blocked', 'completed', 'idle']) {
      const name = bird + '-' + action
      assert.ok(animations.find(clip => clip.name === name)?.validate(), name)
    }
  }
  const blocked = animations.find(clip => clip.name === 'jay-blocked')
  const eyes = blocked.tracks.find(track => track.name === 'JayEyes.scale')
  assert.ok(Math.min(...eyes.values) < 0.15)
  assert.equal(eyes.values.at(-2), 1)
})

test('constant position and rotation tracks start at zero', () => {
  const clip = skeletalClip('still', 1, { Root: [[0, 0, 0]], 'Root.position': [[0, 1, 0]], EagleArm: [0.1] })
  for (const track of clip.tracks) assert.deepEqual([...track.times], [0])
  assert.ok(clip.validate())
})
