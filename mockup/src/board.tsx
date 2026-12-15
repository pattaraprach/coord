import { Briefing, type Briefings } from "@/components/Briefing";
import { Suggestions, type Suggestion } from '@/components/Suggestions';
import { useEffect, useState } from "react";
import { createRoot } from "react-dom/client";
import { Radio, RefreshCw, Search } from "lucide-react";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import { WorkerIcon } from "@/components/WorkerIcon";
import "@/index.css";

type Feed = {
  source: string; signal: string; observed_at: number; position: number;
  activity_at: number | null; backlog: boolean;
};
type Request = {
  id: number; title: string; revision: number; status: string; missing: string[]; next_action: string | null;
};
type Wait = {
  id: string; request: number; status: string; deliverable: string; due: boolean;
  next_actor: string; next_action: string; check_at: number;
};
type Message = { id: number; source: string; text: string };
type Snapshot = {
  briefing: Briefings | null;
  suggestions: Suggestion[]; relays: number[];
  checked_at: number | null; feeds: Feed[]; messages: Message[]; requests: Request[]; work: Wait[];
};

const time = (seconds: number) => new Date(seconds * 1000).toLocaleString(undefined, {
  day: "numeric", month: "short", hour: "2-digit", minute: "2-digit", second: "2-digit",
});
const current = () => Math.floor(Date.now() / 1000);
const stale = (at: number | null, now: number) => at === null || at > now || now - at > 180;
const words = (value: string) => value.replaceAll("_", " ");
const sourceName = (source: string) => source.startsWith("paseo/")
  ? "Paseo · " + source.split("/").at(-1)?.slice(0, 8) : source;

function Session({ feed, now }: { feed: Feed; now: number }) {
  const signal = stale(feed.observed_at, now) ? "stale" : feed.signal;
  const active = signal === "running" || signal === "idle";
  return (
    <li className="flex min-w-0 items-center gap-3 border-b py-3">
      {active ? <WorkerIcon state={signal === "running" ? "running" : "held"} label={words(signal)} />
        : <span className="grid h-12 w-14 shrink-0 place-items-center text-muted-foreground"><Radio size={18} /></span>}
      <div className="min-w-0 flex-1">
        <div className="flex flex-wrap items-center gap-2">
          <span className="font-medium [overflow-wrap:anywhere]" title={feed.source}>{sourceName(feed.source)}</span>
          <Badge size="sm" variant={signal === "running" ? "success-light" : signal === "idle" ? "secondary" : "warning-light"}>
            {words(signal)}
          </Badge>
        </div>
        <p className="mt-1 text-xs text-muted-foreground tabular">
          {feed.position.toLocaleString()} captured
          {feed.backlog ? " · Import incomplete" : feed.activity_at && " · Last activity " + time(feed.activity_at)}
        </p>
      </div>
    </li>
  );
}

function Requests({ requests, work }: Pick<Snapshot, "requests" | "work">) {
  return (
    <section aria-labelledby="requests">
      <h2 id="requests" className="mb-3 font-semibold">Requests <span className="ml-1 text-muted-foreground">{requests.length}</span></h2>
      {!requests.length && <p className="text-[13px] text-muted-foreground">No confirmed requests yet. Captured messages still need review.</p>}
      {!!requests.length && <ul className="divide-y rounded-lg border">
        {requests.map(request => (
          <li key={request.id} className="space-y-2 px-4 py-3 [overflow-wrap:anywhere]">
            <div className="flex flex-wrap items-center gap-2">
              <span className="text-xs text-muted-foreground">#{request.id} · v{request.revision}</span>
              <h3 className="font-medium">{request.title}</h3>
              <Badge size="sm" variant={request.status === "fulfilled" ? "success-light" : "secondary"}>{words(request.status)}</Badge>
            </div>
            {request.next_action && !work.some(row => row.request === request.id && row.due) && <p className="text-[13px] first-letter:uppercase">{request.next_action}</p>}
            {!!request.missing.length && <p className="text-xs text-muted-foreground">Missing · {request.missing.join(" · ")}</p>}
            {work.filter(row => row.request === request.id).map(row => (
              <div key={row.id} className="flex flex-wrap items-center gap-2 border-t pt-2 text-[13px]">
                <Badge size="sm" variant={row.due ? "warning-light" : "secondary"}>{row.due ? "Check due" : words(row.status)}</Badge>
                <span>{row.deliverable} · {words(row.next_actor)} · {words(row.next_action)}</span>
                <span className="ml-auto text-xs text-muted-foreground">{time(row.check_at)}</span>
              </div>
            ))}
          </li>
        ))}
      </ul>}
    </section>
  );
}

