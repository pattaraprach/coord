import { useContext } from "react";
import type { Briefings, Task } from "@/components/Briefing";
import { Answers } from "@/questions/state";
import { isActionableQuestion, normalizeTaskState } from "./domain-constants.ts";
import { ago, daysSince } from "./age";

export const staleAfterDays = 7;

export function ownerWaitReferenceMs(
  data: Pick<Briefings, "latest"> | null | undefined,
  fallbackNowMs = Date.now(),
): number {
  const readAt = data?.latest?.readAt;
  return typeof readAt === "number" && Number.isFinite(readAt) ? readAt : fallbackNowMs;
}

export type OwnerWait = {
  task: Task;
  active: boolean;
  reason: string;
  ghostLabel?: string;
};

export function classifyOwnerWait(task: Task, now: number, asked: ReadonlySet<string>): OwnerWait {
  const touched = Date.parse(task.touched);
  const age = Number.isFinite(touched) ? daysSince(touched, now) : Infinity;
  const when = Number.isFinite(touched) ? ago(touched, now) : "never touched";
  const live = task.prs.find((p) => p.rawState === "open");
  const finished = task.prs.length > 0 && task.prs.every((p) => p.rawState === "closed" || p.rawState === "merged");
  const question = asked.has(task.id);
  if (live) return { task, active: true, reason: "PR #" + live.n + " open · " + when };
  if (question) return { task, active: true, reason: "Owner question open · " + when };
  if (!finished && age <= staleAfterDays)
    return { task, active: true, reason: (task.prs.length ? "No open PR" : "No PR yet") + " · " + when };
  const last = [...task.prs].sort((a, b) => b.n - a.n)[0];
  if (finished && task.prs.every((p) => p.rawState === "merged"))
    return {
      task,
      active: false,
      reason: "PR #" + last.n + " merged · " + when,
      ghostLabel: "Already merged",
    };
  if (finished)
    return {
      task,
      active: false,
      reason: "PR #" + last.n + " " + last.rawState + " · " + when,
      ghostLabel: "All PRs closed",
    };
  return {
    task,
    active: false,
    reason: (task.prs.length ? "No open PR" : "No PR") + " · last touched " + when.toLowerCase(),
    ghostLabel: Number.isFinite(age) ? "Untouched " + age + "d" : "Never touched",
  };
}

export function ownerWaits(tasks: Task[], now: number, asked: ReadonlySet<string>) {
  const all = tasks
    .filter((t) => normalizeTaskState(t.state) === "waiting-owner" && !t.decisionReview)
    .map((t) => classifyOwnerWait(t, now, asked))
    .sort((a, b) => Date.parse(b.task.touched) - Date.parse(a.task.touched));
  return { active: all.filter((w) => w.active), stale: all.filter((w) => !w.active), all };
}

export function useAskedTasks(): ReadonlySet<string> {
  const desk = useContext(Answers);
  const refs = desk?.questions.filter(isActionableQuestion).flatMap((q) => q.refs) ?? [];
  return new Set(refs);
}
