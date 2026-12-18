import { Reconciliation } from "./overview/Reconciliation";
import { PinnedWork } from "./overview/PinnedWork";
import { Fragment, useState } from "react";
import {
  ArrowRight,
  ArrowUpRight,
  Clock3,
  History,
  GitMerge,
  GitPullRequest,
  GitPullRequestClosed,
  CircleCheck,
  Hammer,
  Waypoints,
  MessageCircle,
  Newspaper,
  TriangleAlert,
  Ghost,
} from "lucide-react";
import { time, type Briefings, type Navigate, type Summary } from "./Briefing";
import type { Snapshot } from "@/lib/snapshot";
import { ownerWaits, staleAfterDays, useAskedTasks } from "@/lib/owner-wait";
import { ReleaseRail } from "./overview/ReleaseRail";
import { MergeTrainRail } from "./overview/MergeTrainRail";
import { Button } from "./ui/button";
import { DetailDialog } from "./DetailDialog";
import { WorkItem, stateLabel, duration } from "./WorkItem";
import { blocked, conflict, failed, deployed, onMain, open, releaseRows, nextAction } from "@/lib/releases";
import { BRIEFING_SLOTS, nextScheduledBangkokSlot, type BriefingsDayResponse } from "@/lib/summary";

function HistoryEntry({ report }: { report: Summary }) {
  const groups: [string, number[]][] = [
    ["No deployment proof", report.merged],
    ["Target unknown", report.unknownBase],
    ["Blocked", report.blockers],
    ["Drafts", report.drafts],
    ["Passing checks", report.openChecksPassed],
    ["On a branch", report.dependent],
    ["Live", report.deployed],
  ];
  return (
    <div className="space-y-4">
      <p>
        {report.nextSteps.length} open · {report.total} tracked
      </p>
      {!!report.coordinatorChecks?.length && (
        <section className="space-y-2">
          <h3 className="font-medium">Coordinator checks · {report.coordinatorChecks.length}</h3>
          {report.coordinatorChecks.map((c) => (
            <p key={c.id}>
              {c.id} · {c.reason} · {time(c.dueAt)}
            </p>
          ))}
        </section>
      )}
      {report.comparedAt ? (
        <>
          <h3 className="font-medium">
            {report.changed.length} changes since {time(report.comparedAt)}
          </h3>
          {report.changed.map((c) => (
            <p key={c.id}>
              {c.id} · {c.before === c.state ? "Details updated" : stateLabel(c.before) + " → " + stateLabel(c.state)}
            </p>
          ))}
        </>
      ) : (
        <p>No earlier comparable briefing.</p>
      )}
      {groups
        .filter(([, ns]) => ns.length)
        .map(([name, ns]) => (
          <p key={name}>
            {name} · {ns.map((n) => "#" + n).join(", ")}
          </p>
        ))}
      {!!report.missing.length && <p>Missing references · {report.missing.join(", ")}</p>}
      {report.nextSteps.map((s) => (
        <p key={s.id}>
          {s.id} · {s.title}
          <span className="block text-xs text-muted-foreground">
            {stateLabel(s.state)} · {s.next}
          </span>
        </p>
      ))}
    </div>
  );
}

function BriefingLink({ go }: { go: Navigate }) {
  return (
    <Button size="xs" variant="outline" onClick={() => go("summary")}>
      <Newspaper />
      Briefings
    </Button>
  );
}

const panel = "coord-panel min-w-0 p-3 sm:p-5";
const head = "flex items-center justify-between gap-2 border-b pb-2.5";
const title = "flex items-center gap-2 text-sm font-semibold";