function Messages({ messages, relays, suggestions }: Pick<Snapshot, "messages" | "relays" | "suggestions">) {
  const [mode, setMode] = useState("unlinked");
  const linked = new Set(suggestions.flatMap(item => item.evidence.map(e => e.receipt)));
  const forwarded = new Set(relays);
  const unlinked = messages.filter(row => !linked.has(row.id) && !forwarded.has(row.id));
  const selected = mode === "unlinked" ? unlinked : mode === "reports" ? messages.filter(row => forwarded.has(row.id)) : messages;
  const [query, setQuery] = useState("");
  const [limit, setLimit] = useState(30);
  const search = query.trim().toLowerCase();
  const rows = search ? messages.filter(row =>
    row.text.toLowerCase().includes(search) || row.source.toLowerCase().includes(search) || "#" + row.id === search
  ) : selected;
  return (
    <section aria-labelledby="messages">
      <div className="mb-3 flex flex-wrap items-center justify-between gap-3">
        <h2 id="messages" className="font-semibold">Source messages <span className="ml-1 text-muted-foreground tabular">{rows.length.toLocaleString()}</span></h2>
        <label className="flex h-8 w-full items-center gap-2 rounded-lg border px-2.5 focus-within:ring-2 focus-within:ring-ring/40 sm:w-64">
          <Search aria-hidden className="size-3.5 text-muted-foreground" />
          <input type="search" aria-label="Search messages" placeholder="Search messages" className="w-full text-[13px] outline-none"
            value={query} onChange={event => { setQuery(event.target.value); setLimit(30); }} />
        </label>
      </div>
      <div className="mb-3 flex flex-wrap gap-4 text-xs text-muted-foreground">
        {Object.entries({unlinked: "Unlinked · " + unlinked.length, reports: "Likely relays · " + relays.length, all: "All pending · " + messages.length}).map(([key,label]) =>
          <button key={key} aria-pressed={!search && mode === key} className="cursor-pointer aria-pressed:font-medium aria-pressed:text-foreground"
            onClick={() => {setMode(key);setQuery("");setLimit(30);}}>{label}</button>
        )}
      </div>
      {!rows.length ? <p className="py-6 text-sm">{search ? "No matching messages." : "No messages in this view."}</p> :
        <div className="divide-y overflow-hidden rounded-lg border">
          {rows.slice(0, limit).map(row => (
            <details key={row.id} className="group">
              <summary className="flex cursor-pointer items-center gap-3 px-3 py-3 text-[13px] hover:bg-muted/60 focus-visible:outline-offset-[-2px]">
                <span className="w-11 shrink-0 text-xs text-muted-foreground tabular">#{row.id}</span>
                <span className="min-w-0 flex-1 truncate group-open:font-medium">{row.text}</span>
                <span className="hidden max-w-40 truncate text-xs text-muted-foreground sm:block">{sourceName(row.source)}</span>
              </summary>
              <div className="space-y-3 bg-muted/40 p-4 [overflow-wrap:anywhere]">
                <p className="text-xs text-muted-foreground">{row.source}</p>
                <p className="whitespace-pre-wrap" dir="auto">{row.text}</p>
              </div>
            </details>
          ))}
        </div>}
      {rows.length > limit && <Button className="mt-3" size="sm" variant="outline" onClick={() => setLimit(limit + 30)}>Show more</Button>}
    </section>
  );
}

function Board({ data }: { data: Snapshot }) {
  const [now, setNow] = useState(current);
  useEffect(() => {
    const timer = window.setInterval(() => setNow(current()), 5000);
    const refresh = window.setInterval(() => {
      if (document.hidden || window.scrollY > 0 || document.activeElement !== document.body) return;
      if (document.querySelector("details[open]") || document.querySelector("select")?.selectedIndex || Array.from(document.querySelectorAll("input")).some(input => input.value)) return;
      if (window.getSelection()?.isCollapsed === false) return;
      window.location.reload();
    }, 60_000);
    return () => {
      window.clearInterval(timer);
      window.clearInterval(refresh);
    };
  }, []);
  const old = stale(data.checked_at, now);
  return (
    <main className="mx-auto max-w-[1000px] space-y-7 px-5 py-6 pb-16 lg:px-8">
      <header className="flex flex-wrap items-center justify-between gap-3">
        <h1 className="text-xl font-semibold tracking-tight">Coord</h1>
        <div className="flex items-center gap-2 text-xs text-muted-foreground">
          {old && <Badge size="sm" variant="warning-light">Stale</Badge>}
          <span>{data.checked_at ? "Checked " + time(data.checked_at) : "No checks yet"}</span>
          <Button onClick={() => location.reload()} size="icon-sm" variant="outline" aria-label="Reload saved board" title="Reload saved board"><RefreshCw /></Button>
        </div>
      </header>
      {!!data.feeds.length && <ul aria-label="Sessions">{data.feeds.map(feed => <Session key={feed.source} feed={feed} now={now} />)}</ul>}
      {(!!data.requests.length || !data.suggestions.length) && <Requests requests={data.requests} work={data.work} />}
      {data.briefing && <Briefing data={data.briefing} now={now * 1000} />}
      <Suggestions tasks={data.briefing?.tasks ?? []} items={data.suggestions} messages={data.messages} />
      <Messages messages={data.messages} relays={data.relays} suggestions={data.suggestions} />
    </main>
  );
}

const snapshot: Snapshot | string = JSON.parse(document.getElementById("snapshot")!.textContent!);
createRoot(document.getElementById("root")!).render(
  typeof snapshot === "string" ? <p>Build a private snapshot with scripts/watch and the --board option.</p> : <Board data={snapshot} />,
);
