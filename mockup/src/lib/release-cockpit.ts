import type { Briefings, Task } from "@/components/Briefing";
import { isCiFailed, normalizeTaskState } from "./domain-constants.ts";
import type { Pull } from "./releases";

export type Group = "Bug fixes" | "Features & improvements" | "Internal · CI · tooling";
export const groups: Group[] = ["Bug fixes", "Features & improvements", "Internal · CI · tooling"];

export type Shipment = { pr: Pull; task: Task; title: string; group: Group; at: number };
export type Deploy = { sha: string; semver: Semver | null; version: string | null; at: number; items: Shipment[] };
export type CandidateStatus = "Ready to cut" | "Approvals needed" | "Checks pending" | "Checks failed" | "Nothing to ship";

export type Semver = readonly [number, number, number];

const semverPattern = /\bv?(\d{1,4})\.(\d{1,4})\.(\d{1,4})\b/g;
const internal =
  /\b(ci|tests?|testing|verify|lint|clippy|tooling|release notes|docs?|refactor|chore|build|workflow|shards?|pipeline|guard|benchmark|budget)\b/i;
const bug = /\b(fix(es|ed)?|bug|broken|crash|regression|wrong|stale|restore[sd]?|missing|no longer)\b/i;
const running = ["in_progress", "queued", "pending", "waiting", "requested"];

export const compareSemver = (a: Semver, b: Semver) => a[0] - b[0] || a[1] - b[1] || a[2] - b[2];
export const formatSemver = (v: Semver) => v.join(".");

const newest = (list: (Semver | null)[]) =>
  list.filter((v): v is Semver => v !== null).sort((a, b) => compareSemver(b, a))[0] ?? null;

export function releaseVersion(title: string | undefined): Semver | null {
  if (!title || !/release/i.test(title)) return null;
  return parseVersion(title);
}

export function releaseNotesVersion(title: string | undefined): string | null {
  return /^release notes\s+v?(\d+\.\d+\.\d+)(?=\s|$)/i.exec(title ?? "")?.[1] ?? null;
}

export function parseVersion(title?: string | null): Semver | null {
  if (!title) return null;
  return newest([...title.matchAll(semverPattern)].map((m): Semver => [Number(m[1]), Number(m[2]), Number(m[3])]));
}

export function plainTitle(title: string) {
  const plain = title
    .replace(/^\s*(fix|feat|feature|chore|ci|perf|refactor|test|docs|build)(\([^)]*\))?!?:\s*/i, "")
    .replace(/\s*\(do not review\)\s*$/i, "")
    .trim();
  return plain.charAt(0).toUpperCase() + plain.slice(1);
}

export function groupOf(pr: Pull): Group {
  const title = pr.title ?? "";
  if (pr.kind === "CI" || pr.kind === "Maintenance" || internal.test(title) || releaseVersion(title)) return "Internal · CI · tooling";
  if (pr.kind === "Bug" || bug.test(title)) return "Bug fixes";
  return "Features & improvements";
}

const at = (value: string | undefined) => {
  const ms = Date.parse(value ?? "");
  return Number.isFinite(ms) ? ms : 0;
};

const shipment = (pr: Pull, task: Task): Shipment => ({
  pr,
  task,
  title: plainTitle(pr.title || task.display?.title || task.title),
  group: groupOf(pr),
  at: at(pr.mergedAt),
});

