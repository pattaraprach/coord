import { z } from "zod";
import type { Spec } from "@json-render/core";
import { MANUAL_CHOICE_KEY } from "../lib/domain-constants.ts";
import {
  EXPLAINER_SCHEMA_VERSION,
  MAX_EXPLAINER_BLOCKS,
  MAX_EXPLAINER_BYTES,
  MAX_EXPLAINER_NODES,
  MAX_EXPLAINER_RAW_DEPTH,
} from "../generated/domain-constants.ts";

export {
  EXPLAINER_SCHEMA_VERSION,
  MAX_EXPLAINER_BLOCKS,
  MAX_EXPLAINER_BYTES,
  MAX_EXPLAINER_NODES,
  MAX_EXPLAINER_RAW_DEPTH,
};

export const CHOICE_KEY_RE = /^[a-z0-9][a-z0-9_-]{0,31}$/;
export const FILE_ID_RE = /^[A-Za-z0-9][A-Za-z0-9._:-]{0,63}$/;
const IDENT_RE = /^[A-Za-z0-9_-]{1,32}$/;
const CRITERION_ID_RE = /^[a-z0-9_-]{1,24}$/;

export const ToneSchema = z.enum(["neutral", "info", "good", "warn", "risk"]);
export type Tone = z.infer<typeof ToneSchema>;

export const CalloutToneSchema = z.enum(["info", "warn", "risk", "good"]);
export type CalloutTone = z.infer<typeof CalloutToneSchema>;

export const StepStatusSchema = z.enum(["done", "current", "blocked", "pending"]);
export type StepStatus = z.infer<typeof StepStatusSchema>;

export const NodeStatusSchema = z.enum(["done", "current", "blocked", "pending", "risk", "info"]);
export type NodeStatus = z.infer<typeof NodeStatusSchema>;

export const EdgeKindSchema = z.enum(["normal", "blocked", "conditional", "merge"]);
export type EdgeKind = z.infer<typeof EdgeKindSchema>;

export const SeveritySchema = z.enum(["low", "medium", "high", "critical"]);
export type Severity = z.infer<typeof SeveritySchema>;

export const ReversibilitySchema = z.enum(["reversible", "partial", "one-way"]);
export type Reversibility = z.infer<typeof ReversibilitySchema>;

export const ChoiceKeySchema = z
  .string()
  .regex(CHOICE_KEY_RE, "Choice key must be 1–32 lowercase ASCII chars, digits, hyphen, or underscore.");

export const CatalogFileIdSchema = z
  .string()
  .regex(FILE_ID_RE, "File ID must be a safe Coord catalog identifier (URLs and paths are forbidden).")
  .refine(
    (value) =>
      !value.includes("..") &&
      !value.includes("/") &&
      !value.includes("\\") &&
      !/^(?:https?|data|javascript|file):/i.test(value),
    "File ID cannot contain path traversal or URL schemes.",
  );

const ShortTextSchema = z.string().min(1).max(120);
const BodyTextSchema = z.string().min(1).max(360);

// 1. SummaryCallout
export const SummaryCalloutPropsSchema = z
  .object({
    tone: CalloutToneSchema,
    title: ShortTextSchema,
    text: BodyTextSchema,
    badge: z.string().min(1).max(32).optional(),
  })
  .strict();

export const SummaryCalloutBlockSchema = SummaryCalloutPropsSchema.extend({
  type: z.literal("SummaryCallout"),
}).strict();

// 2. MetricStrip
export const MetricItemSchema = z
  .object({
    label: z.string().min(1).max(40),
    value: z.string().min(1).max(32),
    note: z.string().min(1).max(64).optional(),
    tone: ToneSchema.optional(),
  })
  .strict();

export const MetricStripPropsSchema = z
  .object({
    items: z.array(MetricItemSchema).min(2).max(4),
  })
  .strict();

export const MetricStripBlockSchema = MetricStripPropsSchema.extend({
  type: z.literal("MetricStrip"),
}).strict();

// 3. FlowDiagram
export const FlowFactSchema = z
  .object({
    key: z.string().min(1).max(40),
    value: z.string().min(1).max(120),
  })
  .strict();

export const FlowNodeDetailSchema = z
  .object({
    summary: BodyTextSchema.optional(),
    refs: z.array(z.string().min(1).max(40)).max(8).optional(),
    facts: z.array(FlowFactSchema).max(6).optional(),
  })
  .strict();

