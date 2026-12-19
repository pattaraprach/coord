import { DetailDialog } from "./DetailDialog";
import { useMemo, useState } from "react";
import { useTable, type ColumnDef } from "@tanstack/react-table";
import {
  DataGrid,
  DataGridContainer,
  dataGridFeatures,
  type DataGridFeatures,
} from "@/components/reui/data-grid/data-grid";
import { DataGridScrollArea } from "@/components/reui/data-grid/data-grid-scroll-area";
import { DataGridTable } from "@/components/reui/data-grid/data-grid-table";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { Journey, JourneyEntry, Reading } from "@/lib/snapshot";

const local = new Intl.DateTimeFormat("en-GB", {
  timeZone: "Asia/Bangkok",
  day: "numeric",
  month: "short",
  year: "numeric",
  hour: "2-digit",
  minute: "2-digit",
});
const numbers = new Intl.NumberFormat("en-US");

const TARGET_MIN_PER_MERGED = 40;
const TARGET_CANCEL_PCT = 10;
const TARGET_QUEUE_P90_MIN = 15;

const CATEGORIES = ["record", "benchmark", "change", "decision", "incident", "note"] as const;

type BadgeTone =
  | "destructive-light"
  | "warning-light"
  | "info-light"
  | "success-light"
  | "primary-light"
  | "secondary";

const categoryTone: Record<string, BadgeTone> = {
  incident: "destructive-light",
  decision: "warning-light",
  benchmark: "info-light",
  change: "success-light",
  record: "primary-light",
  note: "secondary",
};

function statusBadge(status?: "OK" | "RED") {
  if (!status) return <span className="text-muted-foreground">—</span>;
  return (
    <Badge variant={status === "RED" ? "destructive-light" : "success-light"} size="sm">
      {status}
    </Badge>
  );
}

function metric(id: keyof Reading, label: string, value: (r: Reading) => string): ColumnDef<DataGridFeatures, Reading> {
  const align = id === "end" ? "text-left" : "text-right";
  return {
    id,
    header: () => (
      <div className={align + " w-full whitespace-pre leading-tight"}>
        {id === "queue" ? (
          <>
            <span className="sm:hidden">
              Backend wait
              <br />
              p90
            </span>
            <span className="hidden sm:inline">{label}</span>
          </>
        ) : (
          label
        )}
      </div>
    ),
    meta:
      id === "end"
        ? {
            headerClassName: "h-13 sticky left-0 z-10 bg-muted",
            cellClassName: "sticky left-0 z-10 bg-background whitespace-nowrap",
          }
        : { headerClassName: "h-13", cellClassName: align },
    cell: ({ row, table }) => (
      <span className={row.index === table.options.data.length - 1 ? "font-bold" : ""}>{value(row.original)}</span>
    ),
  };
}

const statusColumn: ColumnDef<DataGridFeatures, Reading> = {
  id: "status",
  header: () => <div className="w-full text-right leading-tight">Status</div>,
  meta: { headerClassName: "h-13", cellClassName: "text-right" },
  cell: ({ row }) => statusBadge(row.original.status),
};

const measures: ColumnDef<DataGridFeatures, Reading>[] = [
  metric("minutes", "Runner\nminutes", (r) => numbers.format(r.minutes)),
  metric("merged", "PRs\nmerged", (r) => numbers.format(r.merged)),
  metric("perMerge", "Minutes per\nmerged PR", (r) => (r.perMerge == null ? "—" : numbers.format(r.perMerge))),
  metric("cancelled", "Cancelled", (r) => r.cancelled + "%"),
  metric("queue", "Backend queue wait\nslowest 10%", (r) => Math.round(r.queue) + " min"),
  statusColumn,
];
const daily = [metric("end", "Day", (r) => r.end.slice(0, 10)), ...measures];
const extra = [metric("end", "Ended (+07)", (r) => local.format(Date.parse(r.end))), ...measures];

function Readings({ rows, columns }: { rows: Reading[]; columns: typeof daily }) {
  const table = useTable({
    features: dataGridFeatures,
    data: rows,
    columns,
    getRowId: (r) => r.end,
    manualPagination: true,
  });
  return (
    <DataGrid
      table={table}
      recordCount={rows.length}
      tableLayout={{ dense: true, headerBackground: true, width: "auto" }}
      tableClassNames={{ base: "text-[13px] tabular max-sm:text-xs" }}
    >
      <DataGridContainer>
        <DataGridScrollArea orientation="horizontal">
          <DataGridTable />
        </DataGridScrollArea>
      </DataGridContainer>
    </DataGrid>
  );
}

