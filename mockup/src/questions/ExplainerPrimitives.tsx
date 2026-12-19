import { createContext, useContext, useEffect, useId, useMemo, useState, type KeyboardEvent, type ReactNode } from "react";
import { useActions } from "@json-render/react";
import { AlertTriangle, Check, Eye, FileCode, FileDiff, FileText, Image as ImageIcon } from "lucide-react";
import { Button } from "@/components/ui/button";
import { DetailDialog } from "@/components/DetailDialog";
import { Cover, Preview } from "@/components/FeatureFiles";
import { authHeaders } from "@/components/Owner";
import type { Item } from "@/lib/inventory";
import { MANUAL_CHOICE_KEY } from "@/lib/domain-constants";
import { isManualChoice, type Catalog } from "./state";
import {
  FILE_ID_RE,
  layoutFlowDiagram,
  type BeforeAfterProps,
  type BeforeAfterSide,
  type EdgeKind,
  type EvidenceDrawerProps,
  type FileRefProps,
  type FlowDiagramProps,
  type MetricStripProps,
  type NodeStatus,
  type OptionMatrixProps,
  type Reversibility,
  type RiskListProps,
  type ScreenshotCompareProps,
  type Severity,
  type StepTimelineProps,
  type SummaryCalloutProps,
  type Tone,
} from "./explainer";

export type ExplainerRuntime = {
  questionRef: string;
  selectedKey: string;
  validChoiceKeys: ReadonlySet<string>;
  catalog?: Catalog;
  token: string;
};

const defaultRuntime: ExplainerRuntime = {
  questionRef: "",
  selectedKey: "",
  validChoiceKeys: new Set<string>(),
  catalog: undefined,
  token: "",
};

export const ExplainerRuntimeContext = createContext<ExplainerRuntime>(defaultRuntime);

export function toneClass(tone?: Tone): string {
  switch (tone) {
    case "info":
      return "ex-tone-info";
    case "good":
      return "ex-tone-good";
    case "warn":
      return "ex-tone-warn";
    case "risk":
      return "ex-tone-risk";
    default:
      return "ex-tone-neutral";
  }
}

/**
 * Renders plain text with safe inline backtick spans (`code`), zero HTML injection.
 */
