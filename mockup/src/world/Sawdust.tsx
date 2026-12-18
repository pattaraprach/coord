import { useRef } from "react";
import { useFrame } from "@react-three/fiber";
import type { AnimationAction, Group, Object3D, Sprite, Texture } from "three";

const dust = [
  { spread: -0.32, rise: 0.13, size: 0.32, alpha: 0.65 },
  { spread: 0.29, rise: 0.12, size: 0.27, alpha: 0.58 },
  { spread: -0.39, rise: 0.17, size: 0.068, alpha: 0.95 },
  { spread: -0.24, rise: 0.24, size: 0.052, alpha: 0.84 },
  { spread: 0.32, rise: 0.18, size: 0.062, alpha: 0.88 },
];

type Props = { bench: Object3D; action: AnimationAction; map: Texture; turn: number };

export function Sawdust({ bench, action, map, turn }: Props) {
  const group = useRef<Group>(null);
  const hits: [number, number][] = bench.userData.impacts;
  useFrame(({ frameloop }) => {
    const cloud = group.current!;
    if (frameloop === "never") return;
    cloud.visible = false;
    if (action.getEffectiveWeight() < 0.98) return;
    for (const [at, strength] of hits) {
      const t = (action.time - at) / 0.4;
      if (t < 0 || t >= 1) continue;
      cloud.visible = true;
      const flight = 1 - (1 - t) ** 3;
      for (const [i, mote] of dust.entries()) {
        const sprite = cloud.children[i] as Sprite;
        const fleck = i >= 2;
        const x = mote.spread * strength * (0.3 + 0.7 * flight);
        const y = mote.rise * strength * (fleck ? 4 * t * (1 - t) : flight);
        const size = mote.size * (fleck ? 1 : 0.48 + flight);
        sprite.position.set(x, y + 0.048, 0.14);
        sprite.scale.set(size, size * (fleck ? 0.81 : 0.65), 1);
        sprite.material.opacity = strength * mote.alpha * (1 - t) ** 1.15;
      }
      break;
    }
  });
  return (
    <group ref={group} position={bench.userData.nail} rotation-y={-turn} visible={false}>
      {dust.map(({ spread }) => (
        <sprite key={spread}>
          <spriteMaterial map={map} color="#fff0cf" transparent depthWrite={false} toneMapped={false} />
        </sprite>
      ))}
    </group>
  );
}
