import { useState } from "react";
import { ArrowRight, ChevronRight, CircleCheck, GitMerge, PackageCheck, Rocket } from "lucide-react";
import { useTable, type ColumnDef, type SortingState } from "@tanstack/react-table";
import {
  DataGrid,
  DataGridContainer,
  dataGridFeatures,
  type DataGridFeatures,
} from "@/components/reui/data-grid/data-grid";
import { DataGridScrollArea } from "@/components/reui/data-grid/data-grid-scroll-area";
import { DataGridTable } from "@/components/reui/data-grid/data-grid-table";
import { Badge } from "@/components/reui/badge";
import { ago } from "@/lib/age";
import { cockpit, groups, type CandidateStatus, type Deploy, type Group, type Shipment } from "@/lib/release-cockpit";
import type { Briefings } from "./Briefing";
import { time } from "./Briefing";
import { sortable } from "./SortHeader";
import { Button } from "./ui/button";
import { Dialog, DialogContent, DialogTitle } from "./ui/dialog";

type Tone = "success-light" | "warning-light" | "info-light" | "destructive-light" | "secondary";

const statusTone: Record<CandidateStatus, Tone> = {
  "Ready to cut": "success-light",
  "Approvals needed": "warning-light",
  "Checks pending": "info-light",
  "Checks failed": "destructive-light",
  "Nothing to ship": "secondary",
};

const shortGroup: Record<Group, [string, string]> = {
  "Bug fixes": ["bug fix", "bug fixes"],
  "Features & improvements": ["feature", "features"],
  "Internal · CI · tooling": ["internal", "internal"],
};

function mergeState(merge: string | null): { label: string; tone: Tone } {
  if (merge === "CLEAN") return { label: "Ready to merge", tone: "success-light" };
  if (merge === "BLOCKED") return { label: "Needs approval", tone: "warning-light" };
  if (merge === "BEHIND") return { label: "Needs update", tone: "info-light" };
  return { label: "Checks unstable", tone: "secondary" };
}

const deployName = (d: Deploy) => (d.version ? "Release " + d.version : "Deploy " + d.sha.slice(0, 8));

function ShipRow({ item, now }: { item: Shipment; now: number }) {
  return (
    <li className="grid grid-cols-[minmax(0,1fr)_auto] items-center gap-x-3 gap-y-0.5 py-2 text-sm sm:grid-cols-[minmax(0,1fr)_auto_auto_6rem]">
      <span className="truncate" title={item.pr.title || item.title}>
        {item.title}
      </span>
      <Badge variant="outline" className="tabular-nums">
        #{item.pr.n}
      </Badge>
      <span className="text-xs text-muted-foreground tabular-nums max-sm:col-start-1">{item.task.id}</span>
      <span className="text-xs text-muted-foreground tabular-nums sm:text-right" title={item.at ? time(item.at) : undefined}>
        Merged {ago(item.at, now).toLowerCase()}
      </span>
    </li>
  );
}

function Changelog({ items, now }: { items: Shipment[]; now: number }) {
  return groups.map((group) => {
    const list = items.filter((i) => i.group === group);
    if (!list.length) return null;
    const heading = (
      <>
        {group} <span className="font-normal text-muted-foreground tabular-nums">{list.length}</span>
      </>
    );
    if (group === "Internal · CI · tooling")
      return (
        <details key={group} className="group/internal border-t pt-2">
          <summary className="flex cursor-pointer list-none items-center gap-1.5 text-sm font-semibold [&::-webkit-details-marker]:hidden">
            <ChevronRight className="size-4 text-muted-foreground transition-transform group-open/internal:rotate-90" aria-hidden />
            {heading}
            <span className="ml-2 truncate text-xs font-normal text-muted-foreground group-open/internal:hidden">
              {list.map((i) => "#" + i.pr.n).join(" · ")}
            </span>
          </summary>
          <ul className="divide-y">
            {list.map((item) => (
              <ShipRow key={item.pr.n} item={item} now={now} />
            ))}
          </ul>
        </details>
      );
    return (
      <section key={group} className="border-t pt-2">
        <h3 className="text-sm font-semibold">{heading}</h3>
        <ul className="divide-y">
          {list.map((item) => (
            <ShipRow key={item.pr.n} item={item} now={now} />
          ))}
        </ul>
      </section>
    );
  });
}

