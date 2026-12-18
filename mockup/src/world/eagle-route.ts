// All distances are in model units. The terrace slopes away from the easel to the left.
const stride = 0.445;
const heading = 0.99;
export const patrolSeconds = 23.5;
const left = heading - Math.PI;
const lookout = heading - Math.PI - 1.69;
const ease = (t: number) => t * t * (3 - 2 * t);

type Departure = { distance: number; yaw: number };

export function eagleRoute(home: number, from?: Departure) {
  const keys = {
    "Root.position": [] as number[][],
    Root: [] as number[][],
    "Chest.position": [] as number[][],
    Chest: [] as number[][],
    EagleHead: [] as number[][],
    EagleCape: [] as number[][],
    EagleArm: [] as number[],
    EagleWing: [] as number[],
    "EagleLeftFoot.position": [] as number[][],
    "EagleRightFoot.position": [] as number[][],
    EagleLeftFoot: [] as number[][],
    EagleRightFoot: [] as number[][],
  };
  const fps = 30;
  const pivotFrames = from ? 7 : 9;
  const stepFrames = from ? 9 : 12;
  let step = (from?.distance ?? 0) / stride,
    facing = home + (from?.yaw ?? 0),
    lead = 1;
  function frame(
    distance: number,
    angle: number,
    lift = 0,
    lean = 0,
    swing = 0,
    glance = 0,
    lookUp = 0,
    pivot = 0,
    reach = swing,
  ) {
    const t = keys.Root.length / fps;
    const phase = (t / patrolSeconds) * Math.PI * 2;
    const breath = Math.sin(phase * 8);
    const sway = Math.sin(phase * 6);
    const run = distance * stride;
    keys["Root.position"].push([run * Math.sin(heading - home), 0, run * Math.cos(heading - home)]);
    keys.Root.push([0, angle - home, 0]);
    keys["Chest.position"].push([0.028 * lean, 0.45 + 0.036 * lift + 0.006 * breath, 0]);
    keys.Chest.push([0.046 * lift, 0.065 * swing, -0.042 * lean]);
    keys.EagleHead.push([0.022 * breath - 0.046 * lift - lookUp, glance + 0.041 * sway - 0.054 * swing, 0.025 * lean]);
    keys.EagleCape.push([-0.085 * lift + 0.016 * sway, 0.064 * swing, 0.03 * lean]);
    keys.EagleArm.push(0.113 * swing);
    keys.EagleWing.push(0.12 * swing);
    for (const side of [-1, 1]) {
      const name = side === -1 ? "EagleLeftFoot" : "EagleRightFoot";
      const up = side === lead ? lift : 0;
      const x = side === -1 ? -0.303 : 0.273;
      const z = side === -1 ? 0.083 : 0.081;
      const turn = side * pivot;
      keys[`${name}.position`].push([
        x * Math.cos(turn) + z * Math.sin(turn),
        0.128 * up,
        z * Math.cos(turn) - x * Math.sin(turn) + (side * (side === lead ? reach : swing) * stride) / 2,
      ]);
      keys[name].push([0.103 * up, turn, 0]);
    }
  }
  function hold(seconds: number, gaze = 0) {
    for (let i = 0; i < seconds * fps; i++) {
      const t = i / (seconds * fps);
      const focus = ease(Math.min(1, t * 4, (1 - t) * 4));
      frame(step, facing, 0, 0, 0, gaze * focus, gaze ? 0.19 * focus : 0);
    }
  }
  function turn(to: number, count: number) {
    const frames = count * pivotFrames;
    const change = to - facing;
    for (let i = 0; i < frames; i++) {
      const t = i / frames;
      const phase = (i % pivotFrames) / pivotFrames;
      const lift = Math.sin(Math.PI * phase) ** 2;
      const anticipation = Math.sign(change) * Math.sin(Math.PI * t);
      frame(
        step,
        facing + change * ease(t),
        lift * 0.75,
        lead * lift,
        0,
        anticipation * 0.27,
        0,
        -lead * anticipation * Math.cos(Math.PI * phase) * 0.34,
      );
      if (i % pivotFrames === pivotFrames - 1) lead *= -1;
    }
    facing = to;
  }
  function walk(to: number) {
    const direction = Math.sign(to - step);
    const count = Math.max(1, Math.round(Math.abs(to - step)));
    const length = Math.abs(to - step) / count;
    const footScale = from ? direction * length : length;
    // Begin and end with a half stride. Between steps the support foot stays planted.
    for (let n = 0; n <= count; n++) {
      const start = n === 0 ? 0 : n - 0.5;
      const end = n === count ? count : n + 0.5;
      for (let i = 0; i < stepFrames; i++) {
        const t = i / stepFrames;
        const speed = n === 0 ? t * t : n === count ? t * (2 - t) : t;
        const advance = start + (end - start) * speed;
        const lift = Math.sin(Math.PI * t) ** 2;
        const swing = lead * (advance - n) * 2;
        const toe = start + (end - start) * ease(t);
        const reach = lead * (2 * toe - advance - n) * 2;
        frame(
          step + direction * length * advance,
          facing,
          lift * Math.min(1, length),
          -lead * Math.sin(Math.PI * t),
          swing * footScale,
          0,
          0,
          0,
          reach * footScale,
        );
      }
      lead *= -1;
    }
    step = to;
  }
  if (from) {
    const turnBy = Math.atan2(Math.sin(heading - facing), Math.cos(heading - facing));
    const target = facing + turnBy;
    hold(0.2);
    if (Math.abs(turnBy) > 0.01) turn(target, Math.ceil(Math.abs(turnBy) / 0.85));
    if (Math.abs(step) > 0.001) walk(0);
    turn(target + home - heading, 1);
    hold(0.3);
  } else {
    hold(1.5);
    turn(left, 4);
    walk(-7);
    turn(heading, 4);
    walk(1);
    turn(left, 4);
    walk(-3);
    turn(lookout, 3);
    hold(3.6, -0.34);
    turn(heading - 2 * Math.PI, 2);
    walk(0);
    turn(home - 2 * Math.PI, 1);
    hold(2.6);
  }
  frame(0, home);
  // The gaze anticipates changes of direction. Cloth follows the shoulders
  // with a delay, including the first few frames after a stop.
  const cape = keys.EagleCape.slice();
  const yaw = keys.Root.map((r) => r[1]);
  for (let i = 0; i < yaw.length; i++) {
    const past = from ? Math.max(0, i - 4) : (i + yaw.length - 5) % (yaw.length - 1);
    const ahead = Math.min(yaw.length - 1, i + 6);
    const lag = Math.sin(yaw[i] - yaw[past]);
    keys.EagleHead[i][1] += 0.42 * Math.sin(yaw[ahead] - yaw[i]);
    const [pitch, twist, roll] = cape[past];
    keys.EagleCape[i] = [pitch - lag * lag * 0.08, twist - 0.26 * lag, roll + 0.055 * lag];
  }
  const duration = (keys.Root.length - 1) / fps;
  const blink = [[0, 1]];
  for (const time of from ? [0.04] : [1.25, 6.1, 11.3, 15.6, 19.2, 22.1])
    blink.push([time, 1], [time + 0.09, 0.07], [time + 0.19, 1]);
  blink.push([duration, 1]);
  return { duration, keys: { ...keys, blink } };
}
