import { Check, CircleAlert, CircleCheck, Clock3 } from "lucide-react";
import { Button } from "@/components/ui/button";
import { DetailDialog } from "@/components/DetailDialog";
import { isManualChoice, meaning, useDesk, type Tracked } from "./state";

const labels: Record<string, string> = {
  recording: "Checking source",
  recorded: "Recorded",
  sending: "Awaiting receipt",
  sent: "Awaiting acknowledgement",
  ack: "Acknowledged",
  progress: "In progress",
  proof: "Evidence ready",
  verified: "Verified",
  conflict: "Changed · Review again",
};
const toMs = (at: number) => (at > 0 && at < 1e11 ? at * 1000 : at);

export const status = (row: Tracked) => {
  if (row.reviewOutcome)
    return row.reviewOutcome.reference === row.ref ? "Merged" : "Replaced by " + row.reviewOutcome.reference;
  return row.flag || (row.receiptOnly ? "Review recorded" : labels[row.stage]);
};
export function Timeline({ row }: { row: Tracked }) {
  const { history, questions, open, submit, busy } = useDesk();
  const mentioned = new Set(row.history.at(-1)?.detail.match(/\bL[0-9]+\b/g));
  const nextReview =
    row.receiptOnly && row.choice === "change"
      ? questions.find((q) => q.kind === "look" && q.ref !== row.ref && mentioned.has(q.ref))
      : undefined;
  const related = history.filter((a) => a.batch === row.batch);
  const i = ["recording", "recorded", "sending", "sent", "ack", "progress", "proof", "verified"].indexOf(
    row.stage,
  );
  return (
    <section className="min-w-0 space-y-4 [overflow-wrap:anywhere]">
      <div className="flex flex-wrap items-center justify-between gap-2 text-xs tabular-nums text-muted-foreground">
        {row.ref} · Main coordinator
        <DetailDialog
          title="Message to Main coordinator"
          trigger={
            <Button size="sm" variant="outline">
              {related.length} answers · Message {row.batch.slice(0, 8)}
            </Button>
          }
        >
          <ul className="divide-y">
            {related.map((a) => (
              <li key={a.ref} className="space-y-2 py-3">
                <strong>{a.question.title}</strong>
                <p>{meaning(a.question, a.choice)}</p>
                <p>{a.note}</p>
                <small className="text-xs tabular-nums text-muted-foreground">
                  {a.ref} · {status(a)}
                </small>
              </li>
            ))}
          </ul>
        </DetailDialog>
      </div>
      <h2 className="question-title">{row.question.title}</h2>
      <div className="space-y-1.5 rounded-lg bg-muted/60 p-3">
        <p className={isManualChoice(row.choice) ? "text-xs font-semibold uppercase tracking-wide text-muted-foreground" : "question-copy font-medium"}>
          {meaning(row.question, row.choice)}
        </p>
        {row.note && (
          <p className={isManualChoice(row.choice) ? "question-copy font-medium whitespace-pre-wrap" : "question-copy whitespace-pre-wrap"}>
            {row.note}
          </p>
        )}
      </div>
      {row.stage === "sent" && <p className="text-sm text-muted-foreground" role="status">{row.history.at(-1)?.detail}</p>}
      {row.flag || i < 0 ? (
        <p className="flex gap-2 font-medium text-exception-ink">
          <CircleAlert className="size-5" />
          {status(row)}
        </p>
      ) : null}
      {row.receiptOnly && (
        <div className="flex flex-wrap items-center justify-between gap-2 text-sm">
          <span className="flex items-center gap-2 text-progress-ink">
            <CircleCheck className="size-4" />
            {row.reviewOutcome
              ? "#" + row.reviewOutcome.pr + " merged. GitHub confirmed the approval on " +
                row.reviewOutcome.head.slice(0, 8) + " for " + row.reviewOutcome.reference + "."
              : "Review recorded. No further action here."}
          </span>
          {nextReview && (
            <Button size="sm" variant="outline" onClick={() => open(nextReview.ref)}>
              Open review {nextReview.ref}
            </Button>
          )}
        </div>
      )}
      {i >= 0 && !row.receiptOnly && (
        <div className="flex flex-wrap justify-between gap-2 py-2 text-xs">
          {["Recorded", "Paseo accepted", "Acknowledged", "In progress", "Evidence", "Verified"].map((step, n) => {
            const done = i >= [1, 3, 4, 5, 6, 7][n];
            return (
              <span
                key={step}
                className={"flex items-center gap-1 " + (done ? "text-progress-ink" : "text-muted-foreground")}
              >
                {done ? <CircleCheck className="size-4" /> : <Clock3 className="size-4" />}
                {step}
              </span>
            );
          })}
        </div>
      )}
      <h3 className="font-semibold">Timeline</h3>
      <ol className="space-y-4">
        {[
          ...row.history.map((h) => ({ ...h, at: toMs(h.at) })),
          ...(row.reviewOutcome ? [{
            at: toMs(row.reviewOutcome.at), stage: status(row),
            detail: "Coord matched this review to the approved revision on GitHub."
          }] : []),
          ...row.notices.map((n) => ({
            at: toMs(n.at ?? 0),
            stage: (n.token ?? "").startsWith("handoff") ? "Handoff" : "Reminder",
            detail:
              n.state === "sent" ? "Paseo accepted the follow-up." : "Receipt uncertain. Check before retrying.",
          })),
        ]
          .sort((a, b) => a.at - b.at)
          .map((e, n) => (
            <li key={n} className="flex flex-wrap items-baseline gap-x-4 gap-y-1">
              <time className="w-24 shrink-0 text-xs tabular-nums text-muted-foreground">
                {new Date(e.at).toLocaleString("en-GB", {
                  timeZone: "Asia/Bangkok",
                  month: "short",
                  day: "numeric",
                  hour: "2-digit",
                  minute: "2-digit",
                })}
              </time>
              <div className="min-w-0 max-w-[70ch] flex-[1_1_16rem]">
                <b className="font-semibold">
                  {row.receiptOnly && e.stage === "proof" ? "Coordinator update" : (labels[e.stage] ?? e.stage)}
                </b>
                <p className="text-sm leading-relaxed whitespace-pre-wrap text-pretty text-muted-foreground">{e.detail}</p>
              </div>
            </li>
          ))}
      </ol>
      {row.stage === "proof" && !row.receiptOnly && (
        <Button disabled={busy} onClick={() => void submit("verify", row)}>
          <Check />
          Verify evidence and close follow-up
        </Button>
      )}
      {related.length > 1 && (
        <div className="flex flex-wrap items-center gap-2 border-t pt-4 text-xs">
          In this message{" "}
          {related
            .filter((a) => a.ref !== row.ref)
            .map((a) => (
              <Button key={a.ref} size="sm" variant="outline" onClick={() => open(a.ref)}>
                {a.ref} · {status(a)}
              </Button>
            ))}
        </div>
      )}
    </section>
  );
}
