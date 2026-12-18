import type { Task } from "@/components/Briefing";

export const hostName = (host: string) => host.replace(/^observed-/, "");

export function latestWorkers<T extends { host: string; at: number }>(workers: T[]) {
  const roster = new Map<string, T>();
  for (const worker of workers) {
    const key = hostName(worker.host);
    if ((roster.get(key)?.at ?? -1) < worker.at) roster.set(key, worker);
  }
  return roster;
}

export const freshWorker = (at: number, now: number) => at - now <= 30 && now - at <= 240;

export type RosterAgent = {
  id: string;
  label: string | null;
  status: string;
  provider: string;
  host: string;
  activity?: string | null;
  detail?: string | null;
  taskId?: string | null;
  prNumber?: number | null;
  livePhase?: string | null;
  liveAction?: string | null;
};

export type PhaseBadgeVariant = "success-light" | "info-light" | "secondary" | "warning-light";

export type WorkerSummary = RosterAgent & {
  code: string;
  headline: string;
  detail: string;
  phase: string;
  phaseVariant: PhaseBadgeVariant;
  task?: Task;
};

const GENERIC_LABELS = new Set([
  "RSH",
  "MAIN",
  "OWNER",
  "COORD",
  "COORDINATOR",
  "WORKER",
  "AGENT",
  "BOT",
  "CLAUDE",
  "CODEX",
  "SESSION",
  "HELPER",
  "ERP",
]);

export function cleanTaskTitle(raw: string): string {
  let text = raw.trim();
  if (!text) return "";
  const prefix =
    /^(?:\[(?:W[A-Z0-9_-]{1,12}|[A-Z]{2,6}-\d+|#\d+)\]|(?:W[A-Z]{1,6}\d+[A-Z0-9_-]*|W\d+[A-Z0-9_-]*|[A-Z]{2,6}-\d+|#\d+))\s*[:·–—/-]*\s*/i;
  for (let i = 0; i < 3; i++) {
    const next = text.replace(prefix, "").trim();
    if (!next || next === text) break;
    text = next;
  }
  return text ? text[0].toUpperCase() + text.slice(1) : raw.trim();
}

function livePhaseVariant(livePhase: string | null | undefined, status: string): PhaseBadgeVariant {
  switch (livePhase?.trim().toLowerCase()) {
    case "writing":
    case "thinking":
      return "success-light";
    case "testing":
    case "inspecting":
    case "completed":
      return "info-light";
    case "waiting":
      return "warning-light";
    default:
      return status === "running" ? "success-light" : "secondary";
  }
}

function classifyPhase(
  agent: RosterAgent,
  task?: Task,
): { phase: string; phaseVariant: PhaseBadgeVariant } {
  const liveAction = agent.liveAction?.trim();
  if (liveAction) {
    return {
      phase: liveAction,
      phaseVariant: livePhaseVariant(agent.livePhase, agent.status),
    };
  }
  if (agent.status === "idle") {
    return { phase: "Idle", phaseVariant: "secondary" };
  }
  if (agent.status === "completed") {
    return { phase: "Completed", phaseVariant: "info-light" };
  }
  if (agent.status !== "running") {
    const text = agent.status.replaceAll("_", " ");
    return { phase: text[0] ? text[0].toUpperCase() + text.slice(1) : "Check", phaseVariant: "warning-light" };
  }

  if (task) {
    const openPr = task.prs.find((pr) => pr.rawState === "open");
    const kind = task.display?.kind ?? openPr?.kind ?? task.prs[0]?.kind;
    const nextLower = (task.next || "").toLowerCase();
    const combined = `${nextLower} ${(task.title || "").toLowerCase()}`;

    if (task.state === "review" || (openPr && !openPr.draft && openPr.state === "checks passed")) {
      return { phase: "In review", phaseVariant: "info-light" };
    }
    if (task.state === "verifying" || task.state === "testing" || openPr?.checks === "in_progress") {
      return { phase: "Testing", phaseVariant: "info-light" };
    }
    if (task.state === "waiting-owner") {
      return { phase: "Waiting on you", phaseVariant: "warning-light" };
    }
    if (kind === "Bug") {
      return { phase: "Fixing bug", phaseVariant: "success-light" };
    }
    if (/\b(verify|verifying|run(?:ning)?\s+tests|qa|e2e)\b/.test(nextLower)) {
      return { phase: "Testing", phaseVariant: "info-light" };
    }
    if (/\b(fix|fixing|bug|regression|hotfix)\b/.test(combined)) {
      return { phase: "Fixing bug", phaseVariant: "success-light" };
    }
    return { phase: "Building", phaseVariant: "success-light" };
  }

  const activity = agent.activity?.trim();
  if (activity) {
    if (/\b(review|pr)\b/i.test(activity)) return { phase: "In review", phaseVariant: "info-light" };
    if (/\b(test|verify|check|qa)\b/i.test(activity)) return { phase: "Testing", phaseVariant: "info-light" };
    if (/\b(fix|bug|hotfix)\b/i.test(activity)) return { phase: "Fixing bug", phaseVariant: "success-light" };
    return { phase: "Building", phaseVariant: "success-light" };
  }

  return { phase: "Running", phaseVariant: "success-light" };
}

export function describeWorkers(agents: RosterAgent[], tasks: Task[]): WorkerSummary[] {
  const tasksById = new Map<string, Task>();
  for (const task of tasks) {
    const id = task.id.trim().toUpperCase();
    if (id) tasksById.set(id, task);
  }

  return agents.map((agent) => {
    const taskIdKey = agent.taskId?.trim().toUpperCase() ?? "";
    const task = taskIdKey ? tasksById.get(taskIdKey) : undefined;
    const labelUpper = agent.label?.trim().toUpperCase() ?? "";

    const serverActivity = agent.activity?.trim() ?? "";
    const cleanedActivity = serverActivity ? cleanTaskTitle(serverActivity) : "";
    const fallbackTaskTitle = task?.display?.title || task?.title || "";
    const cleanedTask = fallbackTaskTitle ? cleanTaskTitle(fallbackTaskTitle) : "";

    const fallbackHeadline =
      agent.status === "running"
        ? "Active helper"
        : agent.status === "idle"
          ? "Idle session"
          : "Session to check";

    const headline = cleanedActivity || cleanedTask || fallbackHeadline;
    const { phase, phaseVariant } = classifyPhase(agent, task);

    const serverDetail = agent.detail?.trim() ?? "";
    const detail = serverDetail || (agent.prNumber ? `#${agent.prNumber}` : "");

    return {
      ...agent,
      code: !labelUpper || GENERIC_LABELS.has(labelUpper) ? agent.id.slice(0, 6) + " · " + agent.host : agent.label?.trim() ?? "",
      headline,
      detail,
      phase,
      phaseVariant,
      task,
    };
  });
}
