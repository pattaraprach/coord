import { blocked, conflict, failed, open, type Release } from "@/lib/releases";

export type TrainEntry = { n: number; head?: string; after?: number };
export type TrainSnapshot = { at: number; queue: TrainEntry[]; held: TrainEntry[]; migrations: TrainEntry[] };
export type Train = TrainSnapshot | { unavailable: true } | null;

export type PipelineItem = {
  n: number;
  title: string;
  detail?: string;
  head?: string;
  after?: number;
  row?: Release;
  blocked?: boolean;
};

export type MergePipeline = {
  queued: PipelineItem[];
  ready: PipelineItem[];
  review: PipelineItem[];
  held: PipelineItem[];
  migrations: PipelineItem[];
  mergingCount: number;
  inFlightCount: number;
  heldCount: number;
  migrationCount: number;
  totalActive: number;
};

function labelFor(n: number, byN: Map<number, Release>): string {
  const row = byN.get(n);
  return row?.title || row?.task.display?.title || row?.task.title || "Title unavailable";
}

function holdReason(row?: Release, fromHeldFile = false): string {
  if (!row) return fromHeldFile ? "Held for review" : "Held";
  const waits = row.task.waits?.trim();
  if (conflict(row)) return waits ? `Merge conflict · ${waits}` : "Merge conflict";
  if (failed(row)) return waits ? `CI failed · ${waits}` : "CI failed";
  if (waits) return waits;
  if (row.parent) return `Waiting on #${row.parent}`;
  if (row.state === "dependent PR") return row.base ? `Targets ${row.base}` : "Dependent PR";
  if (row.merge === "BLOCKED") return "Merge gate blocked";
  return fromHeldFile ? "Held for review" : "Held";
}

function reviewDetail(row: Release): string {
  if (row.checks === "in_progress") return "CI running";
  if (row.checks === "queued") return "CI queued";
  if (row.task.state === "review") return "In review";
  if (row.task.state === "verifying") return "Verifying";
  if (row.checks === "success") return "Checks passed · in review";
  return "Verifying checks";
}

function readyDetail(row: Release): string {
  if (row.task.state === "waiting-owner") {
    return row.task.waits?.trim() || "Awaiting owner approval";
  }
  return "Checks passed · awaiting approval";
}

export function buildMergePipeline(rows: Release[], known: TrainSnapshot | null): MergePipeline {
  const byN = new Map<number, Release>();
  for (const row of rows) {
    if (!byN.has(row.n)) byN.set(row.n, row);
  }

  const seen = new Set<number>();
  const migrationNums = new Set((known?.migrations ?? []).map((entry) => entry.n));

  const queued: PipelineItem[] = [];
  for (const [index, entry] of (known?.queue ?? []).entries()) {
    if (seen.has(entry.n)) continue;
    seen.add(entry.n);
    const row = byN.get(entry.n);
    queued.push({
      n: entry.n,
      title: labelFor(entry.n, byN),
      detail: index === 0 ? "Next to merge" : entry.after ? `After #${entry.after}` : "Queued to merge",
      head: entry.head,
      after: entry.after,
      row,
      blocked: row ? blocked(row) : false,
    });
  }

  const held: PipelineItem[] = [];
  for (const entry of known?.held ?? []) {
    if (seen.has(entry.n)) continue;
    seen.add(entry.n);
    const row = byN.get(entry.n);
    held.push({
      n: entry.n,
      title: labelFor(entry.n, byN),
      detail: holdReason(row, true),
      head: entry.head,
      after: entry.after,
      row,
      blocked: true,
    });
  }

  const migrations: PipelineItem[] = [];
  const seenMigrations = new Set<number>();
  for (const entry of known?.migrations ?? []) {
    if (seenMigrations.has(entry.n)) continue;
    seenMigrations.add(entry.n);
    const row = byN.get(entry.n);
    const detail = entry.after
      ? `After #${entry.after}`
      : row && blocked(row)
        ? holdReason(row)
        : row?.state ?? "Migration order";
    migrations.push({
      n: entry.n,
      title: labelFor(entry.n, byN),
      detail,
      head: entry.head,
      after: entry.after,
      row,
      blocked: row ? blocked(row) : false,
    });
  }

  const ready: PipelineItem[] = [];
  const review: PipelineItem[] = [];

  for (const row of byN.values()) {
    if (seen.has(row.n) || migrationNums.has(row.n)) continue;
    if (!open(row) || row.draft) continue;

    const isWaitingWithReason = row.task.state === "waiting" && !!row.task.waits?.trim();
    const isDependent = row.state === "dependent PR" || !!row.parent;

    if (blocked(row) || isDependent || isWaitingWithReason) {
      seen.add(row.n);
      held.push({
        n: row.n,
        title: labelFor(row.n, byN),
        detail: holdReason(row, false),
        row,
        blocked: true,
      });
      continue;
    }

    if (row.state === "checks passed" || row.task.state === "waiting-owner") {
      seen.add(row.n);
      ready.push({
        n: row.n,
        title: labelFor(row.n, byN),
        detail: readyDetail(row),
        row,
      });
      continue;
    }

    seen.add(row.n);
    review.push({
      n: row.n,
      title: labelFor(row.n, byN),
      detail: reviewDetail(row),
      row,
    });
  }

  const mergingCount = queued.length;
  const inFlightCount = ready.length + review.length;
  const heldCount = held.length;
  const migrationCount = migrations.length;
  const totalActive = mergingCount + inFlightCount + heldCount + migrationCount;

  return {
    queued,
    ready,
    review,
    held,
    migrations,
    mergingCount,
    inFlightCount,
    heldCount,
    migrationCount,
    totalActive,
  };
}

export function formatPipelineSummary(pipeline: MergePipeline, checked?: string | null): string {
  const parts = [
    `${pipeline.mergingCount} merging`,
    `${pipeline.inFlightCount} in flight`,
    `${pipeline.heldCount} held`,
  ];
  if (pipeline.migrationCount > 0) parts.push(`${pipeline.migrationCount} migration`);
  if (checked) parts.push(`checked ${checked}`);
  return parts.join(" · ");
}
