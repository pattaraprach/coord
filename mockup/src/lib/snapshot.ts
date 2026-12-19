import type { Suggestion, FollowUp, Tracking } from "@/components/Suggestions";
import type { Request } from "@/components/Owner";
import type { Briefings } from "@/components/Briefing";
export type Feed = {
  source: string;
  signal: string;
  observed_at: number;
  position: number;
  activity_at: number | null;
  backlog: boolean;
  livePhase?: string | null;
  liveAction?: string | null;
};
type Wait = {
  id: string;
  request: number;
  status: string;
  deliverable: string;
  due: boolean;
  next_actor: string;
  next_action: string;
  check_at: number;
};
type Message = { id: number; source: string; text: string };
export type Reading = {
  end: string;
  minutes: number;
  merged: number;
  perMerge: number | null;
  cancelled: number;
  queue: number;
  status?: "OK" | "RED";
};
export type JourneyEntry = {
  id: number;
  date: string;
  title: string;
  body: string;
  category: string;
  prs: string;
  taskId: string;
  author: string;
  updatedAt: number;
};
export type Journey = {
  budget?: { days: Reading[]; other: Reading[]; invalid: number } | null;
  entries?: JourneyEntry[];
  journal?: string | null;
};
export type Submission = {
  id: string;
  state: string;
  request: number;
  revision: number;
  deliverable: string;
  attempt: number;
  generation: number;
  environment: string;
  sha256: string;
  text: string;
};
export type CoordinatorProfile = {
  id: string;
  label: string;
  priority: number;
  status: "active" | "ready" | "cooldown" | "disabled";
  cooldownUntil: number;
  lastError: string;
};

export type Continuity = {
  automatic?: boolean;
  label: string;
  minutes: number;
  policy: string;
  phase: string;
  generation?: number;
  problem?: string | null;
  next?: number | null;
  pass?: { state: string; sent: number; confirmed?: number } | null;
  hygieneIntervalSecs?: number;
  activeProfile?: string | null;
  targetProfile?: string | null;
  trigger?: "owner" | "quota_limit" | "error" | "age_hygiene" | string;
  attempt?: number;
  updatedAt?: number;
  profiles?: CoordinatorProfile[];
};

export type RotateRequest =
  | {
      action: "rotate";
      generation: number;
      policy?: string;
      profile?: string;
      force?: boolean;
    }
  | {
      action: "set_auto";
      generation: number;
      policy?: string;
      automatic: boolean;
      hygieneIntervalSecs?: number;
    }
  | {
      action: "clear_cooldown";
      profile: string;
    };

export type Workspace = { current: string; projects: { id: string; name: string }[] };
export type Snapshot = {
  questionsEnabled?: boolean;
  questionsUntil?: number;
  workspace?: Workspace;
  dispatch?: {
    fleet_unavailable?: boolean;
    queue: Submission[];
    hosts: { host: string; observed_at: number; cpu_idle?: number; free_mb?: number; slots: number; reserved: number; fresh: boolean }[];
  };
  operations?: {
    checkDelivery?: string;
    stalled?: { id: string; reason: string; action: string; since: number; seen: number | null; observed: number }[];
    workers?: {
      host: string;
      at: number;
      status: string;
      cpu_idle?: number;
      free_mb?: number;
      health?: {
        diskMiB: number | null;
        lowDisk: boolean;
        floorGiB?: number;
        permits: number | null;
      };
      agents?: {
        id: string;
        label: string | null;
        status: string;
        provider: string;
        activity?: string | null;
        detail?: string | null;
        taskId?: string | null;
        prNumber?: number | null;
        livePhase?: string | null;
        liveAction?: string | null;
      }[];
    }[];
    handoff?: { state: string; heartbeat?: {state: string; next?: string} };
    continuity?: Continuity;
    alerts: { id: string; kind: string; action: string; actor: string; detail: string }[];
    intake: {
      pending: number;
      relays: number;
      unresolved: number;
      remaining?: { receipt: number; action: string; label?: string }[];
      context?: { receipt: number; action: string }[];
      compared?: boolean;
      gapCount?: number;
      topics?: Tracking[];
    };
  };
  ciJourney?: Journey;
  rotation?: {
    active: {
      session: string;
      generation: number;
      reason: string | null;
      rotate_at: number;
      expires_at: number;
    } | null;
    candidate: { session: string; generation: number; expired: boolean } | null;
  } | null;
  monitor?: { coordinator: string | null; missing: boolean; watching: string[] };
  history: {
    receipt: number;
    quote: string;
    request: number | null;
    revision: number | null;
    reason: string | null;
    related?: string[];
  }[];
  related: Record<number, (number | string)[]>;
  links: FollowUp[];
  briefing: Briefings | null;
  suggestions: Suggestion[];
  relays: number[];
  checked_at: number | null;
  feeds: Feed[];
  messages: Message[];
  requests: Request[];
  work: Wait[];
};

export const time = (seconds: number) =>
  new Date(seconds * 1000).toLocaleString(undefined, {
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
  });
