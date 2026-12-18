import { useState } from "react";
import { DetailDialog } from "./DetailDialog";
import { DialogClose } from "./ui/dialog";
import { ChartGantt, Columns3, List, Search, SlidersHorizontal } from "lucide-react";
import type { Briefings, Task } from "./Briefing";
import { blocker, WorkItem, stateLabel } from "./WorkItem";
import { normalizeTaskState } from "@/lib/domain-constants";
import { WorkGantt } from "./WorkGantt";
import { Input } from "./ui/input";
import { Button } from "./ui/button";
import { GhostSection } from "./OwnerWaits";
import { ownerWaitReferenceMs, ownerWaits, staleAfterDays, useAskedTasks } from "@/lib/owner-wait";
import { Kanban, KanbanBoard, KanbanColumn, KanbanColumnContent } from "./reui/kanban";

const views = { Board: Columns3, Gantt: ChartGantt, List };
const lanes: Record<string, string> = {
  missing: "Missing from workboard",
  "waiting-owner": "Needs you",
  "owner-stale": "Stale · was Needs you",
  building: "Building",
  review: "In review",
  waiting: "Waiting",
  planned: "Planned",
  untriaged: "Triage",
  merged: "Merged",
  done: "Done",
  live: "Live",
  parked: "Parked",
  dropped: "Dropped",
};
function Board({ rows, data, ghost }: { rows: Task[]; data: Briefings; ghost: (t: Task) => boolean }) {
  const columns: Record<string, Task[]> = Object.create(null);
  const priority = (task: Task) => {
    const check = task.clock?.check;
    if (!check || (data.latest?.readAt ?? 0) < (check.warnAt ?? check.dueAt)) return Infinity;
    return check.dueAt;
  };
  const group = (t: Task) =>
    t.decisionReview ? "Answer recorded" : ghost(t) ? "owner-stale" : normalizeTaskState(t.state);
  const states = new Set(rows.map(group));
  for (const state of new Set([...Object.keys(lanes), ...states]))
    if (states.has(state))
      columns[state] = rows.filter((t) => group(t) === state).sort((a, b) => priority(a) - priority(b));
  return (
    <Kanban value={columns} onValueChange={() => undefined} getItemValue={(t) => t.id}>
      <KanbanBoard className="flex snap-x items-start gap-3 overflow-x-auto pb-4 sm:flex">
        {Object.entries(columns).map(([id, items]) => (
          <KanbanColumn
            value={id}
            key={id}
            disabled
            className="max-h-[66dvh] w-[min(16rem,80vw)] snap-start xl:w-[calc((100%-2.25rem)/4)] shrink-0 rounded-xl bg-muted/60 px-2 pb-2 opacity-100"
          >
            <h2 className="flex items-center gap-2 px-1 py-3 text-[13px] font-medium">
              <span
                className={
                  "size-2 rounded-full " +
                  (id === "waiting-owner"
                    ? "bg-attention"
                    : id === "building"
                      ? "bg-progress"
                      : id === "review"
                        ? "bg-blocked"
                        : "bg-muted-foreground")
                }
              />
              {lanes[id] ?? stateLabel(id)} <span className="ml-auto text-muted-foreground">{items.length}</span>
            </h2>
            <KanbanColumnContent value={id} className="min-h-0 overflow-y-auto">
              {items.map((task) => (
                <WorkItem key={task.id} compact task={task} data={data} />
              ))}
            </KanbanColumnContent>
          </KanbanColumn>
        ))}
      </KanbanBoard>
    </Kanban>
  );
}

const presetFilters = new Set([
  "open",
  "coordinator",
  "unassigned",
  "all",
  "waiting-owner",
  "blocked",
  "building",
  "review",
  "waiting",
  ...Object.keys(lanes),
]);

