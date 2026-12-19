import { z } from "zod";
import type { Spec } from "@json-render/core";
import {
  BeforeAfterPropsSchema,
  CalloutToneSchema,
  EvidenceDrawerPropsSchema,
  EvidenceItemSchema,
  FileRefPropsSchema,
  FlowDiagramPropsSchema,
  MetricStripPropsSchema,
  OptionMatrixPropsSchema,
  RiskListPropsSchema,
  ScreenshotComparePropsSchema,
  SeveritySchema,
  StepTimelinePropsSchema,
  ToneSchema,
  type BeforeAfterProps,
  type EvidenceDrawerProps,
  type FileRefProps,
  type FlowDiagramProps,
  type MetricStripProps,
  type OptionMatrixProps,
  type RiskListProps,
  type ScreenshotCompareProps,
  type StepTimelineProps,
  type SummaryCalloutProps,
  type Tone,
} from "../questions/explainer.ts";

// ============================================================================
// Canonical Constants (Mirrors Rust crates/domain/src/constants.rs)
// ============================================================================

export const STUDY_VISUAL_SCHEMA = "coord.study_visual.v1" as const;
export const STUDY_VISUAL_MAX_BYTES = 48 * 1024;
export const STUDY_VISUAL_MIN_BLOCKS = 2;
export const STUDY_VISUAL_MAX_BLOCKS = 12;
export const STUDY_VISUAL_MAX_DEPTH = 5;
export const STUDY_VISUAL_MAX_NODES = 80;
export const STUDY_SUMMARY_MAX_CHARS = 280;
export const STUDY_RECOMMENDATION_MAX_CHARS = 220;
export const STUDY_NARRATIVE_MAX_CHARS = 420;

export const STUDY_VISUAL_BLOCK_TYPES = [
  "SummaryCallout",
  "MetricStrip",
  "FlowDiagram",
  "OptionMatrix",
  "BeforeAfter",
  "StepTimeline",
  "RiskList",
  "EvidenceDrawer",
  "FileRef",
  "ScreenshotCompare",
  "ArchitectureDiagram",
  "BenchmarkCompare",
  "PhaseRoadmap",
  "FindingCards",
] as const;

export type StudyVisualBlockType = (typeof STUDY_VISUAL_BLOCK_TYPES)[number];

const BLOCK_TYPE_SET: ReadonlySet<string> = new Set(STUDY_VISUAL_BLOCK_TYPES);

// ============================================================================
// Domain Enums, Metadata & Locked REST API Types
// ============================================================================

export const STUDY_KINDS = ["audit", "plan", "research"] as const;
export type StudyKind = (typeof STUDY_KINDS)[number];

export const STUDY_DOMAINS = [
  "ci",
  "architecture",
  "tooling",
  "database",
  "security",
  "performance",
  "product",
  "ux",
] as const;
export type StudyDomain = (typeof STUDY_DOMAINS)[number];

export const STUDY_STATUSES = [
  "queued",
  "in_progress",
  "ready_for_review",
  "accepted",
  "in_execution",
  "completed",
  "superseded",
  "archived",
] as const;
export type StudyStatus = (typeof STUDY_STATUSES)[number];

export const FINDING_SEVERITIES = ["critical", "high", "medium", "low", "info"] as const;
export type FindingSeverity = (typeof FINDING_SEVERITIES)[number];

export const FINDING_STATUSES = ["open", "accepted", "tasked", "fixed", "wontfix"] as const;
export type FindingStatus = (typeof FINDING_STATUSES)[number];

export type StudyDecision = "accept" | "request_revision" | "archive" | "supersede";
export type FindingAction = "accept_create_task" | "ask_question" | "wontfix" | "fixed" | "reopen";

export const STUDY_KIND_META: Record<StudyKind, { label: string; shortLabel: string; prefix: string }> = {
  audit: { label: "Audit", shortLabel: "Audit", prefix: "AUD" },
  plan: { label: "Architecture Plan", shortLabel: "Plan", prefix: "PLN" },
  research: { label: "Research", shortLabel: "Research", prefix: "RES" },
};

export const STUDY_DOMAIN_META: Record<StudyDomain, { label: string }> = {
  ci: { label: "CI" },
  architecture: { label: "Architecture" },
  tooling: { label: "Tooling" },
  database: { label: "Database" },
  security: { label: "Security" },
  performance: { label: "Performance" },
  product: { label: "Product" },
  ux: { label: "UX" },
};

export const STUDY_STATUS_META: Record<
  StudyStatus,
  { label: string; badgeTone: "neutral" | "brand" | "attention" | "blocked" | "exception" | "progress" }
> = {
  queued: { label: "Queued", badgeTone: "neutral" },
  in_progress: { label: "In progress", badgeTone: "blocked" },
  ready_for_review: { label: "Ready for review", badgeTone: "attention" },
  accepted: { label: "Accepted", badgeTone: "brand" },
  in_execution: { label: "In execution", badgeTone: "progress" },
  completed: { label: "Completed", badgeTone: "progress" },
  superseded: { label: "Superseded", badgeTone: "neutral" },
  archived: { label: "Archived", badgeTone: "neutral" },
};

export const FINDING_SEVERITY_META: Record<
  FindingSeverity,
  { label: string; badgeTone: "neutral" | "brand" | "attention" | "blocked" | "exception" | "progress"; rank: number }
> = {
  critical: { label: "Critical", badgeTone: "exception", rank: 0 },
  high: { label: "High", badgeTone: "attention", rank: 1 },
  medium: { label: "Medium", badgeTone: "blocked", rank: 2 },
  low: { label: "Low", badgeTone: "neutral", rank: 3 },
  info: { label: "Info", badgeTone: "brand", rank: 4 },
};

export const FINDING_STATUS_META: Record<
  FindingStatus,
  { label: string; badgeTone: "neutral" | "brand" | "attention" | "blocked" | "exception" | "progress" }
> = {
  open: { label: "Open", badgeTone: "attention" },
  accepted: { label: "Accepted", badgeTone: "brand" },
  tasked: { label: "Tasked", badgeTone: "blocked" },
  fixed: { label: "Fixed", badgeTone: "progress" },
  wontfix: { label: "Won't fix", badgeTone: "neutral" },
};

export type FindingsSummary = {
  total: number;
  open?: number;
  accepted?: number;
  tasked?: number;
  fixed?: number;
  wontfix?: number;
  resolved?: number;
  critical_open?: number;
  high_open?: number;
  open_critical?: number;
  open_high?: number;
  unstaffed_critical_high?: number;
};

export type StudyFinding = {
  id?: number;
  study_id?: string;
  code: string;
  severity: FindingSeverity;
  title: string;
  evidence: string;
  proposed_fix: string;
  status: FindingStatus;
  linked_task_id: string;
  linked_pr: number | null;
  linked_question_ref: string;
  created_at?: number;
  updated_at?: number;
};

export type StudyVisual = {
  schema: typeof STUDY_VISUAL_SCHEMA;
  summary?: string;
  blocks: Array<Record<string, unknown>>;
};

export type StudySummary = {
  id: string;
  project: string;
  kind: StudyKind;
  domain: StudyDomain;
  status: StudyStatus;
  title: string;
  executive_summary: string;
  recommendation: string;
  owner_request: string;
  assigned_worker: string;
  reviewer: string;
  owner_coordinator?: string | null;
  owner_coordinator_session?: string | null;
  artifact_path: string;
  artifact_file_id: string;
  html_digest: string;
  superseded_by: string | null;
  linked_tasks: string[];
  linked_prs: number[];
  linked_issues: string[];
  linked_adrs: string[];
  linked_questions: string[];
  findings_summary: FindingsSummary;
  visual_block_count: number;
  created_at: number;
  updated_at: number;
  reviewed_at: number | null;
};

export type StudyDetail = StudySummary & {
  visual: StudyVisual | null;
  findings: StudyFinding[];
};

