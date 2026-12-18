import { PinButton } from "./Pins";
import { WorkLinks } from "@/questions/WorkLinks";
import {
  Bug,
  Sparkles,
  Wrench,
  Workflow,
  Gauge,
  FlaskConical,
  ListTodo,
  ExternalLink,
  ArrowUpRight,
  Clock3,
  Flag,
  Images,
} from "lucide-react";
import type { Task, Briefings } from "./Briefing";
import { time } from "./Briefing";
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
import { useContext } from "react";
import { Answers } from "@/questions/state";
import { status } from "@/questions/Timeline";
import { OwnerContext } from "./Owner";
import { Button } from "./ui/button";
import { DetailDialog } from "./DetailDialog";
import { blocked, conflict, failed } from "@/lib/releases";
import { taskScope } from "@/lib/inventory";
import type { OwnerWait } from "@/lib/owner-wait";
import { WaitBadge } from "./WaitBadge";

const icons: Record<string, typeof Bug> = {
  Bug,
  Feature: Sparkles,
  Maintenance: Wrench,
  CI: Workflow,
  Performance: Gauge,
  Testing: FlaskConical,
};
export function WorkIcon({ task }: { task: Task }) {
  const kind = task.display?.kind ?? task.prs[0]?.kind ?? "Other";
  const Icon = icons[kind] ?? ListTodo;
  return (
    <span title={kind} className="inline-flex shrink-0 text-muted-foreground">
      <Icon aria-label={kind} className="size-4" />
    </span>
  );
}
export const label = (task: Task) => task.display?.title || task.title;
export const normalizeWorkState = (state: string) =>
  state.trim().toLowerCase() === "active" ? "building" : state;
export const stateLabel = (state: string) => {
  const normalized = normalizeWorkState(state);
  if (normalized === "waiting-owner") return "Needs you";
  const text = normalized.replaceAll("-", " ");
  return text ? text[0].toUpperCase() + text.slice(1) : text;
};
export function blocker(task: Task) {
  const pr = task.prs.find(blocked);
  return pr ? (conflict(pr) ? "Conflict" : failed(pr) ? "CI failed" : "Merge blocked") + " · #" + pr.n : "";
}
export function issueDates(task: Task) {
  return (task.issues ?? []).flatMap((i) => [
    ...(i.startDate
      ? [{ at: Date.parse(i.startDate + "T00:00:00+07:00"), title: i.identifier + " · Planned start" }]
      : []),
    ...(i.dueDate ? [{ at: Date.parse(i.dueDate + "T00:00:00+07:00"), title: i.identifier + " · Due" }] : []),
  ]);
}
export function activity(task: Task, data: Briefings) {
  const events = [
    { at: Date.parse(task.created ?? ""), title: "Task created" },
    { at: Date.parse(task.touched), title: "Task updated" },
    ...task.prs.flatMap((p) => [
      { at: Date.parse(p.pushed ?? ""), title: "Push to #" + p.n },
      { at: Date.parse(p.mergedAt ?? ""), title: "Merged #" + p.n },
      ...(data.journeys?.[p.n] ?? []).map((c) => ({
        at: c.at,
        title: "Observed #" + p.n + " · " + c.state + (c.checks ? " · " + c.checks : ""),
      })),
    ]),
  ];
  return events.filter((e) => Number.isFinite(e.at) && e.at > 0).sort((a, b) => b.at - a.at);
}
export function Issues({ task }: { task: Task }) {
  return task.issues?.length ? (
    <span className="flex flex-wrap gap-2">
      {task.issues.map((i) => (
        <a
          key={i.identifier}
          href={i.url}
          target="_blank"
          rel="noopener noreferrer"
          title="Open in It’s a Plan"
          className="inline-flex items-center gap-1 text-xs font-medium text-blocked-ink hover:underline"
        >
          {i.identifier}
          <ExternalLink className="size-3" />
        </a>
      ))}
    </span>
  ) : null;
}
export function duration(ms: number) {
  const minutes = Math.floor(ms / 60000);
  if (minutes < 1) return "<1m";
  if (minutes < 60) return minutes + "m";
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return hours + "h" + (minutes % 60 ? " " + (minutes % 60) + "m" : "");
  return Math.floor(hours / 24) + "d" + (hours % 24 ? " " + (hours % 24) + "h" : "");
}

