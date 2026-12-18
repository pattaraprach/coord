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
  const { prompt, example, holds, report, builds, isLong } = decisionLayout(q.body);
  const brief = !explainerValid && isLong && q.kind === "q" && !q.external;
  const focus = brief && (example ? "How should we handle the repeated wording?" : prompt);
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
          {brief && !focus && report.length > 0 && (
            <p className="question-copy line-clamp-3">{report[0]}</p>
          )}
          {!brief && q.body && <p className="question-copy whitespace-pre-wrap">{q.body}</p>}
          {brief && holds.map((line,i) => (
            <p key={i} className="flex items-start gap-2 text-sm font-medium text-pretty text-attention-ink">
              <PauseCircle className="mt-0.5 size-4 shrink-0" />{line}
            </p>
          ))}
          {(brief || files.length > 0) && (
            <div className="flex flex-wrap items-center gap-2">
              <Gallery files={files} token={token} title={q.title} inline={q.kind === "look"} evidence={q.kind === "q"} />
              {brief && report.length > 0 && (
                <DetailDialog title={q.title} trigger={
                  <Button size="sm" variant="outline"><ClipboardList />{builds.length ? "QA report" : "Full details"}</Button>
                }>
                  <DecisionReport lines={report} original={q.body} />
                </DetailDialog>
              )}
              {brief && builds.length > 0 && (
                <DetailDialog title="Test build" trigger={<Button size="sm" variant="outline"><Monitor />Test build</Button>}>
                  <div className="question-copy space-y-4">{builds.map((line,i) => <BuildInstructions line={line} key={i} />)}</div>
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