export function RichText({ text }: { text: string }) {
  const parts = text.split(/(`[^`]+`)/g);
  return (
    <>
      {parts.map((part, idx) =>
        part.length >= 2 && part.startsWith("`") && part.endsWith("`") ? (
          <code key={idx} className="ex-inline-code">
            {part.slice(1, -1)}
          </code>
        ) : (
          <span key={idx}>{part}</span>
        ),
      )}
    </>
  );
}

function findCatalogFile(catalog: Catalog | undefined, fileId: string): Item | undefined {
  if (!catalog || !FILE_ID_RE.test(fileId) || fileId.includes("..")) return undefined;
  return catalog.items.find((item) => item.id === fileId && !item.missing);
}

function useCatalogImageUrl(file: Item | undefined, token: string): { url?: string; failed: boolean; loading: boolean } {
  const [url, setUrl] = useState<string>();
  const [failed, setFailed] = useState(false);
  const [loading, setLoading] = useState(false);

  useEffect(() => {
    setUrl(undefined);
    setFailed(false);
    if (!file || file.missing || file.kind !== "image" || !FILE_ID_RE.test(file.id)) {
      setLoading(false);
      return;
    }

    const controller = new AbortController();
    let objectUrl: string | undefined;
    setLoading(true);

    async function load() {
      const response = await fetch("./api/files/" + encodeURIComponent(file!.id), {
        headers: authHeaders(token),
        signal: controller.signal,
        cache: "no-store",
        redirect: "error",
      });
      if (!response.ok) throw new Error("Unavailable");
      const blob = await response.blob();
      if (controller.signal.aborted) return;
      objectUrl = URL.createObjectURL(blob);
      setUrl(objectUrl);
      setLoading(false);
    }

    void load().catch(() => {
      if (!controller.signal.aborted) {
        setFailed(true);
        setLoading(false);
      }
    });

    return () => {
      controller.abort();
      if (objectUrl) URL.revokeObjectURL(objectUrl);
    };
  }, [file?.id, file?.kind, file?.missing, token]);

  return { url, failed, loading };
}

function CatalogUnavailable({ fileId, label }: { fileId: string; label?: string }) {
  return (
    <div className="ex-wf-banner ex-tone-warn" role="status">
      <span className="inline-flex items-center gap-1.5 font-medium">
        <AlertTriangle className="size-3.5 shrink-0" aria-hidden />
        {label ? `${label} unavailable` : "Catalog file unavailable"}
      </span>
      <span className="ml-1.5 text-muted-foreground">
        (<code className="ex-inline-code">{fileId}</code> not found in /api/files)
      </span>
    </div>
  );
}

// ----------------------------------------------------------------------------
// Internal layout/fallback blocks
// ----------------------------------------------------------------------------
export function ExplainerRootView({ summary, children }: { summary: string; children?: ReactNode }) {
  return (
    <div className="explainer-surface" data-explainer-schema="coord.question_explainer.v1">
      {summary ? <p className="explainer-summary">{summary}</p> : null}
      {children}
    </div>
  );
}

export function BlockFallbackView({ blockType, error }: { blockType: string; error: string }) {
  return (
    <div className="ex-fallback-banner" role="status" data-explainer-fallback-block={blockType}>
      <strong>Visual block skipped ({blockType}):</strong>
      <span>{error}</span>
    </div>
  );
}

// ----------------------------------------------------------------------------
// 1. SummaryCallout
// ----------------------------------------------------------------------------
export function SummaryCalloutView({ props }: { props: SummaryCalloutProps }) {
  return (
    <div className={`ex-callout ${toneClass(props.tone)}`} data-explainer-block="SummaryCallout">
      <div className="ex-callout-top">
        {props.badge ? <span className={`ex-pill ${toneClass(props.tone)}`}>{props.badge}</span> : null}
        <span className="ex-callout-title">{props.title}</span>
      </div>
      <p className="ex-callout-text">
        <RichText text={props.text} />
      </p>
    </div>
  );
}

// ----------------------------------------------------------------------------
// 2. MetricStrip
// ----------------------------------------------------------------------------
export function MetricStripView({ props }: { props: MetricStripProps }) {
  return (
    <div className="ex-metric-strip" data-explainer-block="MetricStrip">
      {props.items.map((item, idx) => {
        const hasTone = item.tone !== undefined && item.tone !== "neutral";
        return (
          <div
            key={`${item.label}-${idx}`}
            className={`ex-metric-tile ${hasTone ? `has-tone ${toneClass(item.tone)}` : ""}`}
          >
            <span className="ex-metric-label">{item.label}</span>
            <span className="ex-metric-value">{item.value}</span>
            {item.note ? (
              <span className="ex-metric-note" title={item.note}>
                {item.note}
              </span>
            ) : null}
          </div>
        );
      })}
    </div>
  );
}

// ----------------------------------------------------------------------------
// 3. FlowDiagram (Deterministic Inline SVG + Keyboard-Focusable Node Inspector)
// ----------------------------------------------------------------------------
const NODE_STATUS_PALETTE: Record<NodeStatus, { fill: string; stroke: string; ink: string; tone: Tone }> = {
  done: { fill: "var(--progress-soft)", stroke: "var(--ex-progress-border)", ink: "var(--progress-ink)", tone: "good" },
  current: { fill: "var(--accent)", stroke: "var(--ex-brand)", ink: "var(--ex-tint)", tone: "info" },
  blocked: { fill: "var(--attention-soft)", stroke: "var(--ex-attention-border)", ink: "var(--attention-ink)", tone: "warn" },
  risk: { fill: "var(--exception-soft)", stroke: "var(--ex-exception-border)", ink: "var(--exception-ink)", tone: "risk" },
  info: { fill: "var(--blocked-soft)", stroke: "var(--ex-blocked-border)", ink: "var(--blocked-ink)", tone: "info" },
  pending: { fill: "var(--background)", stroke: "var(--border)", ink: "var(--muted-foreground)", tone: "neutral" },
};

function edgeStrokeSpec(kind: EdgeKind | undefined, ids: Record<EdgeKind, string>) {
  switch (kind) {
    case "blocked":
      return { stroke: "var(--attention)", width: 1.8, dash: "4 3", marker: ids.blocked, pillBorder: "var(--ex-attention-border)", pillInk: "var(--attention-ink)" };
    case "conditional":
      return { stroke: "var(--blocked)", width: 1.5, dash: "5 3", marker: ids.conditional, pillBorder: "var(--ex-blocked-border)", pillInk: "var(--blocked-ink)" };
    case "merge":
      return { stroke: "var(--progress)", width: 1.8, dash: undefined, marker: ids.merge, pillBorder: "var(--ex-progress-border)", pillInk: "var(--progress-ink)" };
    default:
      return { stroke: "var(--muted-foreground)", width: 1.5, dash: undefined, marker: ids.normal, pillBorder: "var(--ex-border-soft)", pillInk: "var(--muted-foreground)" };
  }
}

export function FlowDiagramView({ props }: { props: FlowDiagramProps }) {
  const uid = useId().replace(/:/g, "");
  const direction = props.direction ?? "LR";
  const layout = useMemo(
    () => layoutFlowDiagram(props.nodes, props.edges, direction),
    [props.nodes, props.edges, direction],
  );

  const initialNodeId = useMemo(() => {
    if (props.defaultSelectedId && props.nodes.some((n) => n.id === props.defaultSelectedId)) {
      return props.defaultSelectedId;
    }
    return props.nodes[0]?.id ?? "";
  }, [props.defaultSelectedId, props.nodes]);

  const [selectedId, setSelectedId] = useState(initialNodeId);
  const activeNode = props.nodes.find((n) => n.id === selectedId) ?? props.nodes[0];

  const markerIds: Record<EdgeKind, string> = {
    normal: `flow-arrow-normal-${uid}`,
    blocked: `flow-arrow-blocked-${uid}`,
    conditional: `flow-arrow-cond-${uid}`,
    merge: `flow-arrow-merge-${uid}`,
  };

  const handleKeyDown = (nodeId: string) => (event: KeyboardEvent<SVGGElement>) => {
    if (event.key === "Enter" || event.key === " ") {
      event.preventDefault();
      setSelectedId(nodeId);
    }
  };

  const activePalette = NODE_STATUS_PALETTE[activeNode?.status ?? "pending"];

  return (
    <div className="ex-card" data-explainer-block="FlowDiagram">
      <div className="ex-head">
        <h3 className="ex-title">{props.title || "Flow Diagram"}</h3>
        <span className="ex-tag-pill">Inline SVG · click nodes</span>
      </div>
      <div className="ex-flow-svg-wrap">
        <svg
          className="ex-flow-svg"
          style={{ minWidth: Math.min(layout.width, 540) }}
          viewBox={`0 0 ${layout.width} ${layout.height}`}
          role="img"
          aria-label={props.title || "Flow diagram"}
        >
          <defs>
            <marker id={markerIds.normal} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--muted-foreground)" />
            </marker>
            <marker id={markerIds.blocked} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--attention)" />
            </marker>
            <marker id={markerIds.conditional} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--blocked)" />
            </marker>
            <marker id={markerIds.merge} viewBox="0 0 10 10" refX="8" refY="5" markerWidth="6" markerHeight="6" orient="auto">
              <path d="M 0 1 L 10 5 L 0 9 z" fill="var(--progress)" />
            </marker>
          </defs>

          {layout.edges.map((edgeLayout, idx) => {
            const style = edgeStrokeSpec(edgeLayout.edge.kind, markerIds);
            const label = edgeLayout.edge.label;
            const pillW = label ? Math.max(36, label.length * 6.3 + 12) : 0;
            return (
              <g key={`${edgeLayout.edge.from}-${edgeLayout.edge.to}-${idx}`}>
                <path
                  d={edgeLayout.path}
                  fill="none"
                  stroke={style.stroke}
                  strokeWidth={style.width}
                  strokeDasharray={style.dash}
                  markerEnd={`url(#${style.marker})`}
                />
                {label ? (
                  <>
                    <rect
                      x={edgeLayout.labelX - pillW / 2}
                      y={edgeLayout.labelY - 9}
                      width={pillW}
                      height={17}
                      rx={4}
                      fill="var(--background)"
                      stroke={style.pillBorder}
                      strokeWidth={1}
                    />
                    <text
                      x={edgeLayout.labelX}
                      y={edgeLayout.labelY + 3}
                      textAnchor="middle"
                      fontSize="9.5"
                      fontWeight="650"
                      fill={style.pillInk}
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
            const pal = NODE_STATUS_PALETTE[node.status ?? "pending"];
            const isSel = activeNode?.id === node.id;
            return (
              <g
                key={node.id}
                className={`ex-flow-node ${isSel ? "is-selected" : ""}`}
                role="button"
                tabIndex={0}
                aria-label={`${node.label}${node.sublabel ? `, ${node.sublabel}` : ""}`}
                aria-pressed={isSel}
                data-node-id={node.id}
                onClick={() => setSelectedId(node.id)}
                onKeyDown={handleKeyDown(node.id)}
              >
                <rect
                  className="ex-flow-node-box"
                  x={placed.x}
                  y={placed.y}
                  width={placed.width}
                  height={placed.height}
                  rx={9}
                  fill={pal.fill}
                  stroke={isSel ? "var(--ex-brand)" : pal.stroke}
                  strokeWidth={isSel ? 2.4 : 1.4}
                />
                {node.badge ? (
                  <text x={placed.x + 10} y={placed.y + 16} fontSize="9.5" fontWeight="700" fill={pal.ink}>
                    {node.badge}
                  </text>
                ) : null}
                <text
                  x={placed.x + 10}
                  y={placed.y + (node.badge ? 34 : 27)}
                  fontSize="12"
                  fontWeight="650"
                  fill="var(--foreground)"
                >
                  {node.label}
                </text>
                {node.sublabel ? (
                  <text x={placed.x + 10} y={placed.y + 51} fontSize="10.5" fill="var(--muted-foreground)">
                    {node.sublabel}
                  </text>
                ) : null}
              </g>
            );
          })}
        </svg>
      </div>

      {activeNode ? (
        <div className="ex-flow-inspector" data-inspected-node={activeNode.id}>
          <div className="ex-flow-inspector-top">
            <div className="ex-flow-inspector-title">
              <span>{activeNode.label}</span>
              {activeNode.badge ? (
                <span className={`ex-pill ${toneClass(activePalette.tone)}`}>{activeNode.badge}</span>
              ) : null}
            </div>
            <span className={`ex-pill ${toneClass(activePalette.tone)}`}>
              Status: {activeNode.status ?? "pending"}
            </span>
          </div>
          {activeNode.detail?.summary ? (
            <p className="ex-flow-inspector-summary">
              <RichText text={activeNode.detail.summary} />
            </p>
          ) : null}
          {activeNode.detail?.refs?.length ? (
            <div className="ex-flow-inspector-refs">
              {activeNode.detail.refs.map((ref, idx) => (
                <span key={`${ref}-${idx}`} className="ex-ref-pill">
                  {ref}
                </span>
              ))}
            </div>
          ) : null}
          {activeNode.detail?.facts?.length ? (
            <div className="ex-flow-inspector-facts">
              {activeNode.detail.facts.map((fact, idx) => (
                <div key={`${fact.key}-${idx}`} className="ex-fact-cell">
                  <span>{fact.key}</span>
                  <strong>{fact.value}</strong>
                </div>
              ))}
            </div>
          ) : null}
        </div>
      ) : null}
    </div>
  );
}