const historyColumns: ColumnDef<DataGridFeatures, Deploy>[] = [
  {
    id: "version",
    accessorFn: (d) => d.version ?? "",
    header: sortable<Deploy>("Version"),
    size: 110,
    cell: ({ row }) =>
      row.original.version ? (
        <span className="font-medium tabular-nums">{row.original.version}</span>
      ) : (
        <span className="text-muted-foreground">Unversioned</span>
      ),
  },
  {
    id: "at",
    accessorKey: "at",
    header: sortable<Deploy>("Date"),
    size: 150,
    cell: ({ row }) => <span className="tabular-nums">{row.original.at ? time(row.original.at) : "—"}</span>,
  },
  {
    id: "sha",
    accessorKey: "sha",
    header: sortable<Deploy>("Commit"),
    size: 110,
    cell: ({ row }) => <code className="text-xs text-muted-foreground">{row.original.sha.slice(0, 8)}</code>,
  },
  {
    id: "items",
    accessorFn: (d) => d.items.length,
    header: sortable<Deploy>("Shipped"),
    size: 100,
    cell: ({ row }) => <span className="tabular-nums">{row.original.items.length} PRs</span>,
  },
  {
    id: "mix",
    accessorFn: (d) => d.items.filter((i) => i.group === "Bug fixes").length,
    header: "Mix",
    size: 260,
    enableSorting: false,
    cell: ({ row }) => (
      <span className="block truncate text-xs text-muted-foreground">
        {groups
          .map((g) => [g, row.original.items.filter((i) => i.group === g).length] as const)
          .filter(([, n]) => n)
          .map(([g, n]) => n + " " + shortGroup[g][n === 1 ? 0 : 1])
          .join(" · ")}
      </span>
    ),
  },
];

function History({ deploys, now }: { deploys: Deploy[]; now: number }) {
  const [sorting, setSorting] = useState<SortingState>([{ id: "at", desc: true }]);
  const [picked, pick] = useState<Deploy | null>(null);
  const table = useTable({
    features: dataGridFeatures,
    data: deploys,
    columns: historyColumns,
    getRowId: (d) => d.sha,
    manualPagination: true,
    state: { sorting },
    onSortingChange: setSorting,
  });
  return (
    <>
      <DataGrid
        table={table}
        recordCount={deploys.length}
        onRowClick={pick}
        emptyMessage="No deployment recorded yet."
        tableLayout={{ dense: true, width: "fixed", headerBackground: true }}
        tableClassNames={{ base: "text-[13px]" }}
      >
        <DataGridContainer>
          <DataGridScrollArea orientation="horizontal">
            <DataGridTable />
          </DataGridScrollArea>
        </DataGridContainer>
      </DataGrid>
      <Dialog open={!!picked} onOpenChange={(next) => !next && pick(null)}>
        <DialogContent className="max-h-[90dvh] grid-rows-[auto_minmax(0,1fr)] sm:max-w-2xl">
          <DialogTitle className="pr-9 leading-snug">
            {picked && deployName(picked) + " · " + picked.items.length + " PRs"}
          </DialogTitle>
          <div className="min-w-0 space-y-3 overflow-auto overscroll-contain">
            {picked && (
              <>
                <p className="text-xs text-muted-foreground tabular-nums">
                  Commit {picked.sha}{picked.at ? " · " + time(picked.at) + " Bangkok" : ""}
                </p>
                <Changelog items={picked.items} now={now} />
              </>
            )}
          </div>
        </DialogContent>
      </Dialog>
    </>
  );
}

