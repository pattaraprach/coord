import { useMemo, useState } from "react";
import { ArrowUpRight, CheckCheck, Mail, MailWarning, Radio, Wifi, WifiOff } from "lucide-react";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import { ToggleGroup, ToggleGroupItem } from "@/components/ui/toggle-group";
import { hosts, modelStatus, type Evidence, type Item, type Report } from "@/data/fixtures";
import { evidenceMeta, signalMeta } from "@/lib/signal";
import { cn } from "@/lib/utils";

/* ───────────────────────── Work & fleet ───────────────────────── */

export function FleetView({ items, onOpenItem, onOpenHost }: { items: Item[]; onOpenItem: (id: string) => void; onOpenHost: (h: string) => void }) {
  const used = hosts.reduce((n, h) => n + (h.health === "offline" ? 0 : h.reserved.length), 0);
  const total = hosts.reduce((n, h) => n + (h.health === "offline" ? 0 : h.slots), 0);
  const waiting = items.filter((i) => i.stuck?.condition.toLowerCase().includes("capacity"));
  const work = items.filter((i) => i.signal !== "settled" && i.kind === "request");

  return (
    <div className="min-h-0 flex-1 overflow-y-auto pb-24 sm:pb-10">
      <div className="mx-auto flex max-w-[1120px] flex-col gap-8 px-5 py-6 lg:px-8">
        <div className="grid gap-3 sm:grid-cols-3">
          <Stat label="Capacity in use" value={`${used}/${total}`} sub="slots on online hosts" />
          <Stat label="Eligible, waiting for a slot" value={String(waiting.length)} sub={waiting.map((w) => w.id).join(", ") || "none"} />
          <Stat label="Models" value={`${modelStatus.available}/${modelStatus.total}`} sub="deterministic work unaffected" tone="attention" />
        </div>

        <section aria-labelledby="hosts-h">
          <h2 id="hosts-h" className="mb-3 text-[11px] font-semibold tracking-[0.08em] text-muted-foreground uppercase">
            Hosts · a healthy host is not a progressing task
          </h2>
          <ul className="grid gap-3 md:grid-cols-2 xl:grid-cols-3">
            {hosts.map((h) => (
              <li key={h.id} className="flex flex-col rounded-lg border bg-card p-4">
                <div className="flex items-center gap-2">
                  {h.health === "offline" ? (
                    <WifiOff className="size-4 text-muted-foreground" aria-hidden />
                  ) : (
                    <Wifi className={cn("size-4", h.health === "healthy" ? "text-progress" : "text-attention")} aria-hidden />
                  )}
                  <span className="font-mono text-[13.5px] font-semibold">{h.name}</span>
                  <span className="text-[12px] text-muted-foreground">{h.role}</span>
                  <Badge
                    className="ml-auto"
                    size="sm"
                    variant={h.health === "healthy" ? "success-light" : h.health === "degraded" ? "warning-light" : "secondary"}
                  >
                    {h.health === "degraded" ? "Task stalled" : h.health === "healthy" ? "Healthy" : "Offline"}
                  </Badge>
                </div>

                <div className="mt-3.5 flex gap-1" aria-label={`${h.reserved.length} of ${h.slots} slots reserved`}>
                  {Array.from({ length: h.slots }).map((_, i) => {
                    const r = h.reserved[i];
                    return (
                      <span
                        key={i}
                        className={cn(
                          "h-2 flex-1 rounded-full",
                          !r && "bg-border",
                          r?.state === "running" && "bg-progress",
                          r?.state === "silent" && "bg-[repeating-linear-gradient(-45deg,var(--attention)_0_3px,var(--attention-soft)_3px_6px)]",
                          r?.state === "held" && "bg-blocked/60",
                        )}
                      />
                    );
                  })}
                </div>
                <p className="mt-2 text-[12px] text-muted-foreground">
                  <span className="tabular font-mono text-foreground">
                    {h.reserved.length}/{h.slots}
                  </span>{" "}
                  reserved · {h.note}
                </p>

                {h.reserved.length > 0 && (
                  <ul className="mt-3 flex flex-col gap-1 border-t pt-3">
                    {h.reserved.map((r, i) => (
                      <li key={i} className="flex items-center gap-2 text-[12.5px]">
                        <span
                          className={cn(
                            "size-1.5 rounded-full",
                            r.state === "running" ? "bg-progress" : r.state === "silent" ? "bg-attention" : "bg-blocked",
                          )}
                        />
                        {r.item !== "—" ? (
                          <button
                            type="button"
                            onClick={() => onOpenItem(r.item)}
                            className="font-mono text-[11.5px] underline-offset-2 hover:underline"
                          >
                            {r.item}
                          </button>
                        ) : (
                          <span className="font-mono text-[11.5px] text-muted-foreground">routine</span>
                        )}
                        <span className="truncate text-muted-foreground">{r.label}</span>
                      </li>
                    ))}
                  </ul>
                )}

                <div className="mt-auto flex items-center justify-between pt-3 text-[11.5px] text-muted-foreground">
                  <span>
                    Heartbeat <span className="tabular font-mono">{h.heartbeat}</span>
                  </span>
                  <Button variant="ghost" size="xs" onClick={() => onOpenHost(h.id)}>
                    Work on host <ArrowUpRight data-icon="inline-end" />
                  </Button>
                </div>
              </li>
            ))}
          </ul>
        </section>

        <section aria-labelledby="queue-h">
          <h2 id="queue-h" className="mb-3 text-[11px] font-semibold tracking-[0.08em] text-muted-foreground uppercase">
            Open work · original queue date kept across retries and waits
          </h2>
          <div className="overflow-x-auto rounded-lg border bg-card">
            <table className="w-full min-w-[720px] text-left text-[12.5px]">
              <thead className="bg-muted/60 text-[11px] text-muted-foreground">
                <tr>
                  <th className="px-4 py-2 font-medium">Request</th>
                  <th className="px-2 py-2 font-medium">State</th>
                  <th className="px-2 py-2 font-medium">Acts next</th>
                  <th className="px-2 py-2 font-medium">Host</th>
                  <th className="px-2 py-2 font-medium">Queued</th>
                  <th className="px-4 py-2 text-right font-medium">Next check</th>
                </tr>
              </thead>
              <tbody className="divide-y">
                {work.map((w) => (
                  <tr
                    key={w.id}
                    onClick={() => onOpenItem(w.id)}
                    className="cursor-pointer transition-colors hover:bg-muted/50"
                  >
                    <td className="px-4 py-2.5">
                      <span className="mr-2 font-mono text-[11px] text-muted-foreground">{w.id}</span>
                      <button type="button" className="font-medium hover:underline" onClick={() => onOpenItem(w.id)}>
                        {w.title}
                      </button>
                    </td>
                    <td className="px-2 py-2.5">
                      <Badge size="sm" variant={signalMeta[w.signal].badge}>
                        {signalMeta[w.signal].label}
                      </Badge>
                    </td>
                    <td className={cn("px-2 py-2.5", w.nextActor === "You" && "font-medium text-attention-ink")}>{w.nextActor}</td>
                    <td className="px-2 py-2.5 font-mono text-[11.5px] text-muted-foreground">{w.host ?? "—"}</td>
                    <td className="tabular px-2 py-2.5 font-mono text-[11.5px] text-muted-foreground">{w.queuedAt}</td>
                    <td className={cn("tabular px-4 py-2.5 text-right font-mono text-[11.5px]", w.checkDue && "text-exception-ink")}>
                      {w.nextCheck}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        </section>
      </div>
    </div>
  );
}

function Stat({ label, value, sub, tone }: { label: string; value: string; sub: string; tone?: "attention" }) {
  return (
    <div className="rounded-lg border bg-card px-4 py-3.5">
      <p className="text-[11.5px] text-muted-foreground">{label}</p>
      <p className={cn("tabular mt-1 font-semibold tracking-tight text-2xl leading-none", tone === "attention" && "text-attention-ink")}>{value}</p>
      <p className="mt-1.5 truncate text-[12px] text-muted-foreground">{sub}</p>
    </div>
  );
}

/* ───────────────────────── Evidence ───────────────────────── */

type EvFilter = "all" | "missing" | "pass" | "unaccepted";

export function EvidenceView({ items, onOpenItem }: { items: Item[]; onOpenItem: (id: string) => void }) {
  const [f, setF] = useState<EvFilter>("all");
  const rows = useMemo(
    () =>
      items.flatMap((it) => it.evidence.map((e) => ({ it, e }))).filter(({ e }) =>
        f === "all" ? true : f === "missing" ? e.result === "missing" || e.result === "fail" : f === "pass" ? e.result === "pass" : e.result === "pending",
      ),
    [items, f],
  );
  const count = (pred: (e: Evidence) => boolean) => items.flatMap((i) => i.evidence).filter(pred).length;

  return (
    <div className="min-h-0 flex-1 overflow-y-auto pb-24 sm:pb-10">
      <div className="mx-auto flex max-w-[1120px] flex-col gap-4 px-5 py-6 lg:px-8">
        <ToggleGroup value={[f]} onValueChange={(v) => v[0] && setF(v[0] as EvFilter)} size="sm" spacing={1} aria-label="Evidence filter" className="flex-wrap">
          {(
            [
              ["all", "All", count(() => true)],
              ["missing", "Missing or failed", count((e) => e.result === "missing" || e.result === "fail")],
              ["unaccepted", "Unaccepted", count((e) => e.result === "pending")],
              ["pass", "Passed", count((e) => e.result === "pass")],
            ] as const
          ).map(([id, label, n]) => (
            <ToggleGroupItem
              key={id}
              value={id}
              className="h-7 gap-1.5 px-2.5 text-[12.5px] text-muted-foreground aria-pressed:bg-foreground aria-pressed:text-background hover:aria-pressed:bg-foreground/90"
            >
              {label} <span className="tabular font-mono text-[11px] opacity-60">{n}</span>
            </ToggleGroupItem>
          ))}
        </ToggleGroup>

        <div className="overflow-x-auto rounded-lg border bg-card">
          <table className="w-full min-w-[760px] text-left text-[12.5px]">
            <thead className="bg-muted/60 text-[11px] text-muted-foreground">
              <tr>
                <th className="px-4 py-2 font-medium">Result</th>
                <th className="px-2 py-2 font-medium">For</th>
                <th className="px-2 py-2 font-medium">Subject · version</th>
                <th className="px-2 py-2 font-medium">Status</th>
                <th className="px-4 py-2 text-right font-medium">At</th>
              </tr>
            </thead>
            <tbody className="divide-y">
              {rows.map(({ it, e }) => (
                <tr key={e.id} className="cursor-pointer transition-colors hover:bg-muted/50" onClick={() => onOpenItem(it.id)}>
                  <td className="px-4 py-2.5">
                    <p className="font-medium">{e.label}</p>
                    {e.note && <p className="text-[11.5px] text-exception-ink">{e.note}</p>}
                  </td>
                  <td className="px-2 py-2.5">
                    <button type="button" onClick={() => onOpenItem(it.id)} className="font-mono text-[11.5px] hover:underline">
                      {it.id}
                    </button>
                  </td>
                  <td className="px-2 py-2.5 text-muted-foreground">
                    {e.subject} · <span className="font-mono text-[11.5px] text-foreground">{e.version}</span>
                  </td>
                  <td className="px-2 py-2.5">
                    <Badge size="sm" variant={evidenceMeta[e.result].badge}>
                      {evidenceMeta[e.result].label}
                    </Badge>
                  </td>
                  <td className="tabular px-4 py-2.5 text-right font-mono text-[11.5px] text-muted-foreground">{e.at}</td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
        <p className="text-[12px] text-muted-foreground">
          Proof is reused only when subject, version and conditions match the current revision. A merged change never stands in for a benchmark.
        </p>
      </div>
    </div>
  );
}

/* ───────────────────────── History & reports ───────────────────────── */

export function HistoryView({
  items,
  reports,
  onAcknowledge,
  onOpenItem,
}: {
  items: Item[];
  reports: Report[];
  onAcknowledge: (id: number) => void;
  onOpenItem: (id: string) => void;
}) {
  const [scope, setScope] = useState<"overnight" | "all">("overnight");
  const entries = items
    .flatMap((it) => it.history.map((h) => ({ it, h })))
    .filter(({ h }) => (scope === "overnight" ? h.overnight || h.actor === "You" && /^07:/.test(h.at) : true));

  return (
    <div className="min-h-0 flex-1 overflow-y-auto pb-24 sm:pb-10">
      <div className="mx-auto grid max-w-[1120px] gap-8 px-5 py-6 lg:grid-cols-[1fr_320px] lg:px-8">
        <section aria-labelledby="tl-h">
          <div className="mb-4 flex items-center justify-between gap-3">
            <h2 id="tl-h" className="text-[11px] font-semibold tracking-[0.08em] text-muted-foreground uppercase">
              What happened
            </h2>
            <ToggleGroup value={[scope]} onValueChange={(v) => v[0] && setScope(v[0] as typeof scope)} size="sm" spacing={0} variant="outline" aria-label="History scope">
              <ToggleGroupItem value="overnight" className="h-7 px-2.5 text-[12px]">
                Since report 4
              </ToggleGroupItem>
              <ToggleGroupItem value="all" className="h-7 px-2.5 text-[12px]">
                Everything
              </ToggleGroupItem>
            </ToggleGroup>
          </div>
          <ol className="relative flex flex-col before:absolute before:top-2 before:bottom-2 before:left-[60px] before:w-px before:bg-border">
            {entries.map(({ it, h }, i) => (
              <li key={`${it.id}-${i}`} className="relative grid grid-cols-[52px_1fr] gap-4 py-2">
                <span className="tabular pt-px text-right font-mono text-[11.5px] text-muted-foreground">{h.at}</span>
                <div className="relative pl-4">
                  <span
                    aria-hidden
                    className={cn(
                      "absolute top-[6px] -left-[4.5px] size-[9px] rounded-full ring-3 ring-background",
                      h.kind === "exception" ? "bg-exception" : h.kind === "decision" ? "bg-attention" : h.kind === "report" ? "bg-blocked" : "bg-muted-foreground/50",
                    )}
                  />
                  <p className="text-[13px]">
                    <span className="font-medium">{h.actor}</span> <span className="text-foreground/80">{h.text}</span>
                  </p>
                  <button type="button" onClick={() => onOpenItem(it.id)} className="mt-0.5 text-[11.5px] text-muted-foreground hover:text-foreground hover:underline">
                    <span className="font-mono">{it.id}</span> · {it.title}
                  </button>
                </div>
              </li>
            ))}
          </ol>
        </section>

        <aside aria-labelledby="rp-h" className="flex flex-col gap-3">
          <h2 id="rp-h" className="text-[11px] font-semibold tracking-[0.08em] text-muted-foreground uppercase">
            Reports
          </h2>
          {reports.map((r) => (
            <div key={r.id} className="rounded-lg border bg-card p-4">
              <div className="flex items-center gap-2">
                {r.delivery === "delivered" ? <Mail className="size-4 text-muted-foreground" /> : <MailWarning className="size-4 text-attention" />}
                <span className="font-semibold">Report {r.id}</span>
                <span className="tabular ml-auto font-mono text-[11.5px] text-muted-foreground">{r.at}</span>
              </div>
              <p className="mt-1.5 text-[12.5px] text-muted-foreground">{r.summary}</p>
              <div className="mt-3 flex flex-wrap items-center gap-1.5">
                <Badge size="sm" variant={r.delivery === "delivered" ? "success-light" : "warning-light"}>
                  {r.delivery === "delivered" ? "Delivered" : "Delivery retrying · 08:20"}
                </Badge>
                <Badge size="sm" variant={r.acknowledged ? "secondary" : "info-light"}>
                  {r.acknowledged ? "Acknowledged" : "Not acknowledged"}
                </Badge>
              </div>
              {!r.acknowledged && (
                <Button className="mt-3 w-full" size="sm" variant="outline" onClick={() => onAcknowledge(r.id)}>
                  <CheckCheck data-icon="inline-start" /> Acknowledge in-app copy
                </Button>
              )}
            </div>
          ))}
          <p className="flex gap-2 text-[12px] leading-relaxed text-muted-foreground">
            <Radio className="mt-0.5 size-3.5 shrink-0" />
            Acknowledging confirms you received an update. It grants no permission to act, and changes after the report stay unread.
          </p>
        </aside>
      </div>
    </div>
  );
}