// ----------------------------------------------------------------------------
// 4. OptionMatrix (Bidirectional Sync with Radio Choices)
// ----------------------------------------------------------------------------
export function OptionMatrixView({ props }: { props: OptionMatrixProps }) {
  const { selectedKey, validChoiceKeys } = useContext(ExplainerRuntimeContext);
  const { execute } = useActions();
  const isSelectableChoice = (choiceKey?: string) =>
    Boolean(
      choiceKey &&
        (!validChoiceKeys.size || choiceKey === MANUAL_CHOICE_KEY || validChoiceKeys.has(choiceKey)),
    );
  const hasInteractiveChoices = props.options.some((opt) => isSelectableChoice(opt.choiceKey));

  const triggerSelect = (choiceKey?: string) => {
    if (!choiceKey || !isSelectableChoice(choiceKey)) return;
    void execute({ action: "selectChoice", params: { choiceKey } });
  };

  return (
    <div className="ex-card" data-explainer-block="OptionMatrix">
      {props.title ? (
        <div className="ex-head">
          <h3 className="ex-title">{props.title}</h3>
          {hasInteractiveChoices ? <span className="ex-tag-pill">Synced with choices</span> : null}
        </div>
      ) : null}
      <div className="ex-matrix-grid" data-option-count={props.options.length}>
        {props.options.map((opt, idx) => {
          const canSelect = isSelectableChoice(opt.choiceKey);
          const isSelected = Boolean(
            canSelect &&
              opt.choiceKey &&
              (opt.choiceKey === MANUAL_CHOICE_KEY
                ? isManualChoice(selectedKey)
                : !isManualChoice(selectedKey) && selectedKey === opt.choiceKey),
          );

          const onColKeyDown = (event: KeyboardEvent<HTMLDivElement>) => {
            if (!canSelect) return;
            if (event.key === "Enter" || event.key === " ") {
              event.preventDefault();
              triggerSelect(opt.choiceKey);
            }
          };

          return (
            <div
              key={`${opt.choiceKey ?? opt.label}-${idx}`}
              className={`ex-matrix-col ${canSelect ? "is-interactive" : ""} ${isSelected ? "is-selected" : ""}`}
              role={canSelect ? "button" : undefined}
              tabIndex={canSelect ? 0 : undefined}
              aria-pressed={canSelect ? isSelected : undefined}
              data-option-key={opt.choiceKey ?? ""}
              onClick={canSelect ? () => triggerSelect(opt.choiceKey) : undefined}
              onKeyDown={onColKeyDown}
            >
              <div className="ex-matrix-head">
                <div className="ex-matrix-badges">
                  {opt.recommended || opt.badge ? (
                    <span className={`ex-pill ${opt.recommended ? "ex-tone-good" : "ex-tone-warn"}`}>
                      {opt.badge || "Recommended"}
                    </span>
                  ) : null}
                  {isSelected ? <span className="ex-pill ex-tone-info">Selected</span> : null}
                </div>
                <div className="ex-matrix-title">{opt.label}</div>
                {opt.subtitle ? <div className="ex-matrix-sub">{opt.subtitle}</div> : null}
              </div>

              <div className="ex-matrix-criteria">
                {props.criteria.map((criterion) => {
                  const score = opt.scores[criterion.id];
                  return (
                    <div key={criterion.id} className="ex-matrix-crit-row">
                      <span className="ex-matrix-crit-label">{criterion.label}</span>
                      <span className={`ex-matrix-crit-val ${toneClass(score?.tone)}`}>
                        {score?.text ?? "—"}
                      </span>
                    </div>
                  );
                })}
              </div>

              {(opt.pros?.length || opt.cons?.length) ? (
                <div className="ex-matrix-tradeoffs">
                  {opt.pros?.map((pro, i) => (
                    <div key={`pro-${i}`} className="ex-tradeoff-line">
                      <span className="ex-tradeoff-mark pro" aria-label="Pro">
                        +
                      </span>
                      <span>
                        <RichText text={pro} />
                      </span>
                    </div>
                  ))}
                  {opt.cons?.map((con, i) => (
                    <div key={`con-${i}`} className="ex-tradeoff-line">
                      <span className="ex-tradeoff-mark con" aria-label="Con">
                        −
                      </span>
                      <span>
                        <RichText text={con} />
                      </span>
                    </div>
                  ))}
                </div>
              ) : null}

              {canSelect ? (
                <Button
                  type="button"
                  size="sm"
                  variant={isSelected ? "default" : "outline"}
                  className="mt-auto w-full"
                  onClick={(event) => {
                    event.stopPropagation();
                    triggerSelect(opt.choiceKey);
                  }}
                >
                  {isSelected ? (
                    <>
                      <Check className="size-3.5" aria-hidden />
                      Selected below
                    </>
                  ) : (
                    "Pick this option"
                  )}
                </Button>
              ) : null}
            </div>
          );
        })}
      </div>
    </div>
  );
}

