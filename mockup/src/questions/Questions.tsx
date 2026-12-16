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
import { Badge } from "@/components/reui/badge";
import { type Question, useDesk, options } from "./state";
import { Visual } from "./Visual";
import { Gallery } from "./WorkLinks";
import { Timeline, status } from "./Timeline";

export function Summary() {
  const { questions, history, open, error, data, queue } = useDesk();
  const todo = questions.filter((q) => q.kind === "q" && !queue.includes(q));
  const pending = history.filter((a) => !a.receiptOnly && !["verified", "conflict"].includes(a.stage));
  const flags = pending.filter((a) => a.flag || a.stage === "proof");
  return (
    <section className="space-y-3 rounded-lg border p-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="flex items-center gap-2 font-semibold">
          <MessageCircle className="size-4" />
          Owner questions <Badge variant="outline">Alpha</Badge>
        </h2>
        <Button variant="outline" size="sm" onClick={() => open(flags[0]?.ref || todo[0]?.ref || "")}>
          Open questions
          <ArrowRight />
        </Button>
      </div>
      <p className="text-xs text-muted-foreground">
        {!data.checked
          ? "Checking source…"
          : todo.length +
            " decisions · " +
            questions.filter((q) => q.kind === "look").length +
            " reviews · " +
            pending.length +
            " in follow-up"}
      </p>
      {error && (
        <p role="alert" className="text-exception-ink">
          {error}
        </p>
      )}
      {[
        ...flags.map((a) => ({ ref: a.ref, text: status(a) + " · " + a.question.title })),
        ...todo.map((q) => ({ ref: q.ref, text: q.title })),
      ]
        .slice(0, 3)
        .map((a) => (
          <button
            key={a.ref}
            className="flex w-full cursor-pointer items-center gap-3 border-t pt-2 text-left hover:underline"
            onClick={() => open(a.ref)}
          >
            <span className="shrink-0 text-xs text-muted-foreground">{a.ref}</span>
            <span className="line-clamp-2">{a.text}</span>
          </button>
        ))}
    </section>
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
  const files = q.images.flatMap((im) => catalog?.items.filter((f) => f.id === im.id) ?? []);
  const choices = options(q);
  const reporting = !!q.external?.report && d.key === q.external.report;
  const needsNote = q.kind === "look" && d.key === "change";
  return (
    <section className="min-w-0 space-y-4 [overflow-wrap:anywhere]">
      <div className="flex flex-wrap items-center gap-2 text-xs text-muted-foreground">
        {q.ref} · Main coordinator{" "}
        {q.refs
          .filter((id) => !q.external || !id.startsWith("#"))
          .map((id) => (
            <Button key={id} size="sm" variant="outline" onClick={() => go("files", id)}>
              {id} · Files
            </Button>
          ))}
      </div>
      <h2 className="text-xl leading-snug font-semibold tracking-tight md:text-2xl">{q.title}</h2>
      {q.body && <p className="max-w-[75ch] whitespace-pre-wrap text-muted-foreground">{q.body}</p>}
      <Gallery files={files} token={token} title={q.title} inline />
      {q.images.length > files.length && (
        <p className="text-attention-ink">
          Some review images are unavailable or changed. Check the source before accepting.
        </p>
      )}
      {q.kind === "later" ? (
        <p>Parked for later.</p>
      ) : !choices.length ? (
        <p>Waiting for the coordinator to supply choices.</p>
      ) : !valid(q) ? (
        <p role="alert">The question or recipient changed. Check the held draft above.</p>
      ) : (
        <>
          {q.external && (
            <div className="flex flex-wrap items-center gap-3 text-[13px]">
              {q.external.url ? (
                <a
                  target="_blank"
                  rel="noopener noreferrer"
                  href={q.external.url}
                  className="inline-flex items-center gap-2 font-medium text-blue-700 underline underline-offset-4"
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
          <fieldset aria-label="Answer" disabled={busy} className="grid min-w-0 gap-3 lg:grid-cols-2">
            {choices.map(([key, label], index) => (
              <label
                key={key}
                className="cursor-pointer space-y-2 rounded-xl border p-4 hover:border-blue-400 has-[:checked]:border-blue-600 has-[:checked]:bg-blue-50/50"
              >
                <span className="flex items-start gap-2.5 font-medium">
                  <input
                    className="mt-0.5 size-4 shrink-0 accent-blue-600"
                    type="radio"
                    name="choice"
                    checked={d.key === key}
                    disabled={q.kind === "look" && key === "ok" && files.length < q.images.length}
                    onChange={() => edit(q, { key })}
                  />
                  {label}
                </span>
                {key === q.rec && (
                  <Badge variant="success-light">
                    <Check />
                    Recommended
                  </Badge>
                )}
                {key === q.external?.report && (
                  <p className="text-[13px] text-muted-foreground">
                    Tell Main you already approved. Coord checks the current revision when you send.
                  </p>
                )}
                {q.external && /^hold$/i.test(label) && (
                  <p className="text-[13px] text-muted-foreground">
                    Ask Main to pause this change. It will wait for a new decision.
                  </p>
                )}
                {q.kind === "q" && <Visual question={q} index={index} />}
              </label>
            ))}
          </fieldset>
          {q.rec && choices.some(([k]) => k === q.rec) && (
            <p className="flex items-start gap-2 text-progress-ink">
              <Lightbulb className="mt-0.5 size-4 shrink-0" />
              {q.why || "The coordinator supplied no reason. Check before choosing."}
            </p>
          )}
          {q.comparison && (
            <p className="text-xs text-muted-foreground">
              {q.comparison.source} · Trade-offs only. Original choices above.
            </p>
          )}
          {(note || needsNote || reporting || d.note) && (
            <textarea
              disabled={busy}
              maxLength={2500}
              placeholder={needsNote ? "Describe the required changes" : "Optional note"}
              aria-label="Answer note"
              className="min-h-20 w-full rounded-md border p-3"
              value={d.note}
              onChange={(e) => edit(q, { note: e.target.value })}
            />
          )}
          <div className="flex flex-wrap items-center gap-2 border-t pt-4">
            <span className="mr-auto text-xs text-muted-foreground">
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
        <h1 className="font-semibold">Owner questions · Alpha</h1>
        <Button variant="outline" size="sm" disabled={busy} onClick={() => void submit("refresh")}>
          <RefreshCw />
          {data.checked ? "Checked " + new Date(data.checked).toLocaleTimeString() : "Checking…"}
        </Button>
      </div>
      {error && (
        <p className="text-exception-ink" role="alert">
          {error}
        </p>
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
                <h2 className="mb-2 flex items-center gap-2 text-xs font-semibold">
                  {group} <span className="text-muted-foreground">{parts.length}</span>
                  {i >= 3 && !text && (
                    <button
                      className="ml-auto cursor-pointer text-blue-700"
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
                      className="mb-1 block w-full cursor-pointer space-y-1 rounded-lg p-2.5 text-left hover:bg-muted aria-[current=true]:bg-blue-50 aria-[current=true]:text-blue-900"
                      onClick={() => open(id(r))}
                    >
                      <span className="flex gap-2">
                        {i === 2 ? <Eye className="mt-0.5 size-4 shrink-0" /> : null}
                        <span className="line-clamp-2 text-[13px] font-medium">{r.q.title}</span>
                      </span>
                      <span
                        className={
                          "block text-xs " + (r.record?.flag ? "text-exception-ink" : "text-muted-foreground")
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
