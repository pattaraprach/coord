export const frameWidth: number;
export const frameHeight: number;
export const columns: number;
export type OverlordState = "idle" | "walking" | "working";
export function createOverlordPlayer(renderFrame: (index: number) => void, reducedMotion?: boolean): {
  setState(state: OverlordState): void;
  setActive(active: boolean): void;
  setReducedMotion(reduced: boolean): void;
  advance(ms: number): void;
  getFrame(): number;
  getPhase(): string;
  getState(): OverlordState;
};