export function ReleaseCockpit({
  data,
  openGates,
  onOpenPrs,
}: {
  data: Briefings;
  openGates: string[];
  onOpenPrs: () => void;
}) {
  const view = cockpit(data, openGates);
  const now = Date.now();
  const { current, next, almost, status } = view;
  const counts = groups
    .map((g) => [g, next.filter((i) => i.group === g).length] as const)
    .filter(([, n]) => n)
    .map(([g, n]) => n + " " + shortGroup[g][n === 1 ? 0 : 1]);
  const why = [
    ...view.checksFailed.map((s) => "#" + s.pr.n + " merged with failing checks"),
    ...view.checksPending.map((s) => "#" + s.pr.n + " checks still running"),
    ...view.approvals.map((s) => s.task.id + " waiting on you"),
    ...view.openGates,
  ];
  return (
    <div className="min-w-0 space-y-6">
      <section aria-label="Release candidate" className="coord-panel grid gap-4 p-4 sm:p-5 md:grid-cols-[minmax(0,1fr)_auto_minmax(0,1.3fr)] md:items-center">
        <div className="space-y-1">
          <p className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
            <CircleCheck className="size-3.5 text-progress-ink" aria-hidden />
            Live in production
          </p>
          <p className="text-3xl font-semibold tracking-tight tabular-nums">{view.liveVersion ?? "Unknown"}</p>
          <p className="text-xs text-muted-foreground tabular-nums">
            {current
              ? "Commit " + current.sha.slice(0, 8) + " · " + (current.items.length ? current.items.length + " PRs" : "No linked PRs") +
                (current.at ? " · " + time(current.at) : "")
              : "No deployment recorded"}
          </p>
        </div>
        <ArrowRight className="size-6 text-muted-foreground max-md:rotate-90 max-md:justify-self-center" aria-hidden />
        <div className="space-y-1.5">
          <p className="flex items-center gap-1.5 text-xs font-medium text-muted-foreground">
            <Rocket className="size-3.5" aria-hidden />
            Next release candidate
          </p>
          <div className="flex flex-wrap items-center gap-2">
            <p className="text-3xl font-semibold tracking-tight tabular-nums">{view.nextVersion?.version ?? "—"}</p>
            {view.nextVersion?.inferred && <span className="text-xs text-muted-foreground">proposed</span>}
            <Badge variant={statusTone[status]} size="lg">
              {status}
            </Badge>
          </div>
          <p className="text-sm">
            <strong className="tabular-nums">{next.length}</strong> merged {next.length === 1 ? "change" : "changes"} ready to ship
            {counts.length > 0 && <span className="text-muted-foreground"> · {counts.join(" · ")}</span>}
          </p>
          {why.length > 0 && <p className="text-xs text-attention-ink">{why.slice(0, 3).join(" · ")}</p>}
        </div>
      </section>

      <div className="grid min-w-0 gap-6 lg:grid-cols-[minmax(0,1.6fr)_minmax(0,1fr)]">
        <section aria-label="What will ship" className="min-w-0 space-y-3">
          <h2 className="flex items-center gap-2 text-base font-semibold">
            <PackageCheck className="size-4 text-muted-foreground" aria-hidden />
            What ships in {view.nextVersion?.version ?? "the next release"}
          </h2>
          {next.length ? (
            <Changelog items={next} now={now} />
          ) : (
            <p className="text-sm text-muted-foreground">Nothing merged since the last deploy.</p>
          )}
          {view.unrecorded.length > 0 && (
            <p className="text-xs text-muted-foreground">
              {view.unrecorded.length} earlier {view.unrecorded.length === 1 ? "merge has" : "merges have"} no deploy record:{" "}
              {view.unrecorded.map((s) => "#" + s.pr.n).join(" · ")}
            </p>
          )}
        </section>
        <section aria-label="Almost ready" className="min-w-0 space-y-3">
          <h2 className="flex items-center gap-2 text-base font-semibold">
            <GitMerge className="size-4 text-muted-foreground" aria-hidden />
            Could make this release <span className="font-normal text-muted-foreground tabular-nums">{almost.length}</span>
          </h2>
          <p className="text-xs text-muted-foreground">Open PRs into main with passing checks.</p>
          {almost.length ? (
            <ul className="divide-y border-y">
              {almost.slice(0, 6).map((item) => {
                const merge = mergeState(item.pr.merge);
                return (
                  <li key={item.pr.n} className="space-y-1 py-2 text-sm">
                    <span className="line-clamp-1" title={item.pr.title}>
                      {item.title}
                    </span>
                    <span className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground tabular-nums">
                      <Badge variant="outline">#{item.pr.n}</Badge>
                      <Badge variant={merge.tone}>{merge.label}</Badge>
                      {item.task.id} · pushed {ago(item.at, now).toLowerCase()}
                    </span>
                  </li>
                );
              })}
            </ul>
          ) : (
            <p className="text-sm text-muted-foreground">No open PR is close to merging.</p>
          )}
          <Button variant="ghost" size="sm" className="-ml-2" onClick={onOpenPrs}>
            All open PRs <ArrowRight />
          </Button>
        </section>
      </div>

      <section aria-label="Release history" className="min-w-0 space-y-3">
        <h2 className="text-base font-semibold">
          Release history <span className="font-normal text-muted-foreground tabular-nums">{view.deploys.length}</span>
        </h2>
        <p className="text-xs text-muted-foreground">One row per deployed commit. Open a row for what it shipped.</p>
        <History deploys={view.deploys} now={now} />
      </section>
    </div>
  );
}