export function cockpit(data: Briefings, openGates: string[] = []) {
  const all = data.tasks.flatMap((task) => task.prs.map((pr) => ({ pr, task })));
  const byDeploy = new Map<string, Shipment[]>();
  for (const { pr, task } of all)
    if (pr.state === "deployed" && pr.live) byDeploy.set(pr.live, [...(byDeploy.get(pr.live) ?? []), shipment(pr, task)]);
  const deploys: Deploy[] = [...byDeploy.entries()]
    .map(([sha, items]) => {
      const semver = newest(items.map((i) => releaseVersion(i.pr.title)));
      return {
        sha,
        semver,
        version: semver && formatSemver(semver),
        at: Math.max(...items.map((i) => i.at)),
        items: items.sort((a, b) => b.at - a.at),
      };
    })
    .sort((a, b) => b.at - a.at);
  const production = data.production;
  const version = parseVersion(production?.version) ?? parseVersion(production?.message);
  const sha = production?.sha;
  if (sha) {
    const index = deploys.findIndex((d) => d.sha === sha);
    const matched = index < 0 ? null : deploys.splice(index, 1)[0];
    const semver = version ?? matched?.semver ?? null;
    deploys.unshift({
      sha,
      semver,
      version: semver && formatSemver(semver),
      at: at(production.at ?? undefined) || matched?.at || 0,
      items: matched?.items ?? [],
    });
  }
  const current: Deploy | undefined = deploys[0];
  const liveVersion = version ?? newest(deploys.map((d) => d.semver));
  const cutoff = Math.max(current?.at ?? 0, at(production?.at ?? undefined));
  const merged = all
    .filter(({ pr }) => pr.state === "merged on main")
    .map(({ pr, task }) => shipment(pr, task))
    .sort((a, b) => b.at - a.at);
  const next = merged.filter((s) => s.at > cutoff);
  const unrecorded = merged.filter((s) => s.at <= cutoff);
  const proposed = [...next.map((s) => s.pr), ...all.filter(({ pr }) => pr.rawState === "open").map(({ pr }) => pr)]
    .map((pr) => releaseVersion(pr.title))
    .filter((v): v is Semver => v !== null && (!liveVersion || compareSemver(v, liveVersion) > 0))
    .sort((a, b) => compareSemver(a, b))[0];
  const nextVersion = proposed
    ? { version: formatSemver(proposed), inferred: false }
    : liveVersion
      ? { version: formatSemver([liveVersion[0], liveVersion[1], liveVersion[2] + 1]), inferred: true }
      : null;
  const almost = all
    .filter(
      ({ pr }) =>
        pr.rawState === "open" && !pr.draft && pr.base === "main" && pr.checks === "success" && pr.merge !== "DIRTY",
    )
    .map(({ pr, task }) => ({ ...shipment(pr, task), at: at(pr.pushed) }))
    .sort((a, b) => Number(b.pr.merge === "CLEAN") - Number(a.pr.merge === "CLEAN") || b.at - a.at);
  const checksFailed = next.filter((s) => isCiFailed(s.pr.checks));
  const checksPending = next.filter((s) => running.includes(s.pr.checks ?? ""));
  const approvals = next.filter((s) => normalizeTaskState(s.task.state) === "waiting-owner");
  const status: CandidateStatus = !next.length
    ? "Nothing to ship"
    : checksFailed.length
      ? "Checks failed"
      : checksPending.length
        ? "Checks pending"
        : approvals.length || openGates.length
          ? "Approvals needed"
          : "Ready to cut";
  return {
    current,
    liveVersion: liveVersion ? formatSemver(liveVersion) : null,
    nextVersion,
    next,
    waitingToShip: next.length,
    unrecorded,
    almost,
    deploys,
    status,
    checksFailed,
    checksPending,
    approvals,
    openGates,
  };
}

export const buildReleaseCockpit = cockpit;

export function liveProductionInfo(data: Pick<Briefings, "production" | "tasks">, openGates: string[] = []) {
  const view = cockpit(data as Briefings, openGates);
  return {
    liveVersion: view.liveVersion,
    liveCommit: view.current?.sha ?? data.production?.sha ?? null,
    liveAt: view.current?.at ?? 0,
    nextVersion: view.nextVersion,
    waitingToShip: view.waitingToShip,
    next: view.next,
    unrecorded: view.unrecorded,
    current: view.current,
    status: view.status,
  };
}

export type Cockpit = ReturnType<typeof cockpit>;
