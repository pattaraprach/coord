import { useState } from "react";
import { ArrowUpRight, Bug, Hammer, Shapes, Sparkles, Workflow } from "lucide-react";
import { blocked, conflict, deployed, failed, filters, kindNames, kinds, onMain, open, type Kind, type Release } from "@/lib/releases";
import type { Briefings } from "./Briefing";
import { DetailDialog } from "./DetailDialog";
import { label, WorkDetail } from "./WorkItem";
import { Badge } from "./reui/badge";
import { Button } from "./ui/button";

const icons = { Bug, Feature: Sparkles, CI: Workflow, Maintenance: Hammer, Other: Shapes };
const statuses = ["All PRs", "Open", "Blocked", "On main", "Live"] as const;

function stage(changes: Release[]) {
  const issues = changes.find(blocked);
  if (issues) {
    const reason = [failed(issues) && "CI failed", conflict(issues) && "Conflict"].filter(Boolean).join(" · ");
    return <Badge variant="destructive-light">{reason || "Blocked"} · #{issues.n}</Badge>;
  }
  const active = changes.find(open);
  if (active) return <Badge variant="info-light">{active.draft ? "Draft" : "Open"}</Badge>;
  if (changes.every(deployed)) return <Badge variant="success-light">Live</Badge>;
  if (changes.some(onMain)) return <Badge variant="warning-light">On main · unverified</Badge>;
  return <Badge variant="secondary">{changes.find(pr => !deployed(pr))?.state || "Unknown"}</Badge>;
}

export function ReleaseWorkTypes({ rows, data }: { rows: Release[]; data: Briefings }) {
  const [kind, select] = useState<Kind>();
  const [status, filter] = useState<(typeof statuses)[number]>("All PRs");
  if (!rows.length) return <p className="text-sm text-muted-foreground">No pull requests linked to work yet.</p>;
  const groups = kinds.map(type => ({ type, items: rows.filter(pr => pr.kind === type) }));
  const active = groups.find(group => group.type === kind && group.items.length)
    ?? groups.find(group => group.items.some(blocked))
    ?? groups.find(group => group.items.length)!;
  const shown = active.items.filter(filters[status]);
  const work = new Map<string, Release[]>();
  for (const pr of shown) {
    const changes = work.get(pr.task.id);
    if (changes) changes.push(pr);
    else work.set(pr.task.id, [pr]);
  }
  return (
    <div className="min-w-0 space-y-4">
      <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 xl:grid-cols-5" role="group" aria-label="Work types">
        {groups.map(({ type, items }) => {
          const Icon = icons[type];
          const issues = items.filter(blocked).length;
          return (
            <button
              key={type}
              type="button"
              className="coord-panel min-w-0 space-y-2 p-3 text-left enabled:cursor-pointer enabled:hover:bg-muted disabled:opacity-60 aria-pressed:outline-2 aria-pressed:outline-primary aria-pressed:-outline-offset-2 focus-visible:outline-offset-2"
              aria-pressed={active.type === type}
              disabled={!items.length}
              onClick={() => { select(type); filter("All PRs"); }}
            >
              <span className="flex flex-wrap items-center gap-1.5 text-sm font-medium">
                <Icon className="size-4" aria-hidden /> {kindNames[type]}
                <span className="ml-auto tabular">{items.length}</span>
              </span>
              <span className="block text-xs text-muted-foreground tabular">
                {items.filter(open).length} open · {items.filter(deployed).length} live
                <span className={issues ? "mt-1 block font-medium text-exception-ink" : "mt-1 block"}>
                  {issues} blocked
                </span>
              </span>
            </button>
          );
        })}
      </div>
      <section className="coord-panel min-w-0" aria-label={kindNames[active.type]}>
        <div className="flex flex-wrap items-center justify-between gap-3 border-b p-4">
          <h2 className="text-sm font-semibold">
            {kindNames[active.type]}
            <span role="status" className="ml-2 font-normal text-muted-foreground tabular">
              {work.size} work {work.size === 1 ? "item" : "items"} · {shown.length} {shown.length === 1 ? "PR" : "PRs"}
            </span>
          </h2>
          <div role="group" aria-label="Filter this work type" className="flex flex-wrap gap-1">
            {statuses.map(s => (
              <Button
                key={s}
                variant={status === s ? "secondary" : "ghost"}
                size="sm"
                aria-pressed={status === s}
                onClick={() => filter(s)}
              >
                {s} <span className="text-xs tabular">{active.items.filter(filters[s]).length}</span>
              </Button>
            ))}
          </div>
        </div>
        {!work.size && <p className="p-5 text-sm text-muted-foreground">No matching changes in this group.</p>}
        <ul className="divide-y">
          {[...work].map(([id, changes]) => {
            const { task, train } = changes[0];
            const action = task.waits ? "Waiting on " + task.waits : task.next;
            return (
              <li key={id}>
                <DetailDialog
                  title={label(task)}
                  trigger={
                    <button type="button" className="grid w-full min-w-0 cursor-pointer grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-2 px-4 py-3 text-left hover:bg-muted/60 sm:grid-cols-[minmax(0,1fr)_auto_auto]">
                      <span className="min-w-0 space-y-1 [overflow-wrap:anywhere]">
                        <span className="line-clamp-2 text-sm font-medium">{label(task)}</span>
                        <span className="block truncate text-xs text-muted-foreground">
                          {id} · {changes.map(pr => "#" + pr.n).join(", ")}
                          {train && " · " + train.title}
                          {task.who && " · " + task.who}
                        </span>
                        {action && changes.some(open) && <span className="block truncate text-[13px]">{action}</span>}
                      </span>
                      <span className="max-sm:col-start-1 max-sm:row-start-2">{stage(changes)}</span>
                      <ArrowUpRight className="size-4 text-muted-foreground max-sm:col-start-2 max-sm:row-start-1" aria-hidden />
                    </button>
                  }
                >
                  <WorkDetail task={task} data={data} />
                </DetailDialog>
              </li>
            );
          })}
        </ul>
      </section>
    </div>
  );
}