// ----------------------------------------------------------------------------
// 5. BeforeAfter (Split / Toggle · wireframe | fields | text | screenshot)
// ----------------------------------------------------------------------------
function BeforeAfterScreenshotBody({ fileId, alt }: { fileId: string; alt: string }) {
  const { catalog, token } = useContext(ExplainerRuntimeContext);
  const file = findCatalogFile(catalog, fileId);
  const { url, failed, loading } = useCatalogImageUrl(file, token);

  if (!file) {
    return <CatalogUnavailable fileId={fileId} label={alt} />;
  }

  if (failed) {
    return <CatalogUnavailable fileId={fileId} label="Screenshot preview" />;
  }

  return (
    <div className="space-y-2">
      <div className="overflow-hidden rounded-md border bg-muted">
        {url ? (
          <img src={url} alt={alt} className="block max-h-72 w-full object-contain" />
        ) : (
          <div className="flex h-36 items-center justify-center text-xs text-muted-foreground">
            {loading ? "Loading screenshot…" : "Screenshot preview"}
          </div>
        )}
      </div>
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
        <span className="truncate">{alt}</span>
        <DetailDialog
          title={alt}
          className="sm:max-w-[92vw]"
          trigger={
            <Button type="button" size="sm" variant="outline">
              <Eye className="size-3.5" aria-hidden />
              Zoom
            </Button>
          }
        >
          <Preview file={file} token={token} path={file.path} />
        </DetailDialog>
      </div>
    </div>
  );
}

