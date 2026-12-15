export const frameWidth: number;
export const frameHeight: number;
export const columns: number;

export function createOrcHoverPlayer(
  renderFrame: (frame: number) => void,
  reducedMotion?: boolean,
): {
  setActive(active: boolean): void;
  setReducedMotion(reducedMotion: boolean): void;
  advance(ms: number): void;
  getFrame(): number;
  getPhase(): "sleep" | "wake" | "attention" | "climb";
};