export type StudiesCounts = {
  total: number;
  ready_for_review: number;
  in_progress: number;
  open_critical_high: number;
  accepted_in_flight: number;
  by_kind: { audit: number; plan: number; research: number };
  by_domain: Record<string, number>;
};

export type StudiesListResponse = {
  items: StudySummary[];
  counts: StudiesCounts;
};

export type CreateStudyInput = {
  kind: StudyKind;
  domain: StudyDomain;
  title: string;
  owner_request: string;
};

export type CreateStudyResponse = {
  ok: true;
  study: StudyDetail;
};

export type DecideStudyInput = {
  decision: StudyDecision;
  note?: string;
  superseded_by?: string;
};

export type StudyDecisionDelivery = {
  coordinator: string;
  delivered: boolean;
  method: string;
  error?: string | null;
};

export type DecideStudyResponse = {
  ok: true;
  study: StudyDetail;
  delivery?: StudyDecisionDelivery;
};

export function formatCoordinatorLabel(raw?: string | null): string {
  const cleaned = (raw ?? "").trim().toLowerCase();
  if (!cleaned || cleaned === "main") return "Main";
  if (cleaned.length <= 2) return cleaned;
  return cleaned.charAt(0).toUpperCase() + cleaned.slice(1);
}

export function formatStudyDeliveryPill(delivery: StudyDecisionDelivery): string {
  const label = formatCoordinatorLabel(delivery.coordinator);
  return delivery.delivered ? `Sent to ${label}` : `Saved · ${label} offline`;
}

export type FindingActionInput = {
  action: FindingAction;
  note?: string;
};

export type FindingActionResponse = {
  ok: true;
  study: StudyDetail;
  created_task_id?: string;
  created_question_ref?: string;
};

// ============================================================================
// Zod Schemas for the 4 New Study/Plan Primitives (+ Section Meta)
// ============================================================================

const IDENT_RE = /^[A-Za-z0-9_-]{1,40}$/;
const ShortTitleSchema = z.string().min(1).max(140);
const NarrativeTextSchema = z.string().min(1).max(STUDY_NARRATIVE_MAX_CHARS);

const SectionMetaSchema = z.object({
  id: z.string().regex(IDENT_RE).optional(),
  toc: z.string().min(1).max(64).optional(),
});

// 11. ArchitectureDiagram
export const ArchToneSchema = z.enum(["neutral", "info", "good", "warn", "risk", "brand", "blocked"]);
export type ArchTone = z.infer<typeof ArchToneSchema>;

export const ArchLayerSchema = z
  .object({
    id: z.string().regex(IDENT_RE),
    label: z.string().min(1).max(64),
    tone: ArchToneSchema.optional(),
  })
  .strict();
export type ArchLayer = z.infer<typeof ArchLayerSchema>;

const StringOrListSchema = z.union([
  z.string().min(1).max(260),
  z.array(z.string().min(1).max(160)).min(1).max(12),
]);

export const ArchNodeSchema = z
  .object({
    id: z.string().regex(IDENT_RE),
    label: z.string().min(1).max(64),
    sublabel: z.string().min(1).max(80).optional(),
    badge: z.string().min(1).max(32).optional(),
    layer: z.union([z.string().min(1).max(40), z.number().int().min(0).max(12)]).optional(),
    tone: ArchToneSchema.optional(),
    x: z.number().finite().optional(),
    y: z.number().finite().optional(),
    w: z.number().finite().positive().optional(),
    h: z.number().finite().positive().optional(),
    owner: z.string().min(1).max(160).optional(),
    decision_owner: z.string().min(1).max(160).optional(),
    files: StringOrListSchema.optional(),
    owned_files: StringOrListSchema.optional(),
    invariant: NarrativeTextSchema.optional(),
    hard_invariant: NarrativeTextSchema.optional(),
    deps: StringOrListSchema.optional(),
    allowed_dependencies: StringOrListSchema.optional(),
  })
  .strict();

export type ArchNode = {
  id: string;
  label: string;
  sublabel?: string;
  badge?: string;
  layer?: string | number;
  tone?: ArchTone;
  x?: number;
  y?: number;
  w?: number;
  h?: number;
  owner?: string;
  files: string[];
  invariant?: string;
  deps: string[];
};

export const ArchEdgeKindSchema = z.enum(["normal", "blocked", "conditional", "merge", "forbidden"]);
export type ArchEdgeKind = z.infer<typeof ArchEdgeKindSchema>;

export const ArchEdgeSchema = z
  .object({
    from: z.string().regex(IDENT_RE),
    to: z.string().regex(IDENT_RE),
    label: z.string().min(1).max(40).optional(),
    kind: ArchEdgeKindSchema.optional(),
  })
  .strict();
export type ArchEdge = z.infer<typeof ArchEdgeSchema>;

export const ArchitectureDiagramPropsSchema = z
  .object({
    title: ShortTitleSchema.optional(),
    defaultSelectedId: z.string().regex(IDENT_RE).optional(),
    layers: z.array(ArchLayerSchema).max(8).optional(),
    nodes: z.array(ArchNodeSchema).min(2).max(16),
    edges: z.array(ArchEdgeSchema).max(32).optional(),
  })
  .strict();

export type ArchitectureDiagramProps = {
  title?: string;
  defaultSelectedId?: string;
  layers: ArchLayer[];
  nodes: ArchNode[];
  edges: ArchEdge[];
};

// 12. BenchmarkCompare
const BenchmarkRawItemSchema = z
  .object({
    label: z.string().min(1).max(120),
    before: z.number().finite().nonnegative().optional(),
    after: z.number().finite().nonnegative().optional(),
    unit: z.string().min(1).max(24).optional(),
    beforePct: z.number().finite().min(0).max(100).optional(),
    afterPct: z.number().finite().min(0).max(100).optional(),
    beforeLabel: z.string().min(1).max(48).optional(),
    afterLabel: z.string().min(1).max(48).optional(),
    delta: z.string().min(1).max(32).optional(),
    lowerIsBetter: z.boolean().optional(),
    tone: ToneSchema.optional(),
    note: z.string().min(1).max(140).optional(),
  })
  .strict()
  .refine(
    (item) =>
      (item.before !== undefined && item.after !== undefined) ||
      (item.beforePct !== undefined && item.afterPct !== undefined),
    "Benchmark item must provide either (before, after) values or (beforePct, afterPct) percentages.",
  );

export const BenchmarkComparePropsSchema = z
  .object({
    title: ShortTitleSchema.optional(),
    unit: z.string().min(1).max(24).optional(),
    items: z.array(BenchmarkRawItemSchema).min(1).max(10),
  })
  .strict();

export type BenchmarkItem = {
  label: string;
  unit?: string;
  beforePct: number;
  afterPct: number;
  beforeLabel: string;
  afterLabel: string;
  delta: string;
  tone: Tone;
  note?: string;
};

export type BenchmarkCompareProps = {
  title?: string;
  unit?: string;
  items: BenchmarkItem[];
};

// 13. PhaseRoadmap
export const PhaseStatusSchema = z.enum(["planned", "ready", "in_progress", "done", "blocked"]);
export type PhaseStatus = z.infer<typeof PhaseStatusSchema>;

const PhaseRawSchema = z
  .object({
    phase: z.union([z.number().int().min(1).max(20), z.string().min(1).max(16)]).optional(),
    num: z.number().int().min(1).max(20).optional(),
    title: ShortTitleSchema,
    summary: NarrativeTextSchema.optional(),
    status: PhaseStatusSchema.optional(),
    risk: SeveritySchema.optional(),
    ownedFiles: z.array(z.string().min(1).max(140)).max(12).optional(),
    files: z.array(z.string().min(1).max(140)).max(12).optional(),
    owned_files: z.array(z.string().min(1).max(140)).max(12).optional(),
    verificationGate: z.string().min(1).max(240).optional(),
    gate: z.string().min(1).max(240).optional(),
    verification_gate: z.string().min(1).max(240).optional(),
  })
  .strict();

