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
        <li>Run in Terminal<code className="mt-2 block select-all rounded-lg bg-muted p-3 text-sm">{parts[2]}</code></li>
        <li>Open in your browser<code className="mt-2 block select-all rounded-lg bg-muted p-3 text-sm">{parts[3].replace(/\.$/, "")}</code></li>
      </ol>
      <p className="leading-relaxed">{parts[4]}</p>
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

export function DecisionBrief({ q, files, token }: { q: Question; files: Item[]; token: string }) {
  const { prompt, example, holds, report, builds, isLong } = decisionLayout(q.body);
  const brief = isLong && q.kind === "q" && !q.external;
  const focus = brief && (example ? "How should we handle the repeated wording?" : prompt);
  const missing = q.images.length - files.length;
  return (
    <>
      <div className="space-y-1.5">
        {focus && <p className="text-sm font-medium text-muted-foreground">{q.title}</p>}
        <h2 className="text-xl font-semibold leading-snug tracking-tight md:text-2xl">{focus || q.title}</h2>
      </div>
      {brief && example && (
        <div className="space-y-1 rounded-lg bg-muted/70 px-4 py-3">
          <p className="text-xs font-medium text-muted-foreground">Current wording</p>
          <blockquote className="max-w-[75ch] text-sm leading-relaxed">{example}</blockquote>
        </div>
      )}
      {brief && !focus && report.length > 0 && (
        <p className="line-clamp-3 max-w-[75ch] text-sm text-muted-foreground">{report[0]}</p>
      )}
      {!brief && q.body && <p className="max-w-[75ch] whitespace-pre-wrap text-muted-foreground">{q.body}</p>}
      {brief && holds.map((line,i) => (
        <p key={i} className="flex items-start gap-2 text-sm text-attention-ink">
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
              <div className="space-y-4 text-sm">{builds.map((line,i) => <BuildInstructions line={line} key={i} />)}</div>
            </DetailDialog>
          )}
        </div>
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
