import { DetailDialog } from "./DetailDialog";
import { Issues, WorkIcon } from "./WorkItem";
import { useState, useEffect, useRef, useMemo } from "react";
import { CircleCheck, CircleX, Clock3 } from "lucide-react";
import { sortable as sortHeader } from "./SortHeader";
import { useTable, type ColumnDef, type SortingState } from "@tanstack/react-table";
import {
  DataGrid,
  DataGridContainer,
  dataGridFeatures,
  type DataGridFeatures,
} from "@/components/reui/data-grid/data-grid";
import { DataGridScrollArea } from "@/components/reui/data-grid/data-grid-scroll-area";
import { DataGridTable } from "@/components/reui/data-grid/data-grid-table";
import { ciLabel, deployLabel, mergeLabel, open, type Release } from "@/lib/releases";
import { Button } from "./ui/button";
import { time } from "./Briefing";

function Observations({ pr }: { pr: Release }) {
  return (
    <div className="space-y-3 px-2 py-3 text-[13px] whitespace-normal sm:px-8">
      <p className="font-medium [overflow-wrap:anywhere]">
        #{pr.n} · {pr.title || pr.task.title}
      </p>
      <div className="grid gap-3 sm:grid-cols-2 [overflow-wrap:anywhere]">
        <div className="space-y-1">
          <p>
            {pr.task.id} · {pr.task.title}
          </p>
          {pr.train && <p>Train · {pr.train.title}</p>}
          <p className="text-muted-foreground">
            {pr.task.who || "Unassigned"} · {pr.kind} ({pr.kindSource.toLowerCase()})
          </p>
          {pr.task.next && <p>Next · {pr.task.next}</p>}
          {pr.task.waits && <p>Waiting on {pr.task.waits}</p>}
        </div>
        <div className="space-y-1">
          <p>
            {pr.rawState} {open(pr) && pr.draft ? "· Draft" : ""} · {mergeLabel(pr)} · Deployment {deployLabel(pr)}
          </p>
          <p>
            {pr.branch || "Unknown branch"} → {pr.base || "Unknown target"} {pr.parent && "(#" + pr.parent + ")"}
          </p>
          {pr.pushed && <p>PR updated · {time(Date.parse(pr.pushed))}</p>}
          {pr.mergedAt && <p>Merged · {time(Date.parse(pr.mergedAt))}</p>}
          {pr.state === "deployed" && <p>Deployment · {pr.live}</p>}
        </div>
      </div>
      <div className="border-t pt-3">
        <h3 className="mb-2 font-medium">
          Observed changes <span className="font-normal text-muted-foreground">· Bangkok time · newest first</span>
        </h3>
        {pr.history.map((change) => (
          <div
            key={change.at}
            className="flex flex-wrap items-baseline gap-x-3 gap-y-1 py-1 text-xs tabular [overflow-wrap:anywhere] md:grid md:grid-cols-[1.4fr_1fr_1fr_1fr_1fr]"
          >
            <span className="text-muted-foreground">{time(change.at)}</span>
            <span>
              {change.state === "closed"
                ? "Closed"
                : mergeLabel(change) === "Merged"
                  ? "Merged"
                  : change.draft
                    ? "Draft"
                    : "Open"}{" "}
              → {change.base || "?"}
            </span>
            <span>CI · {ciLabel(change.checks)}</span>
            <span>{mergeLabel(change)}</span>
            <span>{deployLabel(change)}</span>
          </div>
        ))}
        <p className="mt-2 text-xs text-muted-foreground">
          Last 12 workboard changes over 14 days. Runs between scans may be missing.
        </p>
      </div>
    </div>
  );
}

type Column = ColumnDef<DataGridFeatures, Release>;
const sortable = (label: string) => sortHeader<Release>(label);

function Checks({ checks }: { checks: string | null }) {
  const status = ciLabel(checks);
  const Icon = status === "Passed" ? CircleCheck : status === "Failed" ? CircleX : status === "Running" ? Clock3 : null;
  return (
    <span
      className={
        "inline-flex items-center gap-1.5 " +
        (status === "Passed"
          ? "text-progress-ink"
          : status === "Failed"
            ? "font-medium text-exception-ink"
            : status === "Running"
              ? "text-blocked-ink"
              : "text-muted-foreground")
      }
    >
      {Icon && <Icon className="size-3.5" aria-hidden />}
      {status}
    </span>
  );
}