export const PhaseRoadmapPropsSchema = z
  .object({
    title: ShortTitleSchema.optional(),
    phases: z.array(PhaseRawSchema).min(1).max(10),
  })
  .strict();

export type PhaseRoadmapItem = {
  phaseLabel: string;
  title: string;
  summary?: string;
  status: PhaseStatus;
  risk: z.infer<typeof SeveritySchema>;
  ownedFiles: string[];
  verificationGate?: string;
};

export type PhaseRoadmapProps = {
  title?: string;
  phases: PhaseRoadmapItem[];
};

// 14. FindingCards
export const FindingCardsPropsSchema = z
  .object({
    title: ShortTitleSchema.optional(),
    emptyMessage: z.string().min(1).max(180).optional(),
    filterSeverity: z.enum(["all", ...FINDING_SEVERITIES]).optional(),
    showResolved: z.boolean().optional(),
    codes: z.array(z.string().min(1).max(32)).max(40).optional(),
  })
  .strict();

export type FindingCardsProps = z.infer<typeof FindingCardsPropsSchema>;

// Study-level relaxed extensions for shared blocks that allow up to STUDY_NARRATIVE_MAX_CHARS
const StudySummaryCalloutPropsSchema = z
  .object({
    tone: CalloutToneSchema,
    title: ShortTitleSchema,
    text: NarrativeTextSchema,
    badge: z.string().min(1).max(32).optional(),
  })
  .strict();

// Compact OptionMatrix score array normalization (supports mockup index.html shape AND canonical explainer.ts shape)
const CompactOptionMatrixPropsSchema = z
  .object({
    title: ShortTitleSchema.optional(),
    options: z
      .array(
        z
          .object({
            label: z.string().min(1).max(80),
            subtitle: z.string().min(1).max(120).optional(),
            recommended: z.boolean().optional(),
            badge: z.string().min(1).max(32).optional(),
            scores: z
              .array(
                z
                  .object({
                    k: z.string().min(1).max(40),
                    v: z.string().min(1).max(64),
                    tone: ToneSchema.optional(),
                  })
                  .strict(),
              )
              .min(1)
              .max(5),
            pros: z.array(z.string().min(1).max(180)).max(4).optional(),
            cons: z.array(z.string().min(1).max(180)).max(4).optional(),
          })
          .strict(),
      )
      .min(2)
      .max(4),
  })
  .strict();

// Compact EvidenceDrawer item shape (supports mockup { title, lang, content } alongside canonical EvidenceItemSchema)
const CompactEvidenceCodeSchema = z
  .object({
    title: z.string().min(1).max(100).optional(),
    lang: z.enum(["sql", "diff", "ts", "rust", "json", "text"]).optional(),
    language: z.enum(["sql", "diff", "ts", "rust", "json", "text"]).optional(),
    content: z.string().min(1).max(4000),
  })
  .strict();

const StudyEvidenceDrawerPropsSchema = z
  .object({
    title: ShortTitleSchema,
    summary: z.string().min(1).max(140).optional(),
    defaultOpen: z.boolean().optional(),
    items: z.array(z.union([EvidenceItemSchema, CompactEvidenceCodeSchema])).min(1).max(8),
  })
  .strict();

// ============================================================================
// Typed Parsed Study Block Union
// ============================================================================

export type StudyVisualBlock =
  | { type: "SummaryCallout"; sectionId: string; toc?: string; title?: string; props: SummaryCalloutProps }
  | { type: "MetricStrip"; sectionId: string; toc?: string; title?: string; props: MetricStripProps }
  | { type: "FlowDiagram"; sectionId: string; toc?: string; title?: string; props: FlowDiagramProps }
  | { type: "OptionMatrix"; sectionId: string; toc?: string; title?: string; props: OptionMatrixProps }
  | { type: "BeforeAfter"; sectionId: string; toc?: string; title?: string; props: BeforeAfterProps }
  | { type: "StepTimeline"; sectionId: string; toc?: string; title?: string; props: StepTimelineProps }
  | { type: "RiskList"; sectionId: string; toc?: string; title?: string; props: RiskListProps }
  | { type: "EvidenceDrawer"; sectionId: string; toc?: string; title?: string; props: EvidenceDrawerProps }
  | { type: "FileRef"; sectionId: string; toc?: string; title?: string; props: FileRefProps }
  | { type: "ScreenshotCompare"; sectionId: string; toc?: string; title?: string; props: ScreenshotCompareProps }
  | { type: "ArchitectureDiagram"; sectionId: string; toc?: string; title?: string; props: ArchitectureDiagramProps }
  | { type: "BenchmarkCompare"; sectionId: string; toc?: string; title?: string; props: BenchmarkCompareProps }
  | { type: "PhaseRoadmap"; sectionId: string; toc?: string; title?: string; props: PhaseRoadmapProps }
  | { type: "FindingCards"; sectionId: string; toc?: string; title?: string; props: FindingCardsProps };

export type ParsedStudyBlockResult =
  | { ok: true; index: number; block: StudyVisualBlock }
  | { ok: false; index: number; sectionId: string; blockType: string; error: string };

export type ParseStudyVisualResult =
  | {
      ok: true;
      summary?: string;
      blocks: ParsedStudyBlockResult[];
      validCount: number;
      errorCount: number;
      bytes: number;
      logicalNodes: number;
      depth: number;
    }
  | {
      ok: false;
      error: string;
      bytes: number;
    };

// ============================================================================
// Normalization & Parsing Helpers
// ============================================================================

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function measureStudyDepthPair(
  value: unknown,
  objDepth: number,
  arrDepth: number,
  seen: Set<object>,
): number {
  if (value === null || typeof value !== "object") return Math.max(objDepth, arrDepth);
  if (seen.has(value)) return STUDY_VISUAL_MAX_DEPTH + 1;
  if (objDepth > STUDY_VISUAL_MAX_DEPTH || arrDepth > STUDY_VISUAL_MAX_DEPTH) {
    return Math.max(objDepth, arrDepth);
  }
  seen.add(value);
  let max = Math.max(objDepth, arrDepth);
  if (Array.isArray(value)) {
    const nextArr = arrDepth + 1;
    max = Math.max(max, nextArr);
    for (const item of value) {
      max = Math.max(max, measureStudyDepthPair(item, objDepth, nextArr, seen));
      if (max > STUDY_VISUAL_MAX_DEPTH) break;
    }
  } else {
    const nextObj = objDepth + 1;
    max = Math.max(max, nextObj);
    for (const entry of Object.values(value)) {
      max = Math.max(max, measureStudyDepthPair(entry, nextObj, arrDepth, seen));
      if (max > STUDY_VISUAL_MAX_DEPTH) break;
    }
  }
  seen.delete(value);
  return max;
}

export function measureStudyDepth(value: unknown, current = 0, seen = new Set<object>()): number {
  return measureStudyDepthPair(value, current, current, seen);
}

export function countStudyLogicalNodes(blocks: readonly unknown[]): number {
  let count = 0;
  for (const raw of blocks) {
    if (!isPlainRecord(raw)) continue;
    count += 1;
    switch (raw.type) {
      case "MetricStrip":
      case "RiskList":
      case "EvidenceDrawer":
      case "BenchmarkCompare":
        if (Array.isArray(raw.items)) count += raw.items.length;
        break;
      case "OptionMatrix":
        if (Array.isArray(raw.options)) count += raw.options.length;
        break;
      case "FlowDiagram":
      case "ArchitectureDiagram":
        if (Array.isArray(raw.nodes)) count += raw.nodes.length;
        break;
      case "StepTimeline":
        if (Array.isArray(raw.steps)) count += raw.steps.length;
        break;
      case "PhaseRoadmap":
        if (Array.isArray(raw.phases)) count += raw.phases.length;
        break;
      case "BeforeAfter":
      case "ScreenshotCompare":
        count += 2;
        break;
      default:
        break;
    }
  }
  return count;
}