function Timing({ task, data }: { task: Task; data: Briefings }) {
  const { clock } = task;
  const now = data.latest?.readAt;
  if (!clock || !now) return null;
  const { check } = clock;
  const dependency = task.waits && data.tasks.find((t) => t.id === task.waits?.trim());
  return (
    <section className="space-y-2 border-y py-3 text-sm">
      <p className="flex items-center gap-2 font-medium">
        <Clock3 className="size-4" /> Time in status · {duration(now - clock.since)}
      </p>
      <p className="text-xs text-muted-foreground">
        First seen {time(clock.since)} Bangkok. Changes between scans may be missing.
      </p>
      {clock.history.map((h) => (
        <p key={h.since} className="text-xs text-muted-foreground">
          {stateLabel(h.state)} · {time(h.since)}
          {h.until === h.since ? " · seen once" : " → " + time(h.until) + " · " + duration(h.until - h.since)}
        </p>
      ))}
      {task.scope && (
        <p>
          Largest change · {task.scope.size} · Risk {task.scope.risk}
          {task.scope.selected !== undefined && " · " + task.scope.selected + " checks selected by repository CI"}
        </p>
      )}
      {clock.drafts.map((d) => (
        <p key={d.n}>
          Draft #{d.n} · first seen {duration(now - d.since)} ago across tracked statuses
        </p>
      ))}
      {check && (
        <div className="space-y-1 rounded-lg bg-muted px-3 py-2">
          <p className="font-medium text-attention-ink">
            {check.actor === "owner" ? "Owner" : "Coordinator"} · {check.reason}
          </p>
          <p>
            Check due {time(check.dueAt)}
            {now - check.dueAt >= 60000 && " · " + duration(now - check.dueAt) + " late"}
          </p>
          <p>{check.action}</p>
          {clock.conditions
            ?.filter((c) => c.reason !== check.reason && (c.warnAt ?? c.dueAt) <= now)
            .map((c) => (
              <p className="text-xs" key={c.reason}>
                {c.reason} · {time(c.dueAt)}
              </p>
            ))}
        </div>
      )}
      {dependency && (
        <p>
          {dependency.id} · {stateLabel(dependency.state)} · {dependency.waits || dependency.next || label(dependency)}
        </p>
      )}
    </section>
  );
}

