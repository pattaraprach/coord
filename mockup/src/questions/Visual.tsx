import { useMemo } from "react";
import { defineCatalog } from "@json-render/core";
import { schema } from "@json-render/react/schema";
import { JSONUIProvider, Renderer, defineRegistry } from "@json-render/react";
import { z } from "zod";
import { Plus, Minus, ArrowRight } from "lucide-react";
import { MANUAL_CHOICE_KEY } from "@/lib/domain-constants";
import { options, type Catalog, type Question } from "./state";
import {
  BeforeAfterPropsSchema,
  ChoiceKeySchema,
  EvidenceDrawerPropsSchema,
  FileRefPropsSchema,
  FlowDiagramPropsSchema,
  MetricStripPropsSchema,
  OptionMatrixPropsSchema,
  RiskListPropsSchema,
  ScreenshotComparePropsSchema,
  StepTimelinePropsSchema,
  SummaryCalloutPropsSchema,
  compileExplainerToSpec,
  parseExplainer,
  type ParseExplainerResult,
} from "./explainer";
import {
  BeforeAfterView,
  BlockFallbackView,
  EvidenceDrawerView,
  ExplainerRootView,
  ExplainerRuntimeContext,
  FileRefView,
  FlowDiagramView,
  MetricStripView,
  OptionMatrixView,
  RiskListView,
  ScreenshotCompareView,
  StepTimelineView,
  SummaryCalloutView,
} from "./ExplainerPrimitives";

const legacyText = z.string().max(195);

const explainerCatalog = defineCatalog(schema, {
  components: {
    // Legacy micro-components (preserved 100% for existing questions without `explainer`)
    Comparison: {
      props: z.object({ benefit: legacyText, cost: legacyText }),
      description: "One benefit and one limitation",
    },
    Sequence: {
      props: z.object({ steps: z.array(z.string()).max(10) }),
      description: "Ordered changes from the original choice",
    },

    // Internal root & per-block fallback containers
    ExplainerRoot: {
      props: z.object({ summary: z.string() }),
      description: "Container stack for coord.question_explainer.v1 blocks",
    },
    BlockFallback: {
      props: z.object({ blockType: z.string(), error: z.string() }),
      description: "Compact fallback notice when one block fails validation",
    },

    // 10 coord.question_explainer.v1 primitives
    SummaryCallout: {
      props: SummaryCalloutPropsSchema,
      description: "High-signal executive banner for blast radius, holds, or reversibility",
    },
    MetricStrip: {
      props: MetricStripPropsSchema,
      description: "2-4 compact tabular-nums KPI tiles",
    },
    FlowDiagram: {
      props: FlowDiagramPropsSchema,
      description: "Deterministic inline SVG directed graph with clickable node inspector",
    },
    OptionMatrix: {
      props: OptionMatrixPropsSchema,
      description: "Side-by-side comparison matrix synced with choice radio cards",
    },
    BeforeAfter: {
      props: BeforeAfterPropsSchema,
      description: "Split or toggle comparison of Current vs. Proposed state",
    },
    StepTimeline: {
      props: StepTimelinePropsSchema,
      description: "Compact ordered stage rail showing progress and gates",
    },
    RiskList: {
      props: RiskListPropsSchema,
      description: "Scannable risk rows with severity, reversibility pill, and mitigation",
    },
    EvidenceDrawer: {
      props: EvidenceDrawerPropsSchema,
      description: "Collapsed-by-default details tray for supporting facts, refs, and code",
    },
    FileRef: {
      props: FileRefPropsSchema,
      description: "Safe reference card resolved exclusively via Coord catalog /api/files",
    },
    ScreenshotCompare: {
      props: ScreenshotComparePropsSchema,
      description: "Interactive side-by-side or wipe visual comparison of two catalog screenshots",
    },
  },
  actions: {
    selectChoice: {
      params: z.object({ choiceKey: ChoiceKeySchema }),
      description: "Select a matching question choice key from an OptionMatrix card",
    },
  },
});