const columns: Column[] = [
  {
    id: "change",
    accessorKey: "n",
    header: sortable("Pull request"),
    size: 300,
    cell: ({ row }) => {
      const pr = row.original;
      return (
        <DetailDialog
          title={`#${pr.n} · ${pr.title || pr.task.title}`}
          trigger={
            <button type="button" className="flex w-full cursor-pointer items-center gap-2 text-left hover:underline">
              <WorkIcon task={pr.task} />
              <span className="min-w-0">
                <span className="block truncate font-medium" title={pr.title || pr.task.title}>
                  {pr.title || pr.task.title}
                </span>
                <span className="block truncate text-xs text-muted-foreground tabular">
                  #{pr.n} · {pr.kind}
                  {pr.train && pr.train.id !== "#" + pr.n && " · " + pr.train.id}
                </span>
                {!row.getVisibleCells().some((cell) => cell.column.id === "merge") && (
                  <span className="block truncate text-xs text-muted-foreground">
                    {open(pr) ? (pr.draft ? "Draft" : "Open") : pr.rawState} · {mergeLabel(pr)}
                    {deployLabel(pr) !== "—" && " · " + deployLabel(pr)}
                  </span>
                )}
              </span>
            </button>
          }
        >
          <Issues task={pr.task} />
          <Observations pr={pr} />
        </DetailDialog>
      );
    },
  },
  {
    id: "pr",
    accessorFn: (pr) => (open(pr) && pr.draft ? "Draft" : pr.rawState),
    header: sortable("Stage"),
    size: 96,
    cell: ({ row }) => (
      <span className="capitalize">{open(row.original) && row.original.draft ? "Draft" : row.original.rawState}</span>
    ),
  },
  {
    id: "ci",
    accessorFn: (pr) => ciLabel(pr.checks),
    header: sortable("CI"),
    size: 118,
    cell: ({ row }) => {
      const events = row.original.history;
      const previous = events.find((e) => e.checks !== row.original.checks);
      return (
        <span className="flex flex-col gap-0.5">
          <Checks checks={row.original.checks} />
          {previous && (
            <span className="truncate text-xs text-muted-foreground">was {ciLabel(previous.checks).toLowerCase()}</span>
          )}
        </span>
      );
    },
  },
  {
    id: "target",
    accessorKey: "base",
    header: sortable("Target"),
    size: 110,
    cell: ({ row }) => (
      <span className="block truncate text-muted-foreground" title={row.original.base || "Unknown"}>
        {row.original.parent ? "#" + row.original.parent : row.original.base || "Unknown"}
      </span>
    ),
  },
  {
    id: "merge",
    accessorFn: mergeLabel,
    header: sortable("Merge"),
    size: 106,
    cell: ({ row }) => {
      const label = mergeLabel(row.original);
      return (
        <span
          className={
            label === "Conflict"
              ? "font-medium text-exception-ink"
              : label === "Blocked"
                ? "text-attention-ink"
                : label === "Merged"
                  ? "text-blocked-ink"
                  : ""
          }
        >
          {label}
        </span>
      );
    },
  },
  {
    id: "deploy",
    accessorFn: deployLabel,
    header: sortable("Deploy"),
    size: 110,
    cell: ({ row }) => (
      <span className={row.original.state === "deployed" ? "font-medium text-progress-ink" : "text-muted-foreground"}>
        {deployLabel(row.original)}
      </span>
    ),
  },
];

const pageSize = 50;

export function useReleasePage(count: number) {
  const [index, setIndex] = useState(0);
  const pageIndex = Math.min(index, Math.max(0, Math.ceil(count / pageSize) - 1));
  const start = pageIndex * pageSize;
  const end = Math.min(start + pageSize, count);
  const controls = count > 0 && (
    <div className="flex flex-wrap items-center gap-2 py-2 text-xs tabular-nums">
      <span className="mr-auto" aria-live="polite">
        Showing {(start + 1).toLocaleString()}–{end.toLocaleString()} of {count.toLocaleString()}
      </span>
      <Button size="sm" variant="outline" disabled={!start} onClick={() => setIndex(pageIndex - 1)}>Previous</Button>
      <Button size="sm" variant="outline" disabled={end === count} onClick={() => setIndex(pageIndex + 1)}>Next</Button>
    </div>
  );
  return { start, end, controls, reset: () => setIndex(0), pagination: { pageIndex, pageSize } };
}

export function ReleaseGrid({ rows }: { rows: Release[] }) {
  const [sorting, setSorting] = useState<SortingState>([]);
  const wrapper = useRef<HTMLDivElement>(null);
  const [width, setWidth] = useState(0);
  useEffect(() => {
    const el = wrapper.current;
    if (!el) return;
    const observer = new ResizeObserver(([entry]) => setWidth(entry.contentRect.width));
    observer.observe(el);
    return () => observer.disconnect();
  }, []);
  const visible = useMemo(() => {
    const fields = columns.filter(
      (col) =>
        col.id === "change" ||
        col.id === "ci" ||
        width >= 780 ||
        (width >= 580 && col.id !== "target" && col.id !== "pr"),
    );
    const other = fields.slice(1).reduce((sum, c) => sum + (c.size ?? 0), 0);
    return fields.map((c) => (c.id === "change" ? { ...c, size: Math.max(140, width - other - 2) } : c));
  }, [width]);
  const page = useReleasePage(rows.length);
  const table = useTable({
    features: dataGridFeatures,
    data: rows,
    columns: visible,
    getRowId: (row) => String(row.n),
    autoResetPageIndex: false,
    state: { sorting, pagination: page.pagination },
    onSortingChange: setSorting,
  });
  return (
    <div ref={wrapper} className="min-w-0">
      {page.controls}
      <DataGrid
        table={table}
        recordCount={rows.length}
        tableLayout={{ dense: true, width: "fixed", headerBackground: true }}
        tableClassNames={{ base: "text-[13px]" }}
      >
        <DataGridContainer>
          <DataGridScrollArea orientation="horizontal">
            <DataGridTable />
          </DataGridScrollArea>
        </DataGridContainer>
      </DataGrid>
    </div>
  );
}