function formatZodError(error: z.ZodError): string {
  const first = error.issues[0];
  if (!first) return "Invalid block payload.";
  const path = first.path.length ? `${first.path.join(".")}: ` : "";
  return `${path}${first.message}`;
}

function toStringList(value: string | string[] | undefined): string[] {
  if (!value) return [];
  if (Array.isArray(value)) return value.map((s) => s.trim()).filter(Boolean);
  return value
    .split(",")
    .map((s) => s.trim())
    .filter(Boolean);
}

function formatNumberLabel(value: number, unit?: string): string {
  const formatted = Number.isInteger(value) ? value.toLocaleString("en-US") : Number(value.toFixed(2)).toString();
  return unit ? `${formatted} ${unit}` : formatted;
}

function normalizeBenchmarkItem(
  raw: z.infer<typeof BenchmarkRawItemSchema>,
  blockUnit?: string,
): BenchmarkItem {
  const unit = raw.unit ?? blockUnit;
  let beforePct = raw.beforePct ?? 100;
  let afterPct = raw.afterPct ?? 0;
  let beforeLabel = raw.beforeLabel;
  let afterLabel = raw.afterLabel;
  let delta = raw.delta;
  let inferredTone: Tone = "good";

  if (raw.before !== undefined && raw.after !== undefined) {
    const maxVal = Math.max(Math.abs(raw.before), Math.abs(raw.after), 1e-9);
    if (raw.beforePct === undefined) beforePct = Math.round((raw.before / maxVal) * 100);
    if (raw.afterPct === undefined) afterPct = Math.round((raw.after / maxVal) * 100);
    if (!beforeLabel) beforeLabel = formatNumberLabel(raw.before, unit);
    if (!afterLabel) afterLabel = formatNumberLabel(raw.after, unit);

    const diff = raw.after - raw.before;
    const lowerIsBetter = raw.lowerIsBetter ?? true;
    const improved = lowerIsBetter ? diff <= 0 : diff >= 0;
    inferredTone = diff === 0 ? "neutral" : improved ? "good" : "risk";

    if (!delta) {
      if (raw.before === 0) {
        delta = diff === 0 ? "0%" : `+${formatNumberLabel(raw.after, unit)}`;
      } else {
        const pctChange = Math.round((diff / Math.abs(raw.before)) * 100);
        delta = `${pctChange > 0 ? "+" : ""}${pctChange}%`;
      }
    }
  } else {
    beforeLabel = beforeLabel ?? `${beforePct}%`;
    afterLabel = afterLabel ?? `${afterPct}%`;
    if (!delta) {
      const diffPct = Math.round(afterPct - beforePct);
      delta = `${diffPct > 0 ? "+" : ""}${diffPct}%`;
    }
    const lowerIsBetter = raw.lowerIsBetter ?? true;
    const improved = lowerIsBetter ? afterPct <= beforePct : afterPct >= beforePct;
    inferredTone = afterPct === beforePct ? "neutral" : improved ? "good" : "warn";
  }

  return {
    label: raw.label,
    unit,
    beforePct: Math.max(0, Math.min(100, beforePct)),
    afterPct: Math.max(0, Math.min(100, afterPct)),
    beforeLabel,
    afterLabel,
    delta,
    tone: raw.tone ?? inferredTone,
    note: raw.note,
  };
}

function normalizeRiskItems(rawItems: unknown): unknown {
  if (!Array.isArray(rawItems)) return rawItems;
  return rawItems.map((item) => {
    if (!isPlainRecord(item)) return item;
    const rev = typeof item.reversibility === "string" ? item.reversibility.trim().toLowerCase() : item.reversibility;
    const sev = typeof item.severity === "string" ? item.severity.trim().toLowerCase() : item.severity;
    return { ...item, reversibility: rev, severity: sev };
  });
}

function defaultLabelForBlockType(type: StudyVisualBlockType): string {
  switch (type) {
    case "SummaryCallout":
      return "Key Callout";
    case "MetricStrip":
      return "Key Metrics";
    case "FlowDiagram":
      return "Process Flow";
    case "OptionMatrix":
      return "Design Trade-offs";
    case "BeforeAfter":
      return "Before & After";
    case "StepTimeline":
      return "Timeline";
    case "RiskList":
      return "Risk Register";
    case "EvidenceDrawer":
      return "Supporting Evidence";
    case "FileRef":
      return "Attached File";
    case "ScreenshotCompare":
      return "Visual Comparison";
    case "ArchitectureDiagram":
      return "System Architecture";
    case "BenchmarkCompare":
      return "Benchmark Impact";
    case "PhaseRoadmap":
      return "Phased Rollout";
    case "FindingCards":
      return "Findings";
  }
}