function BeforeAfterPane({ side, isAfter }: { side: BeforeAfterSide; isAfter: boolean }) {
  const headTone = side.tone ?? (isAfter ? "good" : "warn");
  return (
    <div className={`ex-ba-pane ${isAfter ? "is-after" : ""}`}>
      <div className="ex-ba-pane-head">
        <span>{side.label}</span>
        {side.badge ? <span className={`ex-pill ${toneClass(headTone)}`}>{side.badge}</span> : null}
      </div>
      <div className="ex-ba-pane-body">
        {side.kind === "wireframe" ? (
          <>
            <div className="ex-wf-heading">{side.heading}</div>
            {side.banner ? (
              <div className={`ex-wf-banner ${toneClass(side.banner.tone)}`}>
                <RichText text={side.banner.text} />
              </div>
            ) : null}
            <div className="ex-wf-rows">
              {side.rows.map((row, idx) => (
                <div key={`${row.label}-${idx}`} className={`ex-wf-row ${row.muted ? "is-muted" : ""}`}>
                  <div className="ex-wf-row-main">
                    <span className="ex-wf-row-label">{row.label}</span>
                    <span className="ex-wf-row-val">{row.value}</span>
                  </div>
                  {row.badge ? <span className={`ex-pill ${toneClass(row.tone)}`}>{row.badge}</span> : null}
                </div>
              ))}
            </div>
            {side.footer ? <div className="ex-wf-footer">{side.footer}</div> : null}
          </>
        ) : side.kind === "fields" ? (
          <div className="ex-wf-rows">
            {side.fields.map((field, idx) => (
              <div
                key={`${field.key}-${idx}`}
                className={`ex-wf-row ${field.changed ? `is-changed ${toneClass(field.tone ?? (isAfter ? "good" : "warn"))}` : ""}`}
              >
                <span className="ex-wf-row-label">{field.key}</span>
                <span className="ex-wf-row-val">{field.value}</span>
              </div>
            ))}
          </div>
        ) : side.kind === "text" ? (
          <>
            <p className="m-0 text-xs leading-relaxed text-foreground">
              <RichText text={side.text} />
            </p>
            {side.meta ? <span className="ex-wf-row-val">{side.meta}</span> : null}
          </>
        ) : (
          <BeforeAfterScreenshotBody fileId={side.fileId} alt={side.alt} />
        )}
      </div>
    </div>
  );
}