function KpiCard({
  label,
  value,
  target,
  tone = "neutral",
}: {
  label: string;
  value: string;
  target: string;
  tone?: "good" | "bad" | "neutral";
}) {
  const valueColor =
    tone === "bad" ? "text-exception-ink" : tone === "good" ? "text-progress-ink" : "text-foreground";
  return (
    <div className="rounded-lg border bg-card px-3 py-2.5">
      <div className="text-xs text-muted-foreground">{label}</div>
      <div className={"mt-0.5 text-lg font-semibold tracking-tight tabular " + valueColor}>{value}</div>
      <div className="mt-0.5 text-[11px] text-muted-foreground">{target}</div>
    </div>
  );
}

function KpiStrip({ latest, noteCount }: { latest?: Reading; noteCount: number }) {
  const perMergeValue = latest ? (latest.perMerge == null ? "—" : numbers.format(latest.perMerge) + " min") : "—";
  const perMergeTone =
    latest && latest.perMerge != null ? (latest.perMerge > TARGET_MIN_PER_MERGED ? "bad" : "good") : "neutral";
  const cancelValue = latest ? latest.cancelled + "%" : "—";
  const cancelTone = latest ? (latest.cancelled >= TARGET_CANCEL_PCT ? "bad" : "good") : "neutral";
  const queueValue = latest ? Math.round(latest.queue) + " min" : "—";
  const queueTone = latest ? (latest.queue > TARGET_QUEUE_P90_MIN ? "bad" : "good") : "neutral";

  return (
    <div className="grid grid-cols-2 gap-2.5 sm:grid-cols-4">
      <KpiCard label="Min / merged PR" value={perMergeValue} target="Target ≤ 40 min" tone={perMergeTone} />
      <KpiCard label="Cancelled time" value={cancelValue} target="Target < 10%" tone={cancelTone} />
      <KpiCard label="Backend queue p90" value={queueValue} target="Target ≤ 15 min" tone={queueTone} />
      <KpiCard
        label="Stored notes"
        value={numbers.format(noteCount)}
        target={noteCount === 1 ? "1 journal entry" : noteCount + " journal entries"}
      />
    </div>
  );
}

function StructuredJournal({ entries }: { entries: JourneyEntry[] }) {
  const [term, setTerm] = useState("");
  const [category, setCategory] = useState<string>("all");

  const ordered = useMemo(() => [...entries].reverse(), [entries]);
  const presentCategories = useMemo(() => {
    const present = new Set(entries.map((e) => e.category));
    return CATEGORIES.filter((c) => present.has(c));
  }, [entries]);

  const query = term.trim().toLowerCase();
  const filtered = useMemo(
    () =>
      ordered.filter((entry) => {
        if (category !== "all" && entry.category !== category) return false;
        if (!query) return true;
        return [entry.title, entry.body, entry.date, entry.category, entry.prs, entry.taskId, entry.author]
          .join(" ")
          .toLowerCase()
          .includes(query);
      }),
    [ordered, category, query],
  );

  return (
    <DetailDialog
      title="CI journey notes"
      className="sm:max-w-3xl"
      trigger={
        <Button variant="outline" className="h-auto flex-wrap py-2">
          CI journey notes ({entries.length})
          <span className="text-xs font-normal text-muted-foreground whitespace-normal">
            Benchmarks, changes and decisions
          </span>
        </Button>
      }
    >
      <div className="my-3 flex flex-wrap items-center gap-2">
        <Input
          aria-label="Search CI notes"
          className="min-w-44 flex-1 sm:max-w-xs"
          type="search"
          placeholder="Find a change, PR, task, or benchmark…"
          value={term}
          onChange={(e) => setTerm(e.target.value)}
        />
        {presentCategories.length > 1 && (
          <div className="flex flex-wrap gap-1" role="group" aria-label="Filter notes by category">
            <Button
              size="sm"
              variant={category === "all" ? "outline" : "ghost"}
              aria-pressed={category === "all"}
              onClick={() => setCategory("all")}
            >
              All
            </Button>
            {presentCategories.map((cat) => (
              <Button
                key={cat}
                size="sm"
                variant={category === cat ? "outline" : "ghost"}
                aria-pressed={category === cat}
                onClick={() => setCategory(cat)}
                className="capitalize"
              >
                {cat}
              </Button>
            ))}
          </div>
        )}
      </div>
      {!filtered.length && <p className="py-4 text-sm text-muted-foreground">No matching notes.</p>}
      {filtered.map((entry) => {
        const prChips = entry.prs
          .split(",")
          .map((p) => p.trim())
          .filter(Boolean);
        return (
          <article key={entry.id} className="border-t py-3 text-[13px] [overflow-wrap:anywhere]">
            <div className="flex flex-wrap items-center gap-1.5">
              <h3 className="font-medium text-foreground">{entry.title}</h3>
              <Badge variant={categoryTone[entry.category] ?? "secondary"} size="sm" className="capitalize">
                {entry.category}
              </Badge>
              {entry.date && (
                <Badge variant="outline" size="sm" className="tabular">
                  {entry.date}
                </Badge>
              )}
              {entry.taskId && (
                <Badge variant="outline" size="sm" className="tabular">
                  {entry.taskId}
                </Badge>
              )}
              {prChips.map((pr) => (
                <Badge key={pr} variant="outline" size="sm" className="tabular">
                  #{pr}
                </Badge>
              ))}
            </div>
            <div className="mt-2 whitespace-pre-wrap text-muted-foreground">{entry.body}</div>
          </article>
        );
      })}
    </DetailDialog>
  );
}

