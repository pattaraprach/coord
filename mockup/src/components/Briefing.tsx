import { useState } from "react";
import { ArrowRight, ChevronRight, Clock3, GitPullRequest, Layers3 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Badge } from "@/components/reui/badge";

export type NextStep = {
  id: string;
  title: string;
  next: string;
  who: string;
  waits: string;
  state: string;
  quiet: boolean;
};
type Pull = { n: number; state: string; base: string; live: string };
export type Task = NextStep & { prs: Pull[]; touched: string; eta: string };
export type Summary = {
  dropped: { id: string; title: string; note: string | null }[];
  readAt: number;
  modified: number;
  comparedAt: number | null;
  changed: { id: string; before: string; state: string }[];
  missing: string[];
  nextSteps: NextStep[];
  needsAttention: string[];
  drafts: number[];
  counts: Record<string, number>;
  coverage?: "active";
  total: number;
  unmatched: number;
  merged: number[];
  dependent: number[];
  deployed: number[];
  blockers: number[];
  unknownBase: number[];
  openChecksPassed: number[];
};
export type Briefings = {
  unavailable: boolean;
  latest: Summary | null;
  history: (Summary & { slot: number })[];
  next: number;
  tasks: Task[];
  modified: number | null;
};

export const time = (ms: number) =>
  new Date(ms).toLocaleString("en-GB", {
    timeZone: "Asia/Bangkok",
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
  });
const numbers = (rows: number[]) => rows.map((n) => "#" + n).join(", ") || "None recorded";

export function Evidence({ tasks }: { tasks: Task[] }) {
  return tasks.map((task) => (
    <div key={task.id} className="space-y-1 rounded-md bg-muted/50 p-3 text-xs">
      <p className="font-medium">
        {task.id} · {task.title}
      </p>
      <p>
        Board marked {task.state} {task.who && " · " + task.who} {task.quiet && " · Quiet for 12h"}
      </p>
      {task.next && <p>{task.next}</p>}
      {task.waits && <p>Waiting on {task.waits}</p>}
      <p className="text-muted-foreground">
        {task.prs.length
          ? task.prs
              .map(
                (pr) =>
                  "#" +
                  pr.n +
                  " " +
                  pr.state +
                  (pr.state === "deployed" ? " " + pr.live : pr.base ? " → " + pr.base : ""),
              )
              .join(" · ")
          : "No linked PR recorded"}
      </p>
    </div>
  ));
}

const colors: Record<string, string> = {
  building: "bg-progress",
  review: "bg-blocked",
  ready: "bg-ring",
  waiting: "bg-attention",
  "waiting-owner": "bg-exception",
  planned: "bg-muted-foreground",
  live: "bg-progress",
  dropped: "bg-exception",
};

function TaskRow({ row, children }: { row: NextStep; children?: React.ReactNode }) {
  return (
    <details className="group">
      <summary className="flex cursor-pointer items-center gap-3 py-3 hover:bg-sidebar">
        <span className={`size-2 shrink-0 rounded-full ${colors[row.state] ?? "bg-muted-foreground"}`} />
        <span className="hidden w-12 shrink-0 text-xs text-muted-foreground tabular sm:block">{row.id}</span>
        <span className="min-w-0 flex-1">
          <span className="line-clamp-2 text-sm font-medium leading-5">{row.title}</span>
          <span className="mt-1 block truncate text-xs text-muted-foreground">
            {row.next || row.waits || row.who || "Next step missing"}
          </span>
        </span>
        <Badge
          size="sm"
          variant={
            row.quiet || row.state === "waiting"
              ? "warning-light"
              : row.state === "building"
                ? "success-light"
                : row.state === "review"
                  ? "info-light"
                  : "secondary"
          }
        >
          {row.quiet ? "Quiet" : row.state}
        </Badge>
        <ChevronRight aria-hidden className="size-4 text-muted-foreground group-open:rotate-90" />
      </summary>
      <div className="space-y-2 rounded-lg bg-muted/50 p-4 text-[13px] [overflow-wrap:anywhere]">
        <p className="font-medium">
          {row.id} · {row.title}
        </p>
        <p>
          {row.state} · {row.who || "Unassigned"} {row.quiet && " · No recorded progress for 12h"}
        </p>
        <p>{row.next || "No next step recorded"}</p>
        {row.waits && <p>Waiting on {row.waits}</p>}
        {children}
      </div>
    </details>
  );
}

function releaseGroups(report: Summary): [string, number[]][] {
  return [
    ["Verify deployment", report.merged],
    ["Check target branch", report.unknownBase],
    ["Resolve checks or conflicts", report.blockers],
    ["In draft", report.drafts],
    ["Passing checks", report.openChecksPassed],
    ["Merged on a branch", report.dependent],
    ["Deployment recorded", report.deployed],
  ];
}