export function BeforeAfterView({ props }: { props: BeforeAfterProps }) {
  const [viewMode, setViewMode] = useState<"split" | "toggle">(props.mode ?? "split");
  const [activeSide, setActiveSide] = useState<"before" | "after">("after");

  return (
    <div className="ex-card" data-explainer-block="BeforeAfter">
      <div className="ex-head">
        <h3 className="ex-title">{props.title || "Before / After"}</h3>
        <div className="ex-controls">
          <div className="ex-segmented" role="group" aria-label="Comparison view mode">
            <button
              type="button"
              aria-pressed={viewMode === "split"}
              onClick={() => setViewMode("split")}
            >
              Side-by-side
            </button>
            <button
              type="button"
              aria-pressed={viewMode === "toggle"}
              onClick={() => setViewMode("toggle")}
            >
              Toggle
            </button>
          </div>
          {viewMode === "toggle" ? (
            <div className="ex-segmented" role="group" aria-label="Active state">
              <button
                type="button"
                aria-pressed={activeSide === "before"}
                onClick={() => setActiveSide("before")}
              >
                Current
              </button>
              <button
                type="button"
                aria-pressed={activeSide === "after"}
                onClick={() => setActiveSide("after")}
              >
                Proposed
              </button>
            </div>
          ) : null}
        </div>
      </div>

      <div className={`ex-ba-grid ${viewMode === "toggle" ? "is-single" : ""}`}>
        {viewMode === "split" ? (
          <>
            <BeforeAfterPane side={props.before} isAfter={false} />
            <BeforeAfterPane side={props.after} isAfter={true} />
          </>
        ) : activeSide === "before" ? (
          <BeforeAfterPane side={props.before} isAfter={false} />
        ) : (
          <BeforeAfterPane side={props.after} isAfter={true} />
        )}
      </div>

      {props.highlights?.length ? (
        <ul className="ex-ba-highlights">
          {props.highlights.map((item, idx) => (
            <li key={idx}>
              <RichText text={item} />
            </li>
          ))}
        </ul>
      ) : null}
    </div>
  );
}

// ----------------------------------------------------------------------------
// 6. StepTimeline
// ----------------------------------------------------------------------------
export function StepTimelineView({ props }: { props: StepTimelineProps }) {
  return (
    <div className="ex-card" data-explainer-block="StepTimeline">
      {props.title ? (
        <div className="ex-head">
          <h3 className="ex-title">{props.title}</h3>
        </div>
      ) : null}
      <div className="ex-timeline-rail">
        {props.steps.map((step, idx) => (
          <div key={`${step.label}-${idx}`} className={`ex-timeline-step st-${step.status}`}>
            <div className="ex-timeline-top">
              <span className="tabular">Step {idx + 1}</span>
              <span>{step.meta ?? step.status}</span>
            </div>
            <div className="ex-timeline-label">{step.label}</div>
            {step.detail ? (
              <div className="ex-timeline-detail">
                <RichText text={step.detail} />
              </div>
            ) : null}
          </div>
        ))}
      </div>
    </div>
  );
}

// ----------------------------------------------------------------------------
// 7. RiskList
// ----------------------------------------------------------------------------
const SEVERITY_TONE: Record<Severity, Tone> = {
  low: "neutral",
  medium: "warn",
  high: "risk",
  critical: "risk",
};

const REVERSIBILITY_META: Record<Reversibility, { label: string; tone: Tone }> = {
  reversible: { label: "Reversible", tone: "good" },
  partial: { label: "Partial", tone: "warn" },
  "one-way": { label: "One-way", tone: "risk" },
};

