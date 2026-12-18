import type { ReactNode } from "react";
import { ClipboardList, Monitor, PauseCircle } from "lucide-react";
import { Button } from "@/components/ui/button";
import { DetailDialog } from "@/components/DetailDialog";
import type { Item } from "@/lib/inventory";
import type { Question } from "./state";
import { Gallery } from "./WorkLinks";
import { DecisionReport } from "./DecisionReport";
import { decisionLayout } from "./decision-layout";

function BuildInstructions({ line }: { line: string }) {
  const parts = line.match(/^TEST BUILD (\(.+?\)):\s*in Terminal run (ssh [^\n]+?) and open (https?:\/\/\S+)\s*(.*)$/i);
  if (!parts) return <p>{line}</p>;
  return (
    <div className="space-y-4">
      <h3 className="font-medium">{parts[1].slice(1, -1)}</h3>
      <ol className="list-decimal space-y-4 pl-5">
        <li>Run in Terminal<code className="mt-2 block select-all rounded-lg bg-muted p-3 text-sm leading-normal [font-family:var(--mono)]">{parts[2]}</code></li>
        <li>Open in your browser<code className="mt-2 block select-all rounded-lg bg-muted p-3 text-sm leading-normal [font-family:var(--mono)]">{parts[3].replace(/\.$/, "")}</code></li>
      </ol>
      <p className="text-pretty">{parts[4]}</p>
    </div>
  );
}

export function decisionFiles(q: Question, catalog?: Item[]) {
  return q.images.flatMap((im, index): Item[] => {
    if (!im.id) return [];
    if (im.remote) {
      const title = im.caption || "Screenshot " + (index + 1);
      return [{ id: im.id, path: title, title, caption: title, group: q.ref, refs: q.refs,
        kind: "image", approved: false, updated: 0 }];
    }
    const file = catalog?.find(f => f.id === im.id && !f.missing);
    return file ? [file] : [];
  });
}

const MAX_INLINE_POINTS = 4;

export function DecisionBrief({
  q,
  files,
  token,
  explainerSlot,
  explainerValid = false,
}: {
  q: Question;
  files: Item[];
  token: string;
  explainerSlot?: ReactNode;
  explainerValid?: boolean;
}) {
  const { prompt, example, lead, points, tail, holds, report, builds, isLong } = decisionLayout(q.body);
  const brief = !explainerValid && isLong && q.kind === "q" && !q.external;
  const focus = brief && (example ? "How should we handle the repeated wording?" : prompt);
  const hasStructuredPoints = points.length >= 2;
  const visiblePoints = hasStructuredPoints ? points.slice(0, MAX_INLINE_POINTS) : [];
  const hiddenPointCount = hasStructuredPoints ? Math.max(0, points.length - MAX_INLINE_POINTS) : 0;
  const showFullDetails = report.length > 0 && ((brief && isLong) || (hasStructuredPoints && (isLong || hiddenPointCount > 0)));
  const showBuilds = (brief || hasStructuredPoints) && builds.length > 0;
  const showHolds = (brief || hasStructuredPoints) && holds.length > 0;
  const showActions = showFullDetails || showBuilds || files.length > 0;
  const missing = q.images.length - files.length;
  return (
    <>
      <div className="space-y-1.5">
        <h2 className="question-title">{focus || q.title}</h2>
        {focus && <p className="max-w-[70ch] text-sm text-pretty text-muted-foreground">{q.title}</p>}
      </div>
      {explainerSlot}
      {explainerValid ? (
        <>
          {q.body && (
            <details className="ex-drawer" data-original-body-disclosure>
              <summary>
                <span>
                  <span className="ex-drawer-chevron" aria-hidden>
                    ▸
                  </span>
                  Original coordinator text
                </span>
              </summary>
              <div className="ex-drawer-body">
                <p className="question-copy m-0 whitespace-pre-wrap text-sm">{q.body}</p>
              </div>
            </details>
          )}
          {files.length > 0 && (
            <div className="flex flex-wrap items-center gap-2">
              <Gallery files={files} token={token} title={q.title} inline={q.kind === "look"} evidence={q.kind === "q"} />
            </div>
          )}
        </>
      ) : (
        <>
          {brief && example && (
            <div className="space-y-1 rounded-lg bg-muted/70 px-4 py-3">
              <p className="text-xs font-medium text-muted-foreground">Current wording</p>
              <blockquote className="question-copy">{example}</blockquote>
            </div>
          )}
          {hasStructuredPoints ? (
            <div className="space-y-2.5">
              {lead && (
                <p className="question-copy line-clamp-3 text-foreground">{lead}</p>
              )}
              <ol className="max-w-[70ch] list-none space-y-2 border-l-2 border-border pl-3.5">
                {visiblePoints.map((point, i) => (
                  <li key={i} className="flex items-start gap-2.5 text-sm leading-relaxed text-foreground">
                    <span
                      aria-hidden="true"
                      className="mt-0.5 inline-flex size-5 shrink-0 items-center justify-center rounded-full bg-muted text-xs font-semibold tabular-nums text-muted-foreground"
                    >
                      {i + 1}
                    </span>
                    <span className={showFullDetails ? "min-w-0 line-clamp-4 text-pretty" : "min-w-0 text-pretty"}>
                      {point}
                    </span>
                  </li>
                ))}
              </ol>
              {hiddenPointCount > 0 && (
                <p className="text-xs font-medium text-muted-foreground">
                  +{hiddenPointCount} more {hiddenPointCount === 1 ? "item" : "items"} in Full details
                </p>
              )}
              {tail && (
                <p className="question-copy line-clamp-2 text-sm text-muted-foreground">{tail}</p>
              )}
              {!focus && prompt && (
                <p className="question-copy text-sm font-medium text-foreground">{prompt}</p>
              )}
            </div>
          ) : (
            <>
              {brief && !focus && report.length > 0 && (
                <p className="question-copy line-clamp-3">{lead ?? report[0]}</p>
              )}
              {!brief && q.body && <p className="question-copy whitespace-pre-wrap">{q.body}</p>}
            </>
          )}
          {showHolds && holds.map((line, i) => (
            <p key={i} className="flex max-w-[70ch] items-start gap-2 text-sm font-medium text-pretty text-attention-ink">
              <PauseCircle className="mt-0.5 size-4 shrink-0" />
              <span className="min-w-0 line-clamp-3">{line}</span>
            </p>
          ))}
          {showActions && (
            <div className="flex flex-wrap items-center gap-2">
              <Gallery files={files} token={token} title={q.title} inline={q.kind === "look"} evidence={q.kind === "q"} />
              {showFullDetails && (
                <DetailDialog title={q.title} trigger={
                  <Button size="sm" variant="outline"><ClipboardList />{builds.length ? "QA report" : "Full details"}</Button>
                }>
                  <DecisionReport lines={report} original={q.body} />
                </DetailDialog>
              )}
              {showBuilds && (
                <DetailDialog title="Test build" trigger={<Button size="sm" variant="outline"><Monitor />Test build</Button>}>
                  <div className="question-copy space-y-4">{builds.map((line, i) => <BuildInstructions line={line} key={i} />)}</div>
                </DetailDialog>
              )}
            </div>
          )}
        </>
      )}
      {missing > 0 && (
        <p className="text-sm text-attention-ink" role="status">
          {missing} of {q.images.length} images unavailable or changed. {q.kind === "look" && "Acceptance is paused. "}
          {q.images.filter(im => !files.some(f => f.id === im.id)).map(im => im.caption).filter(Boolean).join(" · ")}
        </p>
      )}
    </>
  );
}
