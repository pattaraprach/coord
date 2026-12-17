import { DetailDialog } from "./DetailDialog";
import { useEffect, useState } from "react";
import { ArrowRight, Maximize2 } from "lucide-react";
import { api } from "./Owner";
import { Badge } from "./reui/badge";
import type { Release } from "@/lib/releases";
import {
  buildMergePipeline,
  formatPipelineSummary,
  type PipelineItem,
  type Train,
} from "@/lib/merge-pipeline";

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
  if (train === undefined) {
    return (
      <p className="text-sm text-muted-foreground" role="status">
        Checking merge train…
      </p>
    );
  }

  const known = !("unavailable" in train) ? train : null;
  const pipeline = buildMergePipeline(rows, known);
  const checked =
    known &&
    new Date(known.at).toLocaleTimeString([], { hour: "2-digit", minute: "2-digit" });

  const lane = (title: string, items: PipelineItem[], badge?: string) =>
    items.length > 0 && (
      <section className="mt-4">
        <h3 className="mb-1 flex items-center gap-2 font-medium">
          <span>
            {title} · {items.length}
          </span>
          {badge && (
            <Badge size="xs" variant="success-light">
              {badge}
            </Badge>
          )}
        </h3>
        <ol className="divide-y">
          {items.map((item, i) => (
            <li key={item.n} className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5 py-2 text-[13px]">
              <span className="w-5 text-muted-foreground">{i + 1}</span>
              <span className="font-medium">#{item.n}</span>
              <span className="min-w-36 flex-1 [overflow-wrap:anywhere]">{item.title}</span>
              {(item.detail || item.head) && (
                <span
                  className={"text-xs " + (item.blocked ? "text-exception-ink" : "text-muted-foreground")}
                  title={item.head}
                >
                  {[item.detail, item.head?.slice(0, 8)].filter(Boolean).join(" · ")}
                </span>
              )}
            </li>
          ))}
        </ol>
      </section>
    );

  const previewItems =
    pipeline.queued.length > 0
      ? { label: "Queued to merge", items: pipeline.queued, queued: true }
      : pipeline.ready.length > 0
        ? { label: "Ready", items: pipeline.ready, queued: false }
        : pipeline.review.length > 0
          ? { label: "In review", items: pipeline.review, queued: false }
          : pipeline.held.length > 0
            ? { label: "Held", items: pipeline.held, queued: false }
            : pipeline.migrations.length > 0
              ? { label: "Migration line", items: pipeline.migrations, queued: false }
              : null;

  return (
    <DetailDialog
      title="Merge train"
      className="sm:max-w-2xl"
      trigger={
        <button
          type="button"
          className="flex w-full cursor-pointer flex-wrap items-center gap-2 border-b pb-4 text-left text-sm tabular"
        >
          <Maximize2 className="size-4 text-muted-foreground" aria-hidden />
          <span className="font-semibold">Merge train</span>
          <span className="text-xs text-muted-foreground">{formatPipelineSummary(pipeline)}</span>
          <span className="ml-auto text-xs text-muted-foreground">
            {checked ? `Checked ${checked}` : "Queue order unavailable"}
          </span>
          {previewItems && (
            <span className="flex w-full flex-wrap items-center gap-2 pl-6 text-[13px]">
              {previewItems.queued ? (
                <Badge size="xs" variant="success-light">
                  Queued to merge
                </Badge>
              ) : (
                <span className="text-xs text-muted-foreground">{previewItems.label}</span>
              )}
              {previewItems.items.slice(0, 6).map((item, i) => (
                <span className="inline-flex items-center gap-2" key={item.n} title={item.title}>
                  {previewItems.queued && i > 0 && <ArrowRight className="size-3 text-muted-foreground" />}
                  #{item.n}
                </span>
              ))}
              {previewItems.items.length > 6 && (
                <span className="text-muted-foreground">+{previewItems.items.length - 6}</span>
              )}
            </span>
          )}
        </button>
      }
    >
      <div className="tabular">
        {!known && (
          <p className="mt-2 text-xs text-attention-ink">
            Queue order unavailable. Showing live merge-bound PRs from the workboard.
          </p>
        )}
        {pipeline.totalActive === 0 && <p className="mt-3 text-[13px] text-muted-foreground">No active merge-bound PRs.</p>}
        {lane("Queued to merge", pipeline.queued, "Queued to merge")}
        {lane("Ready / Awaiting approval", pipeline.ready)}
        {lane("In review / Verifying", pipeline.review)}
        {lane("Held", pipeline.held)}
        {lane("Migration line · separate from the merge queue", pipeline.migrations)}
      </div>
    </DetailDialog>
  );
}