export const words = (value: string) => value.replaceAll("_", " ");
export const sourceName = (source: string) =>
  source.startsWith("paseo/") ? "Paseo · " + source.split("/").at(-1)?.slice(0, 8) : source;

const AUTOMATED_TAG_RE =
  /^(?:<paseo-system\b[^>]*>\s*)?\[\s*(?:ledger(?:\s[^\]]*)?|train(?:\s[^\]]*)?|coord-[^\]]+|owner-answers(?:[\s-][^\]]*)?|owner-summary(?:[\s-][^\]]*)?)\s*\]/i;

export const isAutomatedSystemMessage = (text: string) => AUTOMATED_TAG_RE.test(text.trimStart());

export const AUTO_PROFILE_VALUE = "";

export const ROTATION_PHASE_LABELS: Record<string, string> = {
  queued: "Waiting for the current coordinator to finish",
  spawning: "Starting fresh coordinator session",
  booting: "Sending deterministic boot packet",
  awaiting_accept: "Waiting for the new coordinator to accept",
  flipping: "Switching active coordinator authority",
  active: "New coordinator active",
  failed: "Handoff halted",
  routing: "Connecting the new coordinator",
  starting: "Preparing the briefing",
  awaiting: "Waiting for the new coordinator to accept",
  uncertain: "Briefing delivery unconfirmed",
};

const IN_PROGRESS_ROTATION_PHASES = new Set([
  "queued",
  "spawning",
  "booting",
  "awaiting_accept",
  "flipping",
  "routing",
  "starting",
  "awaiting",
]);

export function isRotationInProgress(phase: string | undefined): boolean {
  return !!phase && IN_PROGRESS_ROTATION_PHASES.has(phase);
}

export function rotationPhaseLabel(phase: string, problem?: string | null): string {
  const detail = problem?.trim();
  if (phase === "failed") return detail || ROTATION_PHASE_LABELS.failed;
  return detail || ROTATION_PHASE_LABELS[phase] || words(phase);
}

export function isProfileInCooldown(
  profile: Pick<CoordinatorProfile, "status" | "cooldownUntil">,
  nowSec: number,
): boolean {
  return profile.status === "cooldown" && profile.cooldownUntil > nowSec;
}

export function formatProfileStatus(
  profile: Pick<CoordinatorProfile, "status" | "cooldownUntil">,
  nowSec: number,
): string {
  if (profile.status === "active") return "Active";
  if (profile.status === "disabled") return "Disabled";
  if (profile.status === "cooldown") {
    if (profile.cooldownUntil > nowSec) {
      const minutes = Math.max(1, Math.ceil((profile.cooldownUntil - nowSec) / 60));
      return `Cooldown ${minutes}m`;
    }
    return "Ready";
  }
  return "Ready";
}

export function sortCoordinatorProfiles(
  profiles: readonly CoordinatorProfile[] | undefined,
): CoordinatorProfile[] {
  if (!profiles?.length) return [];
  return [...profiles].sort((a, b) => a.priority - b.priority || a.id.localeCompare(b.id));
}

export function eligibleTargetProfiles(
  profiles: readonly CoordinatorProfile[] | undefined,
): CoordinatorProfile[] {
  return sortCoordinatorProfiles(profiles).filter((profile) => profile.status !== "disabled");
}

export function nextHealthyProfile(
  profiles: readonly CoordinatorProfile[] | undefined,
  nowSec: number,
): CoordinatorProfile | null {
  return (
    eligibleTargetProfiles(profiles).find((profile) => !isProfileInCooldown(profile, nowSec)) ??
    null
  );
}

export function defaultTargetProfile(
  profiles: readonly CoordinatorProfile[] | undefined,
  preferred?: string | null,
  nowSec = 0,
): string {
  const candidate = preferred?.trim();
  if (!candidate) return AUTO_PROFILE_VALUE;
  const match = eligibleTargetProfiles(profiles).find(
    (profile) => profile.id === candidate && !isProfileInCooldown(profile, nowSec),
  );
  return match ? match.id : AUTO_PROFILE_VALUE;
}

export function buildRotateRequest(request: RotateRequest): RotateRequest {
  if (request.action === "clear_cooldown") {
    return {
      action: "clear_cooldown",
      profile: request.profile.trim(),
    };
  }
  if (request.action === "set_auto") {
    const payload: Extract<RotateRequest, { action: "set_auto" }> = {
      action: "set_auto",
      generation: request.generation,
      automatic: Boolean(request.automatic),
    };
    const policy = request.policy?.trim();
    if (policy) payload.policy = policy;
    if (
      typeof request.hygieneIntervalSecs === "number" &&
      Number.isFinite(request.hygieneIntervalSecs) &&
      request.hygieneIntervalSecs > 0
    ) {
      payload.hygieneIntervalSecs = request.hygieneIntervalSecs;
    }
    return payload;
  }
  const payload: Extract<RotateRequest, { action: "rotate" }> = {
    action: "rotate",
    generation: request.generation,
  };
  const policy = request.policy?.trim();
  if (policy) payload.policy = policy;
  const profile = request.profile?.trim();
  if (profile) payload.profile = profile;
  if (request.force) payload.force = true;
  return payload;
}
