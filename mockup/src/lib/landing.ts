import { cockpit } from "./release-cockpit.ts";
import { z } from "zod";
import type { Pull } from "@/lib/releases";
import type { Briefings, Task } from "@/components/Briefing";

const short = z.string().trim().min(1).max(180);
const timestamp = z.iso.datetime({ offset: true });
const itemSchema = z.object({
  id: short,
  title: short,
  scope: z.enum(["candidate", "later", "unassigned"]),
  stage: short.optional(),
  next: short.optional(),
  pr: z.number().int().positive().optional(),
  eta: timestamp.optional(),
  target: z.enum(["merge", "staging", "production"]).optional(),
});
const schema = z.object({
  name: short,
  version: z.string().regex(/^\d+\.\d+\.\d+$/).optional(),
  decisionRef: short.optional(),
  reported: z.boolean().optional(),
  olderDraft: z.boolean().optional(),
  notes: z.object({
    hash: z.string().regex(/^[a-f0-9]{40,64}$/),
    previous: short.optional(),
    changes: z.array(z.object({
      group: short, title: short, area: short.optional(), detail: z.string().max(1200).optional(),
      earlier: z.boolean().optional(), prs: z.array(z.number().int().positive()).min(1),
    })).max(200),
  }).optional(),
  estimate: short.optional(),
  updated: timestamp,
  source: short,
  eta: timestamp.optional(),
  reason: short,
  gates: z
    .array(z.object({ label: short, done: z.boolean(), reportedMerge: short.optional(), pr: z.number().int().positive().optional() }))
    .min(1)
    .max(10),
  items: z
    .array(itemSchema)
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

const hour = 3600000;
const clockSkew = 60000;
const live = (pr: Pull) => pr.state === "deployed";
const merged = (pr: Pull) => pr.state === "merged on main" || live(pr);

type Semver = readonly [number, number, number];
type ParsedVersion = { version: string; parsed: Semver };

function parseExactSemver(value: string | null | undefined): ParsedVersion | null {
  if (!value) return null;
  const match = /^\s*v?(\d{1,5})\.(\d{1,5})\.(\d{1,5})\s*$/i.exec(value);
  if (!match) return null;
  const parsed: Semver = [Number(match[1]), Number(match[2]), Number(match[3])];
  return { version: `${parsed[0]}.${parsed[1]}.${parsed[2]}`, parsed };
}

function extractReleaseSemver(value: string | null | undefined): ParsedVersion | null {
  if (!value) return null;
  const exact = parseExactSemver(value);
  if (exact) return exact;
  const titleMatch =
    /(?:^|[\s:(/-])(?:release(?:\s+notes)?|chore\(release\)|cut|deploy(?:ed)?|prod(?:uction)?|ship(?:ped)?)\s*[:/-]?\s*v?(\d{1,5})\.(\d{1,5})\.(\d{1,5})\b/i.exec(
      value,
    );
  if (titleMatch) {
    const parsed: Semver = [Number(titleMatch[1]), Number(titleMatch[2]), Number(titleMatch[3])];
    return { version: `${parsed[0]}.${parsed[1]}.${parsed[2]}`, parsed };
  }
  const branchMatch = /(?:^|\/)release[-/]v?(\d{1,5})\.(\d{1,5})\.(\d{1,5})(?:$|[-/])/i.exec(value);
  if (branchMatch) {
    const parsed: Semver = [Number(branchMatch[1]), Number(branchMatch[2]), Number(branchMatch[3])];
    return { version: `${parsed[0]}.${parsed[1]}.${parsed[2]}`, parsed };
  }
  return null;
}

function compareSemver(a: Semver, b: Semver): number {
  return a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
}

function latestShippedVersion(data: Briefings, previous?: string): ParsedVersion | null {
  const shipped: ParsedVersion[] = [];
  const add = (candidate: ParsedVersion | null) => {
    if (candidate) shipped.push(candidate);
  };
  add(parseExactSemver(previous));
  for (const task of data.tasks) {
    for (const pr of task.prs) {
      if (!live(pr)) continue;
      add(parseExactSemver(pr.live));
      add(extractReleaseSemver(pr.title));
      add(extractReleaseSemver(pr.branch));
    }
    if (task.state === "live" && (task.prs.length === 0 || task.prs.every(live))) {
      add(extractReleaseSemver(task.display?.title));
      add(extractReleaseSemver(task.title));
    }
  }
  shipped.sort((a, b) => compareSemver(b.parsed, a.parsed));
  return shipped[0] ?? null;
}

function recorded(task: Task, now: number, stale: boolean) {
  const eta = task.eta?.trim();
  if (!eta) return "No ETA";
  const touched = Date.parse(task.touched);
  const day = (ms: number) => Math.floor((ms + 7 * hour) / 86400000);
  const clock = eta.match(/^([01]?\d|2[0-3]):([0-5]\d)$/);
  if (
    stale ||
    !Number.isFinite(touched) ||
    touched > now + clockSkew ||
    now - touched > 3 * hour ||
    (clock && day(touched) !== day(now))
  )
    return "Last report · " + eta;
  if (clock && (day(now) * 1440 + Number(clock[1]) * 60 + Number(clock[2]) - 420) * 60000 < now)
    return "Past target · " + eta;
  if (timestamp.safeParse(eta).success) return "Task · " + timing(eta, now, false).text;
  return "Task · " + eta;
}

function progress(prs: Pull[], task?: Task) {
  const failed = prs.find(
    (p) =>
      p.state === "failed checks" ||
      (p.rawState === "open" &&
        ["failure", "timed_out", "action_required", "startup_failure"].includes(p.checks ?? "")),
  );
  const conflict = prs.find((p) => p.state === "conflict");
  if (failed || conflict)
    return {
      status: [failed && "CI failed", conflict && "Merge conflict"].filter(Boolean).join(" · "),
      next: [failed && "Fix CI on #" + failed.n, conflict && "Resolve conflict on #" + conflict.n]
        .filter(Boolean)
        .join(" · "),
      blocked: true,
    };
  if (prs.length && prs.every(live)) return { status: "Live", next: "Deployment recorded" };
  if (prs.length && prs.every(merged)) return { status: "Merged", next: "Verify deployment" };
  if (task && ["dropped", "parked"].includes(task.state))
    return { status: task.state, next: "Recheck release scope", blocked: true };
  const active = prs.find((p) => p.rawState === "open" && p.merge === "BLOCKED" && !p.draft);
  if (active) return { status: "Blocked", next: "Check merge gate on #" + active.n, blocked: true };
  if (task?.state === "waiting-owner")
    return { status: "Owner needed", next: task.waits || task.next || "Review decision" };
  const open = prs.find((p) => p.rawState === "open" || p.state === "checks passed");
  if (open) {
    const next = open.draft
      ? "Finish draft"
      : open.parent
        ? "Wait for #" + open.parent + " before"
        : open.state === "checks passed"
          ? "Review"
          : "Check CI on";
    return { status: open.state, next: next + " #" + open.n };
  }
  const branch = prs.find((p) => p.state === "merged on branch");
  if (branch) return { status: "Merged on branch", next: "Follow " + branch.base + " to main" };
  if (prs.length) return { status: "Merge unverified", next: "Check PR link and base", blocked: true };
  if (!task) return { status: "Missing task", next: "Check task link", blocked: true };
  const unverified = ["merged", "done", "live"].includes(task.state);
  return {
    status: unverified ? "No PR evidence" : task.state,
    next: unverified ? "Verify delivery" : task.waits || task.next || "Check task progress",
    blocked: unverified,
  };
}

export function landing(data: Briefings, now: number) {
  const parsed = schema.safeParse(data.releaseWindow);
  const plan = parsed.success && Date.parse(parsed.data.updated) <= now + clockSkew ? parsed.data : null;
  const updated = plan ? Date.parse(plan.updated) : 0;
  const stale = !data.modified || data.unavailable || now - data.modified > hour / 2 || data.modified > now + clockSkew;
  const outdated = stale || (!!plan && now - updated > 3 * hour);
  const tasks = new Map(data.tasks.map((task) => [task.id, task]));
  const owners = new Map(data.tasks.flatMap((t) => t.prs.map((p) => [p.n, t] as const)));
  const claimed = new Set<number>();
  const listed = new Set<string>();

  function row(id: string, title: string, task: Task | undefined, prs: Pull[], item?: z.infer<typeof itemSchema>) {
    const mismatch = item?.pr !== undefined && !prs.length;
    const current = mismatch
      ? { status: "PR link unverified", next: "Check #" + item.pr + " against " + id, blocked: true }
      : progress(prs, task);
    const status = stale ? "Unverified" : current.status;
    const complete = status === "Live" || (status === "Merged" && item?.target === "merge");
    const changed = !!item && prs.some((p) => Date.parse(p.pushed ?? "") > updated);
    const old = outdated || changed || !!current.blocked;
    const taskEstimate = task && status !== "Merged" && !mismatch ? recorded(task, now, stale) : "No ETA";
    const usePlan = !!item?.eta && !(taskEstimate !== "No ETA" && task && Date.parse(task.touched) > updated);
    const estimate = complete ? status : usePlan ? timing(item.eta, now, old).text : taskEstimate;
    return {
      id,
      title,
      task,
      status,
      estimate,
      prs: mismatch ? [item.pr] : prs.map((pr) => pr.n),
      scope: status === "Live" ? "live" : (item?.scope ?? "unassigned"),
      next: stale ? "Refresh tracker" : current.next,
      missed: estimate.includes("Past target · "),
      target: !complete && usePlan ? item.target : undefined,
      blocked: !!current.blocked,
      changed,
      item,
    } as const;
  }
  const items = (plan?.items ?? []).map((i) => {
    const task = i.pr && i.id === "#" + i.pr ? owners.get(i.pr) : tasks.get(i.id);
    const prs = task?.prs.filter((p) => !i.pr || i.pr === p.n) ?? [];
    listed.add(task?.id ?? i.id);
    for (const pr of prs) claimed.add(pr.n);
    return row(i.id, i.title, task, prs, i);
  });
  const pinned = new Set(data.releasePlan?.trains.filter((t) => t.source === "plan").map((t) => t.id));
  for (const task of data.tasks) {
    const prs = task.prs.filter((p) => !claimed.has(p.n) && (p.rawState === "open" || p.rawState === "merged"));
    if (
      !prs.length &&
      (listed.has(task.id) ||
        (!pinned.has(task.id) && (!task.eta || ["live", "merged", "done", "dropped", "parked"].includes(task.state))))
    )
      continue;
    items.push(row(task.id, task.display?.title || task.title, task, prs));
  }

  const candidates = items.filter((i) => i.item?.scope === "candidate");
  const planSemver = parseExactSemver(plan?.version);
  const releases = stale ? null : cockpit(data);
  const latestShipped = stale ? null : parseExactSemver(releases?.liveVersion ?? undefined)
    ?? latestShippedVersion(data, plan?.notes?.previous);
  const versionAlreadyShipped =
    !!planSemver && !!latestShipped && compareSemver(planSemver.parsed, latestShipped.parsed) <= 0;
  const candidatesDelivered = candidates.length > 0 && candidates.every((i) => i.scope === "live");
  const prGates = (plan?.gates ?? []).filter((g) => g.pr !== undefined);
  const gatePrsLive =
    candidates.length === 0 &&
    prGates.length > 0 &&
    prGates.every((g) => {
      const pr = owners.get(g.pr!)?.prs.find((p) => p.n === g.pr);
      return !!pr && live(pr);
    });
  const delivered = !stale && !!plan && (candidatesDelivered || versionAlreadyShipped || gatePrsLive);
  const liveVersion = releases?.liveVersion ?? (
    latestShipped && (!delivered || !planSemver || compareSemver(latestShipped.parsed, planSemver.parsed) >= 0)
      ? latestShipped.version
      : delivered
        ? planSemver?.version
        : latestShipped?.version);
  const mergedWaiting = releases?.next.map(({ pr, task, title }) => ({
    id: "#" + pr.n, title, task, prs: [pr.n],
  })) ?? [];
  const gates = (plan?.gates ?? []).map((gate) => {
    const pr = gate.pr ? owners.get(gate.pr)?.prs.find((p) => p.n === gate.pr) : undefined;
    return {
      label: gate.label,
      pr: gate.pr,
      done: !stale && !!pr && merged(pr),
      missing: !!gate.pr && !pr,
      blocked: !!pr && !!progress([pr]).blocked,
      reportedMerge: gate.reportedMerge,
      reported: !gate.pr && gate.done,
    };
  });
  const atRisk =
    !delivered &&
    (candidates.some((i) => i.scope !== "live" && (i.blocked || i.missed || i.changed)) ||
      gates.some((g) => g.missing || g.blocked));
  const production = timing(plan?.eta, now, outdated || atRisk);
  let estimate = plan?.estimate;
  const after = /^(\d{1,2})h after #(\d+) merges$/.exec(estimate ?? "");
  if (after && !outdated && gates.some(g => g.pr === Number(after[2]) && g.done)) {
    const n = Number(after[2]);
    const at = Date.parse(owners.get(n)?.prs.find(p => p.n === n)?.mergedAt ?? "");
    if (Number.isFinite(at) && at <= now) {
      const floor = Math.ceil((at + Number(after[1]) * hour) / 60000) * 60000;
      estimate = floor > now ? timing(new Date(floor).toISOString(), now, false).text + " Bangkok" : "Window open · time unconfirmed";
    }
  }
  return {
    plan,
    stale,
    outdated,
    gates,
    items,
    delivered,
    liveVersion,
    nextVersion: releases?.nextVersion,
    mergedWaiting,
    atRisk,
    production: delivered || (!candidates.length && !plan?.reported) ? "Not scheduled"
      : plan?.eta ? production.text
      : estimate ? (outdated ? "Last estimate · " : "") + estimate : "Not scheduled",
    invalid: data.releaseWindow !== undefined && !plan,
  };
}

type Report = { ref: string; history: { at: number; stage: string; detail: string }[] };

export function releaseSignal(data: Briefings, plan: ReturnType<typeof landing>["plan"], history: Report[]) {
  const notes = data.tasks.flatMap(t => t.prs.flatMap(pr => {
    if (pr.rawState !== "open") return [];
    const version = /^release notes\s+v?(\d+\.\d+\.\d+)(?=\s|$)/i.exec(pr.title ?? "")?.[1];
    return version ? [{ version, n: pr.n }] : [];
  }));
  const updates = history.flatMap(answer => {
    if (answer.ref !== plan?.decisionRef) return [];
    return answer.history.filter(e => (e.stage === "progress" || e.stage === "proof") && e.detail.trim());
  }).sort((a, b) => b.at - a.at);
  return { notes, updates };
}

export function reportedTiming(latest: Report["history"][number] | undefined, now: number) {
  if (!latest || latest.at > now || now - latest.at > 3 * hour) return;
  return latest.detail.trim().match(/(?:^|[.!?]\s+)(Expected deploy(?:ment)? (?:around|at|by) (?:[01]\d|2[0-3]):[0-5]\d (?:\+07|Bangkok|UTC)(?: [^.!?\n]{1,80})?\.?)$/i)?.[1];
}
