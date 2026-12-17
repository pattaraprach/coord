import { landing } from "@/lib/landing";
import { Landing } from "@/components/Landing";
import { ChoiceDialog } from "./ChoiceDialog";
import { MergeQueue } from "./MergeQueue";
import { CiJourney } from "./CiJourney";
import type { Journey } from "@/lib/snapshot";
import { useMemo, useState } from "react";
import {
  ArrowRight,
  PackageOpen,
  CircleAlert,
  GitPullRequest,
  Layers3,
  Shapes,
  Workflow,
  Rocket,
} from "lucide-react";
import { ReleaseCockpit } from "./ReleaseCockpit";
import { Button } from "@/components/ui/button";
import { TrainRow } from "./TrainRow";
import { Input } from "@/components/ui/input";
import type { Briefings, Navigate } from "./Briefing";
import { ReleaseGrid, useReleasePage } from "./ReleaseGrid";
import { ReleaseWorkTypes } from "./ReleaseWorkTypes";
import {
  blocked,
  conflict,
  deployed,
  failed,
  filters,
  kindNames,
  kinds,
  onMain,
  open,
  releaseRows,
  type Filter,
  type Train,
} from "@/lib/releases";


function trainReferences(train: Train) {
  const refs = new Set([train.id]);
  for (const stage of train.stages) {
    if (stage.task) refs.add(stage.task);
    if (stage.issue) refs.add(stage.issue);
    for (const n of stage.prs) refs.add("#" + n);
  }
  return [...refs].join(" ");
}

