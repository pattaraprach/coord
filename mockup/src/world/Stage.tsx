import { type RefObject, use, useEffect, useLayoutEffect, useMemo, useRef } from "react";
import { Canvas, useFrame, useThree } from "@react-three/fiber";
import { useAnimations } from "@react-three/drei";
import {
  type AnimationAction,
  type Group,
  Color,
  LoopOnce,
  DataTexture,
  DirectionalLight,
  HemisphereLight,
  Mesh,
  MeshStandardMaterial,
  RepeatWrapping,
  SkinnedMesh,
} from "three";
import { eagleRoute } from "./eagle-route";
import { skeletalClip } from "./skeletal-clip";
import { loadModel } from "./load-model";
import { Sawdust } from "./Sawdust";
import { Swallows } from "./Swallows";
import { clone } from "three/addons/utils/SkeletonUtils.js";
import { applySurfaces } from "./surfaces";
import { guild, type Seat, type skies } from "./guild";

function texture(kind: "wood" | "shadow" | "dust") {
  const size = 128;
  const pixels = new Uint8Array(size * size * 4);
  const tint = kind === "shadow" ? [45, 19, 47] : [255, 255, 255];
  for (let i = 0; i < size * size; i++) {
    const x = (i % size) / size - 0.5;
    const y = Math.floor(i / size) / size - 0.5;
    if (kind === "wood") {
      const grain = 221 + 17 * Math.sin(135 * y + Math.sin(x * 9) * 2) + 17 * Math.random();
      pixels.set([grain, grain, grain, 255], i * 4);
    } else {
      const alpha = Math.max(0, 1 - 4 * (x * x + y * y)) ** (kind === "dust" ? 1.2 : 2);
      pixels.set([...tint, Math.round(255 * alpha)], i * 4);
    }
  }
  const map = new DataTexture(pixels, size, size);
  map.wrapS = map.wrapT = RepeatWrapping;
  map.needsUpdate = true;
  return map;
}

async function loadGuild() {
  const { scene, animations } = await loadModel(guild.model);
  await applySurfaces(...["Jay", "Owl", "Desk", "Eagle"].map((name) => scene.getObjectByName(name) as Mesh));
  const bench = scene.getObjectByName("Bench") as Mesh;
  const material = (bench.material as MeshStandardMaterial).clone();
  material.map = texture("wood");
  bench.material = material;
  return { scene, animations };
}

const shade = texture("shadow");
const dust = texture("dust");
let asset: ReturnType<typeof loadGuild> | undefined;
const tilt = 0.295;

