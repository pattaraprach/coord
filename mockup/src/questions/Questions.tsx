import { useState } from "react";
import {
  ExternalLink,
  ArrowRight,
  Check,
  Eye,
  MessageCircle,
  Undo2,
  Lightbulb,
  RefreshCw,
  ChevronLeft,
  Inbox,
} from "lucide-react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import "./questions.css";
import { type Question, useDesk, options } from "./state";
import { Visual } from "./Visual";
import { DecisionBrief, decisionFiles } from "./DecisionBrief";
import { Timeline, status } from "./Timeline";

export function Summary() {
  const { questions, history, open, error, data, queue } = useDesk();
  const todo = questions.filter((q) => q.kind === "q" && !queue.includes(q));
  const pending = history.filter((a) => !a.receiptOnly && !["verified", "conflict"].includes(a.stage));
  const flags = pending.filter((a) => a.flag || a.stage === "proof");
  const reviews = questions.filter(q => q.kind === "look").length;
  if (data.checked && !error && !todo.length && !reviews && !pending.length) return null;
  return (
    <button className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1 text-left text-xs text-foreground hover:underline"
      onClick={() => open(flags[0]?.ref || todo[0]?.ref || "")}>
      <MessageCircle className="size-4" />
      <span className="font-medium">{data.checked ? [
        todo.length && todo.length + (todo.length === 1 ? " decision" : " decisions"),
        reviews && reviews + (reviews === 1 ? " review" : " reviews"),
        pending.length && pending.length + " in follow-up",
      ].filter(Boolean).join(" · ") || "Questions" : "Checking questions…"}</span>
      {!!flags.length && <span className="text-attention-ink">{flags.length} to check</span>}
      {error && <span role="alert" className="text-exception-ink">{error}</span>}
    </button>
  );
}