export const FlowNodeSchema = z
  .object({
    id: z.string().regex(IDENT_RE),
    label: z.string().min(1).max(48),
    sublabel: z.string().min(1).max(48).optional(),
    badge: z.string().min(1).max(24).optional(),
    status: NodeStatusSchema.optional(),
    detail: FlowNodeDetailSchema.optional(),
  })
  .strict();

export const FlowEdgeSchema = z
  .object({
    from: z.string().regex(IDENT_RE),
    to: z.string().regex(IDENT_RE),
    label: z.string().min(1).max(32).optional(),
    kind: EdgeKindSchema.optional(),
  })
  .strict();

export const FlowDiagramPropsSchema = z
  .object({
    title: ShortTextSchema.optional(),
    direction: z.enum(["LR", "TB"]).optional(),
    defaultSelectedId: z.string().regex(IDENT_RE).optional(),
    nodes: z.array(FlowNodeSchema).min(2).max(12),
    edges: z.array(FlowEdgeSchema).min(1).max(18),
  })
  .strict();

export const FlowDiagramBlockSchema = FlowDiagramPropsSchema.extend({
  type: z.literal("FlowDiagram"),
}).strict();

// 4. OptionMatrix
export const MatrixCriterionSchema = z
  .object({
    id: z.string().regex(CRITERION_ID_RE),
    label: z.string().min(1).max(40),
  })
  .strict();

export const MatrixScoreSchema = z
  .object({
    text: z.string().min(1).max(64),
    tone: ToneSchema.optional(),
  })
  .strict();

export const MatrixOptionSchema = z
  .object({
    choiceKey: ChoiceKeySchema.optional(),
    label: z.string().min(1).max(64),
    subtitle: z.string().min(1).max(96).optional(),
    recommended: z.boolean().optional(),
    badge: z.string().min(1).max(28).optional(),
    scores: z
      .record(z.string(), MatrixScoreSchema)
      .refine((record) => Object.keys(record).length <= 5, "At most 5 criterion scores per option."),
    pros: z.array(z.string().min(1).max(140)).max(3).optional(),
    cons: z.array(z.string().min(1).max(140)).max(3).optional(),
  })
  .strict();

export const OptionMatrixPropsSchema = z
  .object({
    title: ShortTextSchema.optional(),
    criteria: z.array(MatrixCriterionSchema).min(1).max(5),
    options: z.array(MatrixOptionSchema).min(2).max(4),
  })
  .strict();

export const OptionMatrixBlockSchema = OptionMatrixPropsSchema.extend({
  type: z.literal("OptionMatrix"),
}).strict();

// 5. BeforeAfter
const WireframeRowSchema = z
  .object({
    label: z.string().min(1).max(64),
    value: z.string().min(1).max(100),
    badge: z.string().min(1).max(28).optional(),
    tone: ToneSchema.optional(),
    muted: z.boolean().optional(),
  })
  .strict();

const WireframeSideSchema = z
  .object({
    kind: z.literal("wireframe"),
    label: z.string().min(1).max(48),
    badge: z.string().min(1).max(28).optional(),
    tone: ToneSchema.optional(),
    heading: z.string().min(1).max(80),
    banner: z
      .object({
        text: z.string().min(1).max(180),
        tone: ToneSchema.optional(),
      })
      .strict()
      .optional(),
    rows: z.array(WireframeRowSchema).min(1).max(6),
    footer: z.string().min(1).max(120).optional(),
  })
  .strict();

const FieldsSideSchema = z
  .object({
    kind: z.literal("fields"),
    label: z.string().min(1).max(48),
    badge: z.string().min(1).max(28).optional(),
    tone: ToneSchema.optional(),
    fields: z
      .array(
        z
          .object({
            key: z.string().min(1).max(48),
            value: z.string().min(1).max(140),
            changed: z.boolean().optional(),
            tone: ToneSchema.optional(),
          })
          .strict(),
      )
      .min(1)
      .max(6),
  })
  .strict();

const TextSideSchema = z
  .object({
    kind: z.literal("text"),
    label: z.string().min(1).max(48),
    badge: z.string().min(1).max(28).optional(),
    tone: ToneSchema.optional(),
    text: BodyTextSchema,
    meta: z.string().min(1).max(96).optional(),
  })
  .strict();