type EagleButton = RefObject<HTMLButtonElement | null>;
function Bird({ seat, animate, button }: { seat: Seat; animate: boolean; button?: EagleButton }) {
  const { scene, animations } = use((asset ??= loadGuild()));
  const width = useThree((s) => s.viewport.width);
  const height = useThree((s) => s.viewport.height);
  const model = useMemo(() => {
    const copy = clone(scene);
    copy.children.slice().forEach((child) => {
      child.castShadow = child instanceof Mesh;
      child.receiveShadow = seat.bird !== "Jay" && child instanceof Mesh;
      if (child instanceof SkinnedMesh && child.name !== seat.bird) {
        copy.remove(child);
      } else if (child instanceof Mesh && !(child instanceof SkinnedMesh)) {
        const owner = child.name === "Bench" ? "Jay" : "Owl";
        if (seat.bird !== owner) copy.remove(child);
      }
    });
    return copy;
  }, [scene, seat.bird]);
  useEffect(
    () => () =>
      model.traverse((node) => {
        if (node instanceof SkinnedMesh) node.skeleton.dispose();
      }),
    [model],
  );
  const { actions, mixer } = useAnimations(animations, model);
  // The first demand frame includes time spent paused, already accounted for by the clip start.
  const advancing = useRef(false);
  useLayoutEffect(() => {
    advancing.current = false;
  }, [animate]);
  useFrame(({ frameloop }) => {
    const running = animate && frameloop !== "never";
    mixer.timeScale = running && advancing.current ? 1 : 0;
    advancing.current = running;
  }, -1);
  const invalidate = useThree((s) => s.invalidate);
  const root = useMemo(() => model.getObjectByName("Root")!, [model]);
  const shadow = useRef<Group>(null);
  const size = useThree((s) => s.size);
  const scale = height * seat.scale;
  const station = useRef<Group>(null);
  const origin = (seat.x - 0.5) * width;
  useLayoutEffect(() => {
    const element = button?.current;
    return () => {
      element?.style.removeProperty("translate");
    };
  }, [button, model]);
  useFrame(() => {
    if (!button?.current) return;
    const { x, z } = root.position;
    const horizontal = x * Math.cos(seat.turn) + z * Math.sin(seat.turn);
    const depth = z * Math.cos(seat.turn) - x * Math.sin(seat.turn);
    // Resize the route to the painted terrace without stretching the eagle.
    const dx = horizontal * seat.scale * (width < 0.8 * height ? 0.32 : 9 / 16);
    station.current!.position.x = origin + dx * width - horizontal * scale;
    shadow.current!.position.copy(root.position);
    button.current.style.translate = dx * size.width + "px " + depth * Math.sin(tilt) * seat.scale * size.height + "px";
  });
  const previous = useRef<AnimationAction | null>(null);
  const returning = useRef<{ walk: AnimationAction; target: AnimationAction } | null>(null);
  useFrame(() => {
    const trip = returning.current;
    if (!trip || !trip.walk.paused) return;
    const { walk, target } = trip;
    returning.current = null;
    mixer.uncacheClip(walk.getClip());
    previous.current = target.reset().fadeIn(0.28).play();
  });
  useLayoutEffect(() => {
    const clip = seat.bird.toLowerCase() + "-" + seat.motion;
    const fade = seat.pose === "idle" ? 0.85 : 0.26;
    const action = actions[clip]!;
    if (!animate) {
      mixer.stopAllAction();
      if (returning.current) mixer.uncacheClip(returning.current.walk.getClip());
      returning.current = null;
    } else if (returning.current) {
      returning.current.target = action;
      return;
    } else if (previous.current === action && action.isRunning()) {
      return;
    } else if (seat.bird === "Owl") {
      actions.armillary!.play();
    } else if (button && previous.current?.getClip().name === "eagle-patrol" && seat.motion !== "patrol") {
      const yaw = 2 * Math.atan2(root.quaternion.y, root.quaternion.w);
      const distance = Math.sign(root.position.z) * root.position.length();
      if (Math.abs(distance) > 0.015 || Math.abs(Math.sin(yaw / 2)) > 0.04) {
        const route = eagleRoute(seat.turn, { distance, yaw });
        const walk = mixer.clipAction(skeletalClip("eagle-return", route.duration, route.keys));
        walk.setLoop(LoopOnce, 1);
        walk.clampWhenFinished = true;
        // Hold the exact pose until the new clip takes the weight of the planted foot.
        previous.current.paused = true;
        walk.play().crossFadeFrom(previous.current, 0.18, false);
        returning.current = { walk, target: action };
        invalidate();
        return;
      }
    }
    action.reset().play();
    if (!animate) action.time = 0.37;
    else if (seat.started !== undefined) action.time = Math.max(0, Date.now() - seat.started) / 1000;
    else if (seat.bird !== "Eagle") {
      action.time = ((seat.x * 17 + seat.y * 7) % 1) * action.getClip().duration;
    }
    if (animate && previous.current && previous.current !== action) {
      action.crossFadeFrom(previous.current, fade, false);
    }
    previous.current = animate ? action : null;
    action.paused = !animate;
    mixer.update(0);
    invalidate();
  }, [
    actions,
    animate,
    button,
    invalidate,
    mixer,
    root,
    seat.bird,
    seat.motion,
    seat.pose,
    seat.started,
    seat.turn,
    seat.x,
    seat.y,
  ]);
  const footOffset = seat.bird === "Jay" ? 0.135 : 0;
  const depth = ((seat.y - 0.5) * height) / Math.sin(tilt);
  return (
    <group ref={station} position={[origin, 0, depth]}>
      <group scale={scale} rotation-y={seat.turn}>
        <group ref={shadow}>
          <mesh rotation-x={-Math.PI / 2} position={[0.18, -0.008, 0.25 + footOffset]}>
            <planeGeometry args={[3.4, 3.2]} />
            <meshBasicMaterial transparent opacity={0.38} map={shade} depthWrite={false} />
          </mesh>
          <mesh rotation-x={-Math.PI / 2} position={[0.04, 0.004, 0.061 + footOffset]}>
            <planeGeometry args={[1.57, 1.15]} />
            <meshBasicMaterial transparent opacity={0.55} map={shade} depthWrite={false} />
          </mesh>
          {seat.bird !== "Eagle" && (
            <mesh rotation-x={-Math.PI / 2} position={seat.bird === "Jay" ? [0, 0.003, 1.425] : [0.16, 0.003, 1.22]}>
              <planeGeometry args={[2.42, 2.521]} />
              <meshBasicMaterial transparent opacity={0.32} map={shade} depthWrite={false} />
            </mesh>
          )}
        </group>
        <primitive object={model} dispose={null} />
        {seat.bird === "Jay" && seat.motion === "working" && animate && (
          <Sawdust bench={model.getObjectByName("Bench")!} action={actions["jay-working"]!} map={dust} turn={seat.turn} />
        )}
      </group>
    </group>
  );
}

