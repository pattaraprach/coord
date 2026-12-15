import { useState } from "react";
import { Search } from "lucide-react";
import { Button } from "./ui/button";
import { OwnerButton } from "./Owner";
import { type Snapshot, sourceName } from "@/lib/snapshot";

export function Messages({ messages, relays, suggestions, links, related, requests, initial }: Snapshot & { initial: string }) {
  const [mode, setMode] = useState(initial === "unlinked" ? "unlinked" : "all");
  const linked = new Set(suggestions.flatMap((item) => item.evidence.map((e) => e.receipt)));
  const forwarded = new Set(relays);
  const unlinked = messages.filter((row) => !linked.has(row.id) && !forwarded.has(row.id));
  const selected =
    mode === "unlinked" ? unlinked : mode === "reports" ? messages.filter((row) => forwarded.has(row.id)) : messages;
  const [query, setQuery] = useState(initial.startsWith("#") ? initial : "");
  const [limit, setLimit] = useState(30);
  const search = query.trim().toLowerCase();
  const rows = search
    ? messages.filter(
        (row) =>
          row.text.toLowerCase().includes(search) ||
          row.source.toLowerCase().includes(search) ||
          "#" + row.id === search,
      )
    : selected;
  return (
    <section aria-labelledby="messages">
      <div className="mb-3 flex flex-wrap items-center justify-between gap-3">
        <h2 id="messages" className="font-semibold">
          Source messages <span className="ml-1 text-muted-foreground tabular">{rows.length.toLocaleString()}</span>
        </h2>
        <label className="flex h-8 w-full items-center gap-2 rounded-lg border px-2.5 focus-within:ring-2 focus-within:ring-ring/40 sm:w-64">
          <Search aria-hidden className="size-3.5 text-muted-foreground" />
          <input
            type="search"
            aria-label="Search messages"
            placeholder="Search messages"
            className="w-full text-[13px] outline-none"
            value={query}
            onChange={(event) => {
              setQuery(event.target.value);
              setLimit(30);
            }}
          />
        </label>
      </div>
      <div className="mb-3 flex flex-wrap gap-4 text-xs text-muted-foreground">
        {Object.entries({
          unlinked: "Unlinked · " + unlinked.length,
          reports: "Likely relays · " + relays.length,
          all: "All pending · " + messages.length,
        }).map(([key, label]) => (
          <button
            key={key}
            aria-pressed={!search && mode === key}
            className="cursor-pointer aria-pressed:font-medium aria-pressed:text-foreground"
            onClick={() => {
              setMode(key);
              setQuery("");
              setLimit(30);
            }}
          >
            {label}
          </button>
        ))}
      </div>
      {!rows.length ? (
        <p className="py-6 text-sm">{search ? "No matching messages." : "No messages in this view."}</p>
      ) : (
        <div className="divide-y overflow-hidden rounded-lg border">
          {rows.slice(0, limit).map((row) => (
            <details key={row.id} className="group">
              <summary className="flex cursor-pointer items-center gap-3 px-3 py-3 text-[13px] hover:bg-muted/60 focus-visible:outline-offset-[-2px]">
                <span className="w-11 shrink-0 text-xs text-muted-foreground tabular">#{row.id}</span>
                <span className="min-w-0 flex-1 truncate group-open:font-medium">{row.text}</span>
                <span className="hidden max-w-40 truncate text-xs text-muted-foreground sm:block">
                  {sourceName(row.source)}
                </span>
              </summary>
              <div className="space-y-3 bg-muted/40 p-4 [overflow-wrap:anywhere]">
                <p className="text-xs text-muted-foreground">{row.source}</p>
                <p className="whitespace-pre-wrap" dir="auto">
                  {row.text}
                </p>
                {links
                  .filter((link) => link.receipt === row.id)
                  .map((l) => (
                    <p key={l.topic} className="text-blocked-ink">
                      {l.topicSource ? "Possible match from " + sourceName(l.topicSource) : "Possible follow-up"} ·{" "}
                      {typeof l.topic === "number"
                        ? "Request #" + l.topic
                        : suggestions.find((t) => t.source === (l.topicSource ?? row.source) && t.key === l.topic)
                            ?.title}{" "}
                      · {l.reason}
                    </p>
                  ))}
                {related[row.id]?.length && (
                  <div className="space-y-2">
                    <p className="text-xs text-muted-foreground">Similar earlier topics · check before linking</p>
                    {related[row.id].map((key) => {
                      const suggestion = suggestions.find((t) => t.source === row.source && t.key === key);
                      const request = requests.find((r) => r.id === key);
                      return (
                        <div
                          className="flex flex-wrap items-center justify-between gap-2 border-t pt-2 text-[13px]"
                          key={typeof key + key}
                        >
                          <span>{suggestion?.title ?? request?.title}</span>
                          {suggestion && (
                            <OwnerButton action={{ kind: "link", id: row.id, suggestion }}>
                              Link as follow-up
                            </OwnerButton>
                          )}
                          {request && request.status !== "cancelled" && (
                            <OwnerButton action={{ kind: "resolve", id: row.id, attach: request.id }}>
                              Review amendment
                            </OwnerButton>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
                <OwnerButton action={{ kind: "resolve", id: row.id }}>Review message</OwnerButton>
              </div>
            </details>
          ))}
        </div>
      )}
      {rows.length > limit && (
        <Button className="mt-3" size="sm" variant="outline" onClick={() => setLimit(limit + 30)}>
          Show more
        </Button>
      )}
    </section>
  );
}
