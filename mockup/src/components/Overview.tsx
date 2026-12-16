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
  TriangleAlert,
} from "lucide-react";
import { time, type Briefings, type Navigate, type Summary } from "./Briefing";
import { Button } from "./ui/button";
import { DetailDialog } from "./DetailDialog";
import { WorkItem, stateLabel, duration } from "./WorkItem";
import { blocked, conflict, failed, deployed, onMain, open, releaseRows, nextAction } from "@/lib/releases";
import {
  Timeline,
  TimelineContent,
  TimelineDate,
  TimelineHeader,
  TimelineIndicator,
  TimelineItem,
  TimelineSeparator,
  TimelineTitle,
} from "./reui/timeline";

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
  const report = data.latest;
  const log = (
    <DetailDialog
      title="Briefing history · Bangkok"
      trigger={
        <Button size="sm" variant="outline">
          <History />
          Briefings
        </Button>
      }
    >
      {data.history.length ? (
        <Timeline>
          {data.history.map((r, i) => (
            <TimelineItem key={r.slot} step={i + 1}>
              <TimelineHeader>
                <TimelineDate>{time(r.readAt)}</TimelineDate>
                <TimelineTitle>
                  {r.nextSteps.length} open · {r.blockers.length} blocked PRs
                </TimelineTitle>
              </TimelineHeader>
              <TimelineIndicator />
              {i + 1 < data.history.length && <TimelineSeparator />}
              <TimelineContent>
                <DetailDialog
                  title={"Briefing · " + time(r.readAt)}
                  trigger={
                    <Button variant="outline" size="sm">
                      Read briefing
                    </Button>
                  }
                >
                  <HistoryEntry report={r} />
                </DetailDialog>
              </TimelineContent>
            </TimelineItem>
          ))}
        </Timeline>
      ) : (
        <p>No saved briefings yet.</p>
      )}
    </DetailDialog>
  );
  if (!report || data.unavailable)
    return (
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p role="alert">Workboard unavailable. Current progress is unknown.</p>
        {log}
      </div>
    );
  const checks = report.coordinatorChecks;
  const tasks = data.tasks;
  const owners = tasks.filter((t) => t.state === "waiting-owner");
  const rows = releaseRows(data);
  const stuck = rows.filter(blocked);
  const trains = (data.releasePlan?.trains ?? [])
    .filter((t) => t.source === "plan")
    .sort(
      (a, b) =>
        Number(rows.some((r) => r.train === b && blocked(r))) - Number(rows.some((r) => r.train === a && blocked(r))),
    );
  const waiting = report.counts.waiting ?? 0;
  const stats = [
    { Icon: Hammer, n: report.counts.building ?? 0, name: "Building", show: () => go("work", "building") },
    { Icon: GitPullRequest, n: rows.filter(open).length, name: "Open PRs", show: () => go("releases", "Open") },
    {
      Icon: GitMerge,
      n: rows.filter(onMain).length,
      name: "Merged, unverified",
      show: () => go("releases", "On main"),
    },
    { Icon: CircleCheck, n: rows.filter(deployed).length, name: "Verified live", show: () => go("releases", "Live") },
  ];
  const changes = report.changed.filter((c) => c.before !== c.state);
  return (
    <div className="space-y-6">
      <header className="space-y-3">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <p className="flex flex-wrap items-center gap-1.5 text-xs text-muted-foreground">
            <Clock3 className="size-3.5" /> {time(report.readAt)} ·{" "}
            {now >= data.next ? "Overdue since" : "Next briefing"} {time(data.next)} Bangkok
          </p>
          {log}
        </div>
        {now - report.modified > 1800000 && (
          <p role="alert" className="text-sm text-attention-ink">
            Workboard last updated {time(report.modified)}. Check the source before acting.
          </p>
        )}
        <h1 className="text-[clamp(1.375rem,2vw,1.875rem)] font-semibold leading-tight tracking-tight">
          {owners.length
            ? owners.length + (owners.length === 1 ? " task waiting on you" : " tasks waiting on you")
            : "No tasks waiting on you"}
          <span className="hidden text-muted-foreground sm:inline"> · </span>
          <span className={"block sm:inline " + (stuck.length ? "text-exception-ink" : "")}>
            {stuck.length} blocked PRs
          </span>
        </h1>
        <p className="text-sm text-muted-foreground">
          {report.nextSteps.length} open tasks · {waiting} waiting · {report.counts.review ?? 0} in review
        </p>
        {checks === undefined && (
          <p className="text-xs text-muted-foreground">Status timing unavailable for this scan.</p>
        )}
        {!!checks?.length && (
          <button
            type="button"
            onClick={() => go("work", "coordinator")}
            className="flex w-full cursor-pointer flex-wrap items-center gap-x-2 gap-y-1 rounded-lg bg-muted px-3 py-2 text-left text-sm hover:bg-muted/70"
          >
            <Clock3 className="size-4 text-attention-ink" />
            <strong className="font-medium">
              {checks.length} coordinator {checks.length === 1 ? "check" : "checks"} due
            </strong>
            <span className="text-attention-ink">
              {report.readAt - checks[0].dueAt < 60000
                ? "Due now"
                : "Oldest " + duration(report.readAt - checks[0].dueAt) + " late"}
            </span>
            <span className="text-xs text-muted-foreground">
              {checks[0].id} · {checks[0].reason}
            </span>
            <ArrowRight className="ml-auto size-4" />
          </button>
        )}
        <div className="grid grid-cols-2 gap-2 border-y py-2 lg:grid-cols-4">
          {stats.map(({ Icon, n, name, show }) => (
            <button
              type="button"
              key={name}
              onClick={show}
              className="flex cursor-pointer items-center gap-2 rounded-md px-1.5 py-2 text-left hover:bg-muted"
            >
              <Icon
                className={
                  "size-4 shrink-0 " + (name === "Verified live" ? "text-progress-ink" : "text-muted-foreground")
                }
              />
              <strong className="text-lg tabular">{n}</strong>
              <span className="text-xs text-muted-foreground">{name}</span>
            </button>
          ))}
        </div>
        {report.comparedAt ? (
          <DetailDialog
            title="Changes since the previous briefing"
            trigger={
              <Button variant="ghost" className="h-auto whitespace-normal text-left">
                <History />
                {changes.length} status changes · {report.changed.length - changes.length} detail updates since{" "}
                {time(report.comparedAt)} <ArrowUpRight />
              </Button>
            }
          >
            <HistoryEntry report={report} />
          </DetailDialog>
        ) : (
          <p className="text-xs text-muted-foreground">No earlier comparable briefing yet.</p>
        )}
      </header>
      <div className="grid gap-7 lg:grid-cols-[minmax(0,1.15fr)_minmax(0,1fr)]">
        <section className="min-w-0">
          <div className="flex items-center justify-between border-b pb-2">
            <h2 className="flex items-center gap-2 font-semibold">
              <MessageCircle className="size-4" />
              Needs you
            </h2>
            <Button size="sm" variant="ghost" onClick={() => go("work", "waiting-owner")}>
              All {owners.length}
              <ArrowRight />
            </Button>
          </div>
          {owners.length ? (
            <div className="divide-y">
              {owners.slice(0, 3).map((task) => (
                <WorkItem key={task.id} task={task} data={data} decision />
              ))}
            </div>
          ) : (
            <p className="py-4 text-sm text-muted-foreground">No owner action recorded by the tracker.</p>
          )}
        </section>
        <div className="min-w-0 space-y-6">
          <section>
            <h2 className="flex items-center gap-2 border-b pb-3 font-semibold">
              <GitPullRequestClosed className="size-4" />
              Release blockers
            </h2>
            {(
              [
                ["Conflicts", rows.filter(conflict).length],
                ["Failed CI", rows.filter(failed).length],
                ["Blocked", stuck.length],
              ] as const
            ).map(([key, n]) => (
              <button
                key={key}
                type="button"
                onClick={() => go("releases", key)}
                className="flex w-full cursor-pointer items-center gap-3 rounded-md px-1 py-2 text-left text-sm hover:bg-muted"
              >
                <span className="w-24 shrink-0">{key === "Blocked" ? "All blocked" : key}</span>
                <span className="h-1.5 grow overflow-hidden rounded bg-muted">
                  <span
                    style={{ width: (100 * n) / Math.max(1, stuck.length) + "%" }}
                    className={
                      "block h-full rounded " +
                      (key === "Failed CI"
                        ? "bg-exception"
                        : key === "Blocked"
                          ? "bg-muted-foreground"
                          : "bg-attention")
                    }
                  />
                </span>
                <strong className="w-6 text-right tabular">{n}</strong>
                <ArrowUpRight className="size-3.5 text-muted-foreground" />
              </button>
            ))}
          </section>
          <section>
            <div className="flex items-center justify-between border-b pb-2">
              <h2 className="flex items-center gap-2 font-semibold">
                <Waypoints className="size-4" />
                Feature trains
              </h2>
              <Button variant="ghost" size="sm" onClick={() => go("releases")}>
                Releases
                <ArrowRight />
              </Button>
            </div>
            {!trains.length && (
              <p className="py-3 text-sm text-muted-foreground">No planned trains in this snapshot.</p>
            )}
            {trains.slice(0, 4).map((t) => {
              const members = rows.filter((r) => r.train === t);
              return (
                <button
                  key={t.id}
                  type="button"
                  onClick={() => go("releases", members.length ? t.id : "")}
                  className="flex w-full cursor-pointer items-center justify-between gap-2 border-b py-3 text-left text-sm hover:bg-muted"
                >
                  <span className="min-w-0 space-y-1">
                    <span className="block font-medium">{t.title}</span>
                    <span
                      className={
                        "block text-xs " + (members.some(blocked) ? "text-exception-ink" : "text-muted-foreground")
                      }
                    >
                      {nextAction(members, t.stages)}
                    </span>
                  </span>
                  <span className="grid w-20 shrink-0 gap-1 text-right text-xs text-muted-foreground">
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
                    {t.stages.length} stages
                  </span>
                </button>
              );
            })}
          </section>
        </div>
      </div>
      <section className="flex flex-wrap items-center gap-1 border-t pt-4 text-xs">
        <DetailDialog
          title="Open work by status"
          trigger={
            <Button size="sm" variant="outline">
              {report.nextSteps.length} open tasks
            </Button>
          }
        >
          <div className="grid gap-3">
            {Object.entries(report.counts).map(([key, n]) => (
              <p key={key} className="capitalize">
                {stateLabel(key)} · {n}
              </p>
            ))}
            <p>{report.total} tracked tasks</p>
          </div>
        </DetailDialog>
        <Button variant="ghost" size="sm" onClick={() => go("work", "Board")}>
          Board
        </Button>
        <Button variant="ghost" size="sm" onClick={() => go("work", "Gantt")}>
          Gantt
        </Button>
        <Button variant="ghost" size="sm" onClick={() => go("requests", "follow")}>
          {links} possible follow-ups
        </Button>
        <Button variant="ghost" size="sm" onClick={() => go("requests", "unmatched")}>
          {report.unmatched} unmatched requests
        </Button>
        <Button variant="ghost" size="sm" onClick={() => go("messages", "unlinked")}>
          {pending} unlinked messages
        </Button>
        {!!report.dropped.length && (
          <DetailDialog
            title="Marked dropped · check for replacements"
            trigger={
              <Button variant="ghost" size="sm">
                {report.dropped.length} marked dropped
              </Button>
            }
          >
            {report.dropped.map((t) => (
              <div key={t.id} className="space-y-2 border-b py-3">
                <p>
                  {t.id} · {t.title}
                </p>
                <p className="text-muted-foreground">{tasks.find((x) => x.id === t.id)?.next}</p>
                <p>{t.note}</p>
              </div>
            ))}
          </DetailDialog>
        )}
        {!!(report.needsAttention.length + report.missing.length) && (
          <DetailDialog
            title="Workboard checks"
            trigger={
              <Button variant="ghost" size="sm">
                <TriangleAlert />
                Check work
              </Button>
            }
          >
            {!!report.missing.length && <p>Missing references · {report.missing.join(", ")}</p>}
            {tasks
              .filter((t) => report.needsAttention.includes(t.id))
              .map((task) => (
                <WorkItem task={task} key={task.id} data={data} />
              ))}
          </DetailDialog>
        )}
      </section>
    </div>
  );
}