function CoordinatorChecks({ data, now, go }: { data: Snapshot; now: number; go: Navigate }) {
  const report = data.briefing!.latest!;
  const checks = report.coordinatorChecks;
  if (!checks) return <p className="text-xs text-muted-foreground">Status timing unavailable for this scan.</p>;
  const stalled = (data.rotation?.active?.expires_at ?? 0) > now
    ? data.operations?.stalled?.filter(({ observed }) => now * 1000 - observed < 180000) ?? []
    : [];
  if (!checks.length && !stalled.length) return null;
  return (
    <div className="flex flex-wrap items-stretch gap-1 text-[13px]">
      {!!checks.length && (
        <button
          type="button"
          onClick={() => go("work", "coordinator")}
          className="flex min-w-0 flex-auto cursor-pointer flex-wrap items-center gap-x-2 gap-y-0.5 rounded-lg bg-muted px-3 py-2 text-left transition-colors hover:bg-muted/70"
        >
          <Clock3 className="size-4 text-attention-ink" />
          <strong className="font-medium">
            {checks.length} coordinator {checks.length === 1 ? "check" : "checks"} due · All lanes
          </strong>
          <span className="text-attention-ink tabular">
            {report.readAt - checks[0].dueAt < 60000 ? "Due now" : "Oldest " + duration(report.readAt - checks[0].dueAt) + " late"}
          </span>
          <span className="min-w-0 truncate text-xs text-muted-foreground">
            {checks[0].id} · {checks[0].reason}
          </span>
          <ArrowRight className="ml-auto size-4 shrink-0" />
        </button>
      )}
      {!!stalled.length && (
        <DetailDialog
          title="Main checks unchanged for at least an hour"
          trigger={
            <button type="button" className="flex cursor-pointer items-center gap-1.5 rounded-lg bg-attention/10 px-3 py-2 font-medium text-attention-ink hover:bg-attention/20">
              <TriangleAlert className="size-4" />
              Main · {stalled.length} unchanged ≥1h
              <ArrowUpRight className="size-4" />
            </button>
          }
        >
          <p className="text-xs text-muted-foreground">As of {time(stalled[0].observed)} Bangkok · Opening this list does not mark checks as seen.</p>
          <ul className="divide-y text-sm">
            {stalled.map(({ id, reason, action, since, observed, seen }) => (
              <li key={id} className="space-y-1 py-3">
                <div className="flex flex-wrap items-center gap-x-2">
                  <button
                    type="button"
                    className="cursor-pointer font-medium underline"
                    onClick={() => id.startsWith("message/") ? go("messages", "#" + id.slice(8))
                      : id.startsWith("attempt/") ? go("requests") : go("work", id)}
                  >
                    {id}
                  </button>
                  <span>{reason}</span>
                  <span className="text-xs text-muted-foreground tabular">
                    {duration(observed - since)} · {seen ? "Seen " + time(seen) : "Unseen"}
                  </span>
                </div>
                <p className="text-muted-foreground">{action}</p>
              </li>
            ))}
          </ul>
        </DetailDialog>
      )}
    </div>
  );
}

