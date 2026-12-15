import { ArrowRight, ChevronRight, Files, GitBranch, GitPullRequest } from "lucide-react";
import { Button } from "@/components/ui/button";
import { TrainPath, blockers } from "./TrainPath";
import { Badge } from "@/components/reui/badge";
import { blocked, deployed, nextAction, onMain, open, type Release, type Train } from "@/lib/releases";

type TrainRowProps = {
  train: Train;
  rows: Release[];
  onInspect: () => void;
  onFiles?: () => void;
};

export function TrainRow({ train, rows, onInspect, onFiles }: TrainRowProps) {
  const problems = rows.filter(blocked).length;
  const active = rows.filter(open).length;
  const live = rows.filter(deployed).length;
  const waiting = rows.filter(onMain).length;
  const action = nextAction(rows, train.stages);
  return (
    <details className="group">
      <summary className="grid cursor-pointer list-none grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 gap-y-2 py-3 hover:bg-sidebar sm:grid-cols-[auto_minmax(0,1fr)_auto_auto] [&::-webkit-details-marker]:hidden">
        <ChevronRight aria-hidden className="size-4 shrink-0 text-muted-foreground group-open:rotate-90" />
        <div className="min-w-0 flex-1">
          <p className="truncate font-medium" title={train.title}>
            {train.title}
          </p>
          <p className="mt-1 truncate text-xs text-muted-foreground" title={action}>
            {train.id} · {action}
          </p>
        </div>
        <div className="hidden shrink-0 sm:block">
          <p className="text-xs tabular text-muted-foreground">
            {train.stages.length} stages · {active} open · {live} live
          </p>
        </div>
        <div className="flex w-24 shrink-0 justify-end">
          {problems ? (
            <Badge size="default" variant="destructive-light">
              {problems} blocked
            </Badge>
          ) : active ? (
            <Badge size="default" variant="info-light">
              {active} open
            </Badge>
          ) : waiting ? (
            <Badge size="default" variant="warning-light">
              Verify live
            </Badge>
          ) : live &&
            rows.every(deployed) &&
            train.stages.every((s) => s.prs.length || ["live", "done"].includes(s.state)) ? (
            <Badge variant="success-light">Live</Badge>
          ) : (
            <span className="text-xs text-muted-foreground">{rows.length ? rows.length + " PRs" : "Planned"}</span>
          )}
        </div>
        <TrainPath stages={train.stages} rows={rows} />
      </summary>
      <div className="mb-3 ml-2 border-l pl-4 sm:ml-5 sm:pl-6">
        <div className="flex flex-wrap items-center justify-between gap-2 pb-2">
          <p className="text-xs text-muted-foreground">
            {train.source === "plan"
              ? "Workboard plan"
              : train.source === "task"
                ? "Same work item"
                : "Linked by target branch"}
          </p>
          <div className="flex flex-wrap items-center gap-2">
            {onFiles && (
              <Button size="sm" variant="ghost" onClick={onFiles}>
                <Files aria-hidden />
                Feature files
              </Button>
            )}
            {!!rows.length && (
              <Button size="sm" variant="outline" onClick={onInspect}>
                <GitPullRequest />
                Inspect {rows.length} PRs <ArrowRight />
              </Button>
            )}
          </div>
        </div>
        <ol className="divide-y">
          {train.stages.map((stage, i) => {
            const members = rows.filter((row) => stage.prs.includes(row.n));
            return (
              <li className="flex items-start gap-3 py-2 text-[13px]" key={i}>
                <span className="w-4 shrink-0 text-xs tabular text-muted-foreground">{i + 1}</span>
                <div className="min-w-0 flex-1 [overflow-wrap:anywhere]">
                  <p>{stage.label}</p>
                  <div className="mt-1 flex flex-wrap gap-x-2 text-xs text-muted-foreground">
                    {stage.task && <span>{stage.task}</span>}
                    {stage.issue && <span>{stage.issue}</span>}
                    {stage.after && (
                      <span className="inline-flex items-center gap-1">
                        <GitBranch size={12} />
                        After {stage.after}
                      </span>
                    )}
                  </div>
                </div>
                <div className="max-w-[45%] text-right text-xs">
                  {members.length ? (
                    members.map((pr) => (
                      <p
                        className={
                          blocked(pr)
                            ? "text-exception-ink"
                            : deployed(pr)
                              ? "text-progress-ink"
                              : "text-muted-foreground"
                        }
                        key={pr.n}
                      >
                        #{pr.n} · {blockers(pr) || pr.state}
                        {(pr.branch || pr.base) && (
                          <span className="block text-muted-foreground [overflow-wrap:anywhere]">
                            {pr.branch || "Unknown branch"} → {pr.base || "Unknown target"}
                            {pr.parent && " (#" + pr.parent + ")"}
                          </span>
                        )}
                      </p>
                    ))
                  ) : (
                    <span className="text-muted-foreground">{stage.state}</span>
                  )}
                </div>
              </li>
            );
          })}
        </ol>
      </div>
    </details>
  );
}
