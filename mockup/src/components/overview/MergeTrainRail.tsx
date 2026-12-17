import { useEffect, useState } from "react";
import { ArrowUpRight, GitMerge } from "lucide-react";
import type { Release } from "@/lib/releases";
import {
  buildMergePipeline,
  formatPipelineSummary,
  type PipelineItem,
  type Train,
} from "@/lib/merge-pipeline";
import type { Navigate } from "../Briefing";
import { api } from "../Owner";
import { DetailDialog } from "../DetailDialog";
import { Badge } from "../reui/badge";
import { Button } from "../ui/button";
import { RailTimeline, type RailStep, type Tone } from "./RailTimeline";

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

/** Merge train: live queue order plus active merge-bound pipeline stages from the workboard. */
export function MergeTrainRail({ rows, go }: { rows: Release[]; go: Navigate }) {
  const train = useTrain();
  const known = train && !("unavailable" in train) ? train : null;
  const pipeline = buildMergePipeline(rows, known);
  const checked =
    known &&
    new Date(known.at).toLocaleTimeString("en-GB", {
      hour: "2-digit",
      minute: "2-digit",
      timeZone: "Asia/Bangkok",
    });

  const toStep = (item: PipelineItem, tone: Tone): RailStep => ({
    key: String(item.n),
    title: (
      <>
        <span className="tabular text-muted-foreground">#{item.n}</span> {item.title}
      </>
    ),
    detail: item.detail,
    tone: item.blocked ? "blocked" : tone,
    onOpen: item.row ? () => go("work", item.row!.task.id) : undefined,
  });

  const limitSteps = (items: PipelineItem[], max: number, tone: Tone, moreLabel: string): RailStep[] => [
    ...items.slice(0, max).map((item, index) => toStep(item, tone === "current" && index > 0 ? "pending" : tone)),
    ...(items.length > max
      ? [{ key: `more-${moreLabel}`, title: `+${items.length - max} more ${moreLabel}`, tone: "pending" as const }]
      : []),
  ];

  const dialogLane = (title: string, items: PipelineItem[], badge?: string) =>
    items.length > 0 && (
      <section className="space-y-1">
        <h3 className="flex items-center gap-2 text-sm font-medium">
          <span>
            {title} · {items.length}
          </span>
          {badge && (
            <Badge size="xs" variant="success-light">
              {badge}
            </Badge>
          )}
        </h3>
        <ol className="divide-y text-[13px] tabular">
          {items.map((item, i) => (
            <li key={item.n} className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5 py-2">
              <span className="w-5 text-muted-foreground">{i + 1}</span>
              <span className="font-medium">#{item.n}</span>
              {item.row ? (
                <button
                  type="button"
                  onClick={() => go("work", item.row!.task.id)}
                  className="min-w-36 flex-1 cursor-pointer text-left [overflow-wrap:anywhere] hover:underline"
                >
                  {item.title}
                </button>
              ) : (
                <span className="min-w-36 flex-1 [overflow-wrap:anywhere]">{item.title}</span>
              )}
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

  const stageCap = pipeline.queued.length === 0 ? 4 : 2;
  const showStages = pipeline.queued.length < 4;

  return (
    <section aria-label="Merge train" className="space-y-3">
      <div className="flex items-center justify-between gap-2">
        <h2 className="flex items-center gap-2 text-sm font-semibold">
          <GitMerge className="size-4 text-muted-foreground" /> Merge train
        </h2>
        {known || pipeline.totalActive > 0 ? (
          <DetailDialog
            title="Merge train"
            className="sm:max-w-2xl"
            trigger={
              <Button size="xs" variant="ghost" className="-me-1.5 text-muted-foreground">
                Order <ArrowUpRight />
              </Button>
            }
          >
            <div className="space-y-4">
              <p className="text-xs text-muted-foreground tabular">
                {formatPipelineSummary(pipeline, checked ? `${checked} Bangkok` : undefined)}
                {!known && " · queue order unavailable"}
              </p>
              {pipeline.totalActive === 0 && <p className="text-[13px] text-muted-foreground">No active merge-bound PRs.</p>}
              {dialogLane("Queued to merge", pipeline.queued, "Queued to merge")}
              {dialogLane("Ready / Awaiting approval", pipeline.ready)}
              {dialogLane("In review / Verifying", pipeline.review)}
              {dialogLane("Held", pipeline.held)}
              {dialogLane("Migration line · separate from the merge queue", pipeline.migrations)}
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
      ) : (
        <>
          <p className="text-xs text-muted-foreground tabular">
            {formatPipelineSummary(pipeline, checked)}
          </p>
          {!known && (
            <p role="status" className="text-xs leading-4 text-attention-ink">
              Queue order unavailable. Showing live merge-bound PRs from the workboard.
            </p>
          )}

          {pipeline.queued.length > 0 && (
            <div className="space-y-2">
              <div className="flex items-center gap-2">
                <Badge size="xs" variant="success-light">
                  Queued to merge
                </Badge>
                <span className="text-xs text-muted-foreground tabular">{pipeline.queued.length}</span>
              </div>
              <RailTimeline
                label="Queued to merge"
                steps={limitSteps(pipeline.queued, 4, "current", "queued")}
              />
            </div>
          )}

          {showStages && pipeline.ready.length > 0 && (
            <div className={pipeline.queued.length > 0 ? "space-y-2 border-t pt-3" : "space-y-2"}>
              <h3 className="text-xs font-medium text-muted-foreground">
                Ready / Awaiting approval <span className="tabular">· {pipeline.ready.length}</span>
              </h3>
              <RailTimeline
                label="Ready and awaiting approval"
                steps={limitSteps(pipeline.ready, stageCap, known ? "current" : "unknown", "ready")}
              />
            </div>
          )}

          {showStages && pipeline.review.length > 0 && (
            <div className={pipeline.queued.length > 0 || pipeline.ready.length > 0 ? "space-y-2 border-t pt-3" : "space-y-2"}>
              <h3 className="text-xs font-medium text-muted-foreground">
                In review / Verifying <span className="tabular">· {pipeline.review.length}</span>
              </h3>
              <RailTimeline
                label="In review and verifying"
                steps={limitSteps(pipeline.review, stageCap, "pending", "in review")}
              />
            </div>
          )}

          {pipeline.held.length > 0 && (
            <div
              className={
                pipeline.queued.length > 0 || pipeline.ready.length > 0 || pipeline.review.length > 0
                  ? "space-y-2 border-t pt-3"
                  : "space-y-2"
              }
            >
              <h3 className="text-xs font-medium text-exception-ink">
                Held <span className="tabular">· {pipeline.held.length}</span>
              </h3>
              <RailTimeline
                label="Held pull requests"
                steps={limitSteps(pipeline.held, stageCap, "blocked", "held")}
              />
            </div>
          )}

          {pipeline.migrations.length > 0 && (
            <div
              className={
                pipeline.queued.length > 0 ||
                pipeline.ready.length > 0 ||
                pipeline.review.length > 0 ||
                pipeline.held.length > 0
                  ? "space-y-2 border-t pt-3"
                  : "space-y-2"
              }
            >
              <h3 className="text-xs font-medium text-muted-foreground">
                Migration line <span className="tabular">· {pipeline.migrations.length}</span>
              </h3>
              <RailTimeline
                label="Migration line"
                steps={limitSteps(pipeline.migrations, 3, "pending", "in migration line")}
              />
            </div>
          )}

          {pipeline.totalActive === 0 && (
            <p className="text-xs text-muted-foreground">No active merge-bound PRs.</p>
          )}
        </>
      )}
    </section>
  );
}
