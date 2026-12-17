import { useState } from "react";
import { Search } from "lucide-react";
import { Badge } from "@/components/reui/badge";
import { DetailDialog } from "@/components/DetailDialog";
import { Input } from "@/components/ui/input";
import { ago } from "@/lib/age";
import { Timeline } from "./Timeline";
import type { Prep, Waiting } from "./triage";

const tone: Record<Prep, "secondary" | "outline" | "info-light" | "warning-light"> = {
  "No choices yet": "outline",
  "Parked note": "secondary",
  "Coordinator prep": "secondary",
  Stalled: "warning-light",
  "Coordinator follow-up": "info-light",
};

function Detail({ item }: { item: Waiting }) {
  if (item.kind === "followup") return <Timeline row={item.row} />;
  return (
    <div className="space-y-3 text-sm">
      <p className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground tabular-nums">
        <Badge variant={tone[item.prep]}>{item.prep}</Badge>
        {item.ref} · Updated {item.q.updated.slice(0, 10)}
        {item.q.refs.length > 0 && " · " + item.q.refs.join(" · ")}
      </p>
      <p className="question-copy whitespace-pre-wrap">{item.q.body || item.title}</p>
      <p className="text-muted-foreground">{item.detail} When options are ready it moves to Needs your decision.</p>
    </div>
  );
}

export function CoordinatorQueue({ items }: { items: Waiting[] }) {
  const [text, search] = useState("");
  const [filter, setFilter] = useState<Prep | "">("");
  const now = Date.now();
  const kinds = [...new Set(items.map((i) => i.prep))];
  const needle = text.trim().toLowerCase();
  const shown = items.filter(
    (i) =>
      (!filter || i.prep === filter) &&
      (!needle || (i.ref + " " + i.title + " " + i.detail).toLowerCase().includes(needle)),
  );
  if (!items.length)
    return <p className="py-10 text-center text-sm text-muted-foreground">Nothing is waiting on the coordinator.</p>;
  return (
    <section className="min-w-0 space-y-3">
      <p className="text-sm text-muted-foreground">
        The coordinator owns these. Nothing here needs your answer; they move to Needs your decision once options are ready.
      </p>
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-48 flex-1 sm:max-w-xs">
          <Search className="absolute top-2.5 left-3 size-4 text-muted-foreground" aria-hidden />
          <Input
            aria-label="Search coordinator items"
            type="search"
            className="pl-9"
            placeholder="Find ref or title"
            value={text}
            onChange={(e) => search(e.target.value)}
          />
        </div>
        <div className="flex flex-wrap gap-1" role="group" aria-label="Filter by status">
          {(["", ...kinds] as const).map((k) => (
            <button
              key={k || "all"}
              type="button"
              aria-pressed={filter === k}
              onClick={() => setFilter(k)}
              className="cursor-pointer rounded-md px-2.5 py-1.5 text-xs font-medium text-muted-foreground hover:bg-muted aria-pressed:bg-foreground aria-pressed:text-background"
            >
              {k || "All"} <span className="tabular-nums opacity-70">{k ? items.filter((i) => i.prep === k).length : items.length}</span>
            </button>
          ))}
        </div>
      </div>
      <ul className="divide-y border-y">
        {shown.map((item) => (
          <li key={item.id}>
            <DetailDialog
              title={item.ref + " · " + item.title}
              trigger={
                <button
                  type="button"
                  className="grid w-full cursor-pointer grid-cols-[auto_minmax(0,1fr)] items-center gap-x-3 gap-y-1 px-1 py-2.5 text-left hover:bg-muted/60 sm:grid-cols-[4.5rem_minmax(0,1fr)_auto_auto]"
                >
                  <span className="text-xs font-medium text-muted-foreground tabular-nums">{item.ref}</span>
                  <span className="truncate text-sm" title={item.title}>
                    {item.title}
                  </span>
                  <span className="col-start-2 flex flex-wrap items-center gap-2 sm:col-start-auto">
                    <Badge variant={tone[item.prep]}>{item.prep}</Badge>
                    {item.kind === "followup" && (
                      <span className="text-xs text-muted-foreground">{item.detail}</span>
                    )}
                  </span>
                  <span className="hidden text-xs text-muted-foreground tabular-nums sm:block">{ago(item.at, now)}</span>
                </button>
              }
            >
              <Detail item={item} />
            </DetailDialog>
          </li>
        ))}
      </ul>
      {!shown.length && <p className="text-sm text-muted-foreground">No matching items.</p>}
    </section>
  );
}