function slugifySectionId(raw: string, fallback: string): string {
  const cleaned = raw
    .trim()
    .toLowerCase()
    .replace(/[^a-z0-9_-]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned || fallback;
}

function parseSingleStudyBlock(
  raw: unknown,
  index: number,
  usedSectionIds: Set<string>,
): ParsedStudyBlockResult {
  const fallbackSectionId = `block-${index}`;
  if (!isPlainRecord(raw)) {
    usedSectionIds.add(fallbackSectionId);
    return {
      ok: false,
      index,
      sectionId: fallbackSectionId,
      blockType: "unknown",
      error: `Block #${index + 1} must be an object.`,
    };
  }

  const rawType = raw.type;
  if (typeof rawType !== "string" || !BLOCK_TYPE_SET.has(rawType)) {
    const label = typeof rawType === "string" && rawType.trim() ? rawType : "unknown";
    usedSectionIds.add(fallbackSectionId);
    return {
      ok: false,
      index,
      sectionId: fallbackSectionId,
      blockType: label,
      error: `Block #${index + 1}: unsupported block type "${label}".`,
    };
  }
  const blockType = rawType as StudyVisualBlockType;

  const metaParsed = SectionMetaSchema.safeParse({
    id: raw.id,
    toc: raw.toc,
  });
  const baseSectionId =
    metaParsed.success && metaParsed.data.id
      ? slugifySectionId(metaParsed.data.id, fallbackSectionId)
      : fallbackSectionId;
  let sectionId = baseSectionId;
  let suffix = 2;
  while (usedSectionIds.has(sectionId)) {
    sectionId = `${baseSectionId}-${suffix++}`;
  }
  usedSectionIds.add(sectionId);
  const toc = metaParsed.success ? metaParsed.data.toc : undefined;

  // Strip envelope metadata (`type`, `id`, `toc`) before validating props
  const rest: Record<string, unknown> = {};
  for (const [k, v] of Object.entries(raw)) {
    if (k === "type" || k === "id" || k === "toc") continue;
    rest[k] = v;
  }

  switch (blockType) {
    case "SummaryCallout": {
      const parsed = StudySummaryCalloutPropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      // SummaryCalloutView accepts SummaryCalloutProps (text string)
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: parsed.data.title, props: parsed.data },
      };
    }

    case "MetricStrip": {
      const sectionTitle = typeof rest.title === "string" && rest.title.trim() ? rest.title.trim() : undefined;
      const metricRest = { ...rest };
      delete metricRest.title;
      const parsed = MetricStripPropsSchema.safeParse(metricRest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: sectionTitle, props: parsed.data },
      };
    }

    case "FlowDiagram": {
      const parsed = FlowDiagramPropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      const seenIds = new Set<string>();
      for (const node of parsed.data.nodes) {
        if (seenIds.has(node.id)) {
          return {
            ok: false,
            index,
            sectionId,
            blockType,
            error: `FlowDiagram #${index + 1}: duplicate node id "${node.id}".`,
          };
        }
        seenIds.add(node.id);
      }
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: parsed.data.title, props: parsed.data },
      };
    }

    case "OptionMatrix": {
      const canonical = OptionMatrixPropsSchema.safeParse(rest);
      if (canonical.success) {
        return {
          ok: true,
          index,
          block: { type: blockType, sectionId, toc, title: canonical.data.title, props: canonical.data },
        };
      }
      const compact = CompactOptionMatrixPropsSchema.safeParse(rest);
      if (compact.success) {
        const criteriaMap = new Map<string, { id: string; label: string }>();
        const normalizedOptions = compact.data.options.map((opt) => {
          const scores: Record<string, { text: string; tone?: Tone }> = {};
          for (const sc of opt.scores) {
            const cid = slugifySectionId(sc.k, `c${criteriaMap.size + 1}`).slice(0, 24);
            if (!criteriaMap.has(cid)) criteriaMap.set(cid, { id: cid, label: sc.k });
            scores[cid] = { text: sc.v, tone: sc.tone };
          }
          return {
            label: opt.label.slice(0, 64),
            subtitle: opt.subtitle?.slice(0, 96),
            recommended: opt.recommended,
            badge: opt.badge?.slice(0, 28),
            scores,
            pros: opt.pros?.slice(0, 3).map((p) => p.slice(0, 140)),
            cons: opt.cons?.slice(0, 3).map((c) => c.slice(0, 140)),
          };
        });
        const converted: OptionMatrixProps = {
          title: compact.data.title,
          criteria: Array.from(criteriaMap.values()).slice(0, 5),
          options: normalizedOptions,
        };
        return {
          ok: true,
          index,
          block: { type: blockType, sectionId, toc, title: converted.title, props: converted },
        };
      }
      return {
        ok: false,
        index,
        sectionId,
        blockType,
        error: `${blockType} #${index + 1}: ${formatZodError(canonical.error)}`,
      };
    }

    case "BeforeAfter": {
      const parsed = BeforeAfterPropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: parsed.data.title, props: parsed.data },
      };
    }

    case "StepTimeline": {
      const parsed = StepTimelinePropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: parsed.data.title, props: parsed.data },
      };
    }

    case "RiskList": {
      const normalized = { ...rest, items: normalizeRiskItems(rest.items) };
      const parsed = RiskListPropsSchema.safeParse(normalized);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: parsed.data.title, props: parsed.data },
      };
    }

    case "EvidenceDrawer": {
      const canonical = EvidenceDrawerPropsSchema.safeParse(rest);
      if (canonical.success) {
        return {
          ok: true,
          index,
          block: { type: blockType, sectionId, toc, title: canonical.data.title, props: canonical.data },
        };
      }
      const flexible = StudyEvidenceDrawerPropsSchema.safeParse(rest);
      if (flexible.success) {
        const items: EvidenceDrawerProps["items"] = flexible.data.items.slice(0, 6).map((item) => {
          if ("kind" in item) return item;
          return {
            kind: "code" as const,
            title: item.title?.slice(0, 80),
            language: item.language ?? item.lang ?? "text",
            content: item.content.slice(0, 2000),
          };
        });
        const props: EvidenceDrawerProps = {
          title: flexible.data.title.slice(0, 120),
          summary: flexible.data.summary?.slice(0, 100),
          defaultOpen: flexible.data.defaultOpen,
          items,
        };
        return {
          ok: true,
          index,
          block: { type: blockType, sectionId, toc, title: props.title, props },
        };
      }
      return {
        ok: false,
        index,
        sectionId,
        blockType,
        error: `${blockType} #${index + 1}: ${formatZodError(canonical.error)}`,
      };
    }

    case "FileRef": {
      const parsed = FileRefPropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: parsed.data.label, props: parsed.data },
      };
    }

    case "ScreenshotCompare": {
      const parsed = ScreenshotComparePropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: parsed.data.title, props: parsed.data },
      };
    }

    case "ArchitectureDiagram": {
      const parsed = ArchitectureDiagramPropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      const seenIds = new Set<string>();
      const normalizedNodes: ArchNode[] = [];
      for (const n of parsed.data.nodes) {
        if (seenIds.has(n.id)) {
          return {
            ok: false,
            index,
            sectionId,
            blockType,
            error: `ArchitectureDiagram #${index + 1}: duplicate node id "${n.id}".`,
          };
        }
        seenIds.add(n.id);
        normalizedNodes.push({
          id: n.id,
          label: n.label,
          sublabel: n.sublabel,
          badge: n.badge,
          layer: n.layer,
          tone: n.tone,
          x: n.x,
          y: n.y,
          w: n.w,
          h: n.h,
          owner: n.owner ?? n.decision_owner,
          files: toStringList(n.files ?? n.owned_files),
          invariant: n.invariant ?? n.hard_invariant,
          deps: toStringList(n.deps ?? n.allowed_dependencies),
        });
      }
      const props: ArchitectureDiagramProps = {
        title: parsed.data.title,
        defaultSelectedId: parsed.data.defaultSelectedId,
        layers: parsed.data.layers ?? [],
        nodes: normalizedNodes,
        edges: parsed.data.edges ?? [],
      };
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: props.title, props },
      };
    }

    case "BenchmarkCompare": {
      const parsed = BenchmarkComparePropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      const props: BenchmarkCompareProps = {
        title: parsed.data.title,
        unit: parsed.data.unit,
        items: parsed.data.items.map((item) => normalizeBenchmarkItem(item, parsed.data.unit)),
      };
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: props.title, props },
      };
    }

    case "PhaseRoadmap": {
      const parsed = PhaseRoadmapPropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      const props: PhaseRoadmapProps = {
        title: parsed.data.title,
        phases: parsed.data.phases.map((p, idx) => {
          const rawPhase = p.phase ?? p.num ?? idx + 1;
          const phaseLabel = typeof rawPhase === "number" ? `P${rawPhase}` : rawPhase;
          return {
            phaseLabel,
            title: p.title,
            summary: p.summary,
            status: p.status ?? "planned",
            risk: p.risk ?? "low",
            ownedFiles: p.ownedFiles ?? p.owned_files ?? p.files ?? [],
            verificationGate: p.verificationGate ?? p.verification_gate ?? p.gate,
          };
        }),
      };
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: props.title, props },
      };
    }

    case "FindingCards": {
      const parsed = FindingCardsPropsSchema.safeParse(rest);
      if (!parsed.success) {
        return { ok: false, index, sectionId, blockType, error: `${blockType} #${index + 1}: ${formatZodError(parsed.error)}` };
      }
      return {
        ok: true,
        index,
        block: { type: blockType, sectionId, toc, title: parsed.data.title, props: parsed.data },
      };
    }
  }
}

