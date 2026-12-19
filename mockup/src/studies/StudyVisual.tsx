import { createContext, useContext, useId, useMemo, useState, type KeyboardEvent, type ReactNode } from "react";
import { defineCatalog } from "@json-render/core";
import { schema } from "@json-render/react/schema";
import { JSONUIProvider, Renderer, defineRegistry, useActions } from "@json-render/react";
import { z } from "zod";
import { AlertTriangle, CheckCircle2, HelpCircle, PlusCircle, RotateCcw, XCircle } from "lucide-react";
import { Button } from "@/components/ui/button";
import "@/questions/questions.css";
import "./studies.css";
import {
  BeforeAfterPropsSchema,
  EvidenceDrawerPropsSchema,
  FileRefPropsSchema,
  FlowDiagramPropsSchema,
  MetricStripPropsSchema,
  OptionMatrixPropsSchema,
  RiskListPropsSchema,
  ScreenshotComparePropsSchema,
  SeveritySchema,
  StepTimelinePropsSchema,
  SummaryCalloutPropsSchema,
  ToneSchema,
} from "@/questions/explainer";
import {
  BeforeAfterView,
  BlockFallbackView,
  EvidenceDrawerView,
  ExplainerRuntimeContext,
  FileRefView,
  FlowDiagramView,
  MetricStripView,
  OptionMatrixView,
  RichText,
  RiskListView,
  ScreenshotCompareView,
  StepTimelineView,
  SummaryCalloutView,
} from "@/questions/ExplainerPrimitives";
import type { Catalog } from "@/questions/state";
import {
  ArchEdgeKindSchema,
  ArchLayerSchema,
  ArchToneSchema,
  FINDING_SEVERITIES,
  FINDING_SEVERITY_META,
  FINDING_STATUS_META,
  FindingCardsPropsSchema,
  PhaseStatusSchema,
  STUDY_VISUAL_SCHEMA,
  compileStudyVisualToSpec,
  computeFindingsRollup,
  formatFindingRollup,
  layoutArchitectureDiagram,
  parseStudyVisual,
  sortFindingsBySeverity,
  type ArchEdgeKind,
  type ArchTone,
  type ArchitectureDiagramProps,
  type BenchmarkCompareProps,
  type FindingAction,
  type FindingCardsProps,
  type FindingSeverity,
  type ParseStudyVisualResult,
  type PhaseRoadmapProps,
  type StudyFinding,
} from "@/lib/studies";

export type StudyNavigate = (
  page: "overview" | "summary" | "questions" | "work" | "releases" | "studies" | "files" | "requests" | "messages" | "operations",
  filter?: string,
) => void;

export type StudyVisualRuntime = {
  studyId: string;
  findings: StudyFinding[];
  busyFindingCode: string | null;
  canMutate: boolean;
  onFindingAction?: (code: string, action: FindingAction, note?: string) => Promise<void> | void;
  go?: StudyNavigate;
};

const defaultStudyRuntime: StudyVisualRuntime = {
  studyId: "",
  findings: [],
  busyFindingCode: null,
  canMutate: false,
};

export const StudyVisualRuntimeContext = createContext<StudyVisualRuntime>(defaultStudyRuntime);

// ============================================================================
// Normalized Catalog Schemas for @json-render/react
// ============================================================================

const NormalizedArchNodeSchema = z.object({
  id: z.string(),
  label: z.string(),
  sublabel: z.string().optional(),
  badge: z.string().optional(),
  layer: z.union([z.string(), z.number()]).optional(),
  tone: ArchToneSchema.optional(),
  x: z.number().optional(),
  y: z.number().optional(),
  w: z.number().optional(),
  h: z.number().optional(),
  owner: z.string().optional(),
  files: z.array(z.string()),
  invariant: z.string().optional(),
  deps: z.array(z.string()),
});

const NormalizedArchitectureDiagramSchema = z.object({
  title: z.string().optional(),
  defaultSelectedId: z.string().optional(),
  layers: z.array(ArchLayerSchema),
  nodes: z.array(NormalizedArchNodeSchema),
  edges: z.array(
    z.object({
      from: z.string(),
      to: z.string(),
      label: z.string().optional(),
      kind: ArchEdgeKindSchema.optional(),
    }),
  ),
});

