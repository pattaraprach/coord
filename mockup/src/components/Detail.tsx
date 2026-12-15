import { useEffect, useRef, useState } from "react";
import {
  ArrowLeft,
  Check,
  FileText,
  Link2,
  RotateCcw,
  Server,
} from "lucide-react";
import { Badge } from "@/components/reui/badge";
import {
  AlertDialog,
  AlertDialogAction,
  AlertDialogCancel,
  AlertDialogContent,
  AlertDialogDescription,
  AlertDialogFooter,
  AlertDialogHeader,
  AlertDialogTitle,
} from "@/components/ui/alert-dialog";
import { Button } from "@/components/ui/button";

import { RadioGroup, RadioGroupItem } from "@/components/ui/radio-group";
import { WorkerIcon } from "@/components/WorkerIcon";
import type { DecisionOption, Item, Reservation } from "@/data/fixtures";
import { deliverableMeta, evidenceMeta, signalMeta } from "@/lib/signal";
import type { RecordedDecision } from "@/lib/store";
import { cn } from "@/lib/utils";

interface Props {
  item: Item;
  worker?: Reservation;
  decided?: RecordedDecision;
  onDecide: (itemId: string, optionId: string) => void;
  onUndo: (rec: RecordedDecision) => void;
  onBack?: () => void;
  onOpenHost: (host: string) => void;
  decisionFocusToken: number;
}