export function parseStudyVisual(
  raw: unknown,
  options?: { allowSingleBlock?: boolean },
): ParseStudyVisualResult {
  if (!isPlainRecord(raw)) {
    return { ok: false, error: "Study visual payload must be a JSON object.", bytes: 0 };
  }

  const depth = measureStudyDepth(raw);
  if (depth > STUDY_VISUAL_MAX_DEPTH) {
    return {
      ok: false,
      error: `Study visual nesting depth (${depth}) exceeds maximum limit of ${STUDY_VISUAL_MAX_DEPTH}.`,
      bytes: 0,
    };
  }

  let serialized: string;
  try {
    serialized = JSON.stringify(raw);
  } catch {
    return { ok: false, error: "Study visual payload could not be serialized.", bytes: 0 };
  }

  const bytes = new TextEncoder().encode(serialized).length;
  if (bytes > STUDY_VISUAL_MAX_BYTES) {
    return {
      ok: false,
      error: `Study visual payload exceeds 48 KB limit (${(bytes / 1024).toFixed(1)} KB).`,
      bytes,
    };
  }

  if (raw.schema !== STUDY_VISUAL_SCHEMA) {
    return {
      ok: false,
      error: `Unsupported study visual schema "${String(raw.schema ?? "")}". Expected "${STUDY_VISUAL_SCHEMA}".`,
      bytes,
    };
  }

  let summary: string | undefined;
  if (raw.summary !== undefined) {
    const parsedSummary = z.string().min(1).max(STUDY_SUMMARY_MAX_CHARS).safeParse(raw.summary);
    if (!parsedSummary.success) {
      return {
        ok: false,
        error: `Invalid study visual summary: ${formatZodError(parsedSummary.error)}`,
        bytes,
      };
    }
    summary = parsedSummary.data;
  }

  const minBlocks = options?.allowSingleBlock ? 1 : STUDY_VISUAL_MIN_BLOCKS;
  if (!Array.isArray(raw.blocks) || raw.blocks.length < minBlocks) {
    return {
      ok: false,
      error: `Study visual \`blocks\` must contain ${minBlocks}–${STUDY_VISUAL_MAX_BLOCKS} blocks (found ${Array.isArray(raw.blocks) ? raw.blocks.length : 0}).`,
      bytes,
    };
  }

  if (raw.blocks.length > STUDY_VISUAL_MAX_BLOCKS) {
    return {
      ok: false,
      error: `Study visual has ${raw.blocks.length} blocks, exceeding the limit of ${STUDY_VISUAL_MAX_BLOCKS}.`,
      bytes,
    };
  }

  const logicalNodes = countStudyLogicalNodes(raw.blocks);
  if (logicalNodes > STUDY_VISUAL_MAX_NODES) {
    return {
      ok: false,
      error: `Study visual logical node count (${logicalNodes}) exceeds maximum of ${STUDY_VISUAL_MAX_NODES}.`,
      bytes,
    };
  }

  const usedSectionIds = new Set<string>(["brief"]);
  const blocks = raw.blocks.map((block, index) => parseSingleStudyBlock(block, index, usedSectionIds));
  const validCount = blocks.filter((b) => b.ok).length;
  const errorCount = blocks.length - validCount;

  return {
    ok: true,
    summary,
    blocks,
    validCount,
    errorCount,
    bytes,
    logicalNodes,
    depth,
  };
}

export function compileStudyVisualToSpec(parsed: Extract<ParseStudyVisualResult, { ok: true }>): Spec {
  const childIds: string[] = [];
  const elements: Spec["elements"] = {};

  for (const item of parsed.blocks) {
    const sectionKey = `section-${item.index}`;
    const blockKey = `block-${item.index}`;
    childIds.push(sectionKey);

    if (!item.ok) {
      elements[blockKey] = {
        type: "BlockFallback",
        props: {
          blockType: item.blockType,
          error: item.error,
        },
      };
      elements[sectionKey] = {
        type: "StudySection",
        props: {
          sectionId: item.sectionId,
          title: "",
          blockType: item.blockType,
          bare: true,
        },
        children: [blockKey],
      };
      continue;
    }

    const { type, sectionId, title, props } = item.block;
    elements[blockKey] = {
      type,
      props,
    };

    const bare = type === "EvidenceDrawer" || type === "SummaryCallout";
    elements[sectionKey] = {
      type: "StudySection",
      props: {
        sectionId,
        title: title ?? defaultLabelForBlockType(type),
        blockType: type,
        bare,
      },
      children: [blockKey],
    };
  }

  elements["study-visual-root"] = {
    type: "StudyVisualRoot",
    props: {
      summary: parsed.summary ?? "",
    },
    children: childIds,
  };

  return {
    root: "study-visual-root",
    elements,
  };
}

// ============================================================================
// Deterministic ArchitectureDiagram SVG Layout (Explicit OR Layered Auto-DAG)
// ============================================================================

export type ArchPlacedNode = {
  node: ArchNode;
  x: number;
  y: number;
  w: number;
  h: number;
  col: number;
};

export type ArchPlacedEdge = {
  edge: ArchEdge;
  path: string;
  labelX: number;
  labelY: number;
  isBackEdge: boolean;
};

export type ArchDiagramLayout = {
  width: number;
  height: number;
  nodes: ArchPlacedNode[];
  edges: ArchPlacedEdge[];
  layerBands: Array<{ label: string; x: number; w: number; tone?: ArchTone }>;
};

export function layoutArchitectureDiagram(props: ArchitectureDiagramProps): ArchDiagramLayout {
  const { nodes, edges, layers } = props;
  if (nodes.length === 0) {
    return { width: 320, height: 120, nodes: [], edges: [], layerBands: [] };
  }

  const allHaveExplicitCoords = nodes.every(
    (n) =>
      typeof n.x === "number" &&
      typeof n.y === "number" &&
      typeof n.w === "number" &&
      typeof n.h === "number",
  );

  let placedNodes: ArchPlacedNode[];
  const layerBands: ArchDiagramLayout["layerBands"] = [];
  let width: number;
  let height: number;

  if (allHaveExplicitCoords) {
    placedNodes = nodes.map((n, idx) => ({
      node: n,
      x: n.x!,
      y: n.y!,
      w: n.w!,
      h: n.h!,
      col: idx,
    }));
    const maxX = Math.max(...placedNodes.map((p) => p.x + p.w), 640);
    const maxY = Math.max(...placedNodes.map((p) => p.y + p.h), 160);
    width = Math.ceil(maxX + 14);
    height = Math.ceil(maxY + 18);
  } else {
    const nodeW = 192;
    const nodeH = 72;
    const gapX = 96;
    const gapY = 24;
    const padX = 20;
    const padY = layers.length > 0 ? 44 : 20;

    // Assign column per node: explicit layer index if provided, else Kahn topological column
    const layerIdToIndex = new Map<string, number>();
    layers.forEach((l, i) => layerIdToIndex.set(l.id, i));

    const colOf = new Map<string, number>();
    const hasLayerHints = nodes.some((n) => n.layer !== undefined);

    if (hasLayerHints) {
      for (const n of nodes) {
        if (typeof n.layer === "number") {
          colOf.set(n.id, n.layer);
        } else if (typeof n.layer === "string") {
          const mapped = layerIdToIndex.get(n.layer);
          if (mapped !== undefined) {
            colOf.set(n.id, mapped);
          } else {
            const nextIdx = layerIdToIndex.size;
            layerIdToIndex.set(n.layer, nextIdx);
            colOf.set(n.id, nextIdx);
          }
        } else {
          colOf.set(n.id, 0);
        }
      }
    } else {
      const nodeIds = new Set(nodes.map((n) => n.id));
      const inDegree = new Map<string, number>(nodes.map((n) => [n.id, 0]));
      const outgoing = new Map<string, string[]>(nodes.map((n) => [n.id, []]));
      for (const e of edges) {
        if (e.from === e.to || !nodeIds.has(e.from) || !nodeIds.has(e.to)) continue;
        outgoing.get(e.from)!.push(e.to);
        inDegree.set(e.to, (inDegree.get(e.to) ?? 0) + 1);
      }
      const queue: string[] = [];
      for (const n of nodes) {
        if ((inDegree.get(n.id) ?? 0) === 0) {
          queue.push(n.id);
          colOf.set(n.id, 0);
        }
      }
      let cursor = 0;
      while (cursor < queue.length) {
        const id = queue[cursor++];
        const baseCol = colOf.get(id) ?? 0;
        for (const next of outgoing.get(id) ?? []) {
          colOf.set(next, Math.max(colOf.get(next) ?? 0, baseCol + 1));
          const rem = (inDegree.get(next) ?? 1) - 1;
          inDegree.set(next, rem);
          if (rem === 0) queue.push(next);
        }
      }
      let fallbackCol = Math.max(0, ...Array.from(colOf.values()));
      for (const n of nodes) {
        if (!colOf.has(n.id)) colOf.set(n.id, fallbackCol++);
      }
    }

    const columns = new Map<number, ArchNode[]>();
    for (const n of nodes) {
      const c = colOf.get(n.id) ?? 0;
      const list = columns.get(c) ?? [];
      list.push(n);
      columns.set(c, list);
    }
    const sortedCols = Array.from(columns.keys()).sort((a, b) => a - b);
    const maxRows = Math.max(1, ...sortedCols.map((c) => columns.get(c)!.length));
    const totalContentHeight = maxRows * nodeH + (maxRows - 1) * gapY;

    placedNodes = [];
    sortedCols.forEach((colKey, visualColIdx) => {
      const colNodes = columns.get(colKey)!;
      const colHeight = colNodes.length * nodeH + (colNodes.length - 1) * gapY;
      const startY = padY + Math.round((totalContentHeight - colHeight) / 2);
      const x = padX + visualColIdx * (nodeW + gapX);
      if (layers[colKey]) {
        layerBands.push({
          label: layers[colKey].label,
          x: x - 8,
          w: nodeW + 16,
          tone: layers[colKey].tone,
        });
      }
      colNodes.forEach((n, rowIdx) => {
        placedNodes.push({
          node: n,
          x,
          y: startY + rowIdx * (nodeH + gapY),
          w: nodeW,
          h: nodeH,
          col: visualColIdx,
        });
      });
    });

    width = Math.max(640, padX * 2 + sortedCols.length * nodeW + Math.max(0, sortedCols.length - 1) * gapX);
    height = padY + totalContentHeight + 22;
  }

  const byId = new Map(placedNodes.map((p) => [p.node.id, p]));
  const placedEdges: ArchPlacedEdge[] = [];

  for (const edge of edges) {
    const a = byId.get(edge.from);
    const b = byId.get(edge.to);
    if (!a || !b) continue;

    const isSelf = a.node.id === b.node.id;
    const isBackEdge = isSelf || b.x + b.w / 2 <= a.x + a.w / 2;

    if (isSelf) {
      const sx = a.x + a.w / 2;
      const sy = a.y;
      const path = `M ${sx - 18} ${sy} C ${sx - 28} ${sy - 32}, ${sx + 28} ${sy - 32}, ${sx + 18} ${sy}`;
      placedEdges.push({ edge, path, labelX: sx, labelY: sy - 26, isBackEdge: true });
      continue;
    }

    if (Math.abs(a.x - b.x) < 12) {
      // Vertical edge in same column
      const goingDown = b.y >= a.y;
      const x1 = a.x + a.w / 2;
      const y1 = goingDown ? a.y + a.h : a.y;
      const x2 = b.x + b.w / 2;
      const y2 = goingDown ? b.y : b.y + b.h;
      const my = (y1 + y2) / 2;
      placedEdges.push({
        edge,
        path: `M ${x1} ${y1} L ${x2} ${y2}`,
        labelX: x1,
        labelY: my,
        isBackEdge: !goingDown,
      });
      continue;
    }

    if (b.x > a.x) {
      const x1 = a.x + a.w;
      const y1 = a.y + a.h / 2;
      const x2 = b.x;
      const y2 = b.y + b.h / 2;
      const mx = (x1 + x2) / 2;
      const my = (y1 + y2) / 2;
      placedEdges.push({
        edge,
        path: `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`,
        labelX: mx,
        labelY: my,
        isBackEdge: false,
      });
    } else {
      // Back-edge curving beneath
      const x1 = a.x + a.w / 2;
      const y1 = a.y + a.h;
      const x2 = b.x + b.w / 2;
      const y2 = b.y + b.h;
      const curveY = Math.max(y1, y2) + 26;
      const mx = (x1 + x2) / 2;
      placedEdges.push({
        edge,
        path: `M ${x1} ${y1} C ${x1} ${curveY}, ${x2} ${curveY}, ${x2} ${y2}`,
        labelX: mx,
        labelY: curveY - 6,
        isBackEdge,
      });
    }
  }

  return { width, height, nodes: placedNodes, edges: placedEdges, layerBands };
}