const { registry } = defineRegistry(explainerCatalog, {
  components: {
    Comparison: ({ props }) => (
      <div className="space-y-2 text-sm leading-normal">
        <p className="flex gap-2.5 text-pretty">
          <Plus
            aria-label="Pro"
            className="mt-0.5 size-4 shrink-0 rounded-full bg-progress-soft text-progress-ink"
          />
          {props.benefit}
        </p>
        <p className="flex gap-2.5 text-pretty">
          <Minus
            aria-label="Con"
            className="mt-0.5 size-4 shrink-0 rounded-full bg-attention-soft text-attention-ink"
          />
          {props.cost}
        </p>
      </div>
    ),
    Sequence: ({ props }) => (
      <div className="my-3 flex flex-wrap items-center gap-2 rounded-md bg-muted p-3 text-xs tabular-nums">
        {props.steps.map((step, i) => (
          <span key={i} className="inline-flex items-center gap-2">
            {i > 0 && <ArrowRight className="size-3" />}
            {step}
          </span>
        ))}
      </div>
    ),
    ExplainerRoot: ({ props, children }) => (
      <ExplainerRootView summary={props.summary}>{children}</ExplainerRootView>
    ),
    BlockFallback: ({ props }) => (
      <BlockFallbackView blockType={props.blockType} error={props.error} />
    ),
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
  },
  actions: {
    selectChoice: async () => {},
  },
});

export function Visual({ question: q, index }: { question: Question; index: number }) {
  const [key, label] = q.choices[index];
  const card = q.comparison?.source === "Asker" ? q.comparison.cards[index] : undefined;
  const steps = label.match(/#\d+/g) ?? [];
  const ordered = steps.length >= 2 && steps.length <= 10 && /→/.test(label);
  if (!ordered && card?.key !== key) return null;
  return (
    <JSONUIProvider registry={registry} handlers={{}}>
      {ordered && (
        <Renderer
          registry={registry}
          spec={{ root: "order", elements: { order: { type: "Sequence", props: { steps } } } }}
        />
      )}
      {card && card.key === key && (
        <Renderer
          registry={registry}
          spec={{
            root: "compare",
            elements: {
              compare: {
                type: "Comparison",
                props: { benefit: card.benefit, cost: card.cost },
              },
            },
          }}
        />
      )}
    </JSONUIProvider>
  );
}

export function hasAttachedExplainer(explainer: unknown): boolean {
  return explainer !== undefined && explainer !== null && explainer !== "";
}

export function ExplainerSurface({
  question,
  selectedKey,
  onSelectChoice,
  catalog,
  token,
  parsed: precomputed,
}: {
  question: Question;
  selectedKey: string;
  onSelectChoice: (key: string) => void;
  catalog?: Catalog;
  token: string;
  parsed?: ParseExplainerResult | null;
}) {
  const validChoiceKeys = useMemo(
    () => new Set(options(question).map(([key]) => key)),
    [question],
  );

  const parsed = useMemo(() => {
    if (precomputed !== undefined) return precomputed;
    if (!hasAttachedExplainer(question.explainer)) return null;
    return parseExplainer(question.explainer, validChoiceKeys);
  }, [precomputed, question.explainer, validChoiceKeys]);

  const spec = useMemo(() => {
    if (!parsed || !parsed.ok) return null;
    return compileExplainerToSpec(parsed);
  }, [parsed]);

  const runtime = useMemo(
    () => ({
      questionRef: question.ref,
      selectedKey,
      validChoiceKeys,
      catalog,
      token,
    }),
    [question.ref, selectedKey, validChoiceKeys, catalog, token],
  );

  const handlers = useMemo(
    () => ({
      selectChoice: (params: Record<string, unknown>) => {
        const key = typeof params.choiceKey === "string" ? params.choiceKey : "";
        if (key && (!validChoiceKeys.size || key === MANUAL_CHOICE_KEY || validChoiceKeys.has(key))) {
          onSelectChoice(key);
        }
      },
    }),
    [onSelectChoice, validChoiceKeys],
  );

  if (!parsed) return null;

  if (!parsed.ok) {
    return (
      <div className="explainer-surface" data-explainer-fallback="top-level">
        <div className="ex-fallback-banner" role="status">
          <strong>Visual brief unavailable:</strong>
          <span>{parsed.error} Showing question text and choices below.</span>
        </div>
      </div>
    );
  }

  return (
    <ExplainerRuntimeContext.Provider value={runtime}>
      <JSONUIProvider registry={registry} handlers={handlers}>
        <Renderer registry={registry} spec={spec} />
      </JSONUIProvider>
    </ExplainerRuntimeContext.Provider>
  );
}
