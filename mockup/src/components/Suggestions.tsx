import { DetailDialog, DetailOwnerButton } from "./DetailDialog";
import { sourceName } from "@/lib/snapshot";
import { Evidence, type Task } from "@/components/Briefing";
import { useState } from "react";
import { Maximize2, MessageSquareText, Search } from "lucide-react";
import { Button } from "./ui/button";
import { Badge } from "@/components/reui/badge";

export type FollowUp = { receipt: number; topic: string | number; topicSource?: string; reason: string };
type Link = { receipt: number; role: string; quote: string };
export type Suggestion = {
  source: string;
  key: string;
  revision: number;
  kind: "request" | "question" | "operating_rule" | "decision";
  title: string;
  outcomes: string[];
  depends: string | null;
  related: string[];
  evidence: Link[];
};
const stages = {
  unmatched: "No match",
  reported: "Reported",
  missing: "Missing task",
  dropped: "Dropped",
  waiting: "Waiting",
  tracked: "On board",
  proof: "Check result",
  unavailable: "Tracker stale",
};
export type Tracking = {
  source: string;
  key: string;
  stage: keyof typeof stages;
  receipt: number;
  candidate?: string;
  automatic?: string;
  result?: { summary: string; reference: string; outstanding: string[] };
  report?: { reference: string; summary: string };
};
const names = {
  request: "Requests",
  question: "Questions",
  operating_rule: "Operating rules",
  decision: "Past decisions",
};
const latest = (item: Suggestion) => Math.max(...item.evidence.map((link) => link.receipt));

function Source({ link, text }: { link: Link; text?: string }) {
  const start = text?.indexOf(link.quote) ?? -1;
  const heading = "#" + link.receipt + " · " + link.role.replaceAll("_", " ");
  if (!text || start < 0 || text.trim() === link.quote.trim())
    return (
      <>
        <p className="mb-1 text-xs text-muted-foreground">{heading}</p>
        <p className="whitespace-pre-wrap" dir="auto">
          {link.quote}
        </p>
      </>
    );
  return (
    <DetailDialog
      title={heading}
      trigger={
        <Button size="sm" variant="outline" className="h-auto py-1.5 text-left whitespace-normal">
          <MessageSquareText aria-hidden />
          {heading} · Show full message
        </Button>
      }
    >
      <p className="mt-1 whitespace-pre-wrap" dir="auto">
        {text.slice(0, start)}
        <mark className="bg-attention-soft text-foreground">{link.quote}</mark>
        {text.slice(start + link.quote.length)}
      </p>
    </DetailDialog>
  );
}