type Page = "work" | "releases" | "requests" | "messages" | "overview";
export type Navigate = (page: Page, filter?: string) => void;

export function Briefing({
  data,
  now,
  go,
  links,
  pending,
}: {
  data: Briefings;
  now: number;
  go: Navigate;
  links: number;
  pending: number;
}) {
  const [index, setIndex] = useState(data.latest ? -1 : 0);
  const report = index === -1 ? data.latest : data.history[index];
  const steps = report?.nextSteps ?? [];
  const current = index === -1;
  const review: [number, string, Page, string][] = [
    [links, "Possible follow-ups", "requests", "follow"],
    [report?.unmatched ?? 0, "Requests without a match", "requests", "unmatched"],
    [pending, "Unlinked messages", "messages", ""],
  ];
  return (
    <>
      {data.unavailable && (
        <p role="alert" className="text-exception-ink">
          Workboard unavailable. Showing the last saved briefing if available.
        </p>
      )}
      {report && (
        <div className="space-y-7">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div>
              <h1 className="text-2xl font-semibold tracking-tight">Work briefing</h1>
              <p className="mt-1 text-xs text-muted-foreground">
                Read {time(report.readAt)} · {now >= data.next ? "Overdue since " : "Next "}
                {time(data.next)} Bangkok
              </p>
            </div>
            <label className="flex items-center gap-1.5 rounded-lg border px-2.5 py-1.5 text-[13px]">
              <Clock3 className="size-4 text-muted-foreground" />
              <select aria-label="Briefing time" value={index} onChange={(e) => setIndex(+e.target.value)}>
                {data.latest && <option value={-1}>Latest briefing</option>}
                {data.history.map((record, i) => (
                  <option key={record.slot} value={i}>
                    {time(record.slot)}
                  </option>
                ))}
              </select>
            </label>
          </div>
          {(current ? now : report.readAt) - report.modified > 1800000 && (
            <p className="text-attention-ink">No recent workboard write. Check the source before acting.</p>
          )}
          <div className="grid items-start gap-9 xl:grid-cols-[minmax(0,1fr)_18rem]">
            <div className="min-w-0 space-y-7">
              <div className="space-y-4 rounded-xl border p-5">
                <div className="flex items-baseline gap-2">
                  <strong className="text-3xl font-semibold tracking-tight tabular">{steps.length}</strong>
                  <span className="font-medium">open tasks</span>
                  <span className="ml-auto text-xs text-muted-foreground">
                    {report.total} {report.coverage === "active" ? "tracked tasks" : "possible matches"}
                  </span>
                </div>
                {!!steps.length && (
                  <div className="flex h-2 gap-0.5 overflow-hidden rounded-full" aria-hidden>
                    {Object.entries(report.counts).map(([key, n]) => (
                      <span key={key} style={{ flex: n }} className={colors[key] ?? "bg-muted-foreground"} />
                    ))}
                  </div>
                )}
                <div className="flex flex-wrap gap-x-5 gap-y-2 text-[13px]">
                  {Object.entries(report.counts).map(([key, n]) => (
                    <button
                      disabled={!current}
                      key={key}
                      onClick={() => go("work", key)}
                      className="flex items-center gap-1.5 enabled:cursor-pointer enabled:hover:underline"
                    >
                      <span className={`size-2 rounded-full ${colors[key] ?? "bg-muted-foreground"}`} />
                      <span className="capitalize">{key}</span>
                      <span className="text-muted-foreground tabular">{n}</span>
                    </button>
                  ))}
                </div>
                {report.comparedAt && (
                  <details className="border-t pt-3 text-[13px]">
                    <summary className="cursor-pointer">
                      {report.changed.length} changes since {time(report.comparedAt)}
                    </summary>
                    {report.changed.map((c) => (
                      <p key={c.id} className="mt-2">
                        {c.id} · {c.before === c.state ? c.state + " · details updated" : c.before + " → " + c.state}
                      </p>
                    ))}
                  </details>
                )}
              </div>
              <section>
                <div className="flex items-center justify-between border-b pb-3">
                  <h2 className="text-base font-semibold">Next steps</h2>
                  {current && (
                    <Button variant="ghost" size="sm" onClick={() => go("work")}>
                      All work <ArrowRight />
                    </Button>
                  )}
                </div>
                <div className="divide-y">
                  {steps.slice(0, current ? 7 : steps.length).map((row) => (
                    <TaskRow key={row.id} row={row} />
                  ))}
                  {!steps.length && <p className="py-4 text-muted-foreground">No open tasks in this view.</p>}
                </div>
              </section>
            </div>
            <aside className="min-w-0 space-y-7 text-[13px] [overflow-wrap:anywhere]">
              <section>
                <h2 className="mb-2 flex items-center gap-2 text-sm font-semibold">
                  <Layers3 className="size-4 text-muted-foreground" />
                  Review
                </h2>
                {current &&
                  review.map(([n, label, page, filter]) => (
                    <button
                      key={label}
                      onClick={() => go(page, filter)}
                      className="flex w-full cursor-pointer items-center justify-between gap-2 py-2 text-left hover:underline"
                    >
                      {label}
                      <span className="tabular text-muted-foreground">{n}</span>
                    </button>
                  ))}
                {!!report.missing.length && <p>Missing IDs · {report.missing.join(", ")}</p>}
                {!!report.needsAttention.length && (
                  <details className="text-attention-ink">
                    <summary className="cursor-pointer">Needs attention · {report.needsAttention.length}</summary>
                    <p className="mt-1">{report.needsAttention.join(", ")}</p>
                  </details>
                )}
                {!!report.dropped.length && (
                  <details className="mt-2 text-attention-ink">
                    <summary className="cursor-pointer">Dropped work · {report.dropped.length}</summary>
                    {report.dropped.map((task) => (
                      <details key={task.id} className="mt-2 rounded-lg bg-attention-soft p-3 text-attention-ink">
                        <summary className="cursor-pointer font-medium">Dropped · {task.id}</summary>
                        <p className="mt-2">{task.title}</p>
                        <p className="mt-1">{task.note || "No note recorded"}</p>
                      </details>
                    ))}
                  </details>
                )}
              </section>
              <section className="space-y-3 border-t pt-5">
                <h2 className="flex items-center gap-2 text-sm font-semibold">
                  <GitPullRequest className="size-4 text-muted-foreground" />
                  Release plan
                </h2>
                {releaseGroups(report)
                  .filter(([, ids]) => ids.length)
                  .map(([label, ids]) => (
                    <details key={label}>
                      <summary className="cursor-pointer">
                        <span className="float-right tabular text-muted-foreground">{ids.length}</span>
                        {label}
                      </summary>
                      <p className="mt-2 text-muted-foreground">{numbers(ids)}</p>
                    </details>
                  ))}
                <p className="text-xs leading-5 text-muted-foreground">
                  No confirmed release date. Merges need separate deployment evidence.
                </p>
                {current && (
                  <Button variant="outline" size="sm" onClick={() => go("releases")}>
                    View pull requests <ArrowRight />
                  </Button>
                )}
              </section>
            </aside>
          </div>
        </div>
      )}
    </>
  );
}

