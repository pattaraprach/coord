import { useEffect, useState } from "react";
import { ArrowUpRight, GitMerge } from "lucide-react";
import { open, blocked, type Release } from "@/lib/releases";
import type { Navigate } from "../Briefing";
import { api } from "../Owner";
import { DetailDialog } from "../DetailDialog";
import { Button } from "../ui/button";
import { RailTimeline, type RailStep } from "./RailTimeline";

type Entry = { n: number; head?: string; after?: number };
type Train = { at: number; queue: Entry[]; held: Entry[]; migrations: Entry[] } | { unavailable: true } | null;

const ownerKey = () => location.hash.slice(1) || sessionStorage.getItem("owner") || "";

function useTrain() {
  const [key] = useState(ownerKey);
  const [train, setTrain] = useState<Train | undefined>(key ? undefined : { unavailable: true });
  useEffect(() => {
    if (!key) return;
    let active = true;
    async function load() {
      if (document.hidden) return;
      try {
        const next = await api<Train>(key, "train");
        if (active) setTrain(next);
      } catch {
        if (active) setTrain({ unavailable: true });
      }
    }
    void load();
    const id = window.setInterval(load, 60000);
    document.addEventListener("visibilitychange", load);
    return () => {
      active = false;
      window.clearInterval(id);
      document.removeEventListener("visibilitychange", load);
    };
  }, [key]);
  return train;
}

/** Merge train: live queue order when the owner key can read it, otherwise ready PRs marked as unordered. */
export function MergeTrainRail({ rows, go }: { rows: Release[]; go: Navigate }) {
  const train = useTrain();
  const byN = new Map(rows.map((r) => [r.n, r]));
  const name = (n: number) => byN.get(n)?.title || byN.get(n)?.task.title || "Title unavailable";
  const known = train && !("unavailable" in train) ? train : null;
  const ready = rows.filter((r) => open(r) && !r.draft && !blocked(r) && r.state === "checks passed");
  const step = (e: Entry, i: number): RailStep => {
    const r = byN.get(e.n);
    return {
      key: String(e.n),
      title: (
        <>
          <span className="tabular text-muted-foreground">#{e.n}</span> {name(e.n)}
        </>
      ),
      detail: i === 0 ? "Next to merge" : e.after ? "After #" + e.after : undefined,
      tone: r && blocked(r) ? "blocked" : i === 0 ? "current" : "pending",
      onOpen: r ? () => go("work", r.task.id) : undefined,
    };
  };
  const lane = (title: string, items: Entry[]) =>
    items.length > 0 && (
      <section className="space-y-1">
        <h3 className="text-sm font-medium">
          {title} · {items.length}
        </h3>
        <ol className="divide-y text-[13px] tabular">
          {items.map((e, i) => (
            <li key={i} className="flex flex-wrap items-baseline gap-x-2 py-2">
              <span className="w-5 text-muted-foreground">{i + 1}</span>
              <span className="font-medium">#{e.n}</span>
              <span className="min-w-36 flex-1 [overflow-wrap:anywhere]">{name(e.n)}</span>
              <span className="text-xs text-muted-foreground" title={e.head}>
                {e.head?.slice(0, 8) ?? (e.after && "After #" + e.after)}
              </span>
            </li>
          ))}
        </ol>
      </section>
    );
  const checked = known && new Date(known.at).toLocaleTimeString("en-GB", { hour: "2-digit", minute: "2-digit", timeZone: "Asia/Bangkok" });
  return (
    <section aria-label="Merge train" className="space-y-3">
      <div className="flex items-center justify-between gap-2">
        <h2 className="flex items-center gap-2 text-sm font-semibold">
          <GitMerge className="size-4 text-muted-foreground" /> Merge train
        </h2>
        {known ? (
          <DetailDialog
            title="Merge train"
            trigger={
              <Button size="xs" variant="ghost" className="-me-1.5 text-muted-foreground">
                Order <ArrowUpRight />
              </Button>
            }
          >
            <div className="space-y-4">
              <p className="text-xs text-muted-foreground">Checked {checked} Bangkok</p>
              {!known.queue.length && <p className="text-[13px]">No PRs queued for merge.</p>}
              {lane("Queue order", known.queue)}
              {lane("Held for review", known.held)}
              {lane("Migration order · separate from the merge queue", known.migrations)}
            </div>
          </DetailDialog>
        ) : (
          <Button size="xs" variant="ghost" className="-me-1.5 text-muted-foreground" onClick={() => go("releases", "Open")}>
            Releases <ArrowUpRight />
          </Button>
        )}
      </div>
      {train === undefined ? (
        <p role="status" className="text-xs text-muted-foreground">
          Checking merge train…
        </p>
      ) : known ? (
        <>
          <p className="text-xs text-muted-foreground tabular">
            {known.queue.length} queued · {known.held.length} held · checked {checked}
          </p>
          {known.queue.length ? (
            <RailTimeline
              label="Merge queue order"
              steps={[
                ...known.queue.slice(0, 4).map(step),
                ...(known.queue.length > 4
                  ? [{ key: "more", title: "+" + (known.queue.length - 4) + " more queued", tone: "pending" as const }]
                  : []),
              ]}
            />
          ) : (
            <p className="text-xs text-muted-foreground">No PRs queued for merge.</p>
          )}
          {known.queue.length < 3 && !!known.migrations.length && (
            <div className="hidden space-y-3 border-t pt-4 @[60rem]:block">
              <h3 className="text-sm font-medium">Migration order <span className="ml-1 text-xs text-muted-foreground">{known.migrations.length}</span></h3>
              <RailTimeline label="Migration order" steps={known.migrations.slice(0, 3 - known.queue.length).map((entry, i) => ({
                ...step(entry, i), tone: "pending", detail: undefined
              }))} />
            </div>
          )}
        </>
      ) : (
        <>
          <p role="status" className="text-xs leading-4 text-attention-ink">
            Queue order unavailable. {ready.length} PRs pass checks and wait for merge, in no confirmed order.
          </p>
          {!!ready.length && (
            <RailTimeline
              label="PRs ready to merge, unordered"
              steps={ready.slice(0, 3).map((r) => ({
                key: String(r.n),
                title: (
                  <>
                    <span className="tabular text-muted-foreground">#{r.n}</span> {r.title || r.task.title}
                  </>
                ),
                tone: "unknown",
                onOpen: () => go("work", r.task.id),
              }))}
            />
          )}
        </>
      )}
    </section>
  );
}