export function Suggestions({
  items,
  tracking,
  messages,
  tasks,
  links,
  initial,
}: {
  links: FollowUp[];
  initial: string;
  tasks: Task[];
  items: Suggestion[];
  tracking?: Tracking[];
  messages: { id: number; source: string; text: string }[];
}) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<string>(
    initial === "proof" ? "request" : (initial === "follow" && !links.some((l) => typeof l.topic === "string") ? "" : initial) ||
      (items.some((row) => row.kind === "request") ? "request" : (items[0]?.kind ?? "request")),
  );
  const [stage, setStage] = useState(initial === "proof" ? "proof" : "");
  if (!items.length) return null;
  const originals = new Map(messages.map((row) => [row.id, row]));
  const linked = (item: Suggestion) =>
    links.filter(
      (l) => l.topic === item.key && (l.topicSource ?? originals.get(l.receipt)?.source) === item.source,
    );
  const byTopic = new Map(tracking?.map((t) => [JSON.stringify([t.source, t.key]), t]));
  const topic = (s: Suggestion) => byTopic.get(JSON.stringify([s.source, s.key]));
  const status = (s: Suggestion) => topic(s)?.stage;
  const include = (item: Suggestion, key: string) =>
    key === "follow"
      ? linked(item).length > 0
      : key === "unmatched"
        ? item.kind === "request" &&
          status(item) !== "reported" && !topic(item)?.automatic &&
          !tasks.some((t) => t.state !== "missing" && item.related.includes(t.id))
        : item.kind === key;
  const term = query.trim().toLowerCase();
  const rows = items
    .filter((item) =>
      term
        ? [
            item.title,
            ...item.outcomes,
            ...item.related,
            topic(item)?.automatic,
            item.depends,
            ...linked(item).flatMap((l) => [originals.get(l.receipt)?.text, l.reason, "#" + l.receipt]),
            ...item.evidence.flatMap((e) => [e.quote, "#" + e.receipt]),
          ].some((value) => value?.toLowerCase().includes(term))
        : include(item, filter) && (!stage || status(item) === stage),
    )
    .sort((a, b) => latest(b) - latest(a));
  return (
    <section aria-labelledby="suggestions">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="font-semibold" id="suggestions">
          From conversations
        </h2>
        <label className="flex h-8 w-full items-center gap-2 rounded-lg border px-2.5 focus-within:ring-2 focus-within:ring-ring/40 sm:w-64">
          <Search aria-hidden className="size-3.5 text-muted-foreground" />
          <input
            type="search"
            aria-label="Search all suggestions"
            placeholder="Search all suggestions"
            className="w-full text-[13px] outline-none"
            value={query}
            onChange={(event) => setQuery(event.target.value)}
          />
        </label>
      </div>
      <p className="mt-1 text-xs text-muted-foreground">
        Proposed matches only. Open a row to check the original words and the work behind it.
      </p>
      <div className="my-3 flex flex-wrap gap-x-5 gap-y-2 text-[13px]">
        {Object.entries({
          ...names,
          follow: "Follow-ups",
          ...(filter === "unmatched" && { unmatched: "Unmatched requests" }),
        }).map(([kind, name]) => {
          const count = items.filter((item) => include(item, kind)).length;
          return (
            count > 0 && (
              <button
                key={kind}
                aria-pressed={!term && filter === kind}
                className="cursor-pointer border-b-2 border-transparent py-1 text-muted-foreground aria-pressed:border-foreground aria-pressed:font-medium aria-pressed:text-foreground"
                onClick={() => {
                  setQuery("");
                  setStage("");
                  setFilter(kind);
                }}
              >
                {name} · {count}
              </button>
            )
          );
        })}
      </div>
      {filter === "request" && !term && !!tracking?.length && (
        <div className="mb-3 flex flex-wrap gap-1.5" aria-label="Workboard matches">
          {Object.entries(stages).map(([value, label]) => {
            const count = tracking.filter((row) => row.stage === value).length;
            if (!count && value !== stage) return null;
            return (
              <Button
                key={value}
                size="sm"
                variant={stage === value ? "secondary" : "outline"}
                aria-pressed={stage === value}
                onClick={() => setStage(stage === value ? "" : value)}
              >
                {label} · {count}
              </Button>
            );
          })}
        </div>
      )}
      {!rows.length ? (
        <p className="py-4 text-sm">No matching suggestions.</p>
      ) : (
        <div className="divide-y rounded-lg border">
          {rows.map((item) => {
            const phase = status(item);
            const report = topic(item)?.report;
            const result = topic(item)?.result;
            const candidate = topic(item)?.candidate;
            const automatic = topic(item)?.automatic;
            const sources = new Set(item.evidence.map((e) => e.receipt)).size;
            return (
              <DetailDialog
                key={item.source + "/" + item.key}
                title={item.title}
                trigger={
                  <button
                    type="button"
                    className="w-full text-left flex cursor-pointer items-center gap-2 rounded-lg px-3 py-3 hover:bg-muted/50"
                  >
                    <Maximize2 className="size-4 shrink-0 text-muted-foreground" aria-hidden />
                    <span className="min-w-0 flex-1 text-[13px] font-medium [overflow-wrap:anywhere]">
                      {item.title}
                      {result && <span className="mt-0.5 block text-xs font-normal text-muted-foreground">{result.summary}</span>}
                    </span>
                    {(term || filter === "unmatched") && (
                      <Badge size="sm" variant="secondary">
                        {names[item.kind]}
                      </Badge>
                    )}
                    {automatic && <span className="text-xs text-progress-ink">Auto · {automatic}</span>}
                    {candidate && <span className="text-xs text-attention-ink">Possible {candidate}</span>}
                    {phase ? (
                      <span className="flex shrink-0 items-center gap-2">
                        {!!item.related.length && (
                          <span className="hidden text-xs tabular text-muted-foreground sm:inline">
                            {item.related[0]}
                            {item.related.length > 1 && " +" + (item.related.length - 1)}
                          </span>
                        )}
                        <Badge
                          size="sm"
                          variant={
                            ["missing", "unmatched", "dropped"].includes(phase) ? "warning-light" : "secondary"
                          }
                        >
                          {stages[phase]}
                        </Badge>
                      </span>
                    ) : (
                      <span className="shrink-0 text-xs text-muted-foreground">
                        {sources} {sources === 1 ? "source" : "sources"}
                      </span>
                    )}
                  </button>
                }
              >
                <div className="space-y-3 text-[13px] [overflow-wrap:anywhere]">
                  {result && (
                    <section className="space-y-1 rounded-md bg-muted p-3">
                      <h4 className="font-medium">{result.summary}</h4>
                      <p className="text-xs text-muted-foreground">{result.reference}</p>
                      {!report && result.outstanding.map(line => (
                        <p className="text-xs text-attention-ink" key={line}>{line}</p>
                      ))}
                    </section>
                  )}
                  {report && (
                    <section className="space-y-1 rounded-md bg-muted p-3">
                      <h4 className="font-medium">Coordinator report · Unverified</h4>
                      <p>{report.summary}</p>
                      <p className="text-xs text-muted-foreground">{report.reference}</p>
                    </section>
                  )}
                  <ul className="list-disc space-y-1 pl-4">
                    {item.outcomes.map((outcome, i) => (
                      <li key={i}>{outcome}</li>
                    ))}
                  </ul>
                  {item.depends && <p className="text-attention-ink">{item.depends}</p>}
                  <p className="text-xs text-muted-foreground">
                    {item.related.length
                      ? "Possible workboard matches · " + item.related.join(", ")
                      : automatic ? "Automatic match · " + automatic + " · Tracking only" : candidate ? "Possible match · " + candidate + " · Needs confirmation" : "No workboard match attached"}
                  </p>
                  <Evidence tasks={tasks.filter((task) => item.related.includes(task.id) || task.id === candidate || task.id === automatic)} />
                  {linked(item).map((link) => (
                    <div className="space-y-2 rounded-md bg-blocked-soft p-3" key={link.receipt}>
                      <p className="font-medium text-blocked-ink">
                        {link.topicSource ? "Possible match" : "Possible follow-up"} #{link.receipt} ·{" "}
                        {link.reason}
                      </p>
                      {link.topicSource && (
                        <p className="text-xs text-muted-foreground">
                          {sourceName(link.topicSource)} → {sourceName(originals.get(link.receipt)?.source ?? "")}
                        </p>
                      )}
                      <p className="whitespace-pre-wrap" dir="auto">
                        {originals.get(link.receipt)?.text}
                      </p>
                      {link.topicSource ? (
                        <DetailOwnerButton action={{ kind: "resolve", id: link.receipt }}>
                          Review message
                        </DetailOwnerButton>
                      ) : (
                        <DetailOwnerButton action={{ kind: "link", id: link.receipt, suggestion: item }}>
                          Link as follow-up
                        </DetailOwnerButton>
                      )}
                    </div>
                  ))}
                  {item.evidence.map((e, i) => (
                    <blockquote key={i} className="rounded-xl rounded-tl-sm bg-muted px-4 py-3">
                      <Source link={e} text={originals.get(e.receipt)?.text} />
                      <div className="mt-2">
                        <DetailOwnerButton
                          action={{ kind: "resolve", id: e.receipt, suggestion: item, quote: e.quote }}
                        >
                          Review passage
                        </DetailOwnerButton>
                      </div>
                    </blockquote>
                  ))}
                </div>
              </DetailDialog>
            );
          })}
        </div>
      )}
    </section>
  );
}