function SummaryPanel({
  data,
  now,
  go,
  briefingsDay,
}: {
  data: Snapshot;
  now: number;
  go: Navigate;
  briefingsDay?: BriefingsDayResponse | null;
}) {
  const briefing = data.briefing!;
  const report = { ...briefing.latest!, ...briefing.sinceSaved };
  const rows = releaseRows(briefing);
  const asked = useAskedTasks();
  const waits = ownerWaits(briefing.tasks, now * 1000, asked);
  const stuck = rows.filter(blocked);
  const changes = report.changed.filter((c) => c.before !== c.state);
  const stats = [
    {
      Icon: Hammer,
      n: (report.counts.building ?? 0) + (report.counts.active ?? 0),
      name: "Building",
      show: () => go("work", "building"),
    },
    { Icon: GitPullRequest, n: rows.filter(open).length, name: "Open PRs", show: () => go("releases", "Open") },
    { Icon: GitMerge, n: rows.filter(onMain).length, name: "Merged, unverified", show: () => go("releases", "On main") },
    { Icon: CircleCheck, n: rows.filter(deployed).length, name: "Verified live", show: () => go("releases", "Live") },
  ];
  const ms = now * 1000;
  const nextSlot = nextScheduledBangkokSlot(ms);
  return (
    <section aria-label="Summary" className={panel + " space-y-2 sm:space-y-3.5"}>
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-x-1.5 gap-y-1 text-xs text-muted-foreground tabular">
          <span className="hidden sm:inline">Bangkok</span>
          {BRIEFING_SLOTS.map((slot, index) => {
            const slotInfo = briefingsDay?.slots?.[slot];
            const hour = Number(slot.slice(0, 2));
            const today = new Date(ms + 7 * 3600000);
            const slotMs = Date.UTC(today.getUTCFullYear(), today.getUTCMonth(), today.getUTCDate(), hour - 7);
            const legacySaved = briefing.history.find((r) => r.slot === slotMs);
            const isSaved = slotInfo?.status === "published" || (!briefingsDay && Boolean(legacySaved));
            const isMissed = slotInfo?.status === "missed";
            const sep = index > 0 ? <span aria-hidden className="text-muted-foreground/60">·</span> : null;
            if (isSaved) {
              if (briefingsDay) {
                return (
                  <Fragment key={slot}>
                    {sep}
                    <button
                      type="button"
                      onClick={() => go("summary")}
                      className="inline-flex cursor-pointer items-center gap-1 py-1 font-medium text-primary hover:underline"
                    >
                      <CircleCheck className="hidden size-3 text-progress-ink sm:inline" />
                      {slot} saved
                    </button>
                  </Fragment>
                );
              }
              return (
                <Fragment key={slot}>
                  {sep}
                  <DetailDialog
                    title={"Briefing · " + time(slotMs) + " Bangkok"}
                    trigger={
                      <button className="inline-flex items-center gap-1 py-1 font-medium text-primary hover:underline" title={"Saved " + time(legacySaved!.readAt)}>
                        <CircleCheck className="hidden size-3 text-progress-ink sm:inline" />
                        {slot} saved
                      </button>
                    }
                  >
                    <HistoryEntry report={legacySaved!} />
                  </DetailDialog>
                </Fragment>
              );
            }
            if (isMissed) {
              return (
                <Fragment key={slot}>
                  {sep}
                  <button
                    type="button"
                    onClick={() => go("summary")}
                    className="cursor-pointer py-1 text-attention-ink hover:underline"
                  >
                    {slot} missed
                  </button>
                </Fragment>
              );
            }
            return (
              <Fragment key={slot}>
                {sep}
                <span className={!briefingsDay && slotMs <= ms ? "text-attention-ink" : undefined}>
                  {slot} {!briefingsDay && slotMs <= ms ? "unsaved" : "upcoming"}
                </span>
              </Fragment>
            );
          })}
          <span className="hidden sm:inline">· Next {nextSlot.slot} BKK</span>
        </div>
        <BriefingLink go={go} />
      </div>
      {ms - report.modified > 1800000 && (
        <p role="alert" className="text-xs text-attention-ink">
          Workboard last updated {time(report.modified)}. Check the source before acting.
        </p>
      )}
      <div className="space-y-1">
        <h1 className="text-balance text-[clamp(1.375rem,2.1vw,1.75rem)] font-semibold leading-tight tracking-tight">
          {waits.active.length
            ? waits.active.length + (waits.active.length === 1 ? " task waiting on you" : " tasks waiting on you")
            : "Nothing waiting on you"}
          <span className="text-muted-foreground"> · </span>
          <span className={stuck.length ? "text-exception-ink" : "text-muted-foreground"}>
            {stuck.length ? stuck.length + (stuck.length === 1 ? " blocked PR" : " blocked PRs") : "no blocked PRs"}
          </span>
        </h1>
        <DetailDialog
          title="Open work by status"
          trigger={
            <button type="button" className="cursor-pointer text-sm text-muted-foreground hover:text-foreground hover:underline tabular">
              {report.nextSteps.length} open tasks · {report.counts.waiting ?? 0} waiting · {report.counts.review ?? 0} in review
            </button>
          }
        >
          <div className="grid gap-3">
            {Object.entries(
              Object.entries(report.counts).reduce<Record<string, number>>((acc, [k, n]) => {
                const key = k.trim().toLowerCase() === "active" ? "building" : k;
                acc[key] = (acc[key] ?? 0) + n;
                return acc;
              }, {}),
            ).map(([key, n]) => (
              <p key={key} className="capitalize">
                {stateLabel(key)} · {n}
              </p>
            ))}
            <p>{report.total} tracked tasks</p>
            <div className="flex gap-2">
              <Button variant="outline" size="sm" onClick={() => go("work", "Board")}>Board</Button>
              <Button variant="outline" size="sm" onClick={() => go("work", "Gantt")}>Gantt</Button>
            </div>
          </div>
        </DetailDialog>
      </div>
      <CoordinatorChecks data={data} now={now} go={go} />
      <div className="grid grid-cols-2 gap-1 border-y py-1.5 @xl:grid-cols-4">
        {stats.map(({ Icon, n, name, show }) => (
          <button
            type="button"
            key={name}
            onClick={show}
            className="flex min-w-0 cursor-pointer items-center gap-2 rounded-md px-1.5 py-1.5 text-left transition-colors hover:bg-muted"
          >
            <Icon className={"size-4 shrink-0 " + (name === "Verified live" ? "text-progress-ink" : "text-muted-foreground")} />
            <strong className="text-base tabular">{n}</strong>
            <span className="min-w-0 text-xs leading-tight text-muted-foreground">{name}</span>
          </button>
        ))}
      </div>
      <div className="flex flex-wrap items-center gap-x-1 gap-y-1 text-xs">
        {report.comparedAt ? (
          <DetailDialog
            title="Changes since the previous briefing"
            trigger={
              <Button variant="ghost" size="xs" className="-ms-2 h-auto min-h-6 max-w-full whitespace-normal text-left">
                <History />
                <span>{changes.length} status changes <span className="hidden sm:inline">· {report.changed.length - changes.length} detail updates </span>
                since {time(report.comparedAt)}</span><ArrowUpRight />
              </Button>
            }
          >
            <HistoryEntry report={report} />
          </DetailDialog>
        ) : (
          <span className="text-muted-foreground">No earlier comparable briefing yet.</span>
        )}
        <span className="ml-auto flex flex-wrap gap-1">
          {!!report.dropped.length && (
            <DetailDialog
              title="Marked dropped · check for replacements"
              trigger={
                <Button variant="ghost" size="xs" className="text-muted-foreground">
                  <span className="font-medium text-foreground tabular">{report.dropped.length}</span> marked dropped
                </Button>
              }
            >
              {report.dropped.map((t) => (
                <div key={t.id} className="space-y-2 border-b py-3">
                  <p>
                    {t.id} · {t.title}
                  </p>
                  <p className="text-muted-foreground">{briefing.tasks.find((x) => x.id === t.id)?.next}</p>
                  <p>{t.note}</p>
                </div>
              ))}
            </DetailDialog>
          )}
          <Reconciliation data={data} briefing={briefing} go={go} />
        </span>
      </div>
      <PinnedWork data={briefing} />
    </section>
  );
}

