import {
  Check,
  ChevronRight,
  CircleDashed,
  Clock3,
  GitMerge,
  MonitorCheck,
  PackageOpen,
  ArrowRight,
} from "lucide-react";
import { landing, timing } from "@/lib/landing";
import { time, type Briefings, type Navigate } from "./Briefing";
import { DetailDialog } from "./DetailDialog";
import { Button } from "./ui/button";

export function Landing({
  data,
  now,
  go,
  full = false,
}: {
  data: Briefings;
  now: number;
  go: Navigate;
  full?: boolean;
}) {
  const { plan, stale, outdated, items, gates, invalid } = landing(data, now);
  const first = gates.findIndex((g) => !g.done);
  const eta = timing(plan?.eta, now, outdated);
  const blocker = items.find((i) => i.pr && i.pr === gates[first]?.pr);
  const candidate = items.filter((i) => i.scope === "candidate");
  if (!data.latest || data.unavailable)
    return <p role="alert">Release data unavailable. Waiting for the workboard.</p>;
  const detail = (
    <div className="space-y-4 text-sm">
      <p>
        {plan?.source} {plan && " · " + time(Date.parse(plan.updated))}
      </p>
      {plan?.scope.map((s) => (
        <p key={s}>{s}</p>
      ))}
      {gates.map((g) => (
        <p key={g.label}>
          {g.done ? "✓" : "○"} {g.label} {g.pr && " #" + g.pr}
        </p>
      ))}
    </div>
  );
  return (
    <section aria-label="Release outlook" className="space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-3">
        <div>
          <div className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
            <PackageOpen className="size-4" /> Next production release · Bangkok time
          </div>
          <h2 className="mt-1 text-2xl font-semibold tracking-tight">{plan?.name ?? "Scope not confirmed"}</h2>
        </div>
        <div className="sm:text-right">
          <div className="text-xs text-muted-foreground">Production ETA</div>
          <strong className="text-base tabular">{plan?.eta ? eta.text : "Not scheduled"}</strong>
        </div>
      </div>
      {(stale || outdated || invalid) && (
        <p role="alert" className="text-sm text-attention-ink">
          {invalid
            ? "Could not read the release plan."
            : stale
              ? "Tracker is stale. Showing last known work."
              : "Plan needs an update. Dates and scope may have changed."}
        </p>
      )}
      {plan && (
        <div className="rounded-lg border bg-sidebar/50 px-4 py-3">
          <div className="flex flex-wrap items-center gap-x-2 gap-y-2 text-sm">
            {gates.map((g, i) => (
              <span
                key={g.label}
                className={
                  "inline-flex items-center gap-2 " +
                  (g.done ? "text-success-ink" : i === first ? "font-semibold" : "text-muted-foreground")
                }
              >
                {!!i && <ChevronRight className="size-3.5 text-muted-foreground" aria-hidden />}
                {g.done ? (
                  <Check className="size-4" />
                ) : i === first ? (
                  <GitMerge className="size-4" />
                ) : (
                  <CircleDashed className="size-3.5" />
                )}
                {g.label}
                {g.pr && " #" + g.pr}
                {i === first && blocker?.eta && <span className="text-attention-ink">{blocker.estimate}</span>}
              </span>
            ))}
          </div>
          <p className="mt-2 text-[13px] leading-5">{plan.reason}</p>
        </div>
      )}
      {(["candidate", "later", "unassigned"] as const).map((group) => {
        const list = items.filter((i) => i.scope === group);
        if (!list.length) return null;
        return (
          <div key={group}>
            <div className="flex items-center justify-between border-b pb-2 text-[13px] font-semibold">
              <span>
                {group === "candidate"
                  ? "Planned for this release"
                  : group === "later"
                    ? "Outside this release"
                    : "Release not assigned"}{" "}
                · {list.length}
              </span>
              {group === "candidate" && (
                <DetailDialog
                  title="Release evidence"
                  trigger={
                    <Button size="sm" variant="ghost">
                      Plan · {plan && time(Date.parse(plan.updated))}
                      <ChevronRight />
                    </Button>
                  }
                >
                  {detail}
                </DetailDialog>
              )}
            </div>
            {list.slice(0, full ? list.length : 5).map((i) => {
              const Icon = i.status === "On staging" ? MonitorCheck : i.pr ? GitMerge : Clock3;
              const content = (
                <button
                  type="button"
                  className="grid w-full cursor-pointer grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1 border-b py-3 text-left text-sm hover:bg-muted/50 md:grid-cols-[auto_minmax(0,1.2fr)_minmax(0,1fr)_minmax(9rem,auto)_auto]"
                >
                  <Icon
                    className={
                      "size-4 " + (i.status === "On staging" ? "text-success-ink" : "text-muted-foreground")
                    }
                    aria-hidden
                  />
                  <span className="min-w-0 break-words font-medium">
                    {i.title}
                    <span className="mt-0.5 block text-xs font-normal text-muted-foreground">
                      {i.id}
                      {i.pr && i.id !== "#" + i.pr ? " · #" + i.pr : ""} · {i.status}
                    </span>
                  </span>
                  <span className="col-start-2 text-[13px] text-muted-foreground md:col-start-auto">{i.next}</span>
                  <span
                    className={
                      "col-start-2 text-[13px] tabular md:col-start-auto md:text-right " +
                      (i.missed ? "text-attention-ink" : "")
                    }
                  >
                    {i.scope === "candidate" && !i.eta
                      ? "With release"
                      : i.missed
                        ? i.estimate
                        : i.eta && i.target && i.estimate !== "Merged"
                          ? i.target + " · " + i.estimate
                          : i.estimate}
                  </span>
                  <ChevronRight className="col-start-3 row-start-1 size-4 text-muted-foreground md:col-start-auto md:row-start-auto" />
                </button>
              );
              const task = i.task;
              return (
                <DetailDialog key={i.id} title={i.title} trigger={content}>
                  <div className="space-y-3 text-sm">
                    <p>
                      {i.id} · {i.status} · {i.estimate}
                    </p>
                    <p>{i.next}</p>
                    {task && (
                      <>
                        <p className="text-xs text-muted-foreground">Tracker · {time(Date.parse(task.touched))}</p>
                        <p>{task.next}</p>
                        {task.waits && <p>Waiting on {task.waits}</p>}
                        {task.eta && <p>Recorded estimate · {task.eta}</p>}
                        <Button variant="outline" size="sm" onClick={() => go("work", i.id)}>
                          Open work item <ArrowRight />
                        </Button>
                      </>
                    )}
                    {plan && <p className="text-xs text-muted-foreground">{plan.source}</p>}
                  </div>
                </DetailDialog>
              );
            })}
          </div>
        );
      })}
      {!candidate.length && (
        <p className="text-sm text-muted-foreground">
          No confirmed production scope. Merged changes are tracked separately.
        </p>
      )}
      {!full && (
        <Button variant="outline" size="sm" onClick={() => go("releases")}>
          All trains and pull requests <ArrowRight />
        </Button>
      )}
    </section>
  );
}