function resolveInitialTarget(initial: string, tasks: Task[]) {
  const trimmed = initial.trim();
  if (!trimmed) return { view: "Board" as keyof typeof views, filter: "open", term: "", focusTaskId: "" };
  if (Object.hasOwn(views, trimmed)) {
    return { view: trimmed as keyof typeof views, filter: "open", term: "", focusTaskId: "" };
  }
  const lower = trimmed.toLowerCase();
  const normalized = normalizeTaskState(trimmed);
  const exactTask = tasks.find((t) => t.id.toLowerCase() === lower);
  const isKnownFilter =
    !exactTask &&
    !/^W\d+/i.test(trimmed) &&
    (presetFilters.has(normalized) || tasks.some((t) => normalizeTaskState(t.state) === normalized));
  if (isKnownFilter) {
    return { view: "List" as keyof typeof views, filter: normalized, term: "", focusTaskId: "" };
  }
  return {
    view: "List" as keyof typeof views,
    filter: "all",
    term: trimmed,
    focusTaskId: exactTask?.id ?? "",
  };
}

export function Tracker({ data, initial }: { data: Briefings; initial: string }) {
  const target = resolveInitialTarget(initial, data.tasks);
  const [view, setView] = useState<keyof typeof views>(target.view);
  const [filter, setFilter] = useState(target.filter);
  const [term, setTerm] = useState(target.term);
  const open = new Set(data.latest?.nextSteps.map((s) => s.id));
  const groups = new Set([
    "open",
    "coordinator",
    "unassigned",
    "all",
    "waiting-owner",
    "blocked",
    "building",
    "review",
    "waiting",
    ...data.tasks.map((t) => normalizeTaskState(t.state)),
  ]);
  const asked = useAskedTasks();
  const waits = ownerWaits(data.tasks, ownerWaitReferenceMs(data), asked);
  const waitOf = new Map(waits.all.map((w) => [w.task.id, w]));
  const ghost = (t: Task) => waitOf.get(t.id)?.active === false;
  const needsAttentionIds = new Set(data.latest?.needsAttention ?? []);
  const coordinatorCheckIds = new Set((data.latest?.coordinatorChecks ?? []).map((c) => c.id));
  const isCoordinatorCheck = (t: Task) =>
    (t.clock?.check?.actor !== "owner" &&
      (t.clock?.check?.dueAt ?? Infinity) <= (data.latest?.readAt ?? 0)) ||
    coordinatorCheckIds.has(t.id) ||
    (!t.decisionReview && Boolean(t.clock?.conditions?.some((c) => c.reconciled))) ||
    needsAttentionIds.has(t.id);
  const needle = term.trim().toLowerCase();
  const matches = (t: Task) =>
    [
      t.id,
      t.title,
      t.who,
      t.next,
      t.waits,
      t.display?.kind,
      ...(t.issues ?? []).map((i) => i.identifier),
      ...t.prs.flatMap((p) => ["#" + p.n, p.branch, p.title]),
    ].some((x) => x?.toLowerCase().includes(needle));
  const owner = filter === "waiting-owner";
  const ghosts = owner ? waits.stale.filter((w) => matches(w.task)) : [];
  const rows = data.tasks
    .filter((t) => {
      const state = normalizeTaskState(t.state);
      return (
        filter === "all" ||
        (filter === "unassigned" && open.has(t.id) && !t.who?.trim() && state !== "waiting-owner") ||
        (filter === "coordinator" && isCoordinatorCheck(t)) ||
        (filter === "open"
          ? open.has(t.id)
          : filter === "blocked"
            ? !!blocker(t)
            : filter === state && (!owner || (!t.decisionReview && !ghost(t))))
      );
    })
    .filter(matches);
  if (filter === "coordinator") {
    rows.sort(
      (a, b) =>
        (a.clock?.check?.dueAt ?? Infinity) - (b.clock?.check?.dueAt ?? Infinity) ||
        Number(Boolean(blocker(b))) - Number(Boolean(blocker(a))) ||
        Date.parse(b.touched) - Date.parse(a.touched),
    );
  } else if (target.focusTaskId) {
    rows.sort((a, b) => Number(b.id === target.focusTaskId) - Number(a.id === target.focusTaskId));
  }
  return (
    <section className="min-w-0 space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h1 className="text-xl font-semibold tracking-tight">
          Work <span className="text-muted-foreground">{rows.length}</span>
        </h1>
        <div className="flex rounded-lg bg-muted p-1">
          {(Object.keys(views) as (keyof typeof views)[]).map((name) => {
            const Icon = views[name];
            return (
              <Button
                key={name}
                size="sm"
                variant={view === name ? "outline" : "ghost"}
                aria-pressed={view === name}
                onClick={() => setView(name)}
              >
                <Icon />
                {name}
              </Button>
            );
          })}
        </div>
      </div>
      <div className="relative">
        <Search className="absolute top-2.5 left-3 size-4 text-muted-foreground" />
        <Input
          aria-label="Search work"
          className="pl-9"
          type="search"
          value={term}
          onChange={(e) => setTerm(e.target.value)}
          placeholder="Search tasks, issues, branches or PRs"
        />
      </div>
      <div className="flex flex-wrap items-center gap-1">
        {["open", "coordinator", "unassigned", "waiting-owner", "blocked", "all"].map((g) => (
          <button
            key={g}
            className="cursor-pointer rounded-md px-2.5 py-1.5 text-xs font-medium text-muted-foreground capitalize hover:bg-muted aria-pressed:bg-foreground aria-pressed:text-background"
            aria-pressed={filter === g}
            onClick={() => setFilter(g)}
          >
            {g === "coordinator" ? "Coordinator checks" : stateLabel(g)}
            {g === "waiting-owner" && <span className="tabular-nums opacity-70"> {waits.active.length}</span>}
          </button>
        ))}
        <DetailDialog
          title="Filter by status"
          trigger={
            <Button variant="outline" size="sm" className="ml-auto">
              <SlidersHorizontal />
              {Object.hasOwn(lanes, filter) && filter !== "waiting-owner" ? lanes[filter] : "Status"}
            </Button>
          }
        >
          <div className="grid grid-cols-2 gap-1">
            {[...groups]
              .filter((g) => data.tasks.some((t) => normalizeTaskState(t.state) === g))
              .map((g) => (
                <DialogClose
                  key={g}
                  render={
                    <Button
                      variant={filter === g ? "outline" : "ghost"}
                      className="justify-between"
                      onClick={() => setFilter(g)}
                    />
                  }
                >
                  {lanes[g] ?? stateLabel(g)}
                  <span className="text-muted-foreground">
                    {g === "waiting-owner"
                      ? waits.active.length
                      : data.tasks.filter((t) => normalizeTaskState(t.state) === g).length}
                  </span>
                </DialogClose>
              ))}
          </div>
        </DetailDialog>
      </div>
      {filter === "coordinator" && data.latest && (
        <p className="text-xs text-muted-foreground">
          {data.latest.coordinatorChecks?.length
            ? "Oldest checks first · Time starts when Coord first sees a status. A late check calls for follow-up, not release approval."
            : needsAttentionIds.size > 0
              ? "Flagged workboard checks needing coordinator or owner attention · matches Reconciliation checks."
              : "Timing unavailable. Refresh the tracker before assessing delays."}
        </p>
      )}
      {owner && (
        <p className="text-xs text-muted-foreground">
          Active only: an open PR, an open owner question, or touched in the last {staleAfterDays} days. Tasks whose PRs all
          closed or that went quiet sit in the ghost list for coordinator cleanup.
        </p>
      )}
      {!rows.length ? (
        <p>{data.unavailable ? "Workboard unavailable." : owner ? "Nothing is waiting on you right now." : "No matching work."}</p>
      ) : view === "Board" ? (
        <Board rows={rows} data={data} ghost={ghost} />
      ) : view === "Gantt" ? (
        <WorkGantt rows={rows} data={data} />
      ) : (
        <div className="divide-y border-y">
          {rows.map((task) => (
            <WorkItem
              key={task.id}
              task={task}
              data={data}
              wait={waitOf.get(task.id)}
              defaultOpen={Boolean(target.focusTaskId && task.id === target.focusTaskId)}
            />
          ))}
        </div>
      )}
      <GhostSection stale={ghosts} data={data} open={!!needle} />
    </section>
  );
}
