import { use, useEffect, useMemo, useRef } from "react";
import { useFrame } from "@react-three/fiber";
import { AnimationMixer, Group, SkinnedMesh, type Texture, type AnimationClip, type Mesh } from "three";
import { clone } from "three/addons/utils/SkeletonUtils.js";
import { visits, roofY } from "./visits";
import { guild } from "./guild";
import { loadModel } from "./load-model";

let flock: ReturnType<typeof loadModel> | undefined;
const clamp = (x: number) => Math.min(1, Math.max(0, x));
const ease = (x: number) => x * x * (3 - 2 * x);

const dip = (time: number) => Math.sin(Math.PI * clamp(time / 0.22)) ** 2;

function visitor(scene: Group, clips: AnimationClip[]) {
  const object = clone(scene);
  const mixer = new AnimationMixer(object);
  const action = (name: string) => mixer.clipAction(clips.find((c) => c.name === name)!).play();
  object.visible = false;
  return {
    object,
    mixer,
    flight: action("Flight"),
    glide: action("Glide"),
    flare: action("Flare"),
    chirp: action("Chirp"),
    listen: action("Listen"),
    jump: action("Hop"),
    moving: true,
  };
}

export function Swallows({
  animate,
  tilt,
  shade,
  swallowSeq,
}: {
  animate: boolean;
  tilt: number;
  shade: Texture;
  swallowSeq?: number;
}) {
  const shadows = useRef<(Mesh | null)[]>([]);
  const { scene, animations } = use((flock ??= loadModel(guild.swallow)));
  const birds = useMemo(() => Array.from({ length: 3 }, () => visitor(scene, animations)), [scene, animations]);
  const clock = useRef(0);
  const schedule = useRef<ReturnType<typeof visits> | null>(null);
  const lastSwallowSeq = useRef(swallowSeq ?? 0);
  const lastTriggeredAt = useRef(0);
  useEffect(() => {
    if (swallowSeq === undefined) return;
    if (swallowSeq < lastSwallowSeq.current) {
      lastSwallowSeq.current = swallowSeq;
      return;
    }
    if (swallowSeq > lastSwallowSeq.current) {
      lastSwallowSeq.current = swallowSeq;
      const now = Date.now();
      if (animate && now - lastTriggeredAt.current >= 4000) {
        lastTriggeredAt.current = now;
        clock.current = 0;
        schedule.current = visits(true);
      }
    }
  }, [animate, swallowSeq]);
  useEffect(
    () => () => {
      for (const { object, mixer } of birds) {
        mixer.stopAllAction();
        mixer.uncacheRoot(object);
        (object.getObjectByName("Swallow") as SkinnedMesh).skeleton.dispose();
      }
    },
    [birds],
  );
  useFrame(({ viewport: { width, height }, frameloop }, delta) => {
    if (frameloop === "never") return;
    if (animate) clock.current += Math.min(delta, 0.08);
    const t = clock.current;
    const plan = (schedule.current ??= visits(true));
    const paintedWidth = width / height <= 1.4 ? (height * 1671) / 941 : width;
    for (let i = 0; i < birds.length; i++) {
      const bird = birds[i];
      const { object, flight, glide, flare, chirp, listen, jump, mixer } = bird;
      const b = plan.birds[i];
      const incoming = animate && t < b.landing + 0.2;
      const leaving = animate && t > b.departure;
      const progress = incoming ? Math.max(0, b.landing - t) / b.approach : leaving ? (t - b.departure) / b.away : 0;
      const shadow = shadows.current[i]!;
      shadow.visible = progress < 0.06;
      object.visible = progress < 1;
      if (!object.visible) continue;
      const hop = animate ? clamp((t - b.hop) / 0.36) : 0;
      const lift = 4 * hop * (1 - hop);
      let face = b.face;
      if (animate && i === 1) {
        for (const turn of plan.turns) {
          if (turn.at > t) break;
          face += (turn.face - face) * ease(clamp((t - turn.at) / 0.36));
        }
      }
      if (animate) face += (b.exit - face) * ease(clamp((t - b.departure + 0.71) / 0.44));
      const perch = b.perch + (1 - i) * ease(hop) * 10;
      const side = incoming ? b.entry : b.exit;
      const wing = animate ? ease(clamp(incoming ? (b.landing + 0.2 - t) / 0.25 : (t - b.departure + 0.18) / 0.21)) : 0;
      const brake = ease(clamp(incoming ? (t - b.landing + 0.32) / 0.25 : (b.departure + 0.19 - t) / 0.19));
      const travel = (1.18 * progress * progress) / (progress + 0.18);
      const x = (perch / 1671 - 0.5) * paintedWidth;
      const lateral = side * width * 0.59;
      const rise = (roofY(perch) - (side < 0 ? 122 : 138)) * (1 - (1 - progress) ** 4);
      const arc = b.arc * Math.sin(progress * Math.PI * 2.2) * (1 - progress) * 0.55;
      const y = roofY(perch) - lift * (i === 1 ? 17 : 23) - rise - arc;
      object.position.set(x + (lateral - x) * travel, ((0.5 - y / 941) * height) / Math.cos(tilt), 0);
      const facing = incoming ? -side : side;
      const turn = ease(clamp(progress * 5));
      const yaw = face * 1.07 + (facing * 1.44 - face * 1.07) * turn;
      const pitch =
        wing * (incoming ? -0.24 : -0.43) * (1 - turn) * ease(clamp(progress * 24)) + 0.13 * lift * (2 * hop - 1);
      object.rotation.set(pitch, yaw, 0.24 * wing * Math.sin(progress * 10), "YXZ");
      const scale = Math.min(height / 941, width / 620) * [32, 29, 31][i] * (1 - progress * 0.36);
      const crouch = animate
        ? dip(t - b.landing) + dip(t - b.hop + 0.22) + dip(t - b.hop - 0.36) + dip(t - b.departure + 0.22)
        : 0;
      object.scale.set(scale, scale * (1 - 0.095 * crouch), scale);
      if (shadow.visible) {
        shadow.position.set(x, ((0.5 - roofY(perch) / 941) * height) / Math.cos(tilt), -0.003);
        shadow.scale.setScalar(scale * (1 - lift * 0.39 - ease(progress / 0.06)));
      }
      const gesture = animate && b.gestures.find((g) => t >= g.at && t < g.at + g.duration);
      const hopTime = t - b.hop + 0.11;
      const jumping = animate && hopTime >= 0 && hopTime < jump.getClip().duration;
      const moving = !!(wing || gesture || jumping);
      if (!moving && !bird.moving) continue;
      bird.moving = moving;
      const coast = ease(clamp(1 - Math.abs(progress - (0.48 + i * 0.07)) / 0.19));
      flare.weight = wing * brake;
      glide.weight = (wing - flare.weight) * coast;
      flight.weight = wing - flare.weight - glide.weight;
      flight.time = (t * (1 + i * 0.06)) % flight.getClip().duration;
      jump.weight = jumping ? 1 : 0;
      jump.time = jumping ? hopTime : 0;
      const phase = gesture ? (t - gesture.at) / gesture.duration : 0;
      chirp.weight = gesture && gesture.kind === "call" ? 1 : 0;
      chirp.time = ((phase * 2) % 1) * chirp.getClip().duration;
      listen.weight = gesture && gesture.kind === "listen" ? 1 : 0;
      listen.time = phase * listen.getClip().duration;
      mixer.update(0);
    }
    if (t >= plan.end) {
      clock.current = 0;
      schedule.current = visits(false);
    }
  });
  return (
    <>
      {birds.map(({ object }, i) => (
        <group key={object.uuid}>
          <mesh
            visible={false}
            ref={(node) => {
              shadows.current[i] = node;
            }}
            rotation-x={-Math.PI / 2}
          >
            <planeGeometry args={[0.96, 0.83]} />
            <meshBasicMaterial transparent opacity={0.62} map={shade} depthWrite={false} />
          </mesh>
          <primitive object={object} dispose={null} />
        </group>
      ))}
    </>
  );
}
