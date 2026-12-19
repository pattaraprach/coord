import { useEffect, useMemo, useRef, useState } from "react";
import {
  ExternalLink,
  ArrowRight,
  Check,
  CircleCheck,
  Eye,
  History,
  Hourglass,
  MessageCircle,
  Undo2,
  Lightbulb,
  RefreshCw,
  ChevronLeft,
  Inbox,
} from "lucide-react";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { time } from "@/components/Briefing";
import "./questions.css";
import { formatCoordinatorLabel } from "@/lib/studies";
import { MANUAL_CHOICE_KEY } from "@/lib/domain-constants";
import { isManualChoice, type Question, useDesk, options } from "./state";
import { ExplainerSurface, Visual, hasAttachedExplainer } from "./Visual";
import { parseExplainer } from "./explainer";
import { DecisionBrief, decisionFiles } from "./DecisionBrief";
import { Timeline } from "./Timeline";
import { actionable, rowId, triage, type Decision, type Tab } from "./triage";
import { CoordinatorQueue } from "./CoordinatorQueue";
import { HistoryGrid } from "./HistoryGrid";

function updatedLabel(value: string) {
  const at = Date.parse(value);
  return Number.isFinite(at) ? time(at) : value.replace(/^(\d{2}:\d{2}):\d{2}$/, "$1");
}

export function Summary() {
  const { questions, history, open, error, data, queue } = useDesk();
  const { decide, coordinator } = triage(questions, history);
  const todo = decide.filter((d) => d.kind !== "question" || !queue.includes(d.q));
  if (data.checked && !error && !todo.length) return null;
  return (
    <button className="flex min-w-0 flex-wrap items-center gap-x-1.5 gap-y-1 text-left text-xs text-foreground hover:underline"
      onClick={() => open(todo[0]?.id ?? "")}>
      <MessageCircle className="size-4" />
      <span className="font-medium">
        {data.checked ? (todo.length ? todo.length + (todo.length === 1 ? " decision for you" : " decisions for you") : "Questions") : "Checking questions…"}
      </span>
      {!!coordinator.length && <span className="text-muted-foreground">{coordinator.length} with coordinator</span>}
      {error && <span role="alert" className="text-exception-ink">{error}</span>}
    </button>
  );
}