export function Detail({ item, worker, decided, onDecide, onUndo, onBack, onOpenHost, decisionFocusToken }: Props) {
  const s = signalMeta[item.signal];
  const scrollRef = useRef<HTMLDivElement>(null);
  const [flash, setFlash] = useState<string | null>(null);

  useEffect(() => {
    scrollRef.current?.scrollTo({ top: 0 });
  }, [item.id]);

  const jumpToEvidence = (id: string) => {
    const el = scrollRef.current?.querySelector<HTMLElement>(`[data-ev="${id}"]`);
    el?.scrollIntoView({ behavior: "smooth", block: "center" });
    setFlash(id);
    window.setTimeout(() => setFlash(null), 1400);
  };

  const total = item.deliverables.length;
  const proven = item.deliverables.filter((d) => d.status === "verified" || d.status === "waived").length;

  return (
    <article aria-label={`${item.id} detail`} className="flex min-h-0 min-w-0 flex-1 flex-col bg-card">
      <header className="flex h-14 shrink-0 items-center gap-2 border-b px-5 lg:px-7">
        {onBack && (
          <Button variant="ghost" size="icon-sm" onClick={onBack} aria-label="Back to list" className="-ml-2">
            <ArrowLeft />
          </Button>
        )}
        <span className="text-[13px] text-muted-foreground">{item.id}</span>
        {item.revision && <span className="text-[13px] text-muted-foreground">/ &nbsp; Revision {item.revision}</span>}
        <span className="ml-auto hidden text-[12px] text-muted-foreground sm:inline">Queued {item.queuedAt}</span>
      </header>
      <div ref={scrollRef} className="min-h-0 flex-1 overflow-y-auto overscroll-contain">
        <div className="mx-auto flex max-w-[792px] flex-col gap-8 px-5 pt-7 pb-20 lg:px-10 lg:pt-10">
          <section>
            {item.host && (
              <button type="button" onClick={() => onOpenHost(item.host!)}
                className="float-right ml-3 flex flex-col items-center gap-1 rounded-md text-xs text-muted-foreground hover:text-foreground"
                aria-label={`Show work on ${item.host}`}>
                {worker ? <WorkerIcon key={item.id + worker.state} state={worker.state} /> : <Server className="size-4" />}
                {item.host}
              </button>
            )}
            <div className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[13px] text-muted-foreground">
              <Badge variant={s.badge} radius="full">{s.label}</Badge>
              {item.stuck && <span>Since {item.stuck.since}</span>}
            </div>
            <h2 className="mt-4 text-[24px] leading-tight font-semibold tracking-tight">{item.title}</h2>
            <p className="clear-both mt-2 text-[14px] leading-[1.65] text-foreground/75">{item.stuck?.detail ?? item.headline}</p>
            {(!item.decision || decided) && item.nextActor !== "—" && (
              <div className="mt-4 flex flex-wrap gap-x-2 gap-y-1 text-[13px]">
                <span className="font-medium">{item.nextActor}</span><span>{item.nextAction}</span>
                <span className={cn("w-full text-muted-foreground",item.checkDue && "text-exception-ink")}>Next check · {item.nextCheck}</span>
              </div>
            )}
          </section>

          {/* Decision */}
          {item.decision && (
            <DecisionPanel
              key={item.id}
              item={item}
              decided={decided}
              onDecide={onDecide}
              onUndo={onUndo}
              focusToken={decisionFocusToken}
            />
          )}

          {/* Deliverables */}
          {total > 0 && (
            <section aria-labelledby="dl-h">
              <SectionHead id="dl-h" title={item.kind === "receipt" ? "Parts of this message" : "Deliverables"}>
                {item.kind !== "receipt" && (
                  <span className="tabular font-mono text-[11.5px] text-muted-foreground">
                    {proven} of {total} complete
                  </span>
                )}
              </SectionHead>
              <ol className="divide-y border-y">
                {item.deliverables.map((d) => (
                  <li key={d.id} className="flex items-center gap-3 py-3">
                    <span className={cn("grid size-4 shrink-0 place-items-center rounded-full border",
                      (d.status==="verified" || d.status==="waived") && "border-foreground bg-foreground text-white",
                      d.status==="in-progress" && !item.stuck && "border-blue-500")}>
                      {(d.status==="verified" || d.status==="waived") && <Check className="size-3" strokeWidth={2.5} />}
                      {d.status==="in-progress" && !item.stuck && <span className="size-2 rounded-full bg-blue-500" />}
                    </span>
                    <div className="min-w-0 flex-1">
                      <p className="text-[14px] font-medium">{d.name}</p>
                      <p className="text-[13px] text-muted-foreground">{d.criterion}</p>
                    </div>
                    <div className="flex shrink-0 flex-col items-end gap-1">
                      <span className={cn("text-xs text-muted-foreground", d.proof && "sr-only")}>{d.status === "in-progress" && item.stuck ? "On hold" : deliverableMeta[d.status].label}</span>
                      {d.proof && (
                        <button
                          type="button"
                          onClick={() => jumpToEvidence(d.proof!)}
                          className="flex items-center gap-1 text-[12px] text-muted-foreground underline-offset-2 hover:text-foreground hover:underline"
                        >
                          <Link2 className="size-3" /> {d.proof}
                        </button>
                      )}
                    </div>
                  </li>
                ))}
              </ol>
            </section>
          )}

          {/* Evidence */}
          {item.evidence.length > 0 && (
            <section aria-labelledby="ev-h">
              <SectionHead id="ev-h" title="Evidence" />
              <div className="overflow-x-auto rounded-lg border">
                <table className="w-full min-w-[520px] text-left text-[12.5px]">
                  <thead className="bg-muted/60 text-[11px] text-muted-foreground">
                    <tr>
                      <th className="px-3.5 py-2 font-medium">Result</th>
                      <th className="px-2 py-2 font-medium">Subject · version</th>
                      <th className="px-2 py-2 font-medium">Status</th>
                      <th className="px-3.5 py-2 text-right font-medium">At</th>
                    </tr>
                  </thead>
                  <tbody className="divide-y">
                    {item.evidence.map((e) => (
                      <tr
                        key={e.id}
                        data-ev={e.id}
                        className={cn("transition-colors duration-700", flash === e.id && "bg-attention-soft")}
                      >
                        <td className="px-3.5 py-2.5 align-top">
                          <p className="font-medium">{e.label}</p>
                          <p className="font-mono text-[10.5px] text-muted-foreground">{e.id}</p>
                          {e.note && <p className="mt-0.5 text-[11.5px] text-exception-ink">{e.note}</p>}
                        </td>
                        <td className="px-2 py-2.5 align-top text-muted-foreground">
                          {e.subject} · <span className="font-mono text-[11.5px] text-foreground">{e.version}</span>
                        </td>
                        <td className="px-2 py-2.5 align-top">
                          <Badge variant={evidenceMeta[e.result].badge} size="sm">
                            {evidenceMeta[e.result].label}
                          </Badge>
                        </td>
                        <td className="tabular px-3.5 py-2.5 text-right align-top font-mono text-[11.5px] text-muted-foreground">
                          {e.at}
                        </td>
                      </tr>
                    ))}
                  </tbody>
                </table>
              </div>
            </section>
          )}

          {/* Original wording */}
          {item.original && (
            <section aria-labelledby="ow-h">
              <SectionHead id="ow-h" title="Original wording" />
              <blockquote className="border-l-2 border-foreground/80 pl-4 text-sm leading-relaxed text-foreground/80">
                “{item.original}”
              </blockquote>
              {item.amendments?.map((a) => (
                <p key={a} className="mt-2 flex items-center gap-2 pl-4 text-[12.5px] text-muted-foreground">
                  <FileText className="size-3.5" aria-hidden /> {a}
                </p>
              ))}
            </section>
          )}

          {/* History */}
          <section aria-labelledby="hi-h">
            <SectionHead id="hi-h" title="History" />
            <ol className="relative flex flex-col gap-3 pl-5 before:absolute before:top-1.5 before:bottom-1.5 before:left-[5px] before:w-px before:bg-border">
              {item.history.map((h, i) => (
                <li key={i} className="relative text-[13px]">
                  <span
                    aria-hidden
                    className={cn(
                      "absolute top-[5px] -left-5 size-[11px] rounded-full border-2 border-card",
                      h.kind === "exception" ? "bg-exception" : h.kind === "decision" ? "bg-attention" : h.overnight ? "bg-ring" : "bg-muted-foreground/40",
                    )}
                  />
                  <span className="tabular mr-2 font-mono text-[11.5px] text-muted-foreground">{h.at}</span>
                  <span className="font-medium">{h.actor}</span> <span className="text-foreground/80">{h.text}</span>
                </li>
              ))}
            </ol>
          </section>
        </div>
      </div>
    </article>
  );
}