const ScreenshotSideSchema = z
  .object({
    kind: z.literal("screenshot"),
    label: z.string().min(1).max(48),
    badge: z.string().min(1).max(28).optional(),
    tone: ToneSchema.optional(),
    fileId: CatalogFileIdSchema,
    alt: z.string().min(1).max(120),
  })
  .strict();

export const BeforeAfterSideSchema = z.discriminatedUnion("kind", [
  WireframeSideSchema,
  FieldsSideSchema,
  TextSideSchema,
  ScreenshotSideSchema,
]);

export const BeforeAfterPropsSchema = z
  .object({
    title: ShortTextSchema.optional(),
    mode: z.enum(["split", "toggle"]).optional(),
    before: BeforeAfterSideSchema,
    after: BeforeAfterSideSchema,
    highlights: z.array(z.string().min(1).max(140)).max(4).optional(),
  })
  .strict();

export const BeforeAfterBlockSchema = BeforeAfterPropsSchema.extend({
  type: z.literal("BeforeAfter"),
}).strict();

// 6. StepTimeline
export const TimelineStepSchema = z
  .object({
    label: z.string().min(1).max(56),
    detail: z.string().min(1).max(140).optional(),
    meta: z.string().min(1).max(36).optional(),
    status: StepStatusSchema,
  })
  .strict();

export const StepTimelinePropsSchema = z
  .object({
    title: ShortTextSchema.optional(),
    steps: z.array(TimelineStepSchema).min(2).max(8),
  })
  .strict();

export const StepTimelineBlockSchema = StepTimelinePropsSchema.extend({
  type: z.literal("StepTimeline"),
}).strict();

// 7. RiskList
export const RiskItemSchema = z
  .object({
    title: z.string().min(1).max(96),
    severity: SeveritySchema,
    reversibility: ReversibilitySchema,
    mitigation: z.string().min(1).max(180),
    ref: z.string().min(1).max(32).optional(),
  })
  .strict();

export const RiskListPropsSchema = z
  .object({
    title: ShortTextSchema.optional(),
    items: z.array(RiskItemSchema).min(1).max(6),
  })
  .strict();

export const RiskListBlockSchema = RiskListPropsSchema.extend({
  type: z.literal("RiskList"),
}).strict();

// 8. EvidenceDrawer
const EvidenceKvSchema = z
  .object({
    kind: z.literal("kv"),
    title: z.string().min(1).max(64).optional(),
    pairs: z
      .array(
        z
          .object({
            key: z.string().min(1).max(48),
            value: z.string().min(1).max(180),
            mono: z.boolean().optional(),
          })
          .strict(),
      )
      .min(1)
      .max(8),
  })
  .strict();

const EvidenceRefsSchema = z
  .object({
    kind: z.literal("refs"),
    title: z.string().min(1).max(64).optional(),
    items: z
      .array(
        z
          .object({
            ref: z.string().min(1).max(36),
            label: z.string().min(1).max(96),
            note: z.string().min(1).max(64).optional(),
            tone: ToneSchema.optional(),
          })
          .strict(),
      )
      .min(1)
      .max(10),
  })
  .strict();

const EvidenceCodeSchema = z
  .object({
    kind: z.literal("code"),
    title: z.string().min(1).max(80).optional(),
    language: z.enum(["sql", "diff", "ts", "rust", "json", "text"]),
    content: z.string().min(1).max(2000),
  })
  .strict();

export const EvidenceItemSchema = z.discriminatedUnion("kind", [
  EvidenceKvSchema,
  EvidenceRefsSchema,
  EvidenceCodeSchema,
]);

export const EvidenceDrawerPropsSchema = z
  .object({
    title: ShortTextSchema,
    summary: z.string().min(1).max(100).optional(),
    defaultOpen: z.boolean().optional(),
    items: z.array(EvidenceItemSchema).min(1).max(6),
  })
  .strict();

export const EvidenceDrawerBlockSchema = EvidenceDrawerPropsSchema.extend({
  type: z.literal("EvidenceDrawer"),
}).strict();

// 9. FileRef
export const FileRefPropsSchema = z
  .object({
    fileId: CatalogFileIdSchema,
    label: z.string().min(1).max(80),
    caption: z.string().min(1).max(160).optional(),
    kind: z.enum(["image", "doc", "diff"]).optional(),
  })
  .strict();

