import { z } from "zod";
import type { Briefings, Task } from "@/components/Briefing";

const short = z.string().trim().min(1).max(180);
const timestamp = z.iso.datetime({ offset: true });
const item = z.object({
  id: short,
  title: short,
  scope: z.enum(["candidate", "later", "unassigned"]),
  stage: short,
  next: short,
  pr: z.number().int().positive().optional(),
  eta: timestamp.optional(),
  target: z.enum(["merge", "staging", "production"]).optional(),
});
const schema = z.object({
  name: short,
  updated: timestamp,
  source: short,
  eta: timestamp.optional(),
  reason: short,
  gates: z
    .array(z.object({ label: short, done: z.boolean(), pr: z.number().int().positive().optional() }))
    .min(1)
    .max(10),
  items: z
    .array(item)
    .max(40)
    .refine((items) => new Set(items.map((i) => i.id)).size === items.length),
  scope: z.array(short).max(15).default([]),
});

export function timing(value: string | undefined, now: number, stale: boolean) {
  if (!value) return { text: "No ETA", missed: false };
  const at = Date.parse(value);
  const missed = at < now;
  const time = new Date(at).toLocaleString("en-GB", {
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
    timeZone: "Asia/Bangkok",
  });
  return { text: (missed ? "Past target · " : stale ? "Last target · " : "") + time, missed };
}

function recorded(task: Task, now: number) {
  const eta = task.eta?.trim();
  if (!eta) return "No ETA";
  if (!/\d{1,2}:\d{2}/.test(eta)) return eta;
  const touched = Date.parse(task.touched);
  const day = (ms: number) => Math.floor((ms + 7 * 3600000) / 86400000);
  if (Number.isFinite(touched) && day(touched) === day(now) && !/tomorrow|\d{1,2}[-/]\d{1,2}/i.test(eta)) {
    const found = eta.match(/(?:^|\D)([01]?\d|2[0-3]):([0-5]\d)\b/);
    if (found && (day(now) * 1440 + Number(found[1]) * 60 + Number(found[2]) - 420) * 60000 < now)
      return "Past target · " + eta;
  }
  return "Reported · " + eta;
}

export function landing(data: Briefings, now: number) {
  const parsed = schema.safeParse(data.releaseWindow);
  const plan = parsed.success && Date.parse(parsed.data.updated) <= now + 60000 ? parsed.data : null;
  const stale = !data.modified || data.unavailable || now - data.modified > 1800000 || data.modified > now + 60000;
  const outdated = stale || (!!plan && now - Date.parse(plan.updated) > 3 * 3600000);
  const tasks = new Map(data.tasks.map((task) => [task.id, task]));
  const pulls = new Map(data.tasks.flatMap((t) => t.prs.map((p) => [p.n, p] as const)));
  const gates =
    plan?.gates.map((g) => {
      const pr = g.pr && pulls.get(g.pr);
      const done = g.pr ? !!pr && (pr.state === "merged on main" || pr.state === "deployed") && !stale : g.done;
      return { ...g, done };
    }) ?? [];
  const ids = new Set(plan?.items.map((i) => i.id));
  const planned =
    plan?.items.map((i) => {
      const task = tasks.get(i.id);
      const pull = i.pr ? pulls.get(i.pr) : undefined;
      const landed = pull?.state === "merged on main" || pull?.state === "deployed";
      const complete = !!landed && i.target === "merge";
      const eta = timing(i.eta, now, outdated);
      const status =
        pull?.state === "deployed"
          ? "Live"
          : landed && i.stage !== "On staging"
            ? "Merged"
            : pull?.state === "failed checks"
              ? "CI failed"
              : pull?.state === "conflict"
                ? "Merge conflict"
                : i.stage;
      return {
        ...i,
        task,
        status: stale ? "Unverified" : status,
        estimate: complete && !stale ? "Merged" : eta.text,
        missed: !complete && eta.missed,
        next: complete && !stale ? "Check staging" : i.next,
      };
    }) ?? [];
  const others = data.tasks.filter(
    (t) =>
      t.eta &&
      !["live", "merged", "done", "dropped", "parked"].includes(t.state) &&
      (data.releasePlan?.trains.some((x) => x.source === "plan" && x.id === t.id) ||
        t.prs.some((p) => p.rawState === "open")),
  );
  const pinned =
    data.releasePlan?.trains
      .filter((t) => t.source === "plan")
      .map((t) => tasks.get(t.id))
      .filter((t): t is Task => !!t) ?? [];
  const unassigned = [...new Map([...pinned, ...others].map((t) => [t.id, t])).values()]
    .filter((t) => !ids.has(t.id))
    .map((task) => {
      const estimate = recorded(task, now);
      return {
        id: task.id,
        title: task.display?.title || task.title,
        task,
        scope: "unassigned" as const,
        status: stale ? "Unverified" : task.state,
        estimate,
        missed: estimate.startsWith("Past target"),
        next: task.waits || task.next || "No next step recorded",
        pr: undefined,
        target: undefined,
        eta: undefined,
      };
    });
  return {
    plan,
    stale,
    outdated,
    gates,
    items: [...planned, ...unassigned],
    invalid: !!data.releaseWindow && !plan,
  };
}
