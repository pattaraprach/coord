import { Check, ChevronRight, Inbox, MessageSquareText, Pencil, Send } from "lucide-react";
import { Button } from "@/components/ui/button";
import { Dialog, DialogContent, DialogTitle, DialogTrigger } from "@/components/ui/dialog";
import { meaning, useDesk } from "./state";

export function Island() {
  const { queue, get, busy, blocked, showReview, review, open, submit, edit, error, stale } = useDesk();
  if (!queue.length) return null;
  const n = queue.length;
  return (
    <div className="fixed inset-x-0 top-[max(0.25rem,env(safe-area-inset-top))] z-30 mx-auto flex w-fit max-w-full md:left-[200px] items-center gap-1 rounded-full bg-foreground p-1.5 text-sm font-medium tabular-nums text-background shadow-lg">
      <Dialog open={showReview} onOpenChange={review}>
        <DialogTrigger
          aria-label="Review answers"
          className="inline-flex cursor-pointer items-center gap-2 rounded-full px-2 py-2 hover:bg-background/15"
        >
          <Check className="size-4 rounded-full bg-progress-soft p-0.5 text-progress-ink max-[390px]:hidden" />
          <span aria-live="polite">
            {n}
            <span className="max-[350px]:sr-only"> answered</span>
          </span>
          <span className="hidden border-l border-background/30 pl-3 text-background xl:inline">Review</span>
          <ChevronRight className="size-3.5" />
        </DialogTrigger>
        <DialogContent className="flex max-h-[88dvh] flex-col gap-3">
          <DialogTitle>
            Review {n} {n === 1 ? "answer" : "answers"}
          </DialogTitle>
          <p className="flex gap-2 text-sm text-muted-foreground">
            <MessageSquareText className="size-4" />
            One message to Main coordinator
          </p>
          <div className="divide-y overflow-auto border-y">
            {queue.map((q) => {
              const d = get(q);
              return (
                <section key={q.ref} className="space-y-2 py-4 [overflow-wrap:anywhere]">
                  <small className="text-xs tabular-nums text-muted-foreground">{q.ref}</small>
                  <h3 className="text-base leading-snug font-semibold text-balance">{q.title}</h3>
                  <p className="question-copy font-medium">{meaning(q, d.key)}</p>
                  {d.note && <blockquote className="border-l-2 pl-3 whitespace-pre-wrap">{d.note}</blockquote>}
                  <div className="flex gap-2">
                    <Button disabled={busy} variant="outline" size="sm" onClick={() => open(q.ref)}>
                      <Pencil />
                      Edit
                    </Button>
                    <Button
                      disabled={busy}
                      variant="ghost"
                      size="sm"
                      onClick={() => {
                        if (n === 1) review(false);
                        edit(q, { saved: true });
                      }}
                    >
                      <Inbox />
                      Move to drafts
                    </Button>
                  </div>
                </section>
              );
            })}
          </div>
          {error && <p role="alert">{error}</p>}
          <div className="flex items-center justify-between gap-3">
            <small className="text-xs text-muted-foreground">Only listed answers will be sent.</small>
            <Button disabled={blocked} onClick={() => void submit("send")}>
              <Send />
              {busy ? "Sending…" : "Send now"}
            </Button>
          </div>
        </DialogContent>
      </Dialog>
      <button
        disabled={busy}
        className="flex cursor-pointer items-center gap-1.5 rounded-full bg-background px-3 py-2 font-semibold text-foreground hover:bg-accent disabled:opacity-60"
        onClick={() => (blocked || stale.length ? review(true) : void submit("send"))}
      >
        <Send className="size-4 max-[480px]:hidden" />
        {busy ? "Saving…" : blocked ? "Check status" : "Send now"}
      </button>
    </div>
  );
}