export const FileRefBlockSchema = FileRefPropsSchema.extend({
  type: z.literal("FileRef"),
}).strict();

// 10. ScreenshotCompare
const ScreenshotRefSchema = z
  .object({
    fileId: CatalogFileIdSchema,
    label: z.string().min(1).max(48),
  })
  .strict();

export const ScreenshotComparePropsSchema = z
  .object({
    title: ShortTextSchema.optional(),
    note: z.string().min(1).max(160).optional(),
    before: ScreenshotRefSchema,
    after: ScreenshotRefSchema,
  })
  .strict();

export const ScreenshotCompareBlockSchema = ScreenshotComparePropsSchema.extend({
  type: z.literal("ScreenshotCompare"),
}).strict();

export const ExplainerBlockSchema = z.discriminatedUnion("type", [
  SummaryCalloutBlockSchema,
  MetricStripBlockSchema,
  FlowDiagramBlockSchema,
  OptionMatrixBlockSchema,
  BeforeAfterBlockSchema,
  StepTimelineBlockSchema,
  RiskListBlockSchema,
  EvidenceDrawerBlockSchema,
  FileRefBlockSchema,
  ScreenshotCompareBlockSchema,
]);

export type SummaryCalloutProps = z.infer<typeof SummaryCalloutPropsSchema>;
export type MetricStripProps = z.infer<typeof MetricStripPropsSchema>;
export type FlowNode = z.infer<typeof FlowNodeSchema>;
export type FlowEdge = z.infer<typeof FlowEdgeSchema>;
export type FlowDiagramProps = z.infer<typeof FlowDiagramPropsSchema>;
export type OptionMatrixProps = z.infer<typeof OptionMatrixPropsSchema>;
export type BeforeAfterSide = z.infer<typeof BeforeAfterSideSchema>;
export type BeforeAfterProps = z.infer<typeof BeforeAfterPropsSchema>;
export type StepTimelineProps = z.infer<typeof StepTimelinePropsSchema>;
export type RiskListProps = z.infer<typeof RiskListPropsSchema>;
export type EvidenceItem = z.infer<typeof EvidenceItemSchema>;
export type EvidenceDrawerProps = z.infer<typeof EvidenceDrawerPropsSchema>;
export type FileRefProps = z.infer<typeof FileRefPropsSchema>;
export type ScreenshotCompareProps = z.infer<typeof ScreenshotComparePropsSchema>;
export type ExplainerBlock = z.infer<typeof ExplainerBlockSchema>;
export type ExplainerBlockType = ExplainerBlock["type"];

const BLOCK_SCHEMAS: Record<ExplainerBlockType, z.ZodType<ExplainerBlock>> = {
  SummaryCallout: SummaryCalloutBlockSchema,
  MetricStrip: MetricStripBlockSchema,
  FlowDiagram: FlowDiagramBlockSchema,
  OptionMatrix: OptionMatrixBlockSchema,
  BeforeAfter: BeforeAfterBlockSchema,
  StepTimeline: StepTimelineBlockSchema,
  RiskList: RiskListBlockSchema,
  EvidenceDrawer: EvidenceDrawerBlockSchema,
  FileRef: FileRefBlockSchema,
  ScreenshotCompare: ScreenshotCompareBlockSchema,
};

function isKnownBlockType(value: unknown): value is ExplainerBlockType {
  return typeof value === "string" && Object.prototype.hasOwnProperty.call(BLOCK_SCHEMAS, value);
}

export type ParsedBlockResult =
  | { ok: true; index: number; block: ExplainerBlock }
  | { ok: false; index: number; blockType: string; error: string };

export type ParseExplainerResult =
  | {
      ok: true;
      summary?: string;
      blocks: ParsedBlockResult[];
      validCount: number;
      errorCount: number;
      bytes: number;
      logicalNodes: number;
    }
  | {
      ok: false;
      error: string;
      bytes: number;
    };

function isPlainRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function measureContainerDepth(value: unknown, current = 0, seen = new Set<object>()): number {
  if (value === null || typeof value !== "object") return current;
  if (seen.has(value)) return MAX_EXPLAINER_RAW_DEPTH + 1;
  if (current > MAX_EXPLAINER_RAW_DEPTH) return current;
  seen.add(value);
  const nextDepth = current + 1;
  let max = nextDepth;
  if (Array.isArray(value)) {
    for (const item of value) {
      max = Math.max(max, measureContainerDepth(item, nextDepth, seen));
      if (max > MAX_EXPLAINER_RAW_DEPTH) break;
    }
  } else {
    for (const entry of Object.values(value)) {
      max = Math.max(max, measureContainerDepth(entry, nextDepth, seen));
      if (max > MAX_EXPLAINER_RAW_DEPTH) break;
    }
  }
  seen.delete(value);
  return max;
}

export function countLogicalNodes(blocks: readonly unknown[]): number {
  let count = 0;
  for (const raw of blocks) {
    if (!isPlainRecord(raw)) continue;
    count += 1;
    switch (raw.type) {
      case "MetricStrip":
      case "RiskList":
      case "EvidenceDrawer":
        if (Array.isArray(raw.items)) count += raw.items.length;
        break;
      case "OptionMatrix":
        if (Array.isArray(raw.options)) count += raw.options.length;
        break;
      case "FlowDiagram":
        if (Array.isArray(raw.nodes)) count += raw.nodes.length;
        break;
      case "StepTimeline":
        if (Array.isArray(raw.steps)) count += raw.steps.length;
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

function parseSingleBlock(
  raw: unknown,
  index: number,
  validChoices: ReadonlySet<string>,
): ParsedBlockResult {
  if (!isPlainRecord(raw)) {
    return { ok: false, index, blockType: "unknown", error: `Block #${index + 1} must be an object.` };
  }
  const rawType = raw.type;
  if (!isKnownBlockType(rawType)) {
    const label = typeof rawType === "string" && rawType.trim() ? rawType : "unknown";
    return {
      ok: false,
      index,
      blockType: label,
      error: `Block #${index + 1}: unsupported block type "${label}".`,
    };
  }

  const parsed = BLOCK_SCHEMAS[rawType].safeParse(raw);
  if (!parsed.success) {
    return {
      ok: false,
      index,
      blockType: rawType,
      error: `${rawType} #${index + 1}: ${formatZodError(parsed.error)}`,
    };
  }

  const block = parsed.data;
  if (block.type === "OptionMatrix" && validChoices.size > 0) {
    for (const option of block.options) {
      if (
        option.choiceKey &&
        option.choiceKey !== MANUAL_CHOICE_KEY &&
        !validChoices.has(option.choiceKey)
      ) {
        return {
          ok: false,
          index,
          blockType: rawType,
          error: `OptionMatrix #${index + 1}: choiceKey "${option.choiceKey}" does not match any question choice.`,
        };
      }
    }
  }

  if (block.type === "FlowDiagram") {
    const ids = new Set<string>();
    for (const node of block.nodes) {
      if (ids.has(node.id)) {
        return {
          ok: false,
          index,
          blockType: rawType,
          error: `FlowDiagram #${index + 1}: duplicate node id "${node.id}".`,
        };
      }
      ids.add(node.id);
    }
  }

  return { ok: true, index, block };
}

export function parseExplainer(
  raw: unknown,
  validChoiceKeys?: Iterable<string>,
): ParseExplainerResult {
  if (!isPlainRecord(raw)) {
    return { ok: false, error: "Explainer payload must be a JSON object.", bytes: 0 };
  }

  const rawDepth = measureContainerDepth(raw);
  if (rawDepth > MAX_EXPLAINER_RAW_DEPTH) {
    return {
      ok: false,
      error: `Explainer nesting depth exceeds maximum supported limit.`,
      bytes: 0,
    };
  }

  let serialized: string;
  try {
    serialized = JSON.stringify(raw);
  } catch {
    return { ok: false, error: "Explainer payload could not be serialized.", bytes: 0 };
  }

  const bytes = new TextEncoder().encode(serialized).length;
  if (bytes > MAX_EXPLAINER_BYTES) {
    return {
      ok: false,
      error: `Explainer payload exceeds 24 KB limit (${(bytes / 1024).toFixed(1)} KB).`,
      bytes,
    };
  }

  if (raw.schema !== EXPLAINER_SCHEMA_VERSION) {
    return {
      ok: false,
      error: `Unsupported explainer schema "${String(raw.schema ?? "")}". Expected "${EXPLAINER_SCHEMA_VERSION}".`,
      bytes,
    };
  }

  let summary: string | undefined;
  if (raw.summary !== undefined) {
    const parsedSummary = z.string().min(1).max(220).safeParse(raw.summary);
    if (!parsedSummary.success) {
      return {
        ok: false,
        error: `Invalid explainer summary: ${formatZodError(parsedSummary.error)}`,
        bytes,
      };
    }
    summary = parsedSummary.data;
  }

  if (!Array.isArray(raw.blocks) || raw.blocks.length === 0) {
    return {
      ok: false,
      error: "Explainer `blocks` must be a non-empty array (1–8 blocks).",
      bytes,
    };
  }

  if (raw.blocks.length > MAX_EXPLAINER_BLOCKS) {
    return {
      ok: false,
      error: `Explainer has ${raw.blocks.length} blocks, exceeding the limit of ${MAX_EXPLAINER_BLOCKS}.`,
      bytes,
    };
  }

  const logicalNodes = countLogicalNodes(raw.blocks);
  if (logicalNodes > MAX_EXPLAINER_NODES) {
    return {
      ok: false,
      error: `Explainer node count (${logicalNodes}) exceeds maximum of ${MAX_EXPLAINER_NODES}.`,
      bytes,
    };
  }

  const validChoices = new Set(validChoiceKeys ?? []);
  const blocks = raw.blocks.map((block, index) => parseSingleBlock(block, index, validChoices));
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
  };
}

export function compileExplainerToSpec(parsed: Extract<ParseExplainerResult, { ok: true }>): Spec {
  const childIds: string[] = [];
  const elements: Spec["elements"] = {};

  for (const item of parsed.blocks) {
    const id = `block-${item.index}`;
    childIds.push(id);
    if (!item.ok) {
      elements[id] = {
        type: "BlockFallback",
        props: {
          blockType: item.blockType,
          error: item.error,
        },
      };
      continue;
    }

    const { type, ...props } = item.block;
    elements[id] = {
      type,
      props,
    };
  }

  elements["explainer-root"] = {
    type: "ExplainerRoot",
    props: {
      summary: parsed.summary ?? "",
    },
    children: childIds,
  };

  return {
    root: "explainer-root",
    elements,
  };
}

// ============================================================================
// Deterministic Inline SVG DAG Layout (Kahn Longest-Path + Cycle-Safe Fallback)
// ============================================================================

export type FlowNodeLayout = {
  node: FlowNode;
  layer: number;
  x: number;
  y: number;
  width: number;
  height: number;
};

export type FlowEdgeLayout = {
  edge: FlowEdge;
  path: string;
  labelX: number;
  labelY: number;
  isBackEdge: boolean;
};

export type FlowDiagramLayout = {
  direction: "LR" | "TB";
  width: number;
  height: number;
  nodeWidth: number;
  nodeHeight: number;
  nodes: FlowNodeLayout[];
  edges: FlowEdgeLayout[];
  hasCycle: boolean;
};

export function layoutFlowDiagram(
  nodes: readonly FlowNode[],
  edges: readonly FlowEdge[],
  direction: "LR" | "TB" = "LR",
): FlowDiagramLayout {
  const nodeWidth = direction === "TB" ? 184 : 168;
  const nodeHeight = direction === "TB" ? 58 : 64;
  const padX = 18;
  const padY = 18;

  if (nodes.length === 0) {
    return {
      direction,
      width: padX * 2,
      height: padY * 2,
      nodeWidth,
      nodeHeight,
      nodes: [],
      edges: [],
      hasCycle: false,
    };
  }

  const orderIndex = new Map<string, number>();
  const nodesById = new Map<string, FlowNode>();
  const inDegree = new Map<string, number>();
  const outgoing = new Map<string, string[]>();
  const incoming = new Map<string, string[]>();

  nodes.forEach((node, idx) => {
    orderIndex.set(node.id, idx);
    nodesById.set(node.id, node);
    inDegree.set(node.id, 0);
    outgoing.set(node.id, []);
    incoming.set(node.id, []);
  });

  const validEdges: FlowEdge[] = [];
  let hasSelfLoop = false;
  for (const edge of edges) {
    if (!nodesById.has(edge.from) || !nodesById.has(edge.to)) continue;
    validEdges.push(edge);
    if (edge.from === edge.to) {
      hasSelfLoop = true;
      continue;
    }
    outgoing.get(edge.from)!.push(edge.to);
    incoming.get(edge.to)!.push(edge.from);
    inDegree.set(edge.to, (inDegree.get(edge.to) ?? 0) + 1);
  }

  const rank = new Map<string, number>();
  const visited = new Set<string>();
  const queue: string[] = [];

  for (const node of nodes) {
    rank.set(node.id, 0);
    if ((inDegree.get(node.id) ?? 0) === 0) {
      queue.push(node.id);
    }
  }

  while (queue.length > 0) {
    const current = queue.shift()!;
    if (visited.has(current)) continue;
    visited.add(current);
    const currentRank = rank.get(current) ?? 0;
    for (const next of outgoing.get(current) ?? []) {
      const nextRank = rank.get(next) ?? 0;
      if (currentRank + 1 > nextRank) {
        rank.set(next, currentRank + 1);
      }
      const nextIn = (inDegree.get(next) ?? 1) - 1;
      inDegree.set(next, nextIn);
      if (nextIn === 0 && !visited.has(next)) {
        queue.push(next);
      }
    }
  }

  const hasCycle = hasSelfLoop || visited.size < nodes.length;
  if (visited.size < nodes.length) {
    // Deterministic cycle-safe fallback: peel remaining nodes by minimum remaining in-degree,
    // breaking ties by original declaration order, placing each after its already-placed parents.
    const remaining = new Set<string>(nodes.filter((n) => !visited.has(n.id)).map((n) => n.id));
    while (remaining.size > 0) {
      let bestId = "";
      let bestDeg = Number.POSITIVE_INFINITY;
      let bestOrder = Number.POSITIVE_INFINITY;
      for (const id of remaining) {
        const deg = inDegree.get(id) ?? 0;
        const ord = orderIndex.get(id) ?? 0;
        if (deg < bestDeg || (deg === bestDeg && ord < bestOrder)) {
          bestDeg = deg;
          bestOrder = ord;
          bestId = id;
        }
      }
      remaining.delete(bestId);
      visited.add(bestId);

      let placedRank = rank.get(bestId) ?? 0;
      for (const parent of incoming.get(bestId) ?? []) {
        if (visited.has(parent) && parent !== bestId) {
          placedRank = Math.max(placedRank, (rank.get(parent) ?? 0) + 1);
        }
      }
      rank.set(bestId, placedRank);

      for (const next of outgoing.get(bestId) ?? []) {
        if (!remaining.has(next)) continue;
        rank.set(next, Math.max(rank.get(next) ?? 0, placedRank + 1));
        inDegree.set(next, Math.max(0, (inDegree.get(next) ?? 1) - 1));
      }
    }
  }

  // Group into compact sequential layers
  const rawLayers = new Map<number, FlowNode[]>();
  for (const node of nodes) {
    const layerIdx = rank.get(node.id) ?? 0;
    const bucket = rawLayers.get(layerIdx) ?? [];
    bucket.push(node);
    rawLayers.set(layerIdx, bucket);
  }
  const sortedLayerKeys = [...rawLayers.keys()].sort((a, b) => a - b);
  const layers = sortedLayerKeys.map((key) => rawLayers.get(key)!);

  const layoutNodes: FlowNodeLayout[] = [];
  const posById = new Map<string, FlowNodeLayout>();

  let width: number;
  let height: number;

  if (direction === "LR") {
    const colGap = 56;
    const rowGap = 20;
    const maxRows = Math.max(1, ...layers.map((l) => l.length));
    width = padX * 2 + layers.length * nodeWidth + Math.max(0, layers.length - 1) * colGap;
    height = padY * 2 + maxRows * nodeHeight + Math.max(0, maxRows - 1) * rowGap;

    layers.forEach((layer, colIdx) => {
      const colH = layer.length * nodeHeight + Math.max(0, layer.length - 1) * rowGap;
      const startY = (height - colH) / 2;
      layer.forEach((node, rowIdx) => {
        const placed: FlowNodeLayout = {
          node,
          layer: colIdx,
          x: padX + colIdx * (nodeWidth + colGap),
          y: startY + rowIdx * (nodeHeight + rowGap),
          width: nodeWidth,
          height: nodeHeight,
        };
        layoutNodes.push(placed);
        posById.set(node.id, placed);
      });
    });
  } else {
    const colGap = 24;
    const rowGap = 48;
    const maxCols = Math.max(1, ...layers.map((l) => l.length));
    width = padX * 2 + maxCols * nodeWidth + Math.max(0, maxCols - 1) * colGap;
    height = padY * 2 + layers.length * nodeHeight + Math.max(0, layers.length - 1) * rowGap;

    layers.forEach((layer, rowIdx) => {
      const rowW = layer.length * nodeWidth + Math.max(0, layer.length - 1) * colGap;
      const startX = (width - rowW) / 2;
      layer.forEach((node, colIdx) => {
        const placed: FlowNodeLayout = {
          node,
          layer: rowIdx,
          x: startX + colIdx * (nodeWidth + colGap),
          y: padY + rowIdx * (nodeHeight + rowGap),
          width: nodeWidth,
          height: nodeHeight,
        };
        layoutNodes.push(placed);
        posById.set(node.id, placed);
      });
    });
  }

  let extraBottom = 0;
  let extraRight = 0;

  const layoutEdges: FlowEdgeLayout[] = [];
  for (const edge of validEdges) {
    const from = posById.get(edge.from);
    const to = posById.get(edge.to);
    if (!from || !to) continue;

    const isBackEdge = to.layer <= from.layer;

    if (direction === "LR") {
      if (!isBackEdge) {
        const x1 = from.x + from.width;
        const y1 = from.y + from.height / 2;
        const x2 = to.x - 2;
        const y2 = to.y + to.height / 2;
        const mx = (x1 + x2) / 2;
        layoutEdges.push({
          edge,
          path: `M ${x1} ${y1} C ${mx} ${y1}, ${mx} ${y2}, ${x2} ${y2}`,
          labelX: mx,
          labelY: (y1 + y2) / 2,
          isBackEdge: false,
        });
      } else {
        // Loop cleanly below the nodes for cyclic / same-layer edges
        const isSelf = edge.from === edge.to;
        const x1 = isSelf ? from.x + from.width * 0.72 : from.x + from.width / 2;
        const y1 = from.y + from.height;
        const x2 = isSelf ? to.x + to.width * 0.28 : to.x + to.width / 2;
        const y2 = to.y + to.height + 2;
        const arcY = Math.max(y1, y2) + 34;
        extraBottom = Math.max(extraBottom, arcY + 14 - height);
        layoutEdges.push({
          edge,
          path: `M ${x1} ${y1} C ${x1} ${arcY}, ${x2} ${arcY}, ${x2} ${y2}`,
          labelX: (x1 + x2) / 2,
          labelY: arcY - 6,
          isBackEdge: true,
        });
      }
    } else {
      if (!isBackEdge) {
        const x1 = from.x + from.width / 2;
        const y1 = from.y + from.height;
        const x2 = to.x + to.width / 2;
        const y2 = to.y - 2;
        const my = (y1 + y2) / 2;
        layoutEdges.push({
          edge,
          path: `M ${x1} ${y1} C ${x1} ${my}, ${x2} ${my}, ${x2} ${y2}`,
          labelX: (x1 + x2) / 2,
          labelY: my,
          isBackEdge: false,
        });
      } else {
        const isSelf = edge.from === edge.to;
        const x1 = from.x + from.width;
        const y1 = isSelf ? from.y + from.height * 0.72 : from.y + from.height / 2;
        const x2 = to.x + to.width + 2;
        const y2 = isSelf ? to.y + to.height * 0.28 : to.y + to.height / 2;
        const arcX = Math.max(x1, x2) + 36;
        extraRight = Math.max(extraRight, arcX + 16 - width);
        layoutEdges.push({
          edge,
          path: `M ${x1} ${y1} C ${arcX} ${y1}, ${arcX} ${y2}, ${x2} ${y2}`,
          labelX: arcX - 4,
          labelY: (y1 + y2) / 2,
          isBackEdge: true,
        });
      }
    }
  }

  return {
    direction,
    width: width + extraRight,
    height: height + extraBottom,
    nodeWidth,
    nodeHeight,
    nodes: layoutNodes,
    edges: layoutEdges,
    hasCycle,
  };
}
