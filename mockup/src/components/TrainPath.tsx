import {
  ArrowRight,
  CircleCheck,
  CircleDashed,
  CircleX,
  GitMerge,
  GitPullRequest,
  GitPullRequestDraft,
} from "lucide-react";
import { cn } from "@/lib/utils";
import { blocked, conflict, deployed, failed, open, type Release, type Stage } from "@/lib/releases";

function marker(pr: Release | undefined, stage: Stage) {
  if (!pr) {
    if (stage.state === "waiting-owner" || stage.state === "Missing task") {
      return [CircleDashed, "text-attention-ink"] as const;
    }
    return [CircleDashed, "text-muted-foreground"] as const;
  }
  if (blocked(pr)) return [CircleX, "text-exception-ink"] as const;
  if (deployed(pr)) return [CircleCheck, "text-progress-ink"] as const;
  if (pr.rawState === "merged") return [GitMerge, "text-blocked-ink"] as const;
  if (open(pr) && pr.draft) return [GitPullRequestDraft, "text-muted-foreground"] as const;
  if (open(pr)) return [GitPullRequest, "text-foreground"] as const;
  return [CircleDashed, "text-muted-foreground"] as const;
}

export function blockers(pr: Release) {
  if (!blocked(pr)) return "";
  return [failed(pr) && "CI failed", conflict(pr) && "Conflict"].filter(Boolean).join(" · ") || "Merge blocked";
}

export function TrainPath({ stages, rows }: { stages: Stage[]; rows: Release[] }) {
  const pulls = new Map(rows.map((row) => [row.n, row]));
  const stops = stages.flatMap((stage) => {
    const ids: (number | undefined)[] = stage.prs.length ? stage.prs : [undefined];
    return ids.map((id) => {
      const pr = id === undefined ? undefined : pulls.get(id);
      const label = id === undefined ? stage.issue || stage.task || stage.label : "#" + id;
      const after = stage.after?.replace(/^PR (#\d+)$/i, "$1") || (pr?.parent ? "#" + pr.parent : undefined);
      const state = pr ? blockers(pr) || pr.state : stage.state;
      return { stage, pr, label, after, state };
    });
  });
  const firstBlocker = stops.findIndex(({ pr }) => pr && blocked(pr));
  const start = Math.max(0, Math.min(firstBlocker - 4, stops.length - 6));
  const end = start + 6;

  return (
    <span className="col-start-2 col-end-[-1] flex flex-wrap items-center gap-x-3 gap-y-1.5 text-xs tabular">
      {start > 0 && <span className="text-muted-foreground group-open:hidden">+{start} earlier</span>}
      {stops.map(({ stage, pr, label, after, state }, i) => {
        const previous = stops[i - 1];
        const linked =
          previous &&
          after &&
          ((previous.pr && "#" + previous.pr.n === after) ||
            (previous.stage.task === after && previous.stage.prs.length <= 1));
        const [Icon, color] = marker(pr, stage);
        const description = [label, stage.label, state, after && "After " + after].filter(Boolean).join(" · ");
        return (
          <span
            key={i}
            title={description}
            className={cn(
              "max-w-full items-center gap-1.5",
              i < start || i >= end ? "hidden group-open:inline-flex" : "inline-flex",
            )}
          >
            {after && (
              <>
                <span
                  aria-hidden
                  className={cn(
                    "max-w-28 truncate text-muted-foreground",
                    linked && (i === start ? "group-open:hidden" : "hidden"),
                  )}
                >
                  {after}
                </span>
                <ArrowRight aria-hidden className="size-3.5 shrink-0 text-muted-foreground" />
              </>
            )}
            <span className={"inline-flex min-w-0 items-center gap-1 font-medium " + color}>
              <Icon aria-hidden className="size-3.5 shrink-0" />
              <span className="max-w-32 truncate">{label}</span>
              <span className="sr-only">
                {state}
                {after && ", after " + after}
              </span>
            </span>
          </span>
        );
      })}
      {stops.length > end && (
        <span className="text-muted-foreground group-open:hidden">+{stops.length - end} more</span>
      )}
    </span>
  );
}