function DecisionPanel({
  item,
  decided,
  onDecide,
  onUndo,
  focusToken,
}: {
  item: Item;
  decided?: RecordedDecision;
  onDecide: (itemId: string, optionId: string) => void;
  onUndo: (rec: RecordedDecision) => void;
  focusToken: number;
}) {
  const d = item.decision!;

  const [choice, setChoice] = useState<string | null>(null);
  const [confirmOpen, setConfirmOpen] = useState(false);
  const panelRef = useRef<HTMLElement>(null);
  const chosen = d.options.find((o) => o.id === choice);

  // Only react to a fresh "d" press, not to a token left over from another item.
  const seenToken = useRef(focusToken);
  useEffect(() => {
    if (focusToken === seenToken.current || decided) return;
    seenToken.current = focusToken;
    panelRef.current?.scrollIntoView({ behavior: "smooth", block: "start" });
    const first = panelRef.current?.querySelector<HTMLElement>('[role="radio"]');
    first?.focus();
  }, [focusToken, decided]);

  if (decided) {
    return (
      <section aria-labelledby="dec-h" className="rounded-lg border border-progress/30 bg-progress-soft/60 px-4 py-3.5">
        <div className="flex items-start gap-3">
          <Check className="mt-0.5 size-4 shrink-0 text-progress-ink" aria-hidden />
          <div className="min-w-0 flex-1">
            <h3 id="dec-h" className="text-[11px] font-semibold tracking-[0.06em] text-muted-foreground uppercase">
              Decision recorded · <span className="tabular font-mono normal-case">{decided.at}</span>
            </h3>
            <p className="mt-1 font-semibold">{decided.optionLabel}</p>
            <p className="mt-0.5 text-[12.5px] text-muted-foreground">{d.question}</p>
          </div>
          <Button variant="outline" size="sm" onClick={() => onUndo(decided)}>
            <RotateCcw data-icon="inline-start" /> Undo
          </Button>
        </div>
      </section>
    );
  }

  const submit = () => {
    if (!chosen) return;
    if (chosen.safe && !chosen.scopeChange) onDecide(item.id, chosen.id);
    else setConfirmOpen(true);
  };

  return (
    <section
      ref={panelRef}
      aria-labelledby="dec-h"
      className="scroll-mt-5 rounded-xl border"
    >
      <div className="px-5 pt-4 pb-2">
        <h3 id="dec-h" className="text-[15px] leading-snug font-semibold">{d.question}</h3>
        <p className="mt-1.5 text-[13px] leading-relaxed text-muted-foreground">{d.context}</p>
      </div>
      <RadioGroup value={choice} onValueChange={setChoice} aria-label={d.question} className="gap-0 px-2 pb-2">
        {d.options.map((o) => <OptionCard key={o.id} option={o} selected={choice === o.id} />)}
      </RadioGroup>
      <div className="flex items-center justify-between gap-3 border-t bg-muted/35 px-5 py-3 rounded-b-xl">
        <span className="text-[12px] text-muted-foreground">{chosen ? "Next check · " + chosen.outcome.nextCheck : item.checkDue ? "Check overdue" : "Awaiting your decision"}</span>
        <Button onClick={submit} disabled={!chosen} size="sm">
          {chosen && !(chosen.safe && !chosen.scopeChange) ? "Review and confirm…" : "Record decision"}
        </Button>
      </div>

      <AlertDialog open={confirmOpen} onOpenChange={setConfirmOpen}>
        <AlertDialogContent className="sm:max-w-md">
          <AlertDialogHeader>
            <AlertDialogTitle>{chosen?.scopeChange ? "This changes what is owed" : "Confirm this decision"}</AlertDialogTitle>
            <AlertDialogDescription>{chosen?.consequence}</AlertDialogDescription>
          </AlertDialogHeader>
          <div className="rounded-md bg-muted px-3 py-2 text-[12.5px]">
            <p className="font-medium">{chosen?.label}</p>
            <p className="font-mono text-[11px] text-muted-foreground">{d.subject}</p>
          </div>
          <AlertDialogFooter>
            <AlertDialogCancel>Go back</AlertDialogCancel>
            <AlertDialogAction
              onClick={() => {
                if (chosen) onDecide(item.id, chosen.id);
                setConfirmOpen(false);
              }}
            >
              {chosen?.scopeChange ? "Record with my authority" : "Record decision"}
            </AlertDialogAction>
          </AlertDialogFooter>
        </AlertDialogContent>
      </AlertDialog>

      {/* Enter submits when a radio has focus. */}
      <EnterToSubmit panelRef={panelRef} onSubmit={submit} enabled={!!chosen && !confirmOpen} />
    </section>
  );
}

