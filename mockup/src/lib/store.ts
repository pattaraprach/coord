import { useCallback, useMemo, useState } from "react";
import { hosts as seedHosts, type Host, items as seedItems, reports as seedReports, type Item, type Report } from "@/data/fixtures";
import { signalOrder } from "@/lib/signal";

export type View = "inbox" | "decisions" | "fleet" | "evidence" | "history";
export type Filter = "all" | "you" | "blocked" | "exception" | "due" | "changed";

export interface RecordedDecision {
  itemId: string;
  optionId: string;
  optionLabel: string;
  at: string;
  previous: Item;
}

/** Local-only state for the mockup. Nothing leaves the browser. */
export function useCoordState() {
  const [items, setItems] = useState<Item[]>(seedItems);
  const [reports, setReports] = useState<Report[]>(seedReports);
  const [seen, setSeen] = useState<Set<string>>(new Set());
  const [decided, setDecided] = useState<Record<string, RecordedDecision>>({});
  const [clock, setClock] = useState(43); // minutes past 07:00, advances per decision

  const hosts = useMemo<Host[]>(() => seedHosts.map(host => ({
    ...host,
    reserved: host.reserved.map(slot =>
      slot.state === "held" && slot.resumeOn && slot.resumeOn === decided[slot.item]?.optionId
        ? { ...slot, state: "running" }
        : slot
    ),
  })), [decided]);

  const stamp = useCallback(() => {
    const m = clock;
    setClock((c) => c + 1);
    return `07:${String(m).padStart(2, "0")}`;
  }, [clock]);

  const sorted = useMemo(
    () =>
      [...items].sort((a, b) => signalOrder[a.signal] - signalOrder[b.signal]),
    [items],
  );

  const isNew = useCallback((it: Item) => it.changedOvernight && !seen.has(it.id), [seen]);

  const markSeen = useCallback((ids: string[]) => {
    setSeen((prev) => {
      const next = new Set(prev);
      ids.forEach((id) => next.add(id));
      return next;
    });
  }, []);

  const markUnseen = useCallback((ids: string[]) => {
    setSeen((prev) => {
      const next = new Set(prev);
      ids.forEach((id) => next.delete(id));
      return next;
    });
  }, []);

  const acknowledgeReport = useCallback((id: number) => {
    setReports((rs) => rs.map((r) => (r.id === id ? { ...r, acknowledged: true } : r)));
  }, []);

  const decide = useCallback(
    (itemId: string, optionId: string) => {
      const it = items.find((x) => x.id === itemId);
      const opt = it?.decision?.options.find((o) => o.id === optionId);
      if (!it || !opt || decided[itemId]) return;
      const at = stamp();
      const o = opt.outcome;
      const updated: Item = {
        ...it,
        signal: o.signal,
        headline: o.headline,
        nextActor: o.nextActor,
        nextAction: o.nextAction,
        nextCheck: o.nextCheck,
        checkDue: false,
        stuck:
          o.signal === "blocked" ? { condition: o.headline, detail: opt.consequence, since: at } : undefined,
        history: [
          ...it.history,
          {
            at,
            actor: "You",
            text: `Decided: ${opt.label}${opt.scopeChange ? " (scope change recorded)" : ""}`,
            kind: "decision",
          },
        ],
      };
      const record: RecordedDecision = { itemId, optionId, optionLabel: opt.label, at, previous: it };
      setItems((list) => list.map((x) => (x.id === itemId ? updated : x)));
      setDecided((d) => ({ ...d, [itemId]: record }));
      return record;
    },
    [items, decided, stamp],
  );

  const undoDecision = useCallback((rec: RecordedDecision) => {
    setItems((list) => list.map((x) => (x.id === rec.itemId ? rec.previous : x)));
    setDecided((d) => {
      const next = { ...d };
      delete next[rec.itemId];
      return next;
    });
  }, []);

  return {
    items: sorted,
    hosts,
    reports,
    seen,
    decided,
    isNew,
    markSeen,
    markUnseen,
    acknowledgeReport,
    decide,
    undoDecision,
  };
}

export type CoordState = ReturnType<typeof useCoordState>;

export function matchesFilter(it: Item, filter: Filter, isNew: (it: Item) => boolean) {
  switch (filter) {
    case "all":
      return true;
    case "you":
      return it.nextActor === "You";
    case "blocked":
      return it.signal === "blocked";
    case "exception":
      return it.signal === "exception";
    case "due":
      return it.checkDue;
    case "changed":
      return isNew(it);
  }
}

export function matchesQuery(it: Item, q: string) {
  if (!q) return true;
  const s = q.toLowerCase();
  return [it.id, it.title, it.headline, it.nextActor, it.nextAction, it.host ?? ""]
    .join(" ")
    .toLowerCase()
    .includes(s);
}
