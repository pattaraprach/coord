import { time } from "./Briefing";
import { DetailDialog } from "./DetailDialog";
import { ArrowRight, Maximize2, Files, GitBranch, GitPullRequest } from "lucide-react";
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
    <div>
      <DetailDialog
        title={train.title}
        className="sm:max-w-4xl"
        trigger={
          <button
            type="button"
            className="w-full text-left grid cursor-pointer grid-cols-[auto_minmax(0,1fr)_auto] items-center gap-x-3 gap-y-2 py-3 hover:bg-sidebar sm:grid-cols-[auto_minmax(0,1fr)_auto_auto]"
          >
            <Maximize2 aria-hidden className="size-4 shrink-0 text-muted-foreground" />
            <span className="min-w-0 flex-1">
              <span className="block [overflow-wrap:anywhere] font-medium" title={train.title}>
                {train.title}
              </span>
              <span className="block mt-1 [overflow-wrap:anywhere] text-xs text-muted-foreground" title={action}>
                {train.id} · {action}
                <span className="block">{train.updatedAt ? "Updated " + time(train.updatedAt) + " Bangkok" : "Update time unknown"}</span>
              </span>
            </span>
            <span className="hidden shrink-0 sm:block">
              <span className="block text-xs tabular text-muted-foreground">
                {train.stages.length} stages · {active} open · {live} live
              </span>
            </span>
            <span className="flex w-24 shrink-0 justify-end">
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
            </span>
            <TrainPath stages={train.stages} rows={rows} />
          </button>
        }
      >
        <p className="pb-2 text-xs text-muted-foreground">
          {train.source === "plan"
            ? "Workboard plan"
            : train.source === "task"
              ? "Same work item"
              : "Linked by target branch"}
        </p>
        <p className="mb-2 text-xs text-muted-foreground">
          {train.updatedAt ? "Latest task edit, push or merge · " + time(train.updatedAt) + " Bangkok" : "Update time unknown"}
        </p>
        <p className="mb-2 font-medium">{action}</p>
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
                    {stage.issueUrl ? (
                      <a
                        className="text-blocked-ink underline"
                        href={stage.issueUrl}
                        target="_blank"
                        rel="noopener noreferrer"
                      >
                        {stage.issue} ↗
                      </a>
                    ) : (
                      stage.issue && <span>{stage.issue}</span>
                    )}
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
      </DetailDialog>
      {(onFiles || rows.length > 0) && (
        <div className="flex flex-wrap items-center gap-2 pb-3 sm:pl-7">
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
      )}
    </div>
  );
}