const NormalizedBenchmarkCompareSchema = z.object({
  title: z.string().optional(),
  unit: z.string().optional(),
  items: z.array(
    z.object({
      label: z.string(),
      unit: z.string().optional(),
      beforePct: z.number(),
      afterPct: z.number(),
      beforeLabel: z.string(),
      afterLabel: z.string(),
      delta: z.string(),
      tone: ToneSchema,
      note: z.string().optional(),
    }),
  ),
});

const NormalizedPhaseRoadmapSchema = z.object({
  title: z.string().optional(),
  phases: z.array(
    z.object({
      phaseLabel: z.string(),
      title: z.string(),
      summary: z.string().optional(),
      status: PhaseStatusSchema,
      risk: SeveritySchema,
      ownedFiles: z.array(z.string()),
      verificationGate: z.string().optional(),
    }),
  ),
});

const FindingActionParamsSchema = z.object({
  code: z.string().min(1),
  action: z.enum(["accept_create_task", "ask_question", "wontfix", "fixed", "reopen"]),
  note: z.string().optional(),
});

// ============================================================================
// 4 Study/Plan GenUI Primitive Views
// ============================================================================

const ARCH_TONE_PALETTE: Record<ArchTone, { fill: string; stroke: string; ink: string }> = {
  good: { fill: "var(--progress-soft)", stroke: "var(--progress)", ink: "var(--progress-ink)" },
  warn: { fill: "var(--attention-soft)", stroke: "var(--attention)", ink: "var(--attention-ink)" },
  risk: { fill: "var(--exception-soft)", stroke: "var(--exception)", ink: "var(--exception-ink)" },
  blocked: { fill: "var(--blocked-soft)", stroke: "var(--blocked)", ink: "var(--blocked-ink)" },
  brand: { fill: "var(--accent)", stroke: "var(--st-brand)", ink: "var(--st-tint)" },
  info: { fill: "var(--accent)", stroke: "var(--st-brand)", ink: "var(--st-tint)" },
  neutral: { fill: "var(--background)", stroke: "var(--st-border-strong)", ink: "var(--muted-foreground)" },
};

function archEdgeStyle(kind: ArchEdgeKind | undefined, markerIds: Record<ArchEdgeKind, string>) {
  switch (kind) {
    case "blocked":
    case "forbidden":
      return { stroke: "var(--exception)", dash: "4 3", width: 1.7, marker: markerIds.forbidden };
    case "conditional":
      return { stroke: "var(--blocked)", dash: "5 3", width: 1.5, marker: markerIds.conditional };
    case "merge":
      return { stroke: "var(--progress)", dash: undefined, width: 1.8, marker: markerIds.merge };
    default:
      return { stroke: "var(--muted-foreground)", dash: undefined, width: 1.6, marker: markerIds.normal };
  }
}