function NeedsYou({ data, go, now }: { data: Briefings; go: Navigate; now: number }) {
  const asked = useAskedTasks();
  const { active, stale } = ownerWaits(data.tasks, now * 1000, asked);
  return (
    <section aria-label="Needs you" className={panel + " h-full"}>
      <div className={head}>
        <h2 className={title}>
          <MessageCircle className="size-4 text-muted-foreground" />
          Needs you
        </h2>
        <Button size="xs" variant="ghost" className="-me-1.5" onClick={() => go("work", "waiting-owner")}>
          {active.length} waiting on you
          <ArrowRight />
        </Button>
      </div>
      {active.length ? (
        <div className="divide-y">
          {active.slice(0, 3).map((w, index) => (
            <div key={w.task.id} className={index === 2 ? "hidden sm:block" : undefined}>
              <WorkItem task={w.task} data={data} decision wait={w} />
            </div>
          ))}
        </div>
      ) : (
        <p className="py-4 text-sm text-muted-foreground">Nothing is waiting on you right now.</p>
      )}
      {stale.length > 0 && (
        <button
          type="button"
          className="mt-1 flex w-full cursor-pointer items-center gap-1.5 border-t pt-2.5 text-left text-xs text-muted-foreground hover:text-foreground hover:underline"
          onClick={() => go("work", "waiting-owner")}
        >
          <Ghost className="size-3.5" aria-hidden />
          {stale.length} stale {stale.length === 1 ? "ghost" : "ghosts"} marked Needs you · closed PRs or untouched &gt;{staleAfterDays}d · coordinator cleanup
        </button>
      )}
    </section>
  );
}