export function RiskListView({ props }: { props: RiskListProps }) {
  return (
    <div className="ex-card" data-explainer-block="RiskList">
      {props.title ? (
        <div className="ex-head">
          <h3 className="ex-title">{props.title}</h3>
        </div>
      ) : null}
      <div className="ex-risk-list">
        {props.items.map((item, idx) => {
          const rev = REVERSIBILITY_META[item.reversibility];
          return (
            <div key={`${item.title}-${idx}`} className="ex-risk-row">
              <div className="ex-risk-badges">
                <span className={`ex-pill ${toneClass(SEVERITY_TONE[item.severity])}`}>{item.severity}</span>
                <span className={`ex-pill ${toneClass(rev.tone)}`}>{rev.label}</span>
              </div>
              <div className="ex-risk-body">
                <div className="flex flex-wrap items-center gap-1.5">
                  <strong>{item.title}</strong>
                  {item.ref ? <span className="ex-ref-pill">{item.ref}</span> : null}
                </div>
                <div className="ex-risk-mit">
                  <RichText text={item.mitigation} />
                </div>
              </div>
            </div>
          );
        })}
      </div>
    </div>
  );
}

// ----------------------------------------------------------------------------
// 8. EvidenceDrawer (Collapsed <details> by default)
// ----------------------------------------------------------------------------
export function EvidenceDrawerView({ props }: { props: EvidenceDrawerProps }) {
  return (
    <details
      className="ex-drawer"
      open={props.defaultOpen === true ? true : undefined}
      data-explainer-block="EvidenceDrawer"
    >
      <summary>
        <span>
          <span className="ex-drawer-chevron" aria-hidden>
            ▸
          </span>
          <span>{props.title}</span>
        </span>
        {props.summary ? <span className="ex-tag-pill">{props.summary}</span> : null}
      </summary>
      <div className="ex-drawer-body">
        {props.items.map((item, idx) => {
          if (item.kind === "kv") {
            return (
              <div key={`kv-${idx}`}>
                {item.title ? <div className="ex-title mb-1.5">{item.title}</div> : null}
                <div className="ex-kv-grid">
                  {item.pairs.map((pair, pIdx) => (
                    <div key={`${pair.key}-${pIdx}`} className="ex-kv-item">
                      <span className="ex-kv-key">{pair.key}</span>
                      <span className={pair.mono ? "ex-mono text-xs [overflow-wrap:anywhere]" : "text-foreground"}>
                        {pair.value}
                      </span>
                    </div>
                  ))}
                </div>
              </div>
            );
          }

          if (item.kind === "refs") {
            return (
              <div key={`refs-${idx}`}>
                {item.title ? <div className="ex-title mb-1.5">{item.title}</div> : null}
                <div className="ex-ref-list">
                  {item.items.map((refItem, rIdx) => (
                    <span key={`${refItem.ref}-${rIdx}`} className="ex-ref-chip">
                      <strong className="ex-mono">{refItem.ref}</strong>
                      <span>{refItem.label}</span>
                      {refItem.note ? (
                        <span className={`ex-pill ${toneClass(refItem.tone)}`}>{refItem.note}</span>
                      ) : null}
                    </span>
                  ))}
                </div>
              </div>
            );
          }

          return (
            <div key={`code-${idx}`}>
              <div className="ex-code-head">
                {item.title ? <div className="ex-title">{item.title}</div> : <span />}
                <span className="ex-tag-pill ex-mono">{item.language}</span>
              </div>
              <pre className="ex-code-snippet">
                <code>{item.content}</code>
              </pre>
            </div>
          );
        })}
      </div>
    </details>
  );
}

// ----------------------------------------------------------------------------
// 9. FileRef (Resolved exclusively via Coord catalog /api/files)
// ----------------------------------------------------------------------------
export function FileRefView({ props }: { props: FileRefProps }) {
  const { catalog, token } = useContext(ExplainerRuntimeContext);
  const file = findCatalogFile(catalog, props.fileId);
  const kind = props.kind ?? "doc";
  const KindIcon = kind === "image" ? ImageIcon : kind === "diff" ? FileDiff : file?.kind === "html" ? FileCode : FileText;

  return (
    <div className="ex-card" data-explainer-block="FileRef">
      <div className="flex flex-wrap items-start justify-between gap-2">
        <div className="min-w-0 space-y-1">
          <div className="flex flex-wrap items-center gap-2">
            <KindIcon className="size-4 shrink-0 text-muted-foreground" aria-hidden />
            <strong className="min-w-0 truncate text-sm font-semibold text-foreground">{props.label}</strong>
            <span className="ex-ref-pill max-w-[14rem] truncate" title={file?.path ?? props.fileId}>
              {file ? file.path.split("/").pop() || file.title : props.fileId.slice(0, 8)}
            </span>
          </div>
          {props.caption ? <p className="m-0 text-xs text-muted-foreground">{props.caption}</p> : null}
        </div>
        {file ? (
          <DetailDialog
            title={props.label}
            className="sm:max-w-[92vw]"
            trigger={
              <Button type="button" size="sm" variant="outline">
                <Eye className="size-3.5" aria-hidden />
                Open preview
              </Button>
            }
          >
            <Preview file={file} token={token} path={file.path} />
          </DetailDialog>
        ) : null}
      </div>

      {file ? (
        file.kind === "image" ? (
          <div className="mt-2.5 max-w-md">
            <Cover file={file} token={token} />
          </div>
        ) : (
          <p className="mt-2 mb-0 truncate text-xs text-muted-foreground ex-mono" title={file.path}>
            {file.path}
          </p>
        )
      ) : (
        <div className="mt-2.5">
          <CatalogUnavailable fileId={props.fileId} label={props.label} />
        </div>
      )}
    </div>
  );
}