export function ArchitectureDiagramView({ props }: { props: ArchitectureDiagramProps }) {
  const uid = useId().replace(/:/g, "");
  const layout = useMemo(() => layoutArchitectureDiagram(props), [props]);

  const initialNodeId = useMemo(() => {
    if (props.defaultSelectedId && props.nodes.some((n) => n.id === props.defaultSelectedId)) {
      return props.defaultSelectedId;
    }
    return props.nodes[0]?.id ?? "";
  }, [props.defaultSelectedId, props.nodes]);

  const [selectedId, setSelectedId] = useState(initialNodeId);
  const activeNode = props.nodes.find((n) => n.id === selectedId) ?? props.nodes[0];

  const markerIds: Record<ArchEdgeKind, string> = {
    normal: `arch-arr-norm-${uid}`,
    blocked: `arch-arr-forb-${uid}`,
    forbidden: `arch-arr-forb-${uid}`,
    conditional: `arch-arr-cond-${uid}`,
    merge: `arch-arr-merge-${uid}`,
  };

  const handleNodeKeyDown = (nodeId: string) => (event: KeyboardEvent<SVGGElement>) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      setSelectedId(nodeId);
    }
  };

  return (
    <div className="space-y-3" data-study-block="ArchitectureDiagram">
      <div className="st-arch-svg-wrap">
        <svg
          viewBox={`0 0 ${layout.width} ${layout.height}`}
          width="100%"
          style={{
            minWidth: Math.min(layout.width, 620),
            maxWidth: layout.width,
            height: "auto",
            display: "block",
            margin: "0 auto",
          }}
          role="img"
          aria-label={props.title || "System architecture diagram"}
        >
          <defs>
            <marker id={markerIds.normal} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--muted-foreground)" />
            </marker>
            <marker id={markerIds.forbidden} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--exception)" />
            </marker>
            <marker id={markerIds.conditional} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--blocked)" />
            </marker>
            <marker id={markerIds.merge} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--progress)" />
            </marker>
          </defs>

          {layout.layerBands.map((band, idx) => (
            <g key={`band-${idx}`}>
              <rect
                x={band.x}
                y={8}
                width={band.w}
                height={layout.height - 16}
                rx={10}
                fill="var(--background)"
                fillOpacity={0.45}
                stroke="var(--border)"
                strokeDasharray="4 3"
              />
              <text
                x={band.x + band.w / 2}
                y={26}
                textAnchor="middle"
                fontSize="10"
                fontWeight="700"
                letterSpacing="0.06em"
                fill="var(--muted-foreground)"
              >
                {band.label.toUpperCase()}
              </text>
            </g>
          ))}

          {layout.edges.map((placedEdge, idx) => {
            const st = archEdgeStyle(placedEdge.edge.kind, markerIds);
            const label = placedEdge.edge.label;
            const pillW = label ? Math.max(50, label.length * 6.2 + 12) : 0;
            return (
              <g key={`${placedEdge.edge.from}-${placedEdge.edge.to}-${idx}`}>
                <path
                  d={placedEdge.path}
                  fill="none"
                  stroke={st.stroke}
                  strokeWidth={st.width}
                  strokeDasharray={st.dash}
                  markerEnd={`url(#${st.marker})`}
                />
                {label ? (
                  <>
                    <rect
                      x={placedEdge.labelX - pillW / 2}
                      y={placedEdge.labelY - 9}
                      width={pillW}
                      height={18}
                      rx={4}
                      fill="var(--background)"
                      stroke="var(--border)"
                      strokeWidth={1}
                    />
                    <text
                      x={placedEdge.labelX}
                      y={placedEdge.labelY + 3}
                      textAnchor="middle"
                      fontSize="9.5"
                      fontWeight="650"
                      fill="var(--muted-foreground)"
                    >
                      {label}
                    </text>
                  </>
                ) : null}
              </g>
            );
          })}

          {layout.nodes.map((placed) => {
            const { node } = placed;
            const pal = ARCH_TONE_PALETTE[node.tone ?? "neutral"];
            const isSel = activeNode?.id === node.id;
            return (
              <g
                key={node.id}
                className="st-arch-node"
                role="button"
                tabIndex={0}
                aria-label={`${node.label}${node.sublabel ? `, ${node.sublabel}` : ""}`}
                aria-pressed={isSel}
                data-arch-node={node.id}
                onClick={() => setSelectedId(node.id)}
                onKeyDown={handleNodeKeyDown(node.id)}
              >
                <rect
                  x={placed.x}
                  y={placed.y}
                  width={placed.w}
                  height={placed.h}
                  rx={10}
                  fill={pal.fill}
                  stroke={isSel ? "var(--st-brand)" : pal.stroke}
                  strokeWidth={isSel ? 2.6 : 1.5}
                />
                {node.badge ? (
                  <text
                    x={placed.x + 11}
                    y={placed.y + 18}
                    fontSize="9.5"
                    fontWeight="700"
                    letterSpacing="0.04em"
                    fill={pal.ink}
                  >
                    {node.badge}
                  </text>
                ) : null}
                <text
                  x={placed.x + 11}
                  y={placed.y + (node.badge ? 37 : 30)}
                  fontSize="12.5"
                  fontWeight="650"
                  fill="var(--foreground)"
                >
                  {node.label}
                </text>
                {node.sublabel ? (
                  <text x={placed.x + 11} y={placed.y + (node.badge ? 53 : 48)} fontSize="10.2" fill="var(--muted-foreground)">
                    {node.sublabel}
                  </text>
                ) : null}
              </g>
            );
          })}
        </svg>
      </div>

      {activeNode ? (
        <div className="st-arch-inspector" data-inspected-arch-node={activeNode.id}>
          <div className="st-arch-inspector-top">
            <span className="st-arch-inspector-title">
              {activeNode.label}
              {activeNode.sublabel ? (
                <span className="font-normal text-muted-foreground"> — {activeNode.sublabel}</span>
              ) : null}
            </span>
            {activeNode.badge ? <span className="st-badge st-b-brand">{activeNode.badge}</span> : null}
          </div>
          <div className="st-arch-facts">
            <div>
              <div className="st-arch-fact-k">Decision Owner</div>
              <div className="st-arch-fact-v">{activeNode.owner || "Unassigned"}</div>
            </div>
            <div>
              <div className="st-arch-fact-k">Owned Files</div>
              <div className="st-arch-fact-v">
                {activeNode.files.length ? (
                  <div className="flex flex-wrap gap-1">
                    {activeNode.files.map((file, idx) => (
                      <span key={`${file}-${idx}`} className="st-ref-pill">
                        {file}
                      </span>
                    ))}
                  </div>
                ) : (
                  <span className="text-muted-foreground">—</span>
                )}
              </div>
            </div>
            <div>
              <div className="st-arch-fact-k">Allowed Dependencies</div>
              <div className="st-arch-fact-v">
                {activeNode.deps.length ? activeNode.deps.join(" · ") : <span className="text-muted-foreground">None declared</span>}
              </div>
            </div>
          </div>
          {activeNode.invariant ? (
            <div className="st-arch-invariant">
              <strong style={{ color: "var(--st-tint)" }}>Hard Invariant: </strong>
              <RichText text={activeNode.invariant} />
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

export function BenchmarkCompareView({ props }: { props: BenchmarkCompareProps }) {
  return (
    <div className="st-bench-list" data-study-block="BenchmarkCompare">
      {props.items.map((item, idx) => {
        const deltaBadgeClass =
          item.tone === "risk"
            ? "st-b-exception"
            : item.tone === "warn"
              ? "st-b-attention"
              : item.tone === "neutral"
                ? "st-b-neutral"
                : "st-b-progress";
        const afterFillClass =
          item.tone === "risk" ? "tone-risk" : item.tone === "warn" ? "tone-warn" : "";
        const afterColor =
          item.tone === "risk"
            ? "var(--exception-ink)"
            : item.tone === "warn"
              ? "var(--attention-ink)"
              : "var(--progress-ink)";

        return (
          <div key={`${item.label}-${idx}`} className="st-bench-item">
            <div className="st-bench-row-head">
              <div className="flex flex-wrap items-center gap-2">
                <span className="st-bench-name">{item.label}</span>
                {item.unit ? <span className="st-badge st-b-neutral">{item.unit}</span> : null}
              </div>
              <span className={`st-badge ${deltaBadgeClass} tabular`}>{item.delta}</span>
            </div>
            <div className="st-bench-bars">
              <div className="st-bench-bar-row">
                <span className="st-bench-bar-tag">Before</span>
                <div className="st-bench-track">
                  <div className="st-bench-fill-before" style={{ width: `${Math.max(4, item.beforePct)}%` }} />
                </div>
                <span className="st-bench-val text-muted-foreground">{item.beforeLabel}</span>
              </div>
              <div className="st-bench-bar-row">
                <span className="st-bench-bar-tag" style={{ color: afterColor }}>
                  After
                </span>
                <div className="st-bench-track">
                  <div
                    className={`st-bench-fill-after ${afterFillClass}`}
                    style={{ width: `${Math.max(4, item.afterPct)}%` }}
                  />
                </div>
                <span className="st-bench-val" style={{ color: afterColor }}>
                  {item.afterLabel}
                </span>
              </div>
            </div>
            {item.note ? <p className="m-0 text-xs text-muted-foreground">{item.note}</p> : null}
          </div>
        );
      })}
    </div>
  );
}

const PHASE_STATUS_BADGE: Record<PhaseRoadmapProps["phases"][number]["status"], { label: string; cls: string }> = {
  planned: { label: "Planned", cls: "st-b-neutral" },
  ready: { label: "Ready", cls: "st-b-brand" },
  in_progress: { label: "In progress", cls: "st-b-blocked" },
  done: { label: "Done", cls: "st-b-progress" },
  blocked: { label: "Blocked", cls: "st-b-exception" },
};

export function PhaseRoadmapView({ props }: { props: PhaseRoadmapProps }) {
  return (
    <div className="st-roadmap-list" data-study-block="PhaseRoadmap">
      {props.phases.map((phase, idx) => {
        const statusMeta = PHASE_STATUS_BADGE[phase.status] ?? PHASE_STATUS_BADGE.planned;
        const riskCls =
          phase.risk === "critical" || phase.risk === "high"
            ? "st-b-exception"
            : phase.risk === "medium"
              ? "st-b-attention"
              : "st-b-progress";
        return (
          <div key={`${phase.phaseLabel}-${idx}`} className="st-phase-card">
            <div className="st-phase-num">{phase.phaseLabel}</div>
            <div className="st-phase-body">
              <div className="st-phase-head">
                <h3 className="st-phase-title">{phase.title}</h3>
                <span className={`st-badge ${riskCls}`}>{phase.risk} risk</span>
                <span className={`st-badge ${statusMeta.cls}`}>{statusMeta.label}</span>
              </div>
              {phase.summary ? (
                <p className="st-phase-desc">
                  <RichText text={phase.summary} />
                </p>
              ) : null}
              {phase.ownedFiles.length > 0 ? (
                <div className="st-phase-meta">
                  {phase.ownedFiles.map((file, fIdx) => (
                    <span key={`${file}-${fIdx}`} className="st-ref-pill">
                      {file}
                    </span>
                  ))}
                </div>
              ) : null}
              {phase.verificationGate ? (
                <div className="st-phase-gate">
                  <strong>Verification gate: </strong>
                  <RichText text={phase.verificationGate} />
                </div>
              ) : null}
            </div>
          </div>
        );
      })}
    </div>
  );
}

export function FindingCardsView({ props }: { props: FindingCardsProps }) {
  const { findings, busyFindingCode, canMutate, onFindingAction, go } = useContext(StudyVisualRuntimeContext);
  const { execute } = useActions();
  const [sevFilter, setSevFilter] = useState<"all" | FindingSeverity>(props.filterSeverity ?? "all");

  const scopedFindings = useMemo(() => {
    let list = findings;
    if (props.codes?.length) {
      const allowed = new Set(props.codes);
      list = list.filter((f) => allowed.has(f.code));
    }
    if (props.showResolved === false) {
      list = list.filter((f) => f.status !== "fixed" && f.status !== "wontfix");
    }
    return sortFindingsBySeverity(list);
  }, [findings, props.codes, props.showResolved]);

  const rollup = useMemo(() => computeFindingsRollup(scopedFindings), [scopedFindings]);

  const visibleFindings = useMemo(
    () => (sevFilter === "all" ? scopedFindings : scopedFindings.filter((f) => f.severity === sevFilter)),
    [scopedFindings, sevFilter],
  );

  const triggerAction = (code: string, action: FindingAction) => {
    if (onFindingAction) {
      void execute({ action: "findingAction", params: { code, action } });
    }
  };

  if (scopedFindings.length === 0) {
    return (
      <div className="rounded-lg border border-dashed p-5 text-center text-xs text-muted-foreground" data-study-block="FindingCards">
        {props.emptyMessage || "No findings recorded for this study yet."}
      </div>
    );
  }

  return (
    <div className="space-y-3" data-study-block="FindingCards">
      <div className="st-findings-toolbar">
        <div className="flex flex-wrap gap-1.5" role="group" aria-label="Filter findings by severity">
          <button
            type="button"
            className="st-chip"
            aria-pressed={sevFilter === "all"}
            onClick={() => setSevFilter("all")}
          >
            All ({scopedFindings.length})
          </button>
          {FINDING_SEVERITIES.map((sv) => {
            const count = scopedFindings.filter((f) => f.severity === sv).length;
            if (count === 0) return null;
            return (
              <button
                key={sv}
                type="button"
                className="st-chip"
                aria-pressed={sevFilter === sv}
                onClick={() => setSevFilter(sv)}
              >
                {FINDING_SEVERITY_META[sv].label} ({count})
              </button>
            );
          })}
        </div>

        <div className="st-progress-cluster">
          <div className="st-meter-track" aria-hidden>
            <div
              className={`st-meter-fill ${rollup.openCritical > 0 ? "has-crit" : ""}`}
              style={{ width: `${rollup.pct}%` }}
            />
          </div>
          <span className="st-meter-text">{formatFindingRollup(rollup)}</span>
        </div>
      </div>

      <div className="st-finding-list">
        {visibleFindings.map((finding) => {
          const sevMeta = FINDING_SEVERITY_META[finding.severity] ?? FINDING_SEVERITY_META.info;
          const stMeta = FINDING_STATUS_META[finding.status] ?? FINDING_STATUS_META.open;
          const isResolved = finding.status === "fixed" || finding.status === "wontfix";
          const isBusy = busyFindingCode === finding.code;

          return (
            <article key={finding.code} className="st-finding-card" data-finding-code={finding.code}>
              <div className="st-finding-head">
                <span className="st-study-id">{finding.code}</span>
                <span className={`st-badge st-b-${sevMeta.badgeTone}`}>{sevMeta.label}</span>
                <span className={`st-badge st-b-${stMeta.badgeTone}`}>{stMeta.label}</span>

                {finding.linked_task_id ? (
                  go ? (
                    <button
                      type="button"
                      className="st-ref-pill"
                      onClick={() => go("work", finding.linked_task_id)}
                      title={`Open ${finding.linked_task_id} in Work`}
                    >
                      {finding.linked_task_id}
                    </button>
                  ) : (
                    <span className="st-ref-pill">{finding.linked_task_id}</span>
                  )
                ) : null}

                {finding.linked_pr ? (
                  go ? (
                    <button
                      type="button"
                      className="st-ref-pill"
                      onClick={() => go("releases", String(finding.linked_pr))}
                      title={`Open PR #${finding.linked_pr} in Releases`}
                    >
                      #{finding.linked_pr}
                    </button>
                  ) : (
                    <span className="st-ref-pill">#{finding.linked_pr}</span>
                  )
                ) : null}

                {finding.linked_question_ref ? (
                  go ? (
                    <button
                      type="button"
                      className="st-badge st-b-attention cursor-pointer"
                      onClick={() => go("questions", finding.linked_question_ref)}
                      title={`Open Question ${finding.linked_question_ref}`}
                    >
                      OQ {finding.linked_question_ref}
                    </button>
                  ) : (
                    <span className="st-badge st-b-attention">OQ {finding.linked_question_ref}</span>
                  )
                ) : null}
              </div>

              <h3 className="st-finding-title">
                <RichText text={finding.title} />
              </h3>

              {(finding.evidence || finding.proposed_fix) ? (
                <dl className="st-finding-dl">
                  {finding.evidence ? (
                    <>
                      <dt>Evidence</dt>
                      <dd>
                        <RichText text={finding.evidence} />
                      </dd>
                    </>
                  ) : null}
                  {finding.proposed_fix ? (
                    <>
                      <dt>Fix</dt>
                      <dd>
                        <RichText text={finding.proposed_fix} />
                      </dd>
                    </>
                  ) : null}
                </dl>
              ) : null}

              {canMutate && onFindingAction ? (
                <div className="st-finding-actions">
                  <span className="text-[11.5px] text-muted-foreground">
                    {isResolved ? "Resolved — reflected in rollup." : "Live triage actions:"}
                  </span>
                  <div className="flex flex-wrap gap-1.5">
                    {!isResolved && !finding.linked_task_id ? (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={isBusy}
                        onClick={() => triggerAction(finding.code, "accept_create_task")}
                        className="h-7 border-progress/40 bg-progress-soft text-xs text-progress-ink hover:bg-progress-soft/80"
                      >
                        <PlusCircle className="size-3.5" aria-hidden />
                        {isBusy ? "Working…" : "Accept & Create Task"}
                      </Button>
                    ) : null}
                    {!isResolved ? (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={isBusy}
                        onClick={() => triggerAction(finding.code, "fixed")}
                        className="h-7 text-xs"
                      >
                        <CheckCircle2 className="size-3.5" aria-hidden />
                        Mark Fixed
                      </Button>
                    ) : null}
                    {!isResolved ? (
                      <Button
                        type="button"
                        size="sm"
                        variant="outline"
                        disabled={isBusy}
                        onClick={() => triggerAction(finding.code, "ask_question")}
                        className="h-7 text-xs"
                      >
                        <HelpCircle className="size-3.5" aria-hidden />
                        Ask Question
                      </Button>
                    ) : null}
                    {!isResolved ? (
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        disabled={isBusy}
                        onClick={() => triggerAction(finding.code, "wontfix")}
                        className="h-7 text-xs text-muted-foreground"
                      >
                        <XCircle className="size-3.5" aria-hidden />
                        Won&apos;t Fix
                      </Button>
                    ) : (
                      <Button
                        type="button"
                        size="sm"
                        variant="ghost"
                        disabled={isBusy}
                        onClick={() => triggerAction(finding.code, "reopen")}
                        className="h-7 text-xs text-muted-foreground"
                      >
                        <RotateCcw className="size-3.5" aria-hidden />
                        Reopen
                      </Button>
                    )}
                  </div>
                </div>
              ) : null}
            </article>
          );
        })}
      </div>
    </div>
  );
}

// ============================================================================
// Unified @json-render/react Study Catalog & Registry (14 Primitives)
// ============================================================================

const BLOCK_TAG_HINT: Record<string, string> = {
  MetricStrip: "MetricStrip · shared primitive",
  FlowDiagram: "FlowDiagram · click nodes",
  OptionMatrix: "OptionMatrix · shared primitive",
  BeforeAfter: "BeforeAfter · shared primitive",
  StepTimeline: "StepTimeline · shared primitive",
  RiskList: "RiskList · shared primitive",
  EvidenceDrawer: "EvidenceDrawer · collapsed",
  FileRef: "FileRef · catalog",
  ScreenshotCompare: "ScreenshotCompare · shared primitive",
  ArchitectureDiagram: "ArchitectureDiagram · click any node",
  BenchmarkCompare: "BenchmarkCompare · measured delta",
  PhaseRoadmap: "PhaseRoadmap · vertical slices",
  FindingCards: "FindingCards · live SQLite sync",
};

const studyVisualCatalog = defineCatalog(schema, {
  components: {
    StudyVisualRoot: {
      props: z.object({ summary: z.string() }),
      description: "Root stack for coord.study_visual.v1 blocks",
    },
    StudySection: {
      props: z.object({
        sectionId: z.string(),
        title: z.string(),
        blockType: z.string(),
        bare: z.boolean(),
      }),
      description: "Anchored section wrapper synced with sticky TOC",
    },
    BlockFallback: {
      props: z.object({ blockType: z.string(), error: z.string() }),
      description: "Isolated fallback notice when a single block fails validation",
    },
    // 10 Shared Primitives (reused directly from ExplainerPrimitives.tsx)
    SummaryCallout: { props: SummaryCalloutPropsSchema, description: "Executive callout banner" },
    MetricStrip: { props: MetricStripPropsSchema, description: "2-4 KPI metric tiles" },
    FlowDiagram: { props: FlowDiagramPropsSchema, description: "Directed inline SVG flow diagram" },
    OptionMatrix: { props: OptionMatrixPropsSchema, description: "Side-by-side design option comparison" },
    BeforeAfter: { props: BeforeAfterPropsSchema, description: "Split or toggle comparison" },
    StepTimeline: { props: StepTimelinePropsSchema, description: "Ordered stage rail" },
    RiskList: { props: RiskListPropsSchema, description: "Risk register with severity and reversibility" },
    EvidenceDrawer: { props: EvidenceDrawerPropsSchema, description: "Collapsed supporting evidence drawer" },
    FileRef: { props: FileRefPropsSchema, description: "Catalog file reference" },
    ScreenshotCompare: { props: ScreenshotComparePropsSchema, description: "Visual screenshot diff" },
    // 4 Study/Plan Primitives
    ArchitectureDiagram: { props: NormalizedArchitectureDiagramSchema, description: "Interactive layered architecture diagram" },
    BenchmarkCompare: { props: NormalizedBenchmarkCompareSchema, description: "Before/after benchmark comparison bars" },
    PhaseRoadmap: { props: NormalizedPhaseRoadmapSchema, description: "Phased implementation roadmap" },
    FindingCards: { props: FindingCardsPropsSchema, description: "Live actionable SQLite finding cards" },
  },
  actions: {
    findingAction: {
      params: FindingActionParamsSchema,
      description: "Execute a live triage action on a study finding",
    },
    selectChoice: {
      params: z.object({ choiceKey: z.string() }),
      description: "No-op compatibility handler for shared OptionMatrix",
    },
  },
});

const { registry: studyRegistry } = defineRegistry(studyVisualCatalog, {
  components: {
    StudyVisualRoot: ({ props, children }: { props: { summary: string }; children?: ReactNode }) => (
      <div className="st-visual-stack explainer-surface" data-study-visual-schema={STUDY_VISUAL_SCHEMA}>
        {props.summary ? <p className="explainer-summary">{props.summary}</p> : null}
        {children}
      </div>
    ),
    StudySection: ({
      props,
      children,
    }: {
      props: { sectionId: string; title: string; blockType: string; bare: boolean };
      children?: ReactNode;
    }) => (
      <section
        id={`sec-${props.sectionId}`}
        data-study-section={props.sectionId}
        className={`st-genui-section ${props.bare ? "is-bare" : ""}`}
      >
        {!props.bare ? (
          <div className="st-genui-head">
            <h2 className="st-genui-title">{props.title}</h2>
            <span className="st-genui-tag">{BLOCK_TAG_HINT[props.blockType] ?? props.blockType}</span>
          </div>
        ) : null}
        {children}
      </section>
    ),
    BlockFallback: ({ props }) => <BlockFallbackView blockType={props.blockType} error={props.error} />,
    // 10 Shared Primitives
    SummaryCallout: ({ props }) => <SummaryCalloutView props={props} />,
    MetricStrip: ({ props }) => <MetricStripView props={props} />,
    FlowDiagram: ({ props }) => <FlowDiagramView props={props} />,
    OptionMatrix: ({ props }) => <OptionMatrixView props={props} />,
    BeforeAfter: ({ props }) => <BeforeAfterView props={props} />,
    StepTimeline: ({ props }) => <StepTimelineView props={props} />,
    RiskList: ({ props }) => <RiskListView props={props} />,
    EvidenceDrawer: ({ props }) => <EvidenceDrawerView props={props} />,
    FileRef: ({ props }) => <FileRefView props={props} />,
    ScreenshotCompare: ({ props }) => <ScreenshotCompareView props={props} />,
    // 4 Study/Plan Primitives
    ArchitectureDiagram: ({ props }) => <ArchitectureDiagramView props={props} />,
    BenchmarkCompare: ({ props }) => <BenchmarkCompareView props={props} />,
    PhaseRoadmap: ({ props }) => <PhaseRoadmapView props={props} />,
    FindingCards: ({ props }) => <FindingCardsView props={props} />,
  },
  actions: {
    findingAction: async () => {},
    selectChoice: async () => {},
  },
});

// ============================================================================
// Public <StudyVisual> Surface
// ============================================================================

export function StudyVisual({
  studyId,
  visual,
  parsed: precomputed,
  findings,
  busyFindingCode,
  canMutate,
  onFindingAction,
  catalog,
  token,
  go,
}: {
  studyId: string;
  visual: unknown;
  parsed?: ParseStudyVisualResult | null;
  findings: StudyFinding[];
  busyFindingCode: string | null;
  canMutate: boolean;
  onFindingAction?: (code: string, action: FindingAction, note?: string) => Promise<void> | void;
  catalog?: Catalog;
  token: string;
  go?: StudyNavigate;
}) {
  const parsed = useMemo(() => {
    if (precomputed !== undefined) return precomputed;
    if (visual === null || visual === undefined || visual === "") return null;
    return parseStudyVisual(visual);
  }, [precomputed, visual]);

  const spec = useMemo(() => {
    if (!parsed || !parsed.ok) return null;
    return compileStudyVisualToSpec(parsed);
  }, [parsed]);

  const explainerRuntime = useMemo(
    () => ({
      questionRef: studyId,
      selectedKey: "",
      validChoiceKeys: new Set<string>(),
      catalog,
      token,
    }),
    [studyId, catalog, token],
  );

  const studyRuntime = useMemo<StudyVisualRuntime>(
    () => ({
      studyId,
      findings,
      busyFindingCode,
      canMutate,
      onFindingAction,
      go,
    }),
    [studyId, findings, busyFindingCode, canMutate, onFindingAction, go],
  );

  const handlers = useMemo(
    () => ({
      findingAction: (params: Record<string, unknown>) => {
        const parsedParams = FindingActionParamsSchema.safeParse(params);
        if (parsedParams.success && onFindingAction) {
          void onFindingAction(parsedParams.data.code, parsedParams.data.action, parsedParams.data.note);
        }
      },
      selectChoice: () => {},
    }),
    [onFindingAction],
  );

  if (!parsed) return null;

  if (!parsed.ok) {
    return (
      <section className="st-genui-section" role="status" data-study-visual-fallback="top-level">
        <div className="flex items-start gap-2.5 text-sm text-attention-ink">
          <AlertTriangle className="mt-0.5 size-4 shrink-0" aria-hidden />
          <div>
            <strong>Visual study brief unavailable: </strong>
            <span>{parsed.error}</span>
          </div>
        </div>
      </section>
    );
  }

  return (
    <ExplainerRuntimeContext.Provider value={explainerRuntime}>
      <StudyVisualRuntimeContext.Provider value={studyRuntime}>
        <JSONUIProvider registry={studyRegistry} handlers={handlers}>
          <Renderer registry={studyRegistry} spec={spec} />
        </JSONUIProvider>
      </StudyVisualRuntimeContext.Provider>
    </ExplainerRuntimeContext.Provider>
  );
}
