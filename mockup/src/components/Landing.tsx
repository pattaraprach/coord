import { ReleaseUpdate, useReportedTiming } from "./ReleaseUpdate";
import { ArrowRight, Check, ChevronRight, CircleDashed, PackageOpen } from "lucide-react";
import { landing } from "@/lib/landing";
import { time, type Briefings, type Navigate } from "./Briefing";
import { DetailDialog } from "./DetailDialog";
import { Button } from "./ui/button";

function gateStatus(gate: ReturnType<typeof landing>["gates"][number], stale: boolean) {
  if (!gate.pr) return gate.reported ? "Unverified" : "Pending";
  const id = "#" + gate.pr;
  if (gate.done) return id + " merged";
  if (gate.reportedMerge) return id + " reported merged · awaiting sync";
  if (gate.missing) return id + " missing";
  if (stale) return id + " unverified";
  return id + (gate.blocked ? " blocked" : " merge pending");
}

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
  const { plan, stale, outdated, items, gates, invalid, delivered, liveVersion, mergedWaiting, production, atRisk } =
    landing(data, now);
  const expected = useReportedTiming(data, delivered ? null : plan, now);
  if (!data.latest || data.unavailable) return <p role="alert">Release data unavailable. Waiting for the workboard.</p>;
  const candidate = items.filter((i) => i.scope === "candidate");
  const groups = {
    candidate: outdated ? "Last planned scope" : "Planned for this release",
    later: outdated || delivered ? "Previously deferred" : "Outside this release",
    unassigned: delivered ? "Merged & active work · not yet assigned" : "Release not assigned",
    live: "Already live",
  };
  const warning = invalid
    ? "Could not read the release plan."
    : delivered
      ? (liveVersion ? liveVersion + " is already live." : "All tracked changes for " + plan?.name + " are live.") +
        (mergedWaiting.length
          ? ` ${mergedWaiting.length} merged ${mergedWaiting.length === 1 ? "item" : "items"} waiting for the next release cut.`
          : " No next release planned yet.")
      : outdated && plan
        ? "Last plan · " + plan.name + ". Reconfirm dates and scope."
        : atRisk && !gates.some(g => g.blocked || g.missing)
          ? "Recheck the release target against the latest changes."
          : "";
  return (
    <section aria-label="Release outlook" className="space-y-2 sm:space-y-4">
      <div className="flex flex-wrap items-start justify-between gap-1 sm:gap-3">
        <div>
          <div className="flex items-center gap-2 text-xs font-medium text-muted-foreground">
            <PackageOpen className="size-4" /> Next production release · Bangkok time
          </div>
          <h2 className="mt-1 text-2xl font-semibold tracking-tight">
            {delivered
              ? (liveVersion ? `Live ${liveVersion} · ` : "") + "Next release not planned yet"
              : (plan?.version ? (outdated ? "Last plan · " : "") + plan.version + " · " : "") +
                (plan?.notes
                  ? "Draft changes"
                  : plan?.reported
                    ? "Coordinator report"
                    : plan && !outdated && candidate.length
                      ? plan.name
                      : "Scope not confirmed")}
          </h2>
        </div>
        <div className="max-w-sm sm:text-right">
          <div className="text-xs text-muted-foreground">
            {delivered
              ? "Next release"
              : expected && !outdated
                ? "Main’s estimate"
                : plan?.estimate && !plan.eta
                  ? "Earliest production estimate"
                  : "Production ETA"}
          </div>
          <strong className="text-sm sm:text-base tabular">
            {delivered
              ? mergedWaiting.length
                ? `${mergedWaiting.length} merged on main`
                : "Not planned yet"
              : expected && !outdated
                ? expected
                : production}
          </strong>
        </div>
      </div>
      <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-xs text-muted-foreground">
        <span>Tracker · {data.modified ? time(data.modified) : "Unknown"}</span>
        {plan && (
          <DetailDialog
            title="Release evidence"
            trigger={
              <Button size="sm" variant="ghost">
                Plan · {time(Date.parse(plan.updated))} <ChevronRight />
              </Button>
            }
          >
            <div className="space-y-3 text-sm">
              <p>
                {plan.name} · {plan.source} · {time(Date.parse(plan.updated))}
              </p>
              <p>{plan.reason}</p>
              {plan.estimate && <p>Earliest reported timing · {plan.estimate}{production !== plan.estimate && " · " + production}</p>}
              {plan.eta && <p>Recorded production target · {time(Date.parse(plan.eta))}</p>}
              {plan.scope.map((s, i) => (
                <p key={i}>{s}</p>
              ))}
              {gates.map((g, i) => (
                <p key={i}>
                  {g.label} ·{" "}
                  {g.pr
                    ? "#" + g.pr + (g.done ? " merged" : " merge unverified")
                    : g.reported
                      ? "Reported complete in plan"
                      : "Pending in plan"}
                </p>
              ))}
              <p className="text-muted-foreground">Plan entries cannot verify approval or authorize deployment.</p>
            </div>
          </DetailDialog>
        )}
      </div>
      {(stale || warning) && (
        <p role="alert" className="text-sm text-attention-ink">
          {stale && "Tracker is stale. Showing last known work. "}
          {warning}
        </p>
      )}
      {plan && !delivered && (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-2 rounded-lg border bg-sidebar/50 px-4 py-3 text-sm">
          {gates.map((g, i) => (
            <span key={i} className={"inline-flex items-center gap-2 " + (g.done ? "text-success-ink" : g.blocked || g.missing ? "text-attention-ink" : "")}>
              {g.done ? <Check className="size-4" /> : <CircleDashed className="size-4" />}
              {g.label} · {gateStatus(g, stale)}
            </span>
          ))}
        </div>
      )}
      <ReleaseUpdate data={data} plan={delivered ? null : plan} />
      {(["candidate", "later", "unassigned", "live"] as const).map((group) => {
        const list = items.filter((i) => i.scope === group);
        if (!list.length || (!delivered && plan?.notes && (group === "unassigned" || group === "live"))) return null;
        return (
          <div key={group}>
            <div className="border-b pb-2 text-[13px] font-semibold">
              {groups[group]} · {list.length}
            </div>
            {list.slice(0, full ? list.length : 5).map((i) => {
              const task = i.task;
              const links = i.prs.map((n) => "#" + n).filter((id) => id !== i.id);
              const estimate = i.target ? i.target + " · " + i.estimate : i.estimate;
              const content = (
                <button
                  type="button"
                  className="grid w-full cursor-pointer grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-1 border-b py-3 text-left text-sm hover:bg-muted/50 md:grid-cols-[minmax(0,1.2fr)_minmax(0,1fr)_minmax(9rem,0.85fr)_auto]"
                >
                  <span className="min-w-0 break-words font-medium">
                    {i.title}
                    <span className="mt-0.5 block text-xs font-normal text-muted-foreground">
                      {[i.id, ...links, i.status].join(" · ")}
                    </span>
                  </span>
                  <span className="col-start-1 min-w-0 break-words text-[13px] text-muted-foreground md:col-start-auto">
                    {i.next}
                  </span>
                  <span
                    className={
                      "col-start-1 break-words text-[13px] tabular md:col-start-auto md:text-right " +
                      (i.missed ? "text-attention-ink" : "")
                    }
                  >
                    {estimate}
                  </span>
                  <ChevronRight className="col-start-2 row-start-1 size-4 text-muted-foreground md:col-start-auto md:row-start-auto" />
                </button>
              );
              return (
                <DetailDialog key={JSON.stringify([i.id, i.prs, !!i.item])} title={i.title} trigger={content}>
                  <div className="space-y-3 text-sm">
                    <p>
                      {i.id} · {i.status} · {estimate}
                    </p>
                    <p>{i.next}</p>
                    {i.item && plan && (
                      <p className="text-muted-foreground">
                        Plan note · {time(Date.parse(plan.updated))} · {i.item.scope}
                        {i.item.stage && " · " + i.item.stage}
                        {i.item.next && " · " + i.item.next}
                      </p>
                    )}
                    {task && (
                      <>
                        <p className="text-xs text-muted-foreground">Tracker · {time(Date.parse(task.touched))}</p>
                        {task.prs
                          .filter((p) => i.prs.includes(p.n))
                          .map((p) => (
                            <p key={p.n}>
                              #{p.n} · {p.state}
                              {p.live && p.state === "deployed" && " · " + p.live}
                            </p>
                          ))}
                        <p>{task.next}</p>
                        {task.waits && <p>Waiting on {task.waits}</p>}
                        {task.eta && <p>Recorded estimate · {task.eta}</p>}
                        <Button variant="outline" size="sm" onClick={() => go("work", task.id)}>
                          Open work item <ArrowRight />
                        </Button>
                      </>
                    )}
                  </div>
                </DetailDialog>
              );
            })}
          </div>
        );
      })}
      {!candidate.length && !delivered && !plan?.notes && (
        <p className="text-sm text-muted-foreground">No confirmed production scope.</p>
      )}
      {!full && (
        <Button variant="outline" size="sm" onClick={() => go("releases")}>
          All trains and pull requests <ArrowRight />
        </Button>
      )}
    </section>
  );
}
