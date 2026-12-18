import { patrolSeconds } from "./eagle-route.ts";

export type Pose = "idle" | "working" | "blocked" | "completed";

export type Artisan = {
  key: string;
  name: string;
  role: "builder" | "checker" | "fixer";
  state: string;
  activity: string;
  livePhase?: string;
  liveAction?: string;
  idleSince: number | null;
};

export function poseFor(state: string): Pose {
  switch (state) {
    case "working":
    case "blocked":
    case "completed":
      return state;
    default:
      return "idle";
  }
}

export function skyAt(hour: number) {
  return hour >= 6 && hour < 18 ? "sunrise" : "twilight";
}

const idleSequence = [
  [20_000, "idle"],
  [32_000, "thinking"],
  [68_000, "idle"],
  [80_000, "thinking"],
  [96_000, "idle"],
  [120_000, "tired"],
] as const;

export type Motion = Pose | "patrol" | "thinking" | "tired" | "sleeping";

export function motionFor(
  worker: Artisan,
  now: number,
  animate: boolean,
  bird: string,
): {
  pose: Pose;
  motion: Motion;
  next: number;
  started?: number;
} {
  switch (worker.livePhase?.trim().toLowerCase()) {
    case "waiting":
      return { pose: "blocked", motion: "blocked", next: Infinity };
    case "completed":
      return { pose: "completed", motion: "completed", next: Infinity };
    case "inspecting":
    case "thinking":
      return { pose: "working", motion: "thinking", next: Infinity };
    case "writing":
    case "testing":
      return { pose: "working", motion: "working", next: Infinity };
  }
  const pose = poseFor(worker.state);
  if (pose !== "idle" || worker.idleSince == null || !animate) {
    return { pose, motion: pose, next: Infinity };
  }
  if (bird === "Eagle") {
    const elapsed = Math.max(0, now - worker.idleSince) % 30_000;
    const start = Math.max(now, worker.idleSince) - elapsed;
    const patrolEnd = start + patrolSeconds * 1000;
    if (now < patrolEnd) return { pose, motion: "patrol", started: start, next: patrolEnd };
    if (elapsed < 29_100) return { pose, motion: "thinking", started: patrolEnd, next: start + 29_100 };
    return { pose, motion: "idle", next: start + 30_000 };
  }
  for (const [until, motion] of idleSequence) {
    const next = worker.idleSince + until;
    if (now < next) return { pose, motion, next };
  }
  return { pose, motion: "sleeping", next: Infinity };
}
