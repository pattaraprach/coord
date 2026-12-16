import type { Briefings, Task } from "@/components/Briefing";

export const kinds = ["Bug", "Feature", "CI", "Maintenance", "Other"] as const;
export type Kind = (typeof kinds)[number];
export const kindNames: Record<Kind, string> = {
  Bug: "Bug fixes",
  Feature: "Features",
  CI: "CI",
  Maintenance: "Maintenance",
  Other: "Other",
};
export type Change = {
  at: number;
  state: string;
  checks: string | null;
  draft: boolean;
  merge: string | null;
  base: string | null;
  live: string | null;
};
export type Pull = Omit<Change, "at"> & {
  evidence?: { scope?: { checks?: string[] }; unmatched?: boolean; invalid?: boolean };
  n: number;
  title?: string;
  rawState: string;
  branch?: string;
  mergedAt?: string;
  recoveredMerge?: string;
  pushed?: string;
  parent?: number;
  kind: Kind;
  kindSource: string;
};
export type Stage = {
  task?: string;
  label: string;
  state: string;
  after?: string;
  issue?: string;
  issueUrl?: string;
  prs: number[];
};
export type Train = { updatedAt?: number | null; id: string; title: string; source: "plan" | "branch" | "task"; stages: Stage[] };
export type ReleasePlan = { pins?: string[]; trains: Train[]; invalid: boolean; overlap: boolean };
export type Release = Pull & { task: Task; train?: Train; history: Change[] };

export const open = (pr: Pull) => pr.rawState === "open";
export const failed = (pr: Pull) =>
  open(pr) && ["failure", "timed_out", "action_required", "startup_failure"].includes(pr.checks ?? "");
export const conflict = (pr: Pull) => open(pr) && pr.merge === "DIRTY";
export const blocked = (pr: Pull) => failed(pr) || conflict(pr) || (open(pr) && pr.merge === "BLOCKED" && !pr.draft);
export const onMain = (pr: Pull) => pr.state === "merged on main";
export const deployed = (pr: Pull) => pr.state === "deployed";

export const filters = {
  "All PRs": (_pr: Pull) => true,
  Open: open,
  Blocked: blocked,
  "Failed CI": failed,
  Conflicts: conflict,
  Drafts: (pr: Pull) => open(pr) && pr.draft,
  "On main": onMain,
  "On branch": (pr: Pull) => pr.state === "merged on branch",
  Live: deployed,
};
export type Filter = keyof typeof filters;

export function ciLabel(checks: string | null) {
  switch (checks) {
    case "failure":
      return "Failed";
    case "success":
      return "Passed";
    case "in_progress":
      return "Running";
    case "skipped":
      return "Skipped";
    case null:
    case "":
      return "Unknown";
    default:
      return checks.replaceAll("_", " ");
  }
}

export function mergeLabel(pr: Change | Pull) {
  switch (pr.state) {
    case "deployed":
    case "merged on main":
    case "merged on branch":
    case "unknown base":
      return "Merged";
    case "closed":
      return "Closed";
  }
  switch (pr.merge) {
    case "DIRTY":
      return "Conflict";
    case "BLOCKED":
      return "Blocked";
    case "CLEAN":
      return "Clean";
    case "BEHIND":
      return "Behind";
    default:
      return pr.merge?.toLowerCase().replaceAll("_", " ") || "Unknown";
  }
}
export function deployLabel(pr: Change | Pull) {
  if (pr.state === "deployed") return "Live";
  if (pr.state === "merged on main") return "Unverified";
  return "—";
}

function rank(pr: Release) {
  if (failed(pr)) return 0;
  if (blocked(pr)) return 1;
  if (open(pr)) return 2;
  if (onMain(pr)) return 3;
  return 4;
}

export function releaseRows(data: Briefings) {
  const membership = new Map<number, Train>();
  for (const train of data.releasePlan?.trains ?? []) {
    for (const stage of train.stages) for (const id of stage.prs) membership.set(id, train);
  }
  return data.tasks
    .flatMap((task) =>
      task.prs.map((pr) => ({
        ...pr,
        task,
        train: membership.get(pr.n),
        history: data.journeys?.[pr.n] ?? [],
      })),
    )
    .sort((a, b) => rank(a) - rank(b) || b.n - a.n);
}

export function nextAction(rows: Release[], stages: Stage[]) {
  const order = stages.flatMap((stage) => stage.prs);
  const first = [...rows].sort((a, b) => rank(a) - rank(b) || order.indexOf(a.n) - order.indexOf(b.n))[0];
  if (first && failed(first)) return "Fix CI on #" + first.n;
  if (first && conflict(first)) return "Resolve conflict on #" + first.n;
  if (first && blocked(first)) return "Check merge gate on #" + first.n;
  const owner = stages.find((s) => s.state === "waiting-owner");
  if (owner) return "Decision needed · " + owner.label;
  if (first && open(first)) return first.draft ? "Finish draft #" + first.n : "Review #" + first.n;
  if (first && onMain(first)) return "Verify deployment of #" + first.n;
  const branch = rows.find((pr) => pr.state === "merged on branch");
  if (branch) return "Follow " + branch.base + " to main";
  const waiting = stages.find((s) => !s.prs.length && !["merged", "live", "done", "dropped"].includes(s.state));
  if (waiting) return waiting.after ? "Waiting on " + waiting.after : waiting.label;
  if (rows.length && rows.every(deployed)) return "Deployment recorded";
  return "Review remaining stages";
}
