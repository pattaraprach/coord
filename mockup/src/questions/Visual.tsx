import { defineCatalog } from "@json-render/core";
import { schema } from "@json-render/react/schema";
import { JSONUIProvider, Renderer, defineRegistry } from "@json-render/react";
import { z } from "zod";
import { Plus, Minus, ArrowRight } from "lucide-react";
import type { Question } from "./state";

const text = z.string().max(195);
const catalog = defineCatalog(schema, {
  components: {
    Comparison: {
      props: z.object({ benefit: text, cost: text, explanation: text.nullable() }),
      description: "One benefit and one limitation",
    },
    Sequence: {
      props: z.object({ steps: z.array(z.string()).max(10) }),
      description: "Ordered changes from the original choice",
    },
  },
  actions: {},
});
const { registry } = defineRegistry(catalog, {
  components: {
    Comparison: ({ props }) => (
      <div className="mt-3 space-y-2 text-[13px] leading-5">
        {props.explanation && <p className="text-muted-foreground">{props.explanation}</p>}
        <p className="flex gap-2">
          <Plus
            aria-label="Pro"
            className="mt-0.5 size-4 shrink-0 rounded-full bg-progress-soft text-progress-ink"
          />
          {props.benefit}
        </p>
        <p className="flex gap-2">
          <Minus
            aria-label="Con"
            className="mt-0.5 size-4 shrink-0 rounded-full bg-attention-soft text-attention-ink"
          />
          {props.cost}
        </p>
      </div>
    ),
    Sequence: ({ props }) => (
      <div className="my-3 flex flex-wrap items-center gap-2 rounded-md bg-muted p-3 text-xs">
        {props.steps.map((step, i) => (
          <span key={i} className="inline-flex items-center gap-2">
            {i > 0 && <ArrowRight className="size-3" />}
            {step}
          </span>
        ))}
      </div>
    ),
  },
});
export function Visual({ question: q, index }: { question: Question; index: number }) {
  const [key, label] = q.choices[index];
  const card = q.comparison?.cards[index];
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
                props: { benefit: card.benefit, cost: card.cost, explanation: card.explanation ?? null },
              },
            },
          }}
        />
      )}
    </JSONUIProvider>
  );
}