// ============================================================================
// Digestibility Checker, TOC Extractor & Finding Rollups
// ============================================================================

export type DigestibilityReport = {
  ok: boolean;
  summaryChars: number;
  summaryWithinCap: boolean;
  recommendationChars: number;
  recommendationWithinCap: boolean;
  blockCount: number;
  visualValid: boolean;
  violations: string[];
};

export function checkStudyDigestibility(input: {
  executive_summary: string;
  recommendation: string;
  visual?: unknown;
  status?: StudyStatus;
}): DigestibilityReport {
  const violations: string[] = [];
  const summaryChars = [...input.executive_summary].length;
  const recommendationChars = [...input.recommendation].length;
  const summaryWithinCap = summaryChars <= STUDY_SUMMARY_MAX_CHARS;
  const recommendationWithinCap = recommendationChars <= STUDY_RECOMMENDATION_MAX_CHARS;

  if (!summaryWithinCap) {
    violations.push(`Executive summary is ${summaryChars} chars (max ${STUDY_SUMMARY_MAX_CHARS}).`);
  }
  if (!recommendationWithinCap) {
    violations.push(`Recommendation is ${recommendationChars} chars (max ${STUDY_RECOMMENDATION_MAX_CHARS}).`);
  }

  let blockCount = 0;
  let visualValid = false;
  if (input.visual !== undefined && input.visual !== null) {
    const parsed = parseStudyVisual(input.visual);
    if (parsed.ok) {
      blockCount = parsed.validCount;
      visualValid = parsed.errorCount === 0 && parsed.validCount >= STUDY_VISUAL_MIN_BLOCKS;
      if (parsed.errorCount > 0) {
        violations.push(`${parsed.errorCount} visual block(s) failed schema validation.`);
      }
    } else {
      violations.push(parsed.error);
    }
  } else if (input.status === "ready_for_review") {
    violations.push(`Study in ready_for_review requires a valid ${STUDY_VISUAL_SCHEMA} payload.`);
  }

  return {
    ok: violations.length === 0,
    summaryChars,
    summaryWithinCap,
    recommendationChars,
    recommendationWithinCap,
    blockCount,
    visualValid,
    violations,
  };
}

export type StudyTocItem = {
  id: string;
  anchor: string;
  label: string;
  blockType: string;
};

export function extractStudyToc(
  study: Pick<StudyDetail, "visual" | "findings">,
  precomputed?: ParseStudyVisualResult | null,
): StudyTocItem[] {
  const items: StudyTocItem[] = [
    { id: "sec-brief", anchor: "brief", label: "Executive Brief", blockType: "brief" },
  ];

  const parsed =
    precomputed !== undefined
      ? precomputed
      : study.visual
        ? parseStudyVisual(study.visual)
        : null;

  if (parsed && parsed.ok) {
    for (const entry of parsed.blocks) {
      if (!entry.ok) continue;
      const { block } = entry;
      items.push({
        id: `sec-${block.sectionId}`,
        anchor: block.sectionId,
        label: block.toc || block.title || defaultLabelForBlockType(block.type),
        blockType: block.type,
      });
    }
  } else if (study.findings.length > 0) {
    items.push({
      id: "sec-findings-fallback",
      anchor: "findings-fallback",
      label: "Findings",
      blockType: "FindingCards",
    });
  }

  return items;
}

export type FindingsRollup = {
  total: number;
  open: number;
  accepted: number;
  tasked: number;
  fixed: number;
  wontfix: number;
  resolved: number;
  openCritical: number;
  openHigh: number;
  openCriticalHigh: number;
  unstaffedCriticalHigh: number;
  pct: number;
};