export function WorkDetail({ task, data }: { task: Task; data: Briefings }) {
  const events = activity(task, data);
  const owner = useContext(OwnerContext);
  const files = owner?.files;
  const receipts = data.references?.[task.id] ?? [];
  return (
    <div className="space-y-4 pb-2">
      <p className="text-xs text-muted-foreground">
        {task.id} · {task.decisionReview ? "Answer recorded · " + task.decisionReview.ref : stateLabel(task.state)} · {task.who || "Unassigned"}
        {task.agent && " · " + task.agent.host + " · " + task.agent.status + " · " + task.agent.id}
        {task.eta && " · ETA " + task.eta}
      </p>
      <div className="flex flex-wrap gap-2">
        <PinButton id={task.id} />
      {files && (
        <Button variant="outline" size="sm" onClick={() => files(taskScope(task))}>
          <Images />
          Find mockups & plans
        </Button>
      )}
      </div>
      {owner?.message && receipts.length > 0 && (
        <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
          Possible source messages
          {receipts.map(id => (
            <Button key={id} variant="outline" size="sm" onClick={() => owner.message?.(id)}>
              #{id}
            </Button>
          ))}
        </div>
      )}
      <Timing task={task} data={data} />
      <Issues task={task} />
      {issueDates(task).map((e) => (
        <p key={e.title} className="text-xs">
          {e.title} · {time(e.at).split(",")[0]}
        </p>
      ))}
      {label(task) !== task.title && <p>{task.title}</p>}
      {task.next && <p className="w-fit rounded-2xl rounded-tl-sm bg-muted px-4 py-3">{task.next}</p>}
      {task.waits && <p className="text-attention-ink">Waiting on {task.waits}</p>}
      {task.quiet && <p className="text-attention-ink">No progress recorded for 12 hours</p>}
      {task.prs.map((p) => (
        <div key={p.n} className="border-t pt-3">
          <p>
            #{p.n} · {p.state} {p.live}
          </p>
          <p className="text-xs text-muted-foreground">
            {p.branch} → {p.base || "Unknown target"}
          </p>
          {p.evidence?.scope?.checks?.length ? (
            <p className="text-xs">CI · {p.evidence.scope.checks.join(", ")}</p>
          ) : null}
          {(p.evidence?.invalid || p.evidence?.unmatched) && (
            <p className="text-xs text-attention-ink">Check evidence unavailable for this revision.</p>
          )}
        </div>
      ))}
      {!!events.length && (
        <>
          <h3 className="font-medium">Activity · Bangkok</h3>
          <Timeline>
            {events.map((e, i) => (
              <TimelineItem key={i} step={i + 1}>
                <TimelineHeader>
                  <TimelineDate>{time(e.at)}</TimelineDate>
                  <TimelineTitle>{e.title}</TimelineTitle>
                </TimelineHeader>
                <TimelineIndicator />
                {i < events.length - 1 && <TimelineSeparator />}
                <TimelineContent />
              </TimelineItem>
            ))}
          </Timeline>
        </>
      )}
    </div>
  );
}
function BoardCard({ task, data }: { task: Task; data: Briefings }) {
  const check = task.clock?.check;
  const now = data.latest?.readAt;
  const due = check && now && now >= (check.warnAt ?? check.dueAt) ? check : null;
  const late = !!due && !!now && now >= due.dueAt;
  const reason = blocker(task);
  const pull = task.prs.find((p) => p.rawState === "open");
  const title = label(task);
  const issue = task.issues?.find((i) => title.startsWith(i.identifier + " ") || title.startsWith(i.identifier + ":"));
  const clean = issue ? title.slice(issue.identifier.length).replace(/^[: ·–—-]+/, "") : title;
  return (
    <div className="rounded-lg border bg-background p-3 shadow-xs transition-colors hover:border-muted-foreground/40">
      <DetailDialog
        title={title}
        trigger={
          <button
            type="button"
            className="group block w-full cursor-pointer space-y-2 text-left focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="flex items-center gap-1.5 text-xs text-muted-foreground">
              <WorkIcon task={task} />
              <span>{task.id}</span>
              {pull && <span>· #{pull.n}</span>}
              {task.clock && now && (
                <span
                  className="ml-auto inline-flex items-center gap-1 tabular-nums"
                  title={"First seen " + time(task.clock.since) + " Bangkok"}
                >
                  <Clock3 className="size-3" />
                  {duration(now - task.clock.since)}
                </span>
              )}
            </span>
            <span className="block text-[13px] font-medium leading-5 [overflow-wrap:anywhere] group-hover:underline">
              {clean || title}
            </span>
            {reason && <span className="block text-xs text-exception-ink">{reason}</span>}
            {due && now ? (
              <span
                title={due.reason + " · " + due.action}
                className={
                  "flex w-fit items-center gap-1.5 rounded-md px-2 py-1 text-xs font-medium " +
                  (late ? "bg-exception/10 text-exception-ink" : "bg-attention/10 text-attention-ink")
                }
              >
                <Flag aria-hidden="true" className="size-3 shrink-0" fill={late ? "currentColor" : "none"} />
                {due.actor === "owner" ? "Owner" : "Coordinator"} ·{" "}
                {late
                  ? now - due.dueAt < 60000
                    ? "Due now"
                    : duration(now - due.dueAt) + " late"
                  : "in " + duration(due.dueAt - now)}
              </span>
            ) : task.quiet ? (
              <span className="block text-xs text-attention-ink">Quiet 12h</span>
            ) : null}
          </button>
        }
      >
        <WorkDetail task={task} data={data} />
      </DetailDialog>
      <WorkLinks id={task.id} title={task.title} />
      {!!task.issues?.length && (
        <div className="mt-2">
          <Issues task={task} />
        </div>
      )}
    </div>
  );
}

export function WorkItem({
  task,
  data,
  compact = false,
  decision = false,
  wait,
  defaultOpen = false,
}: {
  task: Task;
  data: Briefings;
  compact?: boolean;
  decision?: boolean;
  wait?: OwnerWait;
  defaultOpen?: boolean;
}) {
  const desk = useContext(Answers);
  if (compact) return <BoardCard task={task} data={data} />;
  const recent = decision && desk?.history.find((row) =>
    !row.question.external && row.question.kind === "q" &&
    ["sent", "ack", "progress", "proof", "verified"].includes(row.stage) &&
    row.history.some(event => event.stage === "recorded" && event.at > Date.parse(task.touched)) &&
    task.prs.some(pr => String(row.question.prs ?? "").trim() === String(pr.n))
  );
  const reason = blocker(task);
  const check = task.clock?.check;
  const now = data.latest?.readAt;
  return (
    <div className="py-3">
      <DetailDialog
        title={label(task)}
        defaultOpen={defaultOpen}
        trigger={
          <button
            type="button"
            className="group flex w-full cursor-pointer items-start gap-2.5 rounded-md text-left text-sm focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="mt-0.5">
              <WorkIcon task={task} />
            </span>
            <span className="min-w-0 flex-1 space-y-1.5 [overflow-wrap:anywhere]">
              <span className={(decision ? "line-clamp-2 " : "block ") + "font-medium leading-5 group-hover:underline"}>{label(task)}</span>
              {decision && (
                <span className="block w-fit rounded-2xl rounded-tl-sm bg-muted px-3 py-2 text-[13px] leading-5">
                  <span className="line-clamp-2">
                    {recent && "Earlier update · "}{task.next || task.waits || "No decision recorded. Check the task with its owner."}
                  </span>
                </span>
              )}
              <span className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
                <span>{task.id}</span>
                {wait && <WaitBadge wait={wait} />}
                {!decision && !wait && <span className="capitalize">{task.decisionReview ? "Answer recorded · " + task.decisionReview.ref : stateLabel(task.state)}</span>}
                {task.clock && now && (
                  <span
                    title={"First seen in this status " + time(task.clock.since) + " Bangkok"}
                    className="inline-flex items-center gap-1 tabular-nums"
                  >
                    <Clock3 className="size-3" />
                    {duration(now - task.clock.since)}
                  </span>
                )}
                {reason && <span className="text-exception-ink">{reason}</span>}
                {task.quiet && <span className="text-attention-ink">Quiet 12h</span>}
              </span>
              {check && now && now >= (check.warnAt ?? check.dueAt) && (
                <span className={"block text-xs " + (now >= check.dueAt ? "text-exception-ink" : "text-attention-ink")}>
                  {check.reason} · {check.actor === "owner" ? "Owner" : "Coordinator"} check{" "}
                  {now < check.dueAt
                    ? "due in " + duration(check.dueAt - now)
                    : now - check.dueAt < 60000
                      ? "due now"
                      : duration(now - check.dueAt) + " late"}
                </span>
              )}
            </span>
            <ArrowUpRight className="size-4 shrink-0 text-muted-foreground" />
          </button>
        }
      >
        <WorkDetail task={task} data={data} />
      </DetailDialog>
      {recent && desk && (
        <button onClick={() => desk.open(recent.ref)}
          className="mt-1.5 pl-6 text-left text-xs font-medium text-primary hover:underline">
          Newer decision on #{recent.question.prs} · {status(recent)} <ArrowUpRight className="inline size-3" />
        </button>
      )}
      <WorkLinks id={task.id} title={task.title} />
      {!!task.issues?.length && (
        <div className="mt-2 pl-6">
          <Issues task={task} />
        </div>
      )}
    </div>
  );
}
