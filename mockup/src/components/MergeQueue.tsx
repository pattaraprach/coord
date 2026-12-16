import { DetailDialog } from "./DetailDialog";
import { useEffect, useState } from "react";
import { ArrowRight, Maximize2 } from "lucide-react";
import { api } from "./Owner";
import type { Release } from "@/lib/releases";

type Entry = { n: number; head?: string; after?: number };
type Train = { at: number; queue: Entry[]; held: Entry[]; migrations: Entry[] } | { unavailable: true } | null;

export function MergeQueue({ token, rows }: { token: string; rows: Release[] }) {
  const [train, setTrain] = useState<Train>();
  useEffect(() => {
    let active = true;
    async function load() {
      if (document.hidden) return;
      try {
        const next = await api<Train>(token, "train");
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
  }, [token]);
  if (train === null) return null;
  if (!train || "unavailable" in train)
    return (
      <p className="text-sm text-muted-foreground" role="status">
        {train ? "Merge train unavailable. Queue order is unknown." : "Checking merge train…"}
      </p>
    );
  const { queue, held, migrations, at } = train;
  const labels = new Map(rows.map((r) => [r.n, r.title || r.task.title]));
  const lane = (title: string, items: Entry[]) =>
    items.length > 0 && (
      <section className="mt-4">
        <h3 className="mb-1 font-medium">{title}</h3>
        <ol className="divide-y">
          {items.map(({ n, head, after }, i) => (
            <li key={i} className="flex flex-wrap items-baseline gap-x-2 py-2 text-[13px]">
              <span className="w-5 text-muted-foreground">{i + 1}</span>
              <span className="font-medium">#{n}</span>
              <span className="min-w-36 flex-1 [overflow-wrap:anywhere]">{labels.get(n) ?? "Title unavailable"}</span>
              <span className="text-xs text-muted-foreground" title={head}>
                {head?.slice(0, 8) ?? (after && "After #" + after)}
              </span>
            </li>
          ))}
        </ol>
      </section>
    );
  return (
    <DetailDialog
      title="Merge train"
      trigger={
        <button
          type="button"
          className="w-full border-b pb-4 text-left text-sm tabular flex flex-wrap cursor-pointer items-center gap-2"
        >
          <Maximize2 className="size-4 text-muted-foreground" aria-hidden />
          <span className="font-semibold">Merge train</span>
          <span className="text-xs text-muted-foreground">
            {queue.length} queued · {held.length} held · {migrations.length} in migration order
          </span>
          <span className="ml-auto text-xs text-muted-foreground">
            Checked {new Date(at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" })}
          </span>
          {!!queue.length && (
            <span className="flex w-full flex-wrap items-center gap-2 pl-6 text-[13px]">
              {queue.slice(0, 6).map(({ n }, i) => (
                <span className="inline-flex items-center gap-2" key={i} title={labels.get(n)}>
                  {i ? (
                    <ArrowRight className="size-3 text-muted-foreground" />
                  ) : (
                    <span className="text-muted-foreground">Next</span>
                  )}
                  #{n}
                </span>
              ))}
              {queue.length > 6 && <span>+{queue.length - 6}</span>}
            </span>
          )}
        </button>
      }
    >
      <div className="tabular">
        {!queue.length && <p className="mt-3 text-[13px]">No PRs queued for merge.</p>}
        {lane("Queue order", queue)}
        {lane("Held for review", held)}
        {lane("Migration order · separate from the merge queue", migrations)}
      </div>
    </DetailDialog>
  );
}
