import { useState } from "react";
import { ArrowRight, Search, Undo2 } from "lucide-react";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import { Dialog, DialogClose, DialogContent, DialogTitle } from "@/components/ui/dialog";
import { Input } from "@/components/ui/input";
import { ago } from "@/lib/age";
import { MANUAL_CHOICE_KEY } from "@/lib/domain-constants";
import { useDesk } from "./state";
import { Timeline } from "./Timeline";
import type { Prep, Waiting } from "./triage";

const tone: Record<Prep, "secondary" | "outline" | "info-light" | "warning-light"> = {
  "No choices yet": "outline",
  "Parked note": "secondary",
  "Coordinator prep": "secondary",
  Stalled: "warning-light",
  "Coordinator follow-up": "info-light",
};

function Detail({ item }: { item: Waiting }) {
  if (item.kind === "followup") return <Timeline row={item.row} />;
  return <WaitingQuestionDetail item={item} />;
}

function WaitingQuestionDetail({ item }: { item: Extract<Waiting, { kind: "question" }> }) {
  const { get, edit, remove, valid, busy, queue, review } = useDesk();
  const d = get(item.q);
  const queued = queue.includes(item.q);
  const [reply, setReply] = useState(d.note);
  const trimmed = reply.trim();
  const canQueue = valid(item.q) && !busy && trimmed.length > 0 && (!queued || reply !== d.note);
  const fieldId = `manual-reply-${item.ref}`;
  return (
    <div className="space-y-4 text-sm">
      <p className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground tabular-nums">
        <Badge variant={tone[item.prep]}>{item.prep}</Badge>
        {queued && <Badge variant="success-light">Queued</Badge>}
        {item.ref} · Updated {item.q.updated.slice(0, 10)}
        {item.q.refs.length > 0 && " · " + item.q.refs.join(" · ")}
      </p>
      <p className="question-copy whitespace-pre-wrap">{item.q.body || item.title}</p>
      <p className="text-muted-foreground">{item.detail} When options are ready it moves to Needs your decision.</p>
      {!valid(item.q) ? (
        <p role="alert" className="text-exception-ink">
          The question or recipient changed. Check the held draft above.
        </p>
      ) : (
        <div className="space-y-2.5 rounded-xl border bg-muted/30 p-3.5">
          <div className="space-y-0.5">
            <label htmlFor={fieldId} className="block text-sm font-medium text-foreground">
              Manual reply
            </label>
            <p className="text-xs text-muted-foreground">
              Send your own decision or instruction to Main coordinator without waiting for options.
            </p>
          </div>
          <textarea
            id={fieldId}
            disabled={busy}
            maxLength={2500}
            placeholder="Type your manual reply to Main coordinator…"
            aria-label="Manual reply"
            className="min-h-24 w-full rounded-md border bg-background p-3 text-sm leading-normal"
            value={reply}
            onChange={(e) => setReply(e.target.value)}
          />
          <div className="flex flex-wrap items-center gap-2">
            <Button
              size="sm"
              variant={queued ? "outline" : "default"}
              disabled={!canQueue}
              onClick={() => edit(item.q, { key: MANUAL_CHOICE_KEY, note: reply, saved: false })}
            >
              {queued && reply !== d.note ? "Update queued reply" : "Queue manual reply"}
            </Button>
            {queued && (
              <DialogClose render={<Button size="sm" disabled={busy} />} onClick={() => review(true)}>
                Review &amp; send
                <ArrowRight />
              </DialogClose>
            )}
            {(queued || d.note || d.key) && (
              <Button
                size="sm"
                variant="ghost"
                disabled={busy}
                onClick={() => {
                  remove(item.q.ref);
                  setReply("");
                }}
              >
                <Undo2 />
                Clear
              </Button>
            )}
            <span className="ml-auto text-xs text-muted-foreground">
              {queued ? "Queued to send" : d.saved ? "Saved in drafts" : "Not queued yet"}
            </span>
          </div>
        </div>
      )}
    </div>
  );
}

