import { reportLine } from "./decision-layout";

export function DecisionReport({ lines, original }: { lines: string[]; original: string }) {
  return (
    <div className="divide-y text-sm leading-relaxed">
      {lines.map(reportLine).map(({ heading, body, changes }, index) => (
        <section
          key={index}
          tabIndex={index === 0 ? 0 : undefined}
          className="space-y-1.5 py-4 first:pt-0 focus-visible:outline-ring focus-visible:-outline-offset-2"
        >
          {heading && <h3 className="font-semibold">{heading}</h3>}
          <p>{body}</p>
          {changes && (
            <div className="mt-3 overflow-hidden rounded-lg border">
              {changes.map(({ context, before, after }, i) => (
                <div key={i} className="grid gap-2 border-b p-3 last:border-0 odd:bg-muted/40 sm:grid-cols-2 sm:gap-4">
                  <p className="text-muted-foreground">
                    <span className="block text-xs font-medium">Before</span>
                    {context}{before}
                  </p>
                  <p>
                    <span className="block text-xs font-medium text-progress-ink">After</span>
                    {after}
                  </p>
                </div>
              ))}
            </div>
          )}
        </section>
      ))}
      <details className="pt-3">
        <summary className="cursor-pointer font-medium text-muted-foreground">Original question</summary>
        <p className="mt-3 whitespace-pre-wrap">{original}</p>
      </details>
    </div>
  );
}
