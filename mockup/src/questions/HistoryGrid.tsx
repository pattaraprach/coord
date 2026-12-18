import { useMemo, useState } from "react";
import { Search } from "lucide-react";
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
import { sortable } from "@/components/SortHeader";
import { Dialog, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { isManualChoice, meaning, type Tracked } from "./state";
import { Timeline } from "./Timeline";
import { answeredAt, outcome, rowId } from "./triage";

type Row = { id: string; ref: string; title: string; decision: string; status: string; at: number; record: Tracked };

const tone = (status: string) =>
  status === "Changed" ? "warning-light" : status === "Changes requested" ? "info-light" : "success-light";

const date = (at: number) =>
  at
    ? new Date(at).toLocaleString("en-GB", {
        timeZone: "Asia/Bangkok",
        day: "numeric",
        month: "short",
        hour: "2-digit",
        minute: "2-digit",
      })
    : "—";

const columns: ColumnDef<DataGridFeatures, Row>[] = [
  {
    id: "ref",
    accessorKey: "ref",
    header: sortable<Row>("Ref"),
    size: 96,
    cell: ({ row }) => <span className="font-medium tabular-nums">{row.original.ref}</span>,
  },
  {
    id: "title",
    accessorKey: "title",
    header: sortable<Row>("Question"),
    size: 360,
    cell: ({ row }) => (
      <span className="block truncate" title={row.original.title}>
        {row.original.title}
      </span>
    ),
  },
  {
    id: "decision",
    accessorKey: "decision",
    header: sortable<Row>("Decision"),
    size: 260,
    cell: ({ row }) => {
      const { record, decision } = row.original;
      const note = record.note.trim();
      if (isManualChoice(record.choice) && note) {
        return (
          <span className="block truncate" title={decision}>
            <span className="font-medium text-foreground">Manual reply</span>
            <span className="text-muted-foreground"> · {note}</span>
          </span>
        );
      }
      return (
        <span className="block truncate text-muted-foreground" title={decision}>
          {decision || "—"}
        </span>
      );
    },
  },
  {
    id: "status",
    accessorKey: "status",
    header: sortable<Row>("Status"),
    size: 150,
    cell: ({ row }) => <Badge variant={tone(row.original.status)}>{row.original.status}</Badge>,
  },
  {
    id: "at",
    accessorKey: "at",
    header: sortable<Row>("Answered"),
    size: 130,
    cell: ({ row }) => <span className="text-muted-foreground tabular-nums">{date(row.original.at)}</span>,
  },
];

function Record({ row }: { row: Tracked }) {
  const { question } = row;
  return (
    <div className="space-y-4 pb-2">
      {question.body && <p className="question-copy whitespace-pre-wrap">{question.body}</p>}
      {!!question.comparison?.cards.length && (
        <div className="space-y-2">
          <h3 className="text-sm font-semibold">Trade-offs the coordinator gave</h3>
          <ul className="divide-y rounded-lg border text-sm">
            {question.comparison.cards.map((card) => (
              <li key={card.key} className="grid gap-1 p-3 sm:grid-cols-[minmax(0,1fr)_minmax(0,1fr)] sm:gap-4">
                <span className="font-medium sm:col-span-2">
                  {meaning(question, card.key)}
                  {card.key === row.choice && (
                    <Badge variant="success-light" className="ml-2">
                      Chosen
                    </Badge>
                  )}
                </span>
                <span>
                  <span className="text-muted-foreground">Benefit · </span>
                  {card.benefit}
                </span>
                <span>
                  <span className="text-muted-foreground">Cost · </span>
                  {card.cost}
                </span>
              </li>
            ))}
          </ul>
        </div>
      )}
      <Timeline row={row} />
    </div>
  );
}

export function HistoryGrid({ rows, focus }: { rows: Tracked[]; focus: string }) {
  const find = (id: string) => rows.find((r) => rowId(r) === id || r.ref === id) ?? null;
  const [sorting, setSorting] = useState<SortingState>([{ id: "at", desc: true }]);
  const [text, search] = useState("");
  const [filter, setFilter] = useState("");
  const [picked, pick] = useState<Tracked | null>(() => find(focus));
  const [seen, setSeen] = useState(focus);
  if (seen !== focus) {
    setSeen(focus);
    const hit = find(focus);
    if (hit) pick(hit);
  }
  const data = useMemo(
    () =>
      rows.map(
        (record): Row => {
          const label = meaning(record.question, record.choice);
          const note = record.note.trim();
          return {
            id: rowId(record),
            ref: record.ref,
            title: record.question.title,
            decision: isManualChoice(record.choice) && note ? `${label} · ${note}` : label,
            status: outcome(record),
            at: answeredAt(record),
            record,
          };
        },
      ),
    [rows],
  );
  const statuses = [...new Set(data.map((r) => r.status))];
  const needle = text.trim().toLowerCase();
  const shown = data.filter(
    (r) =>
      (!filter || r.status === filter) &&
      (!needle || (r.ref + " " + r.title + " " + r.decision + " " + r.record.note).toLowerCase().includes(needle)),
  );
  const table = useTable({
    features: dataGridFeatures,
    data: shown,
    columns,
    getRowId: (row) => row.id,
    manualPagination: true,
    state: { sorting },
    onSortingChange: setSorting,
  });
  if (!rows.length) return <p className="py-10 text-center text-sm text-muted-foreground">No answered questions yet.</p>;
  return (
    <section className="min-w-0 space-y-3">
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-48 flex-1 sm:max-w-xs">
          <Search className="absolute top-2.5 left-3 size-4 text-muted-foreground" aria-hidden />
          <Input
            aria-label="Search history"
            type="search"
            className="pl-9"
            placeholder="Find ref, question or answer"
            value={text}
            onChange={(e) => search(e.target.value)}
          />
        </div>
        <div className="flex flex-wrap gap-1" role="group" aria-label="Filter by status">
          {["", ...statuses].map((s) => (
            <button
              key={s || "all"}
              type="button"
              aria-pressed={filter === s}
              onClick={() => setFilter(s)}
              className="cursor-pointer rounded-md px-2.5 py-1.5 text-xs font-medium text-muted-foreground hover:bg-muted aria-pressed:bg-foreground aria-pressed:text-background"
            >
              {s || "All"}{" "}
              <span className="tabular-nums opacity-70">{s ? data.filter((r) => r.status === s).length : data.length}</span>
            </button>
          ))}
        </div>
        <span role="status" className="text-xs text-muted-foreground sm:ml-auto">
          {shown.length} of {data.length} · Open a row for the full record
        </span>
      </div>
      <DataGrid
        table={table}
        recordCount={shown.length}
        onRowClick={(row) => pick(row.record)}
        emptyMessage="No matching answers."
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
          <DialogTitle className="pr-9 leading-snug [overflow-wrap:anywhere]">
            {picked && picked.ref + " · " + outcome(picked)}
          </DialogTitle>
          <div className="min-w-0 overflow-auto overscroll-contain [overflow-wrap:anywhere]">
            {picked && <Record row={picked} />}
          </div>
        </DialogContent>
      </Dialog>
    </section>
  );
}
