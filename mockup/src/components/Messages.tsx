import { DetailDialog, DetailOwnerButton } from "./DetailDialog";
import { useState } from "react";
import { Maximize2, Search } from "lucide-react";
import { Button } from "./ui/button";
import { type Snapshot, isAutomatedSystemMessage, sourceName } from "@/lib/snapshot";

export function Messages({
  messages,
  operations,
  relays,
  suggestions,
  links,
  related,
  requests,
  initial,
}: Snapshot & { initial: string }) {
  const [mode, setMode] = useState(["unlinked", "context", "reports"].includes(initial) ? initial : "all");
  const linked = new Set(suggestions.flatMap((item) => item.evidence.map((e) => e.receipt)));
  const forwarded = new Set([
    ...relays,
    ...messages.filter((row) => isAutomatedSystemMessage(row.text)).map((row) => row.id),
  ]);
  const pending = operations?.intake.remaining;
  const review = new Map(pending?.filter((row) => !forwarded.has(row.receipt)).map((row) => [row.receipt, row]));
  const context = new Map(operations?.intake.context?.map((row) => [row.receipt, row.action]));
  const groups: Record<string, Snapshot["messages"]> = {
    unlinked: messages.filter((row) =>
      !forwarded.has(row.id) && (pending ? review.has(row.id) : !linked.has(row.id)),
    ),
    context: messages.filter((row) => context.has(row.id)),
    reports: messages.filter((row) => forwarded.has(row.id)),
    all: messages,
  };
  const [query, setQuery] = useState(initial.startsWith("#") ? initial : "");
  const [limit, setLimit] = useState(30);
  const search = query.trim().toLowerCase();
  const exact = initial === search && /^#\d+$/.test(search) && messages.find(row => "#" + row.id === search);
  const rows = exact ? [exact] : search
    ? messages.filter(
        (row) =>
          row.text.toLowerCase().includes(search) ||
          row.source.toLowerCase().includes(search) ||
          "#" + row.id === search,
      )
    : groups[mode];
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
          unlinked: "Needs sorting · " + groups.unlinked.length,
          context: "Likely context · " + context.size,
          reports: "Likely relays · " + groups.reports.length,
          all: "All captured · " + messages.length,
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
            <DetailDialog
              key={row.id}
              title={"Message #" + row.id}
              trigger={
                <button
                  type="button"
                  className="w-full text-left flex cursor-pointer items-center gap-3 px-3 py-3 text-[13px] hover:bg-muted/60 focus-visible:outline-offset-[-2px]"
                >
                  <span className="w-11 shrink-0 text-xs text-muted-foreground tabular">#{row.id}</span>
                  {(review.has(row.id) || context.has(row.id)) && (
                    <span className="max-w-36 truncate text-xs text-muted-foreground">
                      {context.has(row.id) ? "Likely context" : review.get(row.id)?.label ?? "Needs sorting"}
                    </span>
                  )}
                  <span className="min-w-0 flex-1 truncate">{row.text}</span>
                  <span className="hidden max-w-40 truncate text-xs text-muted-foreground sm:block">
                    {sourceName(row.source)}
                  </span>
                  <Maximize2 aria-hidden className="size-4 shrink-0 text-muted-foreground" />
                </button>
              }
            >
              <div className="space-y-3 [overflow-wrap:anywhere]">
                <p className="text-xs text-muted-foreground">{row.source}</p>
                <p className="rounded-xl rounded-tl-sm bg-muted px-4 py-3 whitespace-pre-wrap" dir="auto">
                  {row.text}
                </p>
                {review.has(row.id) && <p className="text-attention-ink">{review.get(row.id)?.action}</p>}
                {context.has(row.id) && <p className="text-muted-foreground">{context.get(row.id)}</p>}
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
                            <DetailOwnerButton action={{ kind: "link", id: row.id, suggestion }}>
                              Link as follow-up
                            </DetailOwnerButton>
                          )}
                          {request && request.status !== "cancelled" && (
                            <DetailOwnerButton action={{ kind: "resolve", id: row.id, attach: request.id }}>
                              Review amendment
                            </DetailOwnerButton>
                          )}
                        </div>
                      );
                    })}
                  </div>
                )}
                <DetailOwnerButton action={{ kind: "resolve", id: row.id }}>Review message</DetailOwnerButton>
              </div>
            </DetailDialog>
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
