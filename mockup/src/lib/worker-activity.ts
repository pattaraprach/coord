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

const CLOSED_STATES = new Set(["merged", "done", "live", "dropped", "parked"]);
const ACTIVE_WORK_STATES = new Set(["building", "review", "verifying", "testing"]);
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

function taskRank(task: Task): number {
  if (!CLOSED_STATES.has(task.state)) {
    if (ACTIVE_WORK_STATES.has(task.state)) return 0;
    return 1;
  }
  return 2;
}

function compareTasks(a: Task, b: Task): number {
  const rankDiff = taskRank(a) - taskRank(b);
  if (rankDiff !== 0) return rankDiff;
  const openDiff =
    Number(b.prs.some((pr) => pr.rawState === "open")) - Number(a.prs.some((pr) => pr.rawState === "open"));
  if (openDiff !== 0) return openDiff;
  return (Date.parse(b.touched) || 0) - (Date.parse(a.touched) || 0);
}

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

function isSpecificCode(token: string): boolean {
  const upper = token.toUpperCase();
  if (GENERIC_LABELS.has(upper)) return false;
  return /^W[A-Z0-9_-]{1,15}$/.test(upper) || /^[A-Z]{2,6}-\d+$/.test(upper);
}

export function buildTaskLookup(tasks: Task[]) {
  const sorted = [...tasks].sort(compareTasks);
  const byAgentId = new Map<string, Task>();
  const byLabel = new Map<string, Task>();

  const setIfBetter = (map: Map<string, Task>, key: string, task: Task, allowClosed: boolean) => {
    if (!key) return;
    if (!allowClosed && CLOSED_STATES.has(task.state)) return;
    const existing = map.get(key);
    if (!existing || compareTasks(task, existing) < 0) {
      map.set(key, task);
    }
  };

  for (const task of sorted) {
    const isClosed = CLOSED_STATES.has(task.state);

    if (task.agent?.id) {
      setIfBetter(byAgentId, task.agent.id.slice(0, 8).toLowerCase(), task, true);
    }
    if (task.agent?.label) {
      const upper = task.agent.label.toUpperCase();
      if (!GENERIC_LABELS.has(upper)) {
        setIfBetter(byLabel, upper, task, false);
      }
    }

    const whoTokens = task.who?.match(/[A-Za-z0-9_-]+/g) ?? [];
    for (const token of whoTokens) {
      if (/^[a-f0-9]{8,32}$|^[a-f0-9]{8}-/i.test(token)) {
        setIfBetter(byAgentId, token.slice(0, 8).toLowerCase(), task, !isClosed);
      }
      const upper = token.toUpperCase();
      if (!GENERIC_LABELS.has(upper) && /^[A-Z][A-Z0-9_-]{1,31}$/.test(upper)) {
        setIfBetter(byLabel, upper, task, false);
      }
    }

    const idUpper = task.id.trim().toUpperCase();
    if (idUpper && !GENERIC_LABELS.has(idUpper)) {
      setIfBetter(byLabel, idUpper, task, false);
    }

    for (const pr of task.prs) {
      if (isClosed && pr.rawState !== "open") continue;
      for (const source of [pr.branch, pr.title]) {
        if (!source) continue;
        const matches = source.match(/[A-Za-z0-9]+(?:-[A-Za-z0-9]+)*/g) ?? [];
        for (const token of matches) {
          if (isSpecificCode(token)) {
            setIfBetter(byLabel, token.toUpperCase(), task, false);
          }
        }
      }
    }
  }

  return { byAgentId, byLabel };
}

function classifyPhase(
  agent: RosterAgent,
  task?: Task,
): { phase: string; phaseVariant: PhaseBadgeVariant } {
  if (agent.status === "idle") {
    return { phase: "Idle", phaseVariant: "secondary" };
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
  const { byAgentId, byLabel } = buildTaskLookup(tasks);

  return agents.map((agent) => {
    const idPrefix = agent.id.slice(0, 8).toLowerCase();
    const labelUpper = agent.label?.trim().toUpperCase() ?? "";
    const directMatch = byAgentId.get(idPrefix);
    const labelMatch = labelUpper ? byLabel.get(labelUpper) : undefined;
    const rawMatch = directMatch ?? labelMatch;
    const task =
      rawMatch && CLOSED_STATES.has(rawMatch.state) && agent.status !== "running" ? undefined : rawMatch;

    const openPr = task?.prs.find((pr) => pr.rawState === "open") ?? task?.prs[0];
    const activity = agent.activity?.trim();
    const rawTaskTitle = task?.display?.title || task?.title || openPr?.title || "";
    const cleanedTask = rawTaskTitle ? cleanTaskTitle(rawTaskTitle) : "";
    const cleanedActivity = activity ? cleanTaskTitle(activity) : "";

    const fallbackHeadline =
      agent.status === "running"
        ? "Active helper"
        : agent.status === "idle"
          ? "Idle session"
          : "Session to check";

    const headline = cleanedTask || cleanedActivity || fallbackHeadline;
    const { phase, phaseVariant } = classifyPhase(agent, task);

    const detailParts: string[] = [];
    if (openPr) detailParts.push(`#${openPr.n}`);
    if (task?.next?.trim() && cleanTaskTitle(task.next) !== headline) {
      detailParts.push(task.next.trim());
    } else if (cleanedActivity && cleanedTask && cleanedActivity !== cleanedTask) {
      detailParts.push(cleanedActivity);
    }

    return {
      ...agent,
      code: !labelUpper || GENERIC_LABELS.has(labelUpper) ? agent.id.slice(0, 6) + " · " + agent.host : agent.label?.trim() ?? "",
      headline,
      detail: detailParts.join(" · "),
      phase,
      phaseVariant,
      task,
    };
  });
}