export function computeFindingsRollup(
  findings?: readonly StudyFinding[] | null,
  fallback?: FindingsSummary | null,
): FindingsRollup {
  if (findings && findings.length > 0) {
    const total = findings.length;
    let open = 0;
    let accepted = 0;
    let tasked = 0;
    let fixed = 0;
    let wontfix = 0;
    let openCritical = 0;
    let openHigh = 0;
    let unstaffedCriticalHigh = 0;

    for (const f of findings) {
      switch (f.status) {
        case "open":
          open++;
          break;
        case "accepted":
          accepted++;
          break;
        case "tasked":
          tasked++;
          break;
        case "fixed":
          fixed++;
          break;
        case "wontfix":
          wontfix++;
          break;
      }
      const unresolvedOpen = f.status === "open" || f.status === "accepted";
      if (unresolvedOpen && f.severity === "critical") openCritical++;
      if (unresolvedOpen && f.severity === "high") openHigh++;
      if (
        (f.severity === "critical" || f.severity === "high") &&
        f.status === "accepted" &&
        !f.linked_task_id
      ) {
        unstaffedCriticalHigh++;
      }
    }
    const resolved = fixed + wontfix;
    return {
      total,
      open,
      accepted,
      tasked,
      fixed,
      wontfix,
      resolved,
      openCritical,
      openHigh,
      openCriticalHigh: openCritical + openHigh,
      unstaffedCriticalHigh,
      pct: Math.round((resolved / total) * 100),
    };
  }

  if (fallback && fallback.total > 0) {
    const fixed = fallback.fixed ?? 0;
    const wontfix = fallback.wontfix ?? 0;
    const resolved = fallback.resolved ?? fixed + wontfix;
    const openCritical = fallback.critical_open ?? fallback.open_critical ?? 0;
    const openHigh = fallback.high_open ?? fallback.open_high ?? 0;
    return {
      total: fallback.total,
      open: fallback.open ?? 0,
      accepted: fallback.accepted ?? 0,
      tasked: fallback.tasked ?? 0,
      fixed,
      wontfix,
      resolved,
      openCritical,
      openHigh,
      openCriticalHigh: openCritical + openHigh,
      unstaffedCriticalHigh: fallback.unstaffed_critical_high ?? 0,
      pct: Math.round((resolved / fallback.total) * 100),
    };
  }

  return {
    total: 0,
    open: 0,
    accepted: 0,
    tasked: 0,
    fixed: 0,
    wontfix: 0,
    resolved: 0,
    openCritical: 0,
    openHigh: 0,
    openCriticalHigh: 0,
    unstaffedCriticalHigh: 0,
    pct: 0,
  };
}

export function formatFindingRollup(rollup: FindingsRollup): string {
  if (rollup.total === 0) return "No findings yet";
  return `${rollup.resolved}/${rollup.total} resolved (${rollup.pct}%)`;
}

export function sortFindingsBySeverity(findings: readonly StudyFinding[]): StudyFinding[] {
  return [...findings].sort((a, b) => {
    const rankDiff = (FINDING_SEVERITY_META[a.severity]?.rank ?? 9) - (FINDING_SEVERITY_META[b.severity]?.rank ?? 9);
    if (rankDiff !== 0) return rankDiff;
    return a.code.localeCompare(b.code, undefined, { numeric: true });
  });
}

const STUDY_ID_RE = /^(?:AUD|PLN|RES)-\d{3,}$/i;

export function isStudyId(value: string): boolean {
  return STUDY_ID_RE.test(value.trim());
}

export function formatRelativeTime(epochSeconds: number | null | undefined, nowSeconds = Math.floor(Date.now() / 1000)): string {
  if (!epochSeconds || !Number.isFinite(epochSeconds)) return "—";
  const diff = Math.max(0, nowSeconds - epochSeconds);
  if (diff < 60) return "just now";
  const mins = Math.floor(diff / 60);
  if (mins < 60) return `${mins}m ago`;
  const hours = Math.floor(mins / 60);
  if (hours < 24) return `${hours}h ago`;
  const days = Math.floor(hours / 24);
  if (days < 30) return `${days}d ago`;
  return new Date(epochSeconds * 1000).toLocaleDateString("en-GB", {
    timeZone: "Asia/Bangkok",
    day: "numeric",
    month: "short",
  });
}

// ============================================================================
// REST API Helpers (Matches Locked REST API Contract Byte-for-Byte)
// ============================================================================

const TAILSCALE_PROXY_TOKEN = "__tailscale__";

function buildAuthHeaders(token: string): Record<string, string> {
  return token && token !== TAILSCALE_PROXY_TOKEN ? { Authorization: "Bearer " + token } : {};
}

export type ApiCaller = <T>(token: string, path: string, input?: object) => Promise<T>;

export async function defaultStudiesApi<T>(token: string, path: string, input?: object): Promise<T> {
  const response = await fetch("./api/" + path, {
    method: input ? "POST" : "GET",
    headers: { ...buildAuthHeaders(token), "Content-Type": "application/json" },
    body: input ? JSON.stringify(input) : undefined,
    cache: "no-store",
    redirect: "error",
  });
  if (!response.ok) {
    let detail = "";
    try {
      const payload = (await response.json()) as { error?: string; message?: string };
      detail = payload.error || payload.message || "";
    } catch {
      // Ignore non-JSON error body
    }
    if (response.status === 401) throw new Error("Owner key required");
    throw new Error(detail || `Request failed (${response.status}).`);
  }
  return response.json() as Promise<T>;
}

export type StudiesListQuery = {
  kind?: StudyKind | "";
  domain?: StudyDomain | "";
  status?: StudyStatus | "";
  q?: string;
};

export function buildStudiesListPath(query?: StudiesListQuery): string {
  const params = new URLSearchParams();
  if (query?.kind) params.set("kind", query.kind);
  if (query?.domain) params.set("domain", query.domain);
  if (query?.status) params.set("status", query.status);
  if (query?.q?.trim()) params.set("q", query.q.trim());
  const qs = params.toString();
  return qs ? `studies?${qs}` : "studies";
}

export function listStudies(
  token: string,
  query?: StudiesListQuery,
  caller: ApiCaller = defaultStudiesApi,
): Promise<StudiesListResponse> {
  return caller<StudiesListResponse>(token, buildStudiesListPath(query));
}

export function getStudy(
  token: string,
  id: string,
  caller: ApiCaller = defaultStudiesApi,
): Promise<StudyDetail> {
  return caller<StudyDetail>(token, `studies/${encodeURIComponent(id)}`);
}

export function createStudy(
  token: string,
  input: CreateStudyInput,
  caller: ApiCaller = defaultStudiesApi,
): Promise<CreateStudyResponse> {
  return caller<CreateStudyResponse>(token, "studies", input);
}

export function decideStudy(
  token: string,
  id: string,
  input: DecideStudyInput,
  caller: ApiCaller = defaultStudiesApi,
): Promise<DecideStudyResponse> {
  return caller<DecideStudyResponse>(token, `studies/${encodeURIComponent(id)}/decision`, input);
}

export function actOnFinding(
  token: string,
  id: string,
  code: string,
  input: FindingActionInput,
  caller: ApiCaller = defaultStudiesApi,
): Promise<FindingActionResponse> {
  return caller<FindingActionResponse>(
    token,
    `studies/${encodeURIComponent(id)}/findings/${encodeURIComponent(code)}`,
    input,
  );
}

export type StudyDocumentTheme = "studio" | "midnight";

export function resolveDocumentTheme(domTheme?: string | null): StudyDocumentTheme {
  const darkThemes = new Set(["midnight", "tavern", "blueprint", "pixel", "arcade"]);
  return domTheme && darkThemes.has(domTheme.toLowerCase()) ? "midnight" : "studio";
}

export async function fetchStudyDocument(
  token: string,
  id: string,
  theme: StudyDocumentTheme = "studio",
  signal?: AbortSignal,
): Promise<{ html: string; etag: string | null }> {
  const path = `./api/studies/${encodeURIComponent(id)}/document?theme=${encodeURIComponent(theme)}`;
  const response = await fetch(path, {
    method: "GET",
    headers: buildAuthHeaders(token),
    signal,
    cache: "no-store",
    redirect: "error",
  });
  if (!response.ok) {
    if (response.status === 401) throw new Error("Owner key required");
    throw new Error(`Standalone document unavailable (${response.status}).`);
  }
  const html = await response.text();
  return { html, etag: response.headers.get("etag") };
}