function Blockers({ data, go, now }: { data: Briefings; go: Navigate; now: number }) {
  const rows = releaseRows(data);
  const stuck = rows.filter(blocked);
  const trains = (data.releasePlan?.trains ?? [])
    .filter((t) => t.source === "plan")
    .sort(
      (a, b) =>
        Number(rows.some((r) => r.train === b && blocked(r))) - Number(rows.some((r) => r.train === a && blocked(r))),
    );
  const bars = [
    ["Conflicts", rows.filter(conflict).length, "bg-attention"],
    ["Failed CI", rows.filter(failed).length, "bg-exception"],
    ["Blocked", stuck.length, "bg-muted-foreground"],
  ] as const;
  return (
    <section aria-label="Release blockers and feature trains" className={panel + " flex h-full flex-col gap-4"}>
      <div>
        <div className={head}>
          <h2 className={title}>
            <GitPullRequestClosed className="size-4 text-muted-foreground" />
            Release blockers
          </h2>
        </div>
        <div className="pt-1">
          {bars.map(([key, n, color]) => (
            <button
              key={key}
              type="button"
              onClick={() => go("releases", key)}
              className="flex w-full cursor-pointer items-center gap-3 rounded-md px-1 py-1.5 text-left text-[13px] transition-colors hover:bg-muted"
            >
              <span className="w-20 shrink-0">{key === "Blocked" ? "All blocked" : key}</span>
              <span className="h-1.5 grow overflow-hidden rounded-full bg-muted">
                <span style={{ width: (100 * n) / Math.max(1, stuck.length) + "%" }} className={"block h-full rounded-full " + color} />
              </span>
              <strong className="w-6 text-right tabular">{n}</strong>
              <ArrowUpRight className="size-3.5 text-muted-foreground" />
            </button>
          ))}
        </div>
      </div>
      <div className="flex flex-1 flex-col">
        <div className={head}>
          <h2 className={title}>
            <Waypoints className="size-4 text-muted-foreground" />
            Feature trains
          </h2>
          <Button variant="ghost" size="xs" className="-me-1.5" onClick={() => go("releases", "trains")}>
            Releases
            <ArrowRight />
          </Button>
        </div>
        {!trains.length && <p className="py-3 text-sm text-muted-foreground">No planned trains in this snapshot.</p>}
        <div className="flex flex-1 flex-col divide-y">
          {trains.slice(0, 4).map((t) => {
            const members = rows.filter((r) => r.train === t);
            return (
              <button
                key={t.id}
                type="button"
                onClick={() => go("releases", members.length ? t.id : "trains")}
                className="flex w-full flex-1 cursor-pointer items-center justify-between gap-3 py-2.5 text-left text-[13px] transition-colors hover:bg-muted/60"
              >
                <span className="min-w-0 space-y-0.5">
                  <span className="block font-medium leading-5 [overflow-wrap:anywhere]">{t.title}</span>
                  <span className={"block text-xs " + (members.some(blocked) ? "text-exception-ink" : "text-muted-foreground")}>
                    {nextAction(members, t.stages)}
                  </span>
                </span>
                <span className="grid w-20 shrink-0 gap-1 text-right text-xs text-muted-foreground tabular">
                  <span className="flex gap-0.5" aria-hidden>
                    {t.stages.map((s, i) => {
                      const prs = members.filter((r) => s.prs.includes(r.n));
                      return (
                        <span
                          key={i}
                          className={
                            "h-2 min-w-0 flex-1 rounded-sm " +
                            (prs.some(blocked)
                              ? "bg-exception"
                              : prs.length && prs.every(deployed)
                                ? "bg-progress"
                                : prs.some(open)
                                  ? "bg-blocked"
                                  : "bg-muted")
                          }
                        />
                      );
                    })}
                  </span>
                  <span>{t.stages.length} stages</span>
                  {t.updatedAt ? (
                    <time dateTime={new Date(t.updatedAt).toISOString()} title={"Updated " + time(t.updatedAt) + " Bangkok"}
                      className="inline-flex items-center justify-end gap-1 whitespace-nowrap">
                      <Clock3 className="size-3" /><span className="sr-only">Updated </span>
                      {t.updatedAt > now * 1000 ? "Just now" : duration(now * 1000 - t.updatedAt) + " ago"}
                    </time>
                  ) : <span>Time unknown</span>}
                </span>
              </button>
            );
          })}
          {trains.length > 4 && (
            <button
              type="button"
              onClick={() => go("releases", "trains")}
              className="w-full cursor-pointer py-2 text-left text-xs text-muted-foreground hover:text-foreground"
            >
              +{trains.length - 4} more trains
            </button>
          )}
        </div>
      </div>
    </section>
  );
}

