export const frameWidth = 100;
export const frameHeight = 80;
export const columns = 8;

const sequences = {
  sleep: { first: 0, durations: Array(16).fill(400) },
  wake: { first: 16, durations: [100, 115, 85, 90, 85, 110] },
  attention: { first: 22, durations: [210, 200, 200, 200, 220, 340, 230, 200] },
  climb: { first: 30, durations: [180, 180, 190, 180, 210, 230, 220] },
};
const climbDownDurations = [85, 95, 100, 100, 110, 110, 90];

export function createOrcHoverPlayer(renderFrame, reducedMotion = false) {
  let phase = "sleep";
  let index = 0;
  let elapsed = 0;
  let active = false;
  let lastFrame = -1;

  function render() {
    const frame = sequences[phase].first + index;
    if (frame !== lastFrame) {
      lastFrame = frame;
      renderFrame(frame);
    }
  }

  function switchPhase(next) {
    phase = next;
    index = 0;
  }

  function setActive(next) {
    if (active === next) return;
    active = next;
    elapsed = 0;
    if (reducedMotion) {
      switchPhase(active ? "attention" : "sleep");
    } else if (active && phase === "sleep") {
      switchPhase("wake");
    } else if (!active && phase === "attention") {
      switchPhase("climb");
    }
    // Finish an in-progress wake-up before climbing. If caught while climbing
    // back up, scramble down using the contact poses in reverse.
    render();
  }

  function setReducedMotion(next) {
    if (reducedMotion === next) return;
    reducedMotion = next;
    if (next) {
      switchPhase(active ? "attention" : "sleep");
      elapsed = 0;
      render();
    }
  }

  function advance(ms) {
    if (reducedMotion || !Number.isFinite(ms) || ms <= 0) return;
    elapsed += ms;
    while (true) {
      const durations = phase === "climb" && active
        ? climbDownDurations
        : sequences[phase].durations;
      if (elapsed < durations[index]) break;
      elapsed -= durations[index];

      if (phase === "wake") {
        index++;
        if (index >= durations.length) {
          switchPhase(active ? "attention" : "climb");
        }
      } else if (phase === "climb") {
        index += active ? -1 : 1;
        if (index < 0) switchPhase("attention");
        else if (index >= durations.length) switchPhase("sleep");
      } else {
        index = (index + 1) % durations.length;
      }
    }
    render();
  }

  render();
  return {
    setActive,
    setReducedMotion,
    advance,
    getFrame: () => lastFrame,
    getPhase: () => phase,
  };
}
