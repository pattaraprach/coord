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
import { DetailDialog } from "./DetailDialog";
import { blocked, conflict, failed } from "@/lib/releases";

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
export const stateLabel = (state: string) => (state === "waiting-owner" ? "Needs you" : state.replaceAll("-", " "));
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
export function WorkDetail({ task, data }: { task: Task; data: Briefings }) {
  const events = activity(task, data);
  return (
    <div className="space-y-4 pb-2">
      <p className="text-xs text-muted-foreground">
        {task.id} · {stateLabel(task.state)} · {task.who || "Unassigned"}
        {task.eta && " · ETA " + task.eta}
      </p>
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
export function WorkItem({
  task,
  data,
  compact = false,
  decision = false,
}: {
  task: Task;
  data: Briefings;
  compact?: boolean;
  decision?: boolean;
}) {
  const reason = blocker(task);
  return (
    <div className={compact ? "rounded-lg border bg-background p-3 shadow-xs" : "py-3"}>
      <DetailDialog
        title={label(task)}
        trigger={
          <button
            type="button"
            className="group flex w-full cursor-pointer items-start gap-2.5 rounded-md text-left text-sm focus-visible:ring-2 focus-visible:ring-ring"
          >
            <span className="mt-0.5">
              <WorkIcon task={task} />
            </span>
            <span className="min-w-0 flex-1 space-y-1.5 [overflow-wrap:anywhere]">
              <span className="block font-medium leading-5 group-hover:underline">{label(task)}</span>
              {decision && (
                <span className="block w-fit rounded-2xl rounded-tl-sm bg-muted px-3 py-2 text-[13px] leading-5">
                  {task.next || task.waits || "No decision recorded. Check the task with its owner."}
                </span>
              )}
              <span className="flex flex-wrap items-center gap-x-2 gap-y-1 text-xs text-muted-foreground">
                <span>{task.id}</span>
                {!decision && !compact && <span className="capitalize">{stateLabel(task.state)}</span>}
                {reason && <span className="text-exception-ink">{reason}</span>}
                {task.quiet && <span className="text-attention-ink">Quiet 12h</span>}
              </span>
            </span>
            {!compact && <ArrowUpRight className="size-4 shrink-0 text-muted-foreground" />}
          </button>
        }
      >
        <WorkDetail task={task} data={data} />
      </DetailDialog>
      {!!task.issues?.length && (
        <div className="mt-2 pl-6">
          <Issues task={task} />
        </div>
      )}
    </div>
  );
}
