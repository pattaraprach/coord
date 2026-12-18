import { skeletalClip } from "../src/world/skeletal-clip.ts";

const ease = (x) => {
  const t = Math.min(1, Math.max(0, x));
  return t * t * (3 - 2 * t);
};

export function jayWork(bench) {
  const fps = 30;
  const keys = { Chest: [], JayHead: [], Port: [], Starboard: [], Mallet: [], blink: [[0, 1]] };
  const impacts = [];

  function pose(arm, wrist, focus, look = 0, roll = 0, dip = 0) {
    const lean = 0.076 - 0.113 * arm + dip;
    keys.Chest.push([lean]);
    keys.JayHead.push([focus, look + 0.12, roll]);
    // Offset the chest lean to keep the bracing hand on the bench.
    keys.Starboard.push([0.074 - lean]);
    keys.Port.push([-0.1 - 0.139 * arm - dip, 0.034 - 0.17 * arm]);
    keys.Mallet.push([0.2607 - 0.728 * wrist]);
  }

  function strike(strength, liftFrames, fallFrames) {
    const start = keys.Chest.length / fps;
    for (let i = 0; i < liftFrames; i++) {
      const t = i / liftFrames;
      const load = (phase) => 0.14 + (strength - 0.14) * ease(phase);
      pose(load(t * 1.16), load((t - 0.09) * 1.12), 0.13 - 0.092 * ease(t), -0.06 * ease(t));
    }
    for (let i = 0; i < fallFrames; i++) {
      const t = i / fallFrames;
      pose(strength * (1 - t * t), strength * (1 - t ** 3), 0.038 + 0.105 * ease(t), -0.06 * (1 - ease(t)));
    }
    impacts.push([start + (liftFrames + fallFrames) / fps, strength]);
    // Include a full contact frame even at the 30 FPS wide-view cadence.
    pose(0, 0, 0.143);
    for (let i = 0; i < 9; i++) {
      const spring = Math.sin(Math.PI * Math.min(1, i / 5)) ** 2;
      const reset = ease((i - 2) / 7);
      const settle = Math.sin((Math.PI * i) / 9);
      pose(
        0.14 * reset + 0.067 * strength * spring,
        0.14 * reset + 0.173 * strength * spring,
        0.143 - 0.013 * reset + 0.065 * strength * settle,
        0,
        0,
        0.023 * strength * settle,
      );
    }
  }

  function inspect(frames, side) {
    const blink = keys.Chest.length / fps + 0.22;
    keys.blink.push([blink, 1], [blink + 0.085, 0.08], [blink + 0.19, 1]);
    for (let i = 0; i < frames; i++) {
      const t = i / frames;
      const study = ease(t * 3.6) * ease((1 - t) * 4);
      const tilt = ease((t - 0.12) * 4) * ease((0.96 - t) * 3.2);
      const nod = Math.sin(Math.PI * ease((t - 0.59) * 3.8));
      pose(
        0.14 - 0.17 * study,
        0.14 + 0.038 * study,
        0.13 + 0.062 * study + 0.046 * nod,
        0.13 * study + side * 0.045 * tilt,
        side * 0.214 * tilt,
        0.019 * study,
      );
    }
  }

  strike(0.98, 19, 7);
  strike(0.66, 9, 5);
  strike(0.83, 13, 6);
  inspect(44, 1);
  strike(0.72, 13, 6);
  strike(1, 21, 7);
  inspect(58, -1);
  pose(0.14, 0.14, 0.13);
  const duration = (keys.Chest.length - 1) / fps;
  keys.blink.push([duration, 1]);
  bench.userData.impacts = impacts;
  return skeletalClip("jay-working", duration, keys);
}