function EnterToSubmit({
  panelRef,
  onSubmit,
  enabled,
}: {
  panelRef: React.RefObject<HTMLElement | null>;
  onSubmit: () => void;
  enabled: boolean;
}) {
  useEffect(() => {
    const el = panelRef.current;
    if (!el) return;
    const h = (e: KeyboardEvent) => {
      if (e.key !== "Enter" || !enabled) return;
      const t = e.target as HTMLElement;
      if (t.getAttribute("role") !== "radio") return;
      e.preventDefault();
      onSubmit();
    };
    el.addEventListener("keydown", h);
    return () => el.removeEventListener("keydown", h);
  }, [panelRef, onSubmit, enabled]);
  return null;
}

function OptionCard({ option, selected }: { option: DecisionOption; selected: boolean }) {
  return (
    <label className={cn("flex cursor-pointer items-start gap-3 rounded-lg px-3 py-2.5 hover:bg-muted/70",selected && "bg-muted")}>
      <RadioGroupItem value={option.id} className="mt-0.5 shrink-0" />
      <span className="text-[14px]">
        <span className="font-medium">{option.label}</span>
        {option.scopeChange && <Badge variant="warning-light" className="ml-2" size="sm">Changes scope</Badge>}
        {selected && <span className="mt-1 block text-[13px] leading-relaxed text-muted-foreground">{option.consequence}</span>}
      </span>
    </label>
  );
}

function SectionHead({ id, title, children }: { id: string; title: string; children?: React.ReactNode }) {
  return (
    <div className="mb-2.5 flex items-baseline justify-between gap-3">
      <h3 id={id} className="text-[15px] font-semibold">
        {title}
      </h3>
      {children}
    </div>
  );
}