function Decide({ q }: { q: Question }) {
  const { get, edit, remove, valid, busy, queue, questions, token, catalog, go, open, review } = useDesk();
  const d = get(q),
    picked = queue.includes(q),
    isManual = isManualChoice(d.key);
  const [note, expand] = useState(() => !!d.note || isManual);
  const textareaRef = useRef<HTMLTextAreaElement>(null);
  const focusNoteRef = useRef(false);
  const next = questions.find((x) => actionable(x) && !queue.includes(x) && !get(x).saved && x.ref !== q.ref);
  const files = decisionFiles(q, catalog?.items);
  const choices = options(q);
  const explainerParsed = useMemo(
    () =>
      hasAttachedExplainer(q.explainer)
        ? parseExplainer(
            q.explainer,
            choices.map(([k]) => k),
          )
        : null,
    [q.explainer, choices],
  );
  const explainerValid = explainerParsed?.ok === true;
  const reporting = !!q.external?.report && d.key === q.external.report;
  const needsNote = q.kind === "look" && d.key === "change";
  const showNote = note || needsNote || reporting || isManual || !!d.note;
  useEffect(() => {
    if (focusNoteRef.current && showNote && textareaRef.current) {
      focusNoteRef.current = false;
      textareaRef.current.focus();
    }
  }, [showNote, isManual]);
  const ownerCoord = (q.owner_coordinator ?? "").trim().toLowerCase();
  const isCustomCoord = Boolean(ownerCoord && ownerCoord !== "main");
  const coordLabel = formatCoordinatorLabel(ownerCoord);
  return (
    <section className="@container min-w-0 space-y-3 [overflow-wrap:anywhere]">
      <div className="flex flex-wrap items-center gap-2 text-xs tabular-nums text-muted-foreground">
        {q.ref} · {coordLabel} coordinator{" "}
        {isCustomCoord && (
          <Badge variant="outline" size="xs">
            {coordLabel}
          </Badge>
        )}
        {q.refs
          .filter((id) => !q.external || !id.startsWith("#"))
          .map((id) => (
            <Button key={id} size="sm" variant="outline" onClick={() => go("files", id)}>
              {id} · Files
            </Button>
          ))}
      </div>
      <DecisionBrief
        q={q}
        files={files}
        token={token}
        explainerValid={explainerValid}
        explainerSlot={
          explainerParsed ? (
            <ExplainerSurface
              question={q}
              selectedKey={d.key}
              onSelectChoice={(key) => edit(q, { key, saved: false })}
              catalog={catalog}
              token={token}
              parsed={explainerParsed}
            />
          ) : null
        }
      />
      {!valid(q) ? (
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
            <label className="min-w-0 cursor-pointer space-y-1.5 rounded-xl border border-dashed p-4 text-sm leading-normal hover:border-ring has-[:checked]:border-solid has-[:checked]:border-ring has-[:checked]:bg-accent/50 @min-[40rem]:col-span-2">
              <span className="flex items-start gap-2.5 text-base leading-snug font-semibold text-pretty">
                <input
                  className="mt-1 size-4 shrink-0 accent-primary"
                  type="radio"
                  name="choice"
                  checked={isManual}
                  onChange={() => {
                    focusNoteRef.current = true;
                    expand(true);
                    edit(q, { key: MANUAL_CHOICE_KEY });
                  }}
                />
                Write a manual reply
              </span>
              <p className="pl-6.5 text-sm text-muted-foreground">
                Type your own decision or instruction to Main coordinator
              </p>
            </label>
          </fieldset>
          {q.rec && choices.some(([k]) => k === q.rec) && (
            <p className="flex max-w-[75ch] items-start gap-2 text-sm leading-relaxed text-pretty">
              <Lightbulb className="mt-0.5 size-4 shrink-0 text-primary" />
              {q.why || "The coordinator supplied no reason. Check before choosing."}
            </p>
          )}
          {q.kind === "q" && !q.external && !q.comparison && !explainerValid && choices.length > 1 && (
            <p className="text-xs text-muted-foreground">
              The asker did not include trade-offs for these options.
            </p>
          )}
          {showNote && (
            <div className="space-y-1.5">
              {isManual && (
                <label htmlFor={`note-${q.ref}`} className="block text-sm font-medium text-foreground">
                  Manual reply
                </label>
              )}
              <textarea
                ref={textareaRef}
                id={`note-${q.ref}`}
                disabled={busy}
                maxLength={2500}
                placeholder={
                  isManual
                    ? "Type your manual reply to Main coordinator…"
                    : needsNote
                      ? "Describe the required changes"
                      : "Optional note"
                }
                aria-label={isManual ? "Manual reply" : "Answer note"}
                className="min-h-20 w-full rounded-md border p-3 text-base leading-normal"
                value={d.note}
                onChange={(e) => {
                  const value = e.target.value;
                  if (!d.key && value.trim().length > 0) {
                    edit(q, { key: MANUAL_CHOICE_KEY, note: value });
                  } else {
                    edit(q, { note: value });
                  }
                }}
              />
            </div>
          )}
          <div className="flex flex-wrap items-center gap-2 border-t pt-4">
            <span className="mr-auto text-sm text-muted-foreground">
              {d.saved
                ? "Draft · excluded"
                : picked
                  ? "Ready to send"
                  : isManual
                    ? "Write your reply to queue it"
                    : needsNote
                      ? "Describe the required changes to queue it"
                      : "Select an answer to queue it"}
            </span>
            {!showNote && (
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  focusNoteRef.current = true;
                  expand(true);
                }}
              >
                Add note
              </Button>
            )}
            {(d.note || d.key) && (
              <Button
                size="sm"
                disabled={busy}
                variant="ghost"
                onClick={() => {
                  expand(false);
                  remove(q.ref);
                }}
              >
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
const tabs: { id: Tab; label: string; Icon: typeof Inbox }[] = [
  { id: "decide", label: "Needs your decision", Icon: Inbox },
  { id: "coordinator", label: "Waiting on coordinator", Icon: Hourglass },
  { id: "history", label: "History", Icon: History },
];

function DecisionList({ items, current, text }: { items: Decision[]; current?: Decision; text: string }) {
  const { open, queue, drafts } = useDesk();
  const needle = text.toLowerCase();
  const shown = items.filter((d) => (d.q.title + " " + d.q.ref + " " + d.q.body).toLowerCase().includes(needle));
  const groups: [string, Decision[]][] = [
    ["Decisions", shown.filter((d) => d.kind === "question" && d.q.kind === "q")],
    ["Reviews", shown.filter((d) => d.kind === "question" && d.q.kind === "look")],
    ["Check follow-ups", shown.filter((d) => d.kind === "followup")],
  ];
  return groups.map(([group, parts]) =>
    parts.length ? (
      <section key={group}>
        <h2 className="question-group mb-2 flex flex-wrap items-center gap-2 text-sm tabular-nums">
          {group} <span className="text-muted-foreground">{parts.length}</span>
        </h2>
        {parts.map((d) => (
          <button
            key={d.id}
            aria-current={current?.id === d.id ? "true" : undefined}
            className="mb-1 block w-full cursor-pointer space-y-1 rounded-lg p-2.5 text-left hover:bg-muted aria-[current=true]:bg-accent aria-[current=true]:text-foreground"
            onClick={() => open(d.id)}
          >
            <span className="flex gap-2">
              {d.q.kind === "look" ? <Eye className="mt-0.5 size-4 shrink-0" /> : null}
              <span className="line-clamp-2 text-sm leading-snug font-medium text-pretty [overflow-wrap:anywhere]">{d.q.title}</span>
            </span>
            <span className="block text-xs leading-normal tabular-nums text-muted-foreground [overflow-wrap:anywhere]">
              {d.q.ref} ·{" "}
              {d.kind === "followup"
                ? d.row.flag || "Evidence ready · verify"
                : queue.includes(d.q)
                  ? "Ready to send"
                  : drafts[d.q.ref]
                    ? "Draft"
                    : updatedLabel(d.q.updated)}
            </span>
          </button>
        ))}
      </section>
    ) : null,
  );
}

function CaughtUp({ waiting, show }: { waiting: number; show: () => void }) {
  return (
    <div className="flex flex-col items-center gap-3 rounded-xl border border-dashed px-6 py-14 text-center">
      <CircleCheck className="size-8 text-progress-ink" aria-hidden />
      <p className="text-base font-medium text-balance">You’re all caught up — no decisions waiting on you right now.</p>
      {waiting > 0 && (
        <Button variant="ghost" size="sm" onClick={show}>
          {waiting} {waiting === 1 ? "item is" : "items are"} with the coordinator
          <ArrowRight />
        </Button>
      )}
    </div>
  );
}

export function Questions() {
  const { data, error, stale, remove, drafts, questions, history, selected, busy, submit, list, toggle } = useDesk();
  const [text, search] = useState("");
  const { decide, coordinator, past } = useMemo(() => triage(questions, history), [questions, history]);
  const bucket = (id: string): Tab | undefined =>
    decide.some((d) => d.id === id || d.q.ref === id)
      ? "decide"
      : coordinator.some((w) => w.id === id || w.ref === id)
        ? "coordinator"
        : past.some((r) => rowId(r) === id || r.ref === id)
          ? "history"
          : undefined;
  const target = selected ? bucket(selected) : undefined;
  const [tab, setTab] = useState<Tab>(() => target ?? "decide");
  const [routed, setRouted] = useState(() => (target ? selected : ""));
  if (selected && target && routed !== selected) {
    setRouted(selected);
    if (target !== tab) setTab(target);
  }
  const counts: Record<Tab, number> = { decide: decide.length, coordinator: coordinator.length, history: past.length };
  const current = decide.find((d) => d.id === selected) ?? decide.find((d) => d.q.ref === selected) ?? decide[0];
  return (
    <div className="space-y-4">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h1 className="text-base font-semibold">Owner questions · Alpha</h1>
        <Button variant="outline" size="sm" className="tabular-nums" disabled={busy} onClick={() => void submit("refresh")}>
          <RefreshCw />
          {data.checked ? "Refresh questions" : "Checking…"}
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
              {isManualChoice(drafts[ref].key) ? "Manual reply" : drafts[ref].key} {drafts[ref].note}
            </p>
            <Button variant="outline" size="sm" onClick={() => remove(ref)}>
              Discard held draft
            </Button>
          </div>
        ))}
      <div role="tablist" aria-label="Question views" className="flex flex-wrap gap-1 rounded-lg bg-muted p-1">
        {tabs.map(({ id, label, Icon }) => (
          <button
            key={id}
            type="button"
            role="tab"
            aria-selected={tab === id}
            onClick={() => setTab(id)}
            className="inline-flex flex-1 cursor-pointer items-center justify-center gap-2 rounded-md px-3 py-1.5 text-sm font-medium whitespace-nowrap text-muted-foreground transition-colors hover:text-foreground aria-selected:bg-background aria-selected:text-foreground aria-selected:shadow-sm"
          >
            <Icon className="size-4 max-sm:hidden" aria-hidden />
            {label}
            <Badge
              size="sm"
              variant={id === "decide" && counts.decide ? "warning-light" : "secondary"}
              className="tabular-nums"
            >
              {counts[id]}
            </Badge>
          </button>
        ))}
      </div>
      {tab === "coordinator" ? (
        <CoordinatorQueue items={coordinator} focus={selected} />
      ) : tab === "history" ? (
        <HistoryGrid rows={past} focus={selected} />
      ) : !data.checked ? (
        <p>Loading questions…</p>
      ) : !decide.length ? (
        <CaughtUp waiting={coordinator.length} show={() => setTab("coordinator")} />
      ) : (
        <div className="grid min-w-0 items-start gap-6 md:grid-cols-[minmax(180px,26%)_minmax(0,1fr)]">
          <aside className={(list ? "block" : "hidden") + " min-w-0 space-y-4 md:block"}>
            {decide.length > 5 && <Input placeholder="Find a question" value={text} onChange={(e) => search(e.target.value)} />}
            <DecisionList items={decide} current={current} text={text} />
          </aside>
          <div className={(list ? "hidden" : "block") + " min-w-0 md:block"}>
            <Button className="mb-3 md:hidden" size="sm" variant="outline" onClick={() => toggle(true)}>
              <ChevronLeft />
              Question list
            </Button>
            {current?.kind === "followup" ? (
              <Timeline row={current.row} />
            ) : (
              current && <Decide q={current.q} key={current.q.ref} />
            )}
          </div>
        </div>
      )}
    </div>
  );
}