function Decide({ q }: { q: Question }) {
  const { get, edit, remove, valid, busy, queue, questions, token, catalog, go, open, review } = useDesk();
  const d = get(q),
    picked = queue.includes(q);
  const [note, expand] = useState(!!d.note);
  const next =
    questions.find((x) => x.kind === "q" && !queue.includes(x) && !get(x).saved && x.ref !== q.ref) ??
    questions.find((x) => x.kind === "look" && x.ref !== q.ref && !queue.includes(x) && !get(x).saved);
  const files = decisionFiles(q, catalog?.items);
  const choices = options(q);
  const reporting = !!q.external?.report && d.key === q.external.report;
  const needsNote = q.kind === "look" && d.key === "change";
  return (
    <section className="@container min-w-0 space-y-3 [overflow-wrap:anywhere]">
      <div className="flex flex-wrap items-center gap-2 text-xs tabular-nums text-muted-foreground">
        {q.ref} · Main coordinator{" "}
        {q.refs
          .filter((id) => !q.external || !id.startsWith("#"))
          .map((id) => (
            <Button key={id} size="sm" variant="outline" onClick={() => go("files", id)}>
              {id} · Files
            </Button>
          ))}
      </div>
      <DecisionBrief q={q} files={files} token={token} />
      {q.kind === "later" ? (
        <p>Parked for later.</p>
      ) : !choices.length ? (
        <p>Waiting for the coordinator to supply choices.</p>
      ) : !valid(q) ? (
        <p role="alert">The question or recipient changed. Check the held draft above.</p>
      ) : (
        <>
          {q.external && (
            <div className="flex flex-wrap items-center gap-3 text-sm">
              {q.external.url ? (
                <a
                  target="_blank"
                  rel="noopener noreferrer"
                  href={q.external.url}
                  className="inline-flex items-center gap-2 font-medium text-primary underline underline-offset-4"
                >
                  Review on GitHub <ExternalLink className="size-4" />
                </a>
              ) : (
                <strong>Review on GitHub</strong>
              )}
              {q.external.keys.includes(q.rec) && (
                <span className="text-muted-foreground">Main recommends approval{q.why ? " · " + q.why : ""}</span>
              )}
            </div>
          )}
          <fieldset aria-label="Answer" disabled={busy} className="grid min-w-0 gap-3 @min-[40rem]:grid-cols-2">
            {choices.map(([key, label], index) => (
              <label
                key={key}
                className={
                  "min-w-0 cursor-pointer rounded-xl border p-4 text-sm leading-normal hover:border-ring has-[:checked]:border-ring has-[:checked]:bg-accent/50 " +
                  (q.comparison ? "grid grid-rows-[auto_1fr] gap-3 @min-[40rem]:row-span-2 @min-[40rem]:grid-rows-subgrid" : "space-y-2")
                }
              >
                <div className="space-y-1.5">
                  <span className="flex items-start gap-2.5 text-base leading-snug font-semibold text-pretty">
                    <input
                      className="mt-1 size-4 shrink-0 accent-primary"
                      type="radio"
                      name="choice"
                      checked={d.key === key}
                      disabled={q.kind === "look" && key === "ok" && files.length < q.images.length}
                      onChange={() => edit(q, { key })}
                    />
                    {label}
                  </span>
                  {key === q.rec && (
                    <span className="block pl-6.5 text-xs font-medium text-primary">Recommended by asker</span>
                  )}
                </div>
                {key === q.external?.report && (
                  <p className="text-sm text-muted-foreground">
                    Tell Main you already approved. Coord checks the current revision when you send.
                  </p>
                )}
                {q.external && /^hold$/i.test(label) && (
                  <p className="text-sm text-muted-foreground">
                    Ask Main to pause this change. It will wait for a new decision.
                  </p>
                )}
                {q.kind === "q" && <Visual question={q} index={index} />}
              </label>
            ))}
          </fieldset>
          {q.rec && choices.some(([k]) => k === q.rec) && (
            <p className="flex max-w-[75ch] items-start gap-2 text-sm leading-relaxed text-pretty">
              <Lightbulb className="mt-0.5 size-4 shrink-0 text-primary" />
              {q.why || "The coordinator supplied no reason. Check before choosing."}
            </p>
          )}
          {q.kind === "q" && !q.external && !q.comparison && choices.length > 1 && (
            <p className="text-xs text-muted-foreground">
              The asker did not include trade-offs for these options.
            </p>
          )}
          {(note || needsNote || reporting || d.note) && (
            <textarea
              disabled={busy}
              maxLength={2500}
              placeholder={needsNote ? "Describe the required changes" : "Optional note"}
              aria-label="Answer note"
              className="min-h-20 w-full rounded-md border p-3 text-base leading-normal"
              value={d.note}
              onChange={(e) => edit(q, { note: e.target.value })}
            />
          )}
          <div className="flex flex-wrap items-center gap-2 border-t pt-4">
            <span className="mr-auto text-sm text-muted-foreground">
              {d.saved ? "Draft · excluded" : picked ? "Ready to send" : "Select an answer to queue it"}
            </span>
            {!note && !d.note && !needsNote && !reporting && (
              <Button size="sm" variant="ghost" onClick={() => expand(true)}>
                Add note
              </Button>
            )}
            {(d.note || d.key) && (
              <Button size="sm" disabled={busy} variant="ghost" onClick={() => remove(q.ref)}>
                <Undo2 />
                Clear
              </Button>
            )}
            {(picked || d.saved || d.note) && (
              <Button size="sm" disabled={busy} variant="outline" onClick={() => edit(q, { saved: !d.saved })}>
                <Inbox />
                {d.saved ? "Add to send list" : "Move to drafts"}
              </Button>
            )}
            {picked && (
              <Button disabled={busy} size="sm" onClick={() => (next ? open(next.ref) : review(true))}>
                {next ? "Next unanswered" : "Review answers"}
                <ArrowRight />
              </Button>
            )}
          </div>
        </>
      )}
    </section>
  );
}
export function Questions() {
  const {
    data,
    error,
    stale,
    remove,
    drafts,
    questions,
    history,
    queue,
    open,
    selected,
    busy,
    submit,
    list,
    toggle,
  } = useDesk();
  const [text, search] = useState("");
  const [later, show] = useState(false);
  const [past, showPast] = useState(false);
  const groups = ["Decisions", "Follow-up", "Reviews", "Later", "History"];
  const rows = [
    ...questions.map((q) => ({ q, group: q.kind === "q" ? 0 : q.kind === "look" ? 2 : 3, record: undefined })),
    ...history.map((h) => ({
      q: h.question,
      group: h.receiptOnly || ["verified", "conflict"].includes(h.stage) ? 4 : 1,
      record: h,
    })),
  ];
  const id = (r: (typeof rows)[number]) => (r.record ? r.record.batch + "/" + r.q.ref : r.q.ref);
  const current =
    rows.find((r) => id(r) === selected) ??
    rows.find((r) => r.q.ref === selected) ??
    rows.find((r) => r.group === 0) ??
    rows.find((r) => r.group === 2) ??
    rows.find((r) => r.group === 1);
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h1 className="text-base font-semibold">Owner questions · Alpha</h1>
        <Button variant="outline" size="sm" className="tabular-nums" disabled={busy} onClick={() => void submit("refresh")}>
          <RefreshCw />
          {data.checked ? "Checked " + new Date(data.checked).toLocaleTimeString() : "Checking…"}
        </Button>
      </div>
      {error && (
        <p className="text-exception-ink" role="alert">
          {error}
        </p>
      )}
      {!!data.approvals?.length && (
        <div className="flex flex-wrap items-center gap-x-4 gap-y-1 text-sm">
          <span className="inline-flex items-center gap-1.5 text-success-ink">
            <Check className="size-4" /> Approved on GitHub
          </span>
          {data.approvals.map(({ ref, url, pr, head }) => (
            <a key={ref} href={url} target="_blank" rel="noopener noreferrer"
              className="inline-flex items-center gap-1 hover:underline" title={head}>
              #{pr} · {ref} <ExternalLink className="size-3" />
            </a>
          ))}
        </div>
      )}
      {!!data.checked &&
        stale.map((ref) => (
          <div className="rounded-lg border p-3" key={ref}>
            Held · {ref} changed or closed. Check your draft before answering again.
            <p className="whitespace-pre-wrap">
              {drafts[ref].key} {drafts[ref].note}
            </p>
            <Button variant="outline" size="sm" onClick={() => remove(ref)}>
              Discard held draft
            </Button>
          </div>
        ))}
      <div className="grid min-w-0 items-start gap-6 md:grid-cols-[minmax(180px,26%)_minmax(0,1fr)]">
        <aside className={(list ? "block" : "hidden") + " min-w-0 space-y-4 md:block"}>
          <Input placeholder="Find a question" value={text} onChange={(e) => search(e.target.value)} />
          {groups.map((group, i) => {
            const parts = rows.filter(
              (r) =>
                r.group === i &&
                (r.q.title + " " + r.q.ref + " " + r.q.body).toLowerCase().includes(text.toLowerCase()),
            );
            if (!parts.length) return null;
            const collapsed = (i === 3 && !later) || (i === 4 && !past);
            return (
              <section key={group}>
                <h2 className="question-group mb-2 flex flex-wrap items-center gap-2 text-sm tabular-nums">
                  {group} <span className="text-muted-foreground">{parts.length}</span>
                  {i >= 3 && !text && (
                    <button
                      className="ml-auto cursor-pointer text-xs font-medium text-primary"
                      aria-expanded={!collapsed}
                      onClick={() => (i === 3 ? show(!later) : showPast(!past))}
                    >
                      {collapsed ? "Show all" : "Hide"}
                    </button>
                  )}
                </h2>
                {(!collapsed || text) &&
                  parts.map((r) => (
                    <button
                      key={id(r)}
                      aria-current={current === r ? "true" : undefined}
                      className="mb-1 block w-full cursor-pointer space-y-1 rounded-lg p-2.5 text-left hover:bg-muted aria-[current=true]:bg-accent aria-[current=true]:text-foreground"
                      onClick={() => open(id(r))}
                    >
                      <span className="flex gap-2">
                        {i === 2 ? <Eye className="mt-0.5 size-4 shrink-0" /> : null}
                        <span className="line-clamp-2 text-sm leading-snug font-medium text-pretty [overflow-wrap:anywhere]">{r.q.title}</span>
                      </span>
                      <span
                        className={
                          "block text-xs leading-normal tabular-nums [overflow-wrap:anywhere] " + (r.record?.flag ? "text-exception-ink" : "text-muted-foreground")
                        }
                      >
                        {r.q.ref} ·{" "}
                        {r.record
                          ? status(r.record)
                          : queue.includes(r.q)
                            ? "Ready to send"
                            : drafts[r.q.ref]
                              ? "Draft"
                              : r.q.updated.slice(0, 5)}
                      </span>
                    </button>
                  ))}
              </section>
            );
          })}
        </aside>
        <div className={(list ? "hidden" : "block") + " min-w-0 md:block"}>
          <Button className="mb-3 md:hidden" size="sm" variant="outline" onClick={() => toggle(true)}>
            <ChevronLeft />
            Question list
          </Button>
          {current?.record ? (
            <Timeline row={current.record} />
          ) : current ? (
            <Decide q={current.q} key={current.q.ref} />
          ) : (
            <p>{data.checked ? "No open questions." : "Loading questions…"}</p>
          )}
        </div>
      </div>
    </div>
  );
}
