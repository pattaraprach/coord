import { Evidence, type Task } from "@/components/Briefing";
import { useState } from "react";
import { ChevronRight, Search } from "lucide-react";
import { Badge } from "@/components/reui/badge";

type Link = { receipt: number; role: string; quote: string };
export type Suggestion = {
  source: string; key: string; kind: "request" | "question" | "operating_rule" | "decision";
  title: string; outcomes: string[]; depends: string | null; related: string[]; evidence: Link[];
};
const names = { request: "Requests", question: "Questions", operating_rule: "Operating rules", decision: "Past decisions" };
const matches = (item: Suggestion, filter: string) => filter === "unmatched" ? !item.related.length : item.kind === filter;
const latest = (item: Suggestion) => Math.max(...item.evidence.map(link => link.receipt));

function Source({ link, text }: { link: Link; text?: string }) {
  const start = text?.indexOf(link.quote) ?? -1;
  const heading = "#" + link.receipt + " · " + link.role.replaceAll("_", " ");
  if (!text || start < 0 || text.trim() === link.quote.trim()) return <>
    <p className="mb-1 text-xs text-muted-foreground">{heading}</p>
    <p className="whitespace-pre-wrap" dir="auto">{link.quote}</p>
  </>;
  return <details>
    <summary className="cursor-pointer text-xs text-muted-foreground">{heading} · Show full message</summary>
    <p className="mt-1 whitespace-pre-wrap" dir="auto">{text.slice(0, start)}<mark className="bg-attention-soft text-foreground">{link.quote}</mark>{text.slice(start + link.quote.length)}</p>
  </details>;
}

export function Suggestions({ items, messages, tasks }: { tasks: Task[]; items: Suggestion[]; messages: { id: number; text: string }[] }) {
  const [query, setQuery] = useState("");
  const [filter, setFilter] = useState<string>(items.some(row => row.kind === "request") ? "request" : items[0]?.kind ?? "request");
  if (!items.length) return null;
  const originals = new Map(messages.map(row => [row.id, row.text]));
  const term = query.trim().toLowerCase();
  const rows = items.filter(item => term
    ? [item.title, ...item.outcomes, ...item.related, item.depends, ...item.evidence.flatMap(e => [e.quote, "#" + e.receipt])]
      .some(value => value?.toLowerCase().includes(term))
    : matches(item, filter)).sort((a, b) => latest(b) - latest(a));
  return (
    <section aria-labelledby="suggestions">
      <div className="flex flex-wrap items-center justify-between gap-3">
        <h2 className="font-semibold" id="suggestions">Suggested from conversation</h2>
        <label className="flex h-8 w-full items-center gap-2 rounded-lg border px-2.5 focus-within:ring-2 focus-within:ring-ring/40 sm:w-64">
          <Search aria-hidden className="size-3.5 text-muted-foreground" />
          <input type="search" aria-label="Search all suggestions" placeholder="Search all suggestions" className="w-full text-[13px] outline-none"
            value={query} onChange={event => setQuery(event.target.value)} />
        </label>
      </div>
      <p className="mt-1 text-xs text-muted-foreground">For review only. Workboard references are possible matches. Open a suggestion to check its sources.</p>
      <div className="my-3 flex flex-wrap gap-x-5 gap-y-2 text-[13px]">
        {Object.entries({ ...names, unmatched: "No workboard link" }).map(([kind, name]) => {
          const count = items.filter(item => matches(item, kind)).length;
          return count > 0 && <button key={kind} aria-pressed={!term && filter === kind}
            className="cursor-pointer border-b-2 border-transparent py-1 text-muted-foreground aria-pressed:border-foreground aria-pressed:font-medium aria-pressed:text-foreground"
            onClick={() => { setQuery(""); setFilter(kind); }}>{name} · {count}</button>;
        })}
      </div>
      {!rows.length ? <p className="py-4 text-sm">No matching suggestions.</p> :
        <div className="divide-y rounded-lg border">
          {rows.map(item => (
            <details key={item.source + "/" + item.key} className="group">
              <summary className="flex cursor-pointer items-center gap-2 rounded-lg px-3 py-3 hover:bg-muted/50">
                <ChevronRight className="size-4 shrink-0 text-muted-foreground group-open:rotate-90" aria-hidden />
                <span className="min-w-0 flex-1 text-[13px] font-medium [overflow-wrap:anywhere]">{item.title}</span>
                {(term || filter === "unmatched") && <Badge size="sm" variant="secondary">{names[item.kind]}</Badge>}
                <span className="shrink-0 text-xs text-muted-foreground tabular">{item.evidence.length} {item.evidence.length === 1 ? "source" : "sources"}</span>
              </summary>
              <div className="space-y-3 px-5 pb-4 text-[13px] [overflow-wrap:anywhere] sm:pl-9">
                <ul className="list-disc space-y-1 pl-4">{item.outcomes.map((outcome, i) => <li key={i}>{outcome}</li>)}</ul>
                {item.depends && <p className="text-attention-ink">{item.depends}</p>}
                <p className="text-xs text-muted-foreground">{item.related.length ? "Possible workboard matches · " + item.related.join(", ") : "No workboard match attached"}</p>
                <Evidence tasks={tasks.filter(task => item.related.includes(task.id))} />
                {item.evidence.map((e, i) => <blockquote key={i} className="border-l-2 pl-3">
                  <Source link={e} text={originals.get(e.receipt)} />
                </blockquote>)}
              </div>
            </details>
          ))}
        </div>}
    </section>
  );
}