export function Releases({
  initial = "",
  data,
  journey,
  token,
  go,
}: {
  initial?: string;
  data: Briefings | null;
  journey?: Journey;
  token: string;
  go: Navigate;
}) {
  const rows = useMemo(() => (data ? releaseRows(data) : []), [data]);
  const trains = data?.releasePlan?.trains ?? [];
  const first = (Object.keys(filters) as Filter[]).find((key) => key === initial);
  const releaseView = data && !data.unavailable ? landing(data, Date.now()) : null;
  const page = useReleasePage(trains.length);
  const [view, setView] = useState(
    data && !data.unavailable ? (initial === "trains" ? "Trains" : first || initial ? "PRs" : "Next release") : "CI journey",
  );
  const [status, setStatus] = useState<Filter>(first ?? "All PRs");
  const [kind, setKind] = useState<string>("");
  const [scope, setScope] = useState(first || initial === "trains" ? "" : initial);
  const [term, setTerm] = useState("");
  function showGrid(filter: Filter = "All PRs", train = "") {
    setStatus(filter);
    setKind("");
    setScope(train);
    setTerm("");
    setView("PRs");
  }
  const query = term.trim().toLowerCase();
  const shown = useMemo(
    () =>
      rows.filter(
        (row) =>
          filters[status](row) &&
          (!kind || row.kind === kind) &&
          (!scope || (scope === "single" ? !row.train : row.train?.id === scope)) &&
          (!query ||
            [
              "#" + row.n,
              row.task.title,
              row.title,
              row.task.id,
              row.train?.id,
              row.train?.title,
              row.branch,
              row.base,
              row.task.who,
            ].some((field) => field?.toLowerCase().includes(query))),
      ),
    [rows, status, kind, scope, query],
  );
  const header = (
    <div className="flex flex-wrap items-center justify-between gap-3">
      <h1 className="text-2xl font-semibold tracking-tight">Releases</h1>
      <div className="flex flex-wrap gap-1 rounded-lg bg-muted p-1" role="group" aria-label="Release view">
        {(["Next release", "Scope", "Trains", "Work type", "PRs", "CI journey"] as const).map((label) => {
          const active = view === label;
          const Icon = { "Next release": Rocket, Scope: PackageOpen, Trains: Layers3, "Work type": Shapes, PRs: GitPullRequest, "CI journey": Workflow }[label];
          return (
            <Button
              key={label}
              variant={active ? "outline" : "ghost"}
              size="sm"
              className="max-sm:px-2 max-sm:text-xs"
              aria-pressed={active}
              onClick={() => { page.reset(); setView(label); }}
            >
              <Icon className="hidden sm:block" aria-hidden />
              {label}
            </Button>
          );
        })}
      </div>
    </div>
  );
  if (view === "CI journey")
    return (
      <section className="space-y-6">
        {header}
        <CiJourney journey={journey} />
      </section>
    );
  if (!data || data.unavailable)
    return (
      <section className="space-y-6">
        {header}
        <p role="alert" className="text-muted-foreground">
          {data ? "Workboard unavailable. Release status is unknown." : "Connect a workboard to see release evidence."}
        </p>
      </section>
    );
  if (view === "Next release")
    return (
      <section className="min-w-0 space-y-5">
        {header}
        <ReleaseCockpit
          data={data}
          openGates={releaseView?.gates.filter((g) => !g.done && !g.reported).map((g) => g.label) ?? []}
          onOpenPrs={() => showGrid("Open")}
        />
      </section>
    );
  if (view === "Scope")
    return <section className="min-w-0 space-y-5">{header}<Landing data={data} now={Date.now()} go={go} full /></section>;
  if (view === "Work type")
    return (
      <section className="min-w-0 space-y-5">
        {header}
        <ReleaseWorkTypes rows={rows} data={data} />
      </section>
    );
  const openCount = rows.filter(open).length;
  const failures = rows.filter(failed).length;
  const conflicts = rows.filter(conflict).length;
  const impacted = rows.filter(blocked).length;
  const pinned = trains.filter((t) => t.source === "plan");
  const related = trains.filter((t) => t.source !== "plan");
  const independent = rows.filter((r) => !r.train);
  const membersByTrain = new Map<Train, typeof rows>();
  for (const row of rows) {
    if (!row.train) continue;
    const members = membersByTrain.get(row.train);
    if (members) members.push(row);
    else membersByTrain.set(row.train, [row]);
  }
  function trainRows(list: Train[], offset: number) {
    return list
      .map((train) => ({ train, members: membersByTrain.get(train) ?? [] }))
      .sort(
        (a, b) =>
          Number(b.members.some(blocked)) - Number(a.members.some(blocked)) ||
          Number(b.members.some(open)) - Number(a.members.some(open)),
      )
      .slice(Math.max(0, page.start - offset), Math.max(0, page.end - offset))
      .map(({ train, members }) => (
        <TrainRow
          key={train.id}
          train={train}
          rows={members}
          onInspect={() => showGrid("All PRs", train.id)}
          onFiles={token ? () => go("files", trainReferences(train)) : undefined}
        />
      ));
  }
  return (
    <section className="space-y-6">
      {header}
      {data.releasePlan?.invalid && (
        <p role="alert" className="text-attention-ink">
          Could not read work-features.json. Only branch and task groups are available.
        </p>
      )}
      {data.releasePlan?.overlap && (
        <p role="alert" className="text-attention-ink">
          Some tasks appear in more than one train. Each PR is counted once.
        </p>
      )}
      <div className="flex flex-wrap items-center gap-x-5 gap-y-2 border-b pb-4 text-[13px] tabular">
        {(
          [
            ["Open", openCount, "open"],
            ["Blocked", impacted, "blocked"],
            ["On main", rows.filter(onMain).length, "on main, unverified"],
            ["Live", rows.filter(deployed).length, "live"],
          ] as const
        ).map(([filter, count, label]) => (
          <button
            key={filter}
            type="button"
            title={
              filter === "Blocked"
                ? "A PR can have both a conflict and failing CI. Each blocked PR counts once."
                : undefined
            }
            className="inline-flex cursor-pointer items-center gap-1.5 text-muted-foreground hover:underline disabled:cursor-default disabled:no-underline"
            disabled={!count}
            onClick={() => showGrid(filter)}
          >
            {filter === "Blocked" && count > 0 && <CircleAlert className="size-3.5 text-exception-ink" aria-hidden />}
            <span
              className={
                filter === "Blocked" && count > 0 ? "font-semibold text-exception-ink" : "font-semibold text-foreground"
              }
            >
              {count}
            </span>
            {label}
          </button>
        ))}
        {impacted > 0 && (
          <div className="flex flex-wrap gap-3 text-xs sm:ml-auto">
            {failures > 0 && (
              <button
                type="button"
                className="cursor-pointer text-exception-ink hover:underline"
                onClick={() => showGrid("Failed CI")}
              >
                {failures} failed CI
              </button>
            )}
            {conflicts > 0 && (
              <button
                type="button"
                className="cursor-pointer text-attention-ink hover:underline"
                onClick={() => showGrid("Conflicts")}
              >
                {conflicts} conflicts
              </button>
            )}
          </div>
        )}
      </div>
      {view === "PRs" ? (
        <div className="min-w-0 space-y-3">
          <div className="grid grid-cols-2 gap-2 sm:flex sm:flex-wrap sm:items-center">
            <Input
              aria-label="Search pull requests"
              type="search"
              className="col-span-2 min-w-40 flex-1 sm:max-w-xs"
              placeholder="Find PR, task, branch…"
              value={term}
              onChange={(e) => setTerm(e.target.value)}
            />
            <ChoiceDialog
              title="Release status"
              value={status}
              choices={(Object.keys(filters) as Filter[]).map((f) => [f, f] as const)}
              onChange={setStatus}
            />
            <ChoiceDialog
              title="Work type"
              value={kind}
              choices={[["", "All types"], ...kinds.map((k) => [k, kindNames[k]] as const)]}
              onChange={setKind}
            />
            <ChoiceDialog
              title="Feature train"
              className="col-span-2 sm:max-w-52"
              value={scope}
              choices={[
                ["", "All trains & standalone"],
                ["single", "Standalone"],
                ...trains.map((t) => [t.id, t.id + " · " + t.title] as const),
              ]}
              onChange={setScope}
            />
            {(term || scope || kind || status !== "All PRs") && (
              <Button variant="ghost" size="sm" onClick={() => showGrid()}>
                Clear filters
              </Button>
            )}
          </div>
          <p role="status" className="text-xs text-muted-foreground">
            Open a change to see its recorded history.
          </p>
          {shown.length ? (
            <ReleaseGrid key={JSON.stringify([status, kind, scope, query])} rows={shown} />
          ) : (
            <p className="py-6 text-sm text-muted-foreground">No matching pull requests.</p>
          )}
        </div>
      ) : (
        <>
          {token && <MergeQueue token={token} rows={rows} />}
          {page.controls}
          {pinned.length > page.start && (
            <section>
              <h2 className="mb-2 text-sm font-semibold">
                Feature trains <span className="ml-1 font-normal text-muted-foreground tabular">{pinned.length}</span>
              </h2>
              <div className="divide-y border-y">{trainRows(pinned, 0)}</div>
            </section>
          )}
          {related.length > 0 && page.end > pinned.length && (
            <section>
              <h2 className="mb-2 text-sm font-semibold">
                Linked changes <span className="ml-1 font-normal text-muted-foreground tabular">{related.length}</span>
              </h2>
              <div className="divide-y border-y">{trainRows(related, pinned.length)}</div>
            </section>
          )}
          {!trains.length && (
            <p className="text-sm text-muted-foreground">
              No linked trains in this workboard. Browse changes by work type or open the PR grid.
            </p>
          )}
          {!!independent.length && (
            <Button variant="outline" size="sm" onClick={() => showGrid("All PRs", "single")}>
              {independent.length} standalone PRs <ArrowRight />
            </Button>
          )}
        </>
      )}
    </section>
  );
}
