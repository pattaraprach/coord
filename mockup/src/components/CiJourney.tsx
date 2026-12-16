import { DetailDialog } from "./DetailDialog";
import { useState } from "react";
import { useTable, type ColumnDef } from "@tanstack/react-table";
import {
  DataGrid,
  DataGridContainer,
  dataGridFeatures,
  type DataGridFeatures,
} from "@/components/reui/data-grid/data-grid";
import { DataGridScrollArea } from "@/components/reui/data-grid/data-grid-scroll-area";
import { DataGridTable } from "@/components/reui/data-grid/data-grid-table";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { Journey, Reading } from "@/lib/snapshot";

const local = new Intl.DateTimeFormat("en-GB", {
  timeZone: "Asia/Bangkok",
  day: "numeric",
  month: "short",
  year: "numeric",
  hour: "2-digit",
  minute: "2-digit",
});
const numbers = new Intl.NumberFormat("en-US");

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

const measures = [
  metric("minutes", "Runner\nminutes", (r) => numbers.format(r.minutes)),
  metric("merged", "PRs\nmerged", (r) => numbers.format(r.merged)),
  metric("perMerge", "Minutes per\nmerged PR", (r) => (r.perMerge == null ? "—" : numbers.format(r.perMerge))),
  metric("cancelled", "Cancelled", (r) => r.cancelled + "%"),
  metric("queue", "Backend queue wait\nslowest 10%", (r) => Math.round(r.queue) + " min"),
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

function Journal({ text }: { text: string }) {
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
      {!sections.length && <p>No matching notes.</p>}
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
  const { budget, journal } = journey ?? {};
  const days = budget?.days ?? [];
  const last = days.at(-1);
  const stale = last && Date.now() - Date.parse(last.end) > 25 * 3600000;
  return (
    <div className="min-w-0 space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-sm font-semibold">
          Daily CI{" "}
          <span className="ml-2 font-normal text-muted-foreground">24 hours ending at 07:30 Bangkok (+07)</span>
        </h2>
        {days.length > 14 && (
          <Button size="sm" variant="ghost" onClick={() => setAll(!all)}>
            {all ? "Last 14 readings" : "All " + days.length + " readings"}
          </Button>
        )}
      </div>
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
          {budget === null
            ? "Could not read the CI budget file."
            : budget
              ? "No daily readings at this cutoff."
              : "Connect a CI budget file to see daily measurements."}
        </p>
      )}
      {!!budget?.invalid && (
        <p role="alert" className="text-sm text-attention-ink">
          Skipped {budget.invalid} invalid CI readings.
        </p>
      )}
      {!!budget?.other.length && (
        <DetailDialog
          title="Other cutoffs"
          className="sm:max-w-5xl"
          trigger={
            <Button variant="outline" size="sm">
              Other cutoffs ({budget.other.length})
            </Button>
          }
        >
          <p className="my-3 text-xs text-muted-foreground">
            Original readings from different windows. Older meters could count cancelled queue time as runner use.
          </p>
          <Readings rows={budget.other} columns={extra} />
        </DetailDialog>
      )}
      {journal && <Journal text={journal} />}
      {journal === null && (
        <p className="text-sm text-attention-ink" role="alert">
          Could not read the CI journey notes.
        </p>
      )}
    </div>
  );
}
