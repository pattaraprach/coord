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
    continuity?: {
      automatic?: boolean;
      label: string;
      minutes: number;
      policy: string;
      phase: string;
      generation?: number;
      problem?: string;
      next?: number;
      pass?: {state: string; sent: number; confirmed?: number};
    };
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
