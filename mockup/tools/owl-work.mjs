import { MathUtils } from "three";
import { skeletalClip } from "../src/world/skeletal-clip.ts";

const duration = 10;
const frames = duration * 24;
const { smoothstep } = MathUtils;

// Read slowly across a line, then pick up the next line with a quick glance.
function scan(t) {
  let sweep = 0;
  for (const [start, end] of [
    [0.1, 1.51],
    [1.92, 3.08],
    [6.42, 7.57],
    [8.23, 9.51],
  ]) {
    sweep += smoothstep(t, start, end) - smoothstep(t, end + 0.13, end + 0.39);
  }
  return sweep;
}

export function owlWork(scene) {
  const eyes = ["OwlLeftEye", "OwlRightEye"].map((name) => scene.getObjectByName(name));
  const folio = scene.getObjectByName("Folio").position;
  const keys = {
    Chest: [],
    OwlHead: [],
    Folio: [],
    "Folio.position": [],
    "OwlLeftEye.position": [],
    "OwlRightEye.position": [],
    blink: [[0, 1]],
  };
  for (const at of [1.59, 3.27, 5.58, 7.82]) {
    keys.blink.push([at, 1], [at + 0.08, 0.075], [at + 0.19, 1]);
  }
  keys.blink.push([duration, 1]);
  for (let frame = 0; frame <= frames; frame++) {
    const t = (frame * duration) / frames;
    const gesture = (start, peak, release, end) => smoothstep(t, start, peak) - smoothstep(t, release, end);
    const breath = Math.sin((t * 6 * Math.PI) / duration);
    const line = scan(t);
    const lower = gesture(1.63, 1.97, 3.14, 3.54) + gesture(7.75, 8.23, 9.65, 9.99);
    const glance = gesture(3.29, 3.49, 5.35, 5.57);
    const turn = gesture(3.44, 4.05, 5.51, 6.06);
    const study = gesture(4.09, 4.55, 5.02, 5.63);
    const drop = gesture(3.59, 4.25, 5.67, 6.32);
    const lift = gesture(5.92, 6.29, 6.34, 6.67) + gesture(7.63, 7.99, 8.06, 8.42);
    const settle = gesture(6.28, 6.51, 6.58, 6.86) + gesture(8.02, 8.28, 8.34, 8.57);

    keys.Chest.push([0.012 * breath - 0.043 * drop, 0.035 * drop, 0]);
    keys.OwlHead.push([
      0.064 + 0.056 * lower + 0.028 * turn + 0.055 * study - 0.034 * lift,
      0.073 - 0.171 * line + 0.21 * turn - 0.032 * study,
      -0.022 + 0.036 * line - 0.112 * study + 0.056 * settle,
    ]);
    keys.Folio.push([
      0.16 * drop - 0.076 * lift + 0.021 * settle,
      -0.042 * drop,
      -0.068 * drop + 0.079 * lift - 0.026 * settle,
    ]);
    keys["Folio.position"].push([
      folio.x - 0.027 * drop,
      folio.y - 0.086 * drop + 0.061 * lift - 0.012 * settle,
      folio.z + 0.03 * drop + 0.015 * lift,
    ]);

    // Move the irises along their respective face planes inside the fixed rims.
    const gaze = 0.32 - 0.72 * scan(t + 0.085) + 0.79 * glance - 0.32 * turn;
    const down = 0.022 + 0.008 * lower + 0.004 * glance;
    for (const [i, eye] of eyes.entries()) {
      const { x, y, z } = eye.position;
      const dx = gaze * (i ? 0.022 : 0.031);
      keys[eye.name + ".position"].push([x + dx, y - down, z + dx * (i ? -0.26 : 0.51)]);
    }
  }
  return skeletalClip("owl-working", duration, keys);
}