export function Tracker({ data, releases, initial }: { data: Briefings; releases: boolean; initial: string }) {
  const [term, setTerm] = useState("");
  const [filter, setFilter] = useState(initial || (releases ? "all" : "open"));
  const tasks = data.tasks;
  const rows = releases
    ? tasks.flatMap((t) =>
        t.prs.map((pr) => ({ ...t, state: pr.state, quiet: false, prs: [pr], title: "#" + pr.n + " · " + t.title })),
      )
    : tasks;
  const shown = rows
    .filter(
      (t) =>
        filter === "all" ||
        (filter === "open" ? data.latest?.nextSteps.some((s) => s.id === t.id) : t.state === filter),
    )
    .filter((t) =>
      [t.title, t.id, t.who, t.next, t.waits, ...t.prs.map((p) => "#" + p.n)].some((v) =>
        v?.toLowerCase().includes(term.trim().toLowerCase()),
      ),
    );
  return (
    <section className="space-y-5">
      <h1 className="text-2xl font-semibold tracking-tight">{releases ? "Releases" : "Work"}</h1>
      <p className="text-muted-foreground">
        {releases
          ? "Workboard pull requests. A merge alone does not establish deployment."
          : "Open work, tasks updated in the last 24 hours and earlier conversation matches. Most recent updates first."}
      </p>
      <div className="flex flex-wrap gap-2">
        <Input
          aria-label="Search work"
          className="max-w-xs"
          placeholder="Search tasks or PRs"
          type="search"
          value={term}
          onChange={(e) => setTerm(e.target.value)}
        />
        <select
          aria-label="Status"
          value={filter}
          onChange={(e) => setFilter(e.target.value)}
          className="rounded-lg border px-3 text-[13px] capitalize"
        >
          {Array.from(new Set([...(releases ? [] : ["open"]), "all", ...rows.map((t) => t.state)])).map((k) => (
            <option key={k} value={k}>
              {k}
            </option>
          ))}
        </select>
      </div>
      <div className="divide-y border-y">
        {shown.map((t) => (
          <TaskRow key={t.id + "-" + t.prs[0]?.n} row={t}>
            {t.touched && <p>Last update · {t.touched}</p>}
            {t.prs.map((pr) => (
              <p key={pr.n}>
                #{pr.n} · {pr.state} · {pr.base || "Unknown target"} {pr.live}
              </p>
            ))}
          </TaskRow>
        ))}
      </div>
      {!shown.length && <p>{data.unavailable ? "Workboard unavailable." : "No matching work."}</p>}
    </section>
  );
}
