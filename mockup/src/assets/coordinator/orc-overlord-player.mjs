export const frameWidth = 100;
export const frameHeight = 80;
export const columns = 8;
const sequences = {"idle": {"frames": [14, 15, 16, 17, 18, 19, 20, 21, 22, 23, 24, 25], "durations": [220, 220, 220, 220, 220, 220, 220, 220, 220, 220, 220, 220], "loop": true}, "awake": {"frames": [0, 1, 2, 3], "durations": [850, 350, 120, 750], "loop": true}, "walking": {"frames": [4, 5, 6, 7, 8, 9], "durations": [125, 105, 110, 125, 105, 110], "loop": true}, "working": {"frames": [10, 11, 12, 13, 41, 42, 43, 44, 45, 46, 47, 48, 49, 50, 51, 52, 49, 53, 51, 54, 55, 56, 57, 54, 55, 56, 57, 54, 55, 56, 57, 54, 55, 56, 57, 54, 58, 42, 10], "durations": [650, 520, 380, 620, 360, 85, 100, 65, 65, 100, 65, 65, 170, 200, 185, 200, 185, 200, 250, 230, 110, 140, 150, 230, 110, 140, 150, 230, 110, 140, 150, 230, 110, 140, 150, 260, 320, 230, 300], "events": ["review", "review", "review", "review", "anticipate", "swing", "smack", "board_bounce", "board_bounce", "board_bounce", "board_bounce", "board_bounce", "board_settled", "zap_1", "after_zap_1", "zap_2", "after_zap_2", "zap_3", "after_zap_3", "inhale_1", "exhale_1", "puff_1", "disperse_1", "inhale_2", "exhale_2", "puff_2", "disperse_2", "inhale_3", "exhale_3", "puff_3", "disperse_3", "inhale_4", "exhale_4", "puff_4", "disperse_4", "calm", "reach", "lift", "resume"], "loop": true}, "wake": {"frames": [38, 39], "durations": [150, 230], "loop": false}, "doze": {"frames": [39, 40], "durations": [250, 300], "loop": false}};
const popBySleepFrame = {"14": 26, "15": 27, "16": 28, "17": 29, "18": 30, "19": 31, "20": 32, "21": 33, "22": 34, "23": 35, "24": 36, "25": 37};

/** Render native sprite frame indices; integrate with your own canvas or CSS. */
export function createOverlordPlayer(renderFrame, reducedMotion = false) {
  let state = "idle", phase = "idle", active = false, index = 0, elapsed = 0;
  let popFrame = 26, lastFrame = -1;

  function frame() { return phase === "pop" ? popFrame : sequences[phase].frames[index]; }
  function render() {
    const next = frame();
    if (next !== lastFrame) { lastFrame = next; renderFrame(next); }
  }
  function enter(next) { phase = next; index = 0; elapsed = 0; }
  function desired() { return state === "idle" && active ? "awake" : state; }
  function setState(next) {
    if (!["idle", "walking", "working"].includes(next)) throw new Error("Unknown orc state");
    if (state === next) return;
    state = next;
    enter(desired());
    render();
  }
  function setActive(next) {
    if (active === next) return;
    active = next;
    if (state !== "idle") return;
    if (reducedMotion) enter(desired());
    else if (active && phase === "idle") {
      popFrame = popBySleepFrame[frame()];
      enter("pop");
    } else if (!active && phase === "awake") enter("doze");
    else if (active && phase === "doze") enter("wake");
    render();
  }
  function setReducedMotion(next) {
    if (reducedMotion === next) return;
    reducedMotion = next;
    if (next) { enter(desired()); render(); }
  }
  function advance(ms) {
    if (reducedMotion || !Number.isFinite(ms) || ms <= 0) return;
    elapsed += Math.min(ms, 1000);
    while (true) {
      const duration = phase === "pop" ? 90 : sequences[phase].durations[index];
      if (elapsed < duration) break;
      const remaining = elapsed - duration;
      if (phase === "pop") enter("wake");
      else if (++index >= sequences[phase].frames.length) {
        if (phase === "wake") enter(active ? "awake" : "doze");
        else if (phase === "doze") enter(active ? "awake" : "idle");
        else if (state === "working") enter(phase === "working" ? "walking" : "working");
        else index = 0;
      }
      elapsed = remaining;
    }
    render();
  }
  render();
  return { setState, setActive, setReducedMotion, advance,
    getFrame: () => lastFrame,
    getPhase: () => phase,
    getState: () => state };
}