function Clock({ animate, fps }: { animate: boolean; fps: number }) {
  const invalidate = useThree((s) => s.invalidate);
  useEffect(() => {
    if (!animate) return;
    const interval = 1000 / fps;
    let next = 0;
    let id: number;
    function tick(now: number) {
      if (now + 1 >= next) {
        invalidate();
        next = (now - next > interval ? now : next) + interval;
      }
      id = requestAnimationFrame(tick);
    }
    id = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(id);
  }, [animate, fps, invalidate]);
  return null;
}

type Props = { eagleButton: EagleButton; seats: Seat[]; sky: keyof typeof skies; animate: boolean; visible: boolean };
function Light({ sky, animate }: Pick<Props, "sky" | "animate">) {
  const target = guild.skies[sky];
  const initial = useRef(true);
  const colors = useMemo(() => [target.fill, target.ground, target.sun].map((c) => new Color(c)), [target]);
  const invalidate = useThree((state) => state.invalidate);
  useLayoutEffect(() => invalidate(), [sky, invalidate]);
  const fill = useRef<HemisphereLight>(null);
  const key = useRef<DirectionalLight>(null);
  useFrame((_, delta) => {
    const factor = animate && !initial.current ? 1 - Math.exp(-delta * 2) : 1;
    initial.current = false;
    fill.current!.color.lerp(colors[0], factor);
    fill.current!.groundColor.lerp(colors[1], factor);
    key.current!.color.lerp(colors[2], factor);
    key.current!.intensity += (target.intensity - key.current!.intensity) * factor;
  });
  return (
    <>
      <hemisphereLight ref={fill} intensity={2.48} />
      <directionalLight
        ref={key}
        position={[-6, 10, -2]}
        castShadow
        shadow-mapSize={[1024, 1024]}
        shadow-camera-left={-11}
        shadow-camera-right={11}
        shadow-camera-top={12}
        shadow-camera-bottom={-12}
        shadow-bias={-0.0003}
        shadow-radius={3}
      />
      <directionalLight position={[4, 1, 5]} color="#ffce9a" intensity={0.9} />
      <directionalLight position={[-4, 1, -5]} color="#ffdfa7" intensity={2} />
    </>
  );
}

export default function Stage({ seats, sky, animate, visible, eagleButton }: Props) {
  return (
    <Canvas
      shadows="percentage"
      orthographic
      camera={{ position: [0, 30 * Math.sin(tilt), 30 * Math.cos(tilt)], zoom: 100, near: 0.1, far: 90 }}
      frameloop={visible ? "demand" : "never"}
      dpr={[1, 1.5]}
      flat
      gl={{ alpha: true, antialias: true, powerPreference: "low-power" }}
    >
      <mesh rotation-x={-Math.PI / 2} receiveShadow>
        <planeGeometry args={[30, 32]} />
        <shadowMaterial transparent color="#522e47" opacity={0.3} depthWrite={false} />
      </mesh>
      <Clock animate={animate && visible} fps={60} />
      <Swallows shade={shade} animate={animate} tilt={tilt} />
      <Light sky={sky} animate={animate} />
      {seats.map((seat) => (
        <Bird
          key={seat.id + seat.bird}
          seat={seat}
          animate={animate}
          button={seat.bird === "Eagle" ? eagleButton : undefined}
        />
      ))}
    </Canvas>
  );
}