function LegacyJournal({ text }: { text: string }) {
  const [term, setTerm] = useState("");
  const sections = text
    .split(/^#{1,3} /m)
    .filter(Boolean)
    .reverse()
    .map((entry, i) => {
      const [title, ...lines] = entry.split("\n");
      return { title, body: lines.join("\n").trim(), i };
    })
    .filter((s) => s.body && (s.title + " " + s.body).toLowerCase().includes(term.trim().toLowerCase()));
  return (
    <DetailDialog
      title="CI journey notes"
      className="sm:max-w-3xl"
      trigger={
        <Button variant="outline" className="h-auto flex-wrap py-2">
          CI journey notes
          <span className="text-xs font-normal text-muted-foreground whitespace-normal">
            Benchmarks, changes and decisions
          </span>
        </Button>
      }
    >
      <Input
        aria-label="Search CI notes"
        className="my-3 max-w-sm"
        type="search"
        placeholder="Find a change or benchmark…"
        value={term}
        onChange={(e) => setTerm(e.target.value)}
      />
      {!sections.length && <p className="py-4 text-sm text-muted-foreground">No matching notes.</p>}
      {sections.map(({ title, body, i }) => (
        <article key={i} className="border-t py-2 text-[13px] [overflow-wrap:anywhere]">
          <h3 className="font-medium">{title}</h3>
          <div className="my-2 whitespace-pre-wrap text-muted-foreground">{body}</div>
        </article>
      ))}
    </DetailDialog>
  );
}

export function CiJourney({ journey }: { journey?: Journey }) {
  const [all, setAll] = useState(false);
  const { budget, entries, journal } = journey ?? {};
  const days = budget?.days ?? [];
  const other = budget?.other ?? [];
  const last = days.at(-1);
  const latestAny = last ?? other.at(-1);
  const stale = last && Date.now() - Date.parse(last.end) > 25 * 3600000;
  const legacyNoteCount = useMemo(
    () =>
      !entries && journal
        ? journal
            .split(/^#{1,3} /m)
            .filter((part) => part.split("\n").slice(1).join("\n").trim().length > 0).length
        : 0,
    [entries, journal],
  );
  const noteCount = entries ? entries.length : legacyNoteCount;

  return (
    <div className="min-w-0 space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <div className="flex flex-wrap items-center gap-2">
          <h2 className="text-sm font-semibold">
            Daily CI{" "}
            <span className="ml-2 font-normal text-muted-foreground">24 hours ending at 07:30 Bangkok (+07)</span>
          </h2>
          {latestAny?.status && statusBadge(latestAny.status)}
        </div>
        {days.length > 14 && (
          <Button size="sm" variant="ghost" onClick={() => setAll(!all)}>
            {all ? "Last 14 readings" : "All " + days.length + " readings"}
          </Button>
        )}
      </div>
      {(latestAny || noteCount > 0) && <KpiStrip latest={latestAny} noteCount={noteCount} />}
      {last ? (
        <>
          {stale && (
            <p className="text-sm text-attention-ink" role="status">
              Latest reading ended {local.format(Date.parse(last.end))}. No newer daily reading available.
            </p>
          )}
          <Readings rows={all ? days : days.slice(-14)} columns={daily} />
          <p className="text-xs leading-relaxed text-muted-foreground">
            Cancelled shows the share of runner time spent on cancelled jobs. Queue wait is the 90th percentile, rounded
            to minutes.
          </p>
        </>
      ) : (
        <p className="text-sm text-muted-foreground" role="status">
          {other.length > 0
            ? "No daily CI readings at the 07:30 Bangkok cutoff yet."
            : "No CI readings recorded in database yet."}
        </p>
      )}
      {!!budget?.invalid && (
        <p role="alert" className="text-sm text-attention-ink">
          Skipped {budget.invalid} invalid CI readings.
        </p>
      )}
      <div className="flex flex-wrap items-center gap-2">
        {!!other.length && (
          <DetailDialog
            title="Other cutoffs"
            className="sm:max-w-5xl"
            trigger={
              <Button variant="outline" size="sm">
                Other cutoffs ({other.length})
              </Button>
            }
          >
            <p className="my-3 text-xs text-muted-foreground">
              Original readings from different windows. Older meters could count cancelled queue time as runner use.
            </p>
            <Readings rows={other} columns={extra} />
          </DetailDialog>
        )}
        {entries && entries.length > 0 ? (
          <StructuredJournal entries={entries} />
        ) : !entries && journal ? (
          <LegacyJournal text={journal} />
        ) : null}
      </div>
    </div>
  );
}
