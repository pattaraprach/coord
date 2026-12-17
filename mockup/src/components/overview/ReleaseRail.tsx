import { ArrowUpRight, PackageOpen } from "lucide-react";
import { landing } from "@/lib/landing";
import { time, type Briefings, type Navigate } from "../Briefing";
import { DetailDialog } from "../DetailDialog";
import { ReleaseUpdate, useReportedTiming } from "../ReleaseUpdate";
import { Landing } from "../Landing";
import { Badge } from "../reui/badge";
import { Button } from "../ui/button";
import { RailTimeline, type RailStep, type Tone } from "./RailTimeline";

type Item = ReturnType<typeof landing>["items"][number];

const tone = (i: Item, stale: boolean): Tone =>
  stale
    ? "unknown"
    : i.scope === "live" || i.status === "Live"
      ? "done"
      : i.blocked
        ? "blocked"
        : i.status === "Merged"
          ? "current"
          : "pending";

/** Next production release: name, honest ETA, and the confirmed scope as a vertical timeline. */
export function ReleaseRail({ data, now, go }: { data: Briefings; now: number; go: Navigate }) {
  const details = (
    <DetailDialog
      title="Next production release"
      className="sm:max-w-3xl"
      trigger={
        <Button size="xs" variant="ghost" className="-me-1.5 text-muted-foreground">
          Details <ArrowUpRight />
        </Button>
      }
    >
      <Landing data={data} now={now} go={go} full />
    </DetailDialog>
  );
  const head = (
    <div className="flex items-center justify-between gap-2">
      <h2 className="flex items-center gap-2 text-sm font-semibold">
        <PackageOpen className="size-4 text-muted-foreground" /> Next release
      </h2>
      {details}
    </div>
  );
  const { plan, stale, outdated, items, gates, delivered, liveVersion, nextVersion, mergedWaiting, production, atRisk, invalid } =
    landing(data, now);
  const expected = useReportedTiming(data, delivered ? null : plan, now);
  if (!data.latest || data.unavailable)
    return (
      <section aria-label="Next release" className="space-y-2">
        {head}
        <p role="status" className="text-xs text-muted-foreground">
          Release data unavailable. Waiting for the workboard.
        </p>
      </section>
    );

  const waitingSteps: RailStep[] = [
    ...mergedWaiting.slice(0, 4).map((i) => ({
      key: `waiting-${i.id}`,
      title: i.title,
      detail: i.prs.length ? `${i.prs.map((n) => `#${n}`).join(", ")} · Merged on main` : "Merged on main",
      tone: "current" as const,
      onOpen: i.task ? () => go("work", i.task!.id) : undefined,
    })),
    ...(mergedWaiting.length > 4
      ? [{ key: "waiting-more", title: `+${mergedWaiting.length - 4} more merged on main`, tone: "pending" as const }]
      : []),
  ];

  const awaitingNextPlan = delivered || (!plan && (!!liveVersion || mergedWaiting.length > 0));
  if (awaitingNextPlan) {
    return (
      <section aria-label="Next release" className="space-y-2 sm:space-y-3">
        {head}
        <div className="space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <Badge size="sm" variant="success-light">
              Live
            </Badge>
            <p className="text-[15px] font-semibold leading-tight tracking-tight tabular [overflow-wrap:anywhere]">
              {liveVersion ?? "All planned changes live"}
            </p>
          </div>
          <p className="text-xs font-medium text-muted-foreground">Next release · {nextVersion ? nextVersion.version + (nextVersion.inferred ? " proposed" : "") : "Not planned yet"}</p>
          <p className="text-xs text-muted-foreground tabular">
            {mergedWaiting.length > 0
              ? `${mergedWaiting.length} merged ${mergedWaiting.length === 1 ? "item" : "items"} waiting for next cut`
              : "No merged items waiting for next cut"}
          </p>
        </div>
        <ReleaseUpdate data={data} plan={null} compact />
        {(invalid || stale) && (
          <p role="status" className="text-xs leading-4 text-attention-ink">
            {invalid ? "Could not read the release plan." : "Tracker is stale. Showing last known scope."}
          </p>
        )}
        {waitingSteps.length > 0 ? (
          <div className="space-y-2 border-t pt-2">
            <h3 className="text-xs font-medium text-muted-foreground">Merged on main</h3>
            <RailTimeline steps={waitingSteps} label="Merged changes waiting for next release" />
          </div>
        ) : (
          <p className="text-xs text-muted-foreground">Production is up to date with main.</p>
        )}
      </section>
    );
  }

  const scope = items.filter((i) => i.scope === "candidate" || (i.item?.scope === "candidate" && i.scope === "live"));
  const confirmed = !!plan && !outdated && scope.length > 0;
  const passed = gates.filter((g) => g.done).length;
  const steps: RailStep[] = scope.slice(0, 4).map((i) => ({
    key: i.id,
    title: i.title,
    detail: i.blocked || i.scope !== "live" ? i.next : "Live",
    tone: tone(i, stale),
    onOpen: i.task ? () => go("work", i.task!.id) : undefined,
  }));
  if (scope.length > 4)
    steps.push({ key: "more", title: "+" + (scope.length - 4) + " more in scope", tone: "pending" });
  if (confirmed && !plan?.estimate)
    steps.push({
      key: "prod",
      title: "Production",
      detail: production,
      tone: atRisk || production.startsWith("Past target") ? "blocked" : "unknown",
    });
  const reportedSteps: RailStep[] = plan?.reported ? gates.map((g, i) => {
    const task = g.pr ? data.tasks.find(t => t.prs.some(p => p.n === g.pr)) : undefined;
    const pr = task?.prs.find(p => p.n === g.pr);
    return {
      key: String(i), title: g.pr ? "#" + g.pr + " · " + (pr?.title ?? g.label) : g.label,
      tone: g.done ? "done" : g.blocked || g.missing ? "blocked" : stale ? "unknown" : "pending",
      detail: g.missing ? "No current PR record" : stale ? "Last report" : pr?.state ?? "Awaiting evidence",
      onOpen: task ? () => go("work", task.id) : undefined,
    };
  }) : [];
  const blocker = gates.find(g => g.blocked || g.missing);
  const note = invalid
    ? "Could not read the release plan."
    : stale
      ? "Tracker is stale. Showing last known scope."
      : outdated && plan
        ? "Plan is over 3h old. Reconfirm dates and scope."
        : atRisk
          ? blocker?.pr ? "#" + blocker.pr + (blocker.missing ? " missing from tracker" : " blocked at the merge gate") : "Target at risk. Recheck against latest changes."
          : "";
  return (
    <section aria-label="Next release" className="space-y-2 sm:space-y-3">
      {head}
      <div>
        <p className="text-[15px] font-semibold leading-tight tracking-tight [overflow-wrap:anywhere]">
          {plan?.version ? (outdated ? "Last plan · " : "") + plan.version : confirmed ? plan!.name : "Scope not confirmed"}
        </p>
        <p className="mt-1 flex flex-wrap gap-x-1.5 text-xs text-muted-foreground tabular">
          <span>{expected && !outdated ? "Main" : plan?.estimate && !plan.eta ? "Earliest" : "ETA"}</span>
          <strong className={"font-medium " + (atRisk || outdated ? "text-attention-ink" : "text-foreground")}>
            {expected && !outdated ? expected : production}
          </strong>
        </p>
        {!!gates.length && (
          <p className="mt-0.5 text-xs text-muted-foreground tabular">
            {passed} of {gates.length} {plan?.reported ? "checks verified" : "gates passed"}{plan && " · plan " + time(Date.parse(plan.updated))}
          </p>
        )}
      </div>
      <ReleaseUpdate data={data} plan={plan} compact />
      {note && (
        <p role="status" className="text-xs leading-4 text-attention-ink">
          {note}
        </p>
      )}
      {plan?.reported && plan.notes ? (
        <p className="border-t pt-2 text-xs leading-5 text-muted-foreground">
          {gates.every(g => g.done) ? "Awaiting production evidence" :
            "Pending · " + gates.filter(g => !g.done).map(g => g.pr ? "#" + g.pr + (g.reportedMerge ? " reported merged · awaiting sync" : "") : g.label).join(" → ")}
        </p>
      ) : reportedSteps.length ? (
        <RailTimeline steps={reportedSteps} label="Release prerequisites" />
      ) : steps.length ? (
        <RailTimeline steps={steps} label="Release scope" />
      ) : (
        <p className="text-xs text-muted-foreground">No confirmed production scope.</p>
      )}
    </section>
  );
}