// ----------------------------------------------------------------------------
// 10. ScreenshotCompare (Side-by-side + Wipe slider, catalog-only)
// ----------------------------------------------------------------------------
export function ScreenshotCompareView({ props }: { props: ScreenshotCompareProps }) {
  const { catalog, token } = useContext(ExplainerRuntimeContext);
  const [mode, setMode] = useState<"split" | "wipe">("split");
  const [wipePercent, setWipePercent] = useState(50);

  const beforeFile = findCatalogFile(catalog, props.before.fileId);
  const afterFile = findCatalogFile(catalog, props.after.fileId);
  const beforeImg = useCatalogImageUrl(beforeFile, token);
  const afterImg = useCatalogImageUrl(afterFile, token);

  const bothReady = Boolean(beforeImg.url && afterImg.url && !beforeImg.failed && !afterImg.failed);

  return (
    <div className="ex-card" data-explainer-block="ScreenshotCompare">
      <div className="ex-head">
        <h3 className="ex-title">{props.title || "Screenshot Comparison"}</h3>
        <div className="ex-segmented" role="group" aria-label="Screenshot comparison mode">
          <button type="button" aria-pressed={mode === "split"} onClick={() => setMode("split")}>
            Side-by-side
          </button>
          <button
            type="button"
            aria-pressed={mode === "wipe"}
            disabled={!bothReady}
            onClick={() => setMode("wipe")}
          >
            Wipe
          </button>
        </div>
      </div>

      {mode === "wipe" && bothReady && beforeImg.url && afterImg.url ? (
        <div>
          <div className="ex-wipe-stage">
            <img src={afterImg.url} alt={props.after.label} className="ex-wipe-base" />
            <div className="ex-wipe-overlay" style={{ clipPath: `inset(0 ${100 - wipePercent}% 0 0)` }}>
              <img src={beforeImg.url} alt={props.before.label} />
            </div>
            <div className="ex-wipe-divider" style={{ left: `${wipePercent}%` }} aria-hidden />
          </div>
          <div className="mt-2 flex items-center justify-between gap-2 text-xs text-muted-foreground">
            <span>{props.before.label}</span>
            <span className="tabular">{wipePercent}%</span>
            <span>{props.after.label}</span>
          </div>
          <input
            type="range"
            min={0}
            max={100}
            value={wipePercent}
            aria-label="Compare before and after screenshots"
            className="ex-wipe-range"
            onChange={(event) => setWipePercent(Number(event.target.value))}
          />
        </div>
      ) : (
        <div className="ex-ba-grid">
          <div className="ex-ba-pane">
            <div className="ex-ba-pane-head gap-2">
              <span className="min-w-0 truncate">{props.before.label}</span>
              <span className="ex-ref-pill shrink-0 max-w-[11rem] truncate" title={beforeFile?.path ?? props.before.fileId}>
                {beforeFile ? beforeFile.path.split("/").pop() || beforeFile.title : props.before.fileId.slice(0, 8)}
              </span>
            </div>
            <div className="ex-ba-pane-body">
              <BeforeAfterScreenshotBody fileId={props.before.fileId} alt={props.before.label} />
            </div>
          </div>
          <div className="ex-ba-pane is-after">
            <div className="ex-ba-pane-head gap-2">
              <span className="min-w-0 truncate">{props.after.label}</span>
              <span className="ex-ref-pill shrink-0 max-w-[11rem] truncate" title={afterFile?.path ?? props.after.fileId}>
                {afterFile ? afterFile.path.split("/").pop() || afterFile.title : props.after.fileId.slice(0, 8)}
              </span>
            </div>
            <div className="ex-ba-pane-body">
              <BeforeAfterScreenshotBody fileId={props.after.fileId} alt={props.after.label} />
            </div>
          </div>
        </div>
      )}

      {props.note ? <p className="mt-2 mb-0 text-xs text-muted-foreground">{props.note}</p> : null}
    </div>
  );
}