type Tab = "needs" | "blockers" | "release";

/** Owner overview: summary, then what needs the owner beside what blocks release, with a release rail. */
export function Dashboard({
  data,
  now,
  go,
  briefingsDay,
}: {
  data: Snapshot;
  now: number;
  go: Navigate;
  briefingsDay?: BriefingsDayResponse | null;
}) {
  const [tab, setTab] = useState<Tab>("needs");
  const asked = useAskedTasks();
  const briefing = data.briefing;
  if (!briefing || !briefing.latest || briefing.unavailable)
    return (
      <section className={panel + " flex flex-wrap items-center justify-between gap-2"}>
        <p role="alert" className="text-sm">
          {briefing ? "Workboard unavailable. Current progress is unknown." : "No workboard comparison available for this project."}
        </p>
        {briefing && <BriefingLink go={go} />}
      </section>
    );
  const rows = releaseRows(briefing);
  const waiting = ownerWaits(briefing.tasks, now * 1000, asked).active.length;
  const tabs: [Tab, string, number | null][] = [
    ["needs", "Needs you", waiting],
    ["blockers", "Blockers", rows.filter(blocked).length],
    ["release", "Release", null],
  ];
  const shown = (t: Tab) => (tab === t ? "" : "hidden ") + "@[60rem]:block";
  return (
    <div className="@container">
      <div className="grid gap-4 @[60rem]:grid-cols-[minmax(0,1fr)_minmax(15rem,18rem)]">
        <div className="grid min-w-0 gap-4 @[60rem]:grid-rows-[auto_1fr]">
          <SummaryPanel data={data} now={now} go={go} briefingsDay={briefingsDay} />
          <div role="group" aria-label="Overview sections" className="coord-panel flex gap-1 p-1 @[60rem]:hidden">
            {tabs.map(([id, name, n]) => (
              <button
                key={id}
                type="button"
                aria-pressed={tab === id}
                onClick={() => setTab(id)}
                className={
                  "flex flex-1 cursor-pointer items-center justify-center gap-1 rounded-md px-1 py-2 text-[13px] font-medium transition-colors " +
                  (tab === id ? "bg-accent text-foreground" : "text-muted-foreground hover:text-foreground")
                }
              >
                {name}
                {n !== null && <span className="tabular text-xs text-muted-foreground">{n}</span>}
              </button>
            ))}
          </div>
          <div className="grid min-w-0 gap-4 @[60rem]:grid-cols-[minmax(0,1.1fr)_minmax(0,1fr)]">
            <div className={shown("needs")}>
              <NeedsYou data={briefing} go={go} now={now} />
            </div>
            <div className={shown("blockers")}>
              <Blockers data={briefing} go={go} now={now} />
            </div>
          </div>
        </div>
        <aside aria-label="Release outlook" className={shown("release") + " " + panel + " space-y-3 sm:space-y-6"}>
          <ReleaseRail data={briefing} now={now * 1000} go={go} />
          <div className="border-t pt-3 sm:pt-5">
            <MergeTrainRail rows={rows} go={go} />
          </div>
        </aside>
      </div>
    </div>
  );
}