export function CoordinatorQueue({ items, focus }: { items: Waiting[]; focus?: string }) {
  const { queue, selected } = useDesk();
  const targetRef = focus ?? selected;
  const find = (id: string) => (id ? items.find((i) => i.id === id || i.ref === id) ?? null : null);
  const [text, search] = useState("");
  const [filter, setFilter] = useState<Prep | "">("");
  const [picked, pick] = useState<Waiting | null>(() => find(targetRef));
  const [routed, setRouted] = useState(() => (find(targetRef) ? targetRef : ""));
  if (targetRef && routed !== targetRef) {
    const hit = find(targetRef);
    if (hit) {
      setRouted(targetRef);
      pick(hit);
    }
  }
  const now = Date.now();
  const kinds = [...new Set(items.map((i) => i.prep))];
  const needle = text.trim().toLowerCase();
  const shown = items.filter(
    (i) =>
      (!filter || i.prep === filter) &&
      (!needle || (i.ref + " " + i.title + " " + i.detail).toLowerCase().includes(needle)),
  );
  if (!items.length)
    return <p className="py-10 text-center text-sm text-muted-foreground">Nothing is waiting on the coordinator.</p>;
  return (
    <section className="min-w-0 space-y-3">
      <p className="text-sm text-muted-foreground">
        Open any waiting question to send a manual reply; follow-up items show delivery status.
      </p>
      <div className="flex flex-wrap items-center gap-2">
        <div className="relative min-w-48 flex-1 sm:max-w-xs">
          <Search className="absolute top-2.5 left-3 size-4 text-muted-foreground" aria-hidden />
          <Input
            aria-label="Search coordinator items"
            type="search"
            className="pl-9"
            placeholder="Find ref or title"
            value={text}
            onChange={(e) => search(e.target.value)}
          />
        </div>
        <div className="flex flex-wrap gap-1" role="group" aria-label="Filter by status">
          {(["", ...kinds] as const).map((k) => (
            <button
              key={k || "all"}
              type="button"
              aria-pressed={filter === k}
              onClick={() => setFilter(k)}
              className="cursor-pointer rounded-md px-2.5 py-1.5 text-xs font-medium text-muted-foreground hover:bg-muted aria-pressed:bg-foreground aria-pressed:text-background"
            >
              {k || "All"} <span className="tabular-nums opacity-70">{k ? items.filter((i) => i.prep === k).length : items.length}</span>
            </button>
          ))}
        </div>
      </div>
      <ul className="divide-y border-y">
        {shown.map((item) => (
          <li key={item.id}>
            <button
              type="button"
              onClick={() => pick(item)}
              className="grid w-full cursor-pointer grid-cols-[auto_minmax(0,1fr)] items-center gap-x-3 gap-y-1 px-1 py-2.5 text-left hover:bg-muted/60 sm:grid-cols-[4.5rem_minmax(0,1fr)_auto_auto]"
            >
              <span className="text-xs font-medium text-muted-foreground tabular-nums">{item.ref}</span>
              <span className="truncate text-sm" title={item.title}>
                {item.title}
              </span>
              <span className="col-start-2 flex flex-wrap items-center gap-2 sm:col-start-auto">
                <Badge variant={tone[item.prep]}>{item.prep}</Badge>
                {item.kind === "question" && queue.includes(item.q) && (
                  <Badge variant="success-light">Queued</Badge>
                )}
                {item.kind === "followup" && (
                  <span className="text-xs text-muted-foreground">{item.detail}</span>
                )}
              </span>
              <span className="hidden text-xs text-muted-foreground tabular-nums sm:block">{ago(item.at, now)}</span>
            </button>
          </li>
        ))}
      </ul>
      {!shown.length && <p className="text-sm text-muted-foreground">No matching items.</p>}
      <Dialog open={!!picked} onOpenChange={(next) => !next && pick(null)}>
        <DialogContent className="max-h-[90dvh] grid-rows-[auto_minmax(0,1fr)] sm:max-w-2xl">
          <DialogTitle className="max-h-[25dvh] overflow-auto pr-9 leading-snug [overflow-wrap:anywhere]">
            {picked && picked.ref + " · " + picked.title}
          </DialogTitle>
          <div className="min-w-0 overflow-auto overscroll-contain [overflow-wrap:anywhere]">
            {picked && <Detail key={picked.id} item={picked} />}
          </div>
        </DialogContent>
      </Dialog>
    </section>
  );
}
