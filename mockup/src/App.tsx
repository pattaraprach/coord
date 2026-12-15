import { useCallback, useEffect, useMemo, useRef, useState } from "react";

import { toast, Toaster } from "sonner";
import { Detail } from "@/components/Detail";
import { FILTERS, ListPane } from "@/components/ListPane";
import { MobileNav, NAV, Sidebar } from "@/components/Sidebar";
import { EvidenceView, FleetView, HistoryView } from "@/components/Views";


import { Dialog, DialogContent, DialogDescription, DialogHeader, DialogTitle } from "@/components/ui/dialog";
import { Kbd } from "@/components/ui/kbd";
import { TooltipProvider } from "@/components/ui/tooltip";

import { useMediaQuery } from "@/lib/use-media-query";
import { matchesFilter, matchesQuery, useCoordState, type Filter, type View } from "@/lib/store";
import { cn } from "@/lib/utils";

const titles: Record<View, string> = {
  inbox: "Inbox", decisions: "Decisions", fleet: "Work & fleet", evidence: "Evidence", history: "History"
};

export default function App() {
  const s = useCoordState();
  const wide = useMediaQuery("(min-width: 1024px)");

  const [view, setView] = useState<View>("inbox");
  const [filter, setFilter] = useState<Filter>("all");
  const [query, setQuery] = useState("");
  const [hostFilter, setHostFilter] = useState<string | null>(null);
  const [selectedId, setSelectedId] = useState<string | null>("REQ-0412");
  const [detailOpen, setDetailOpen] = useState(false);
  const [checked, setChecked] = useState<Set<string>>(new Set());
  const [shortcutsOpen, setShortcutsOpen] = useState(false);
  const [decisionFocus, setDecisionFocus] = useState(0);
  const searchRef = useRef<HTMLInputElement>(null);

  const isListView = view === "inbox" || view === "decisions";
  const decidedIds = useMemo(() => new Set(Object.keys(s.decided)), [s.decided]);

  const baseList = useMemo(() => {
    if (view === "decisions") {
      const open = s.items.filter((i) => i.decision && !decidedIds.has(i.id));
      const done = s.items.filter((i) => i.decision && decidedIds.has(i.id));
      return [...open, ...done];
    }
    return s.items;
  }, [view, s.items, decidedIds]);

  const visible = useMemo(
    () =>
      baseList.filter(
        (it) =>
          (view !== "inbox" || matchesFilter(it, filter, s.isNew)) &&
          matchesQuery(it, query) &&
          (!hostFilter || it.host === hostFilter),
      ),
    [baseList, view, filter, s.isNew, query, hostFilter],
  );

  const filterCounts = useMemo(() => {
    const out = {} as Record<Filter, number>;
    FILTERS.forEach((f) => (out[f.id] = s.items.filter((it) => matchesFilter(it, f.id, s.isNew)).length));
    return out;
  }, [s.items, s.isNew]);

  const openDecisions = s.items.filter((i) => i.decision && !decidedIds.has(i.id)).length;
  const counts = { inbox: filterCounts.changed || undefined, decisions: openDecisions || undefined };
  const selected = visible.find((i) => i.id === selectedId) ?? visible[0] ?? null;
  const worker = s.hosts.find(h => h.id === selected?.host)?.reserved.find(slot => slot.item === selected?.id);
  useEffect(() => { setSelectedId(selected?.id ?? null); }, [selected?.id]);


  const goView = useCallback(
    (v: View) => {
      setQuery("");
      setHostFilter(null);
      setView(v);
      setChecked(new Set());
      setDetailOpen(false);
      if (v === "decisions") {
        const first = s.items.find((i) => i.decision && !decidedIds.has(i.id)) ?? s.items.find((i) => i.decision);
        if (first) setSelectedId(first.id);
      }
    },
    [s.items, decidedIds],
  );

  const openItem = useCallback((id: string) => {
    setView("inbox");
    setFilter("all");
    setQuery("");
    setHostFilter(null);
    setSelectedId(id);
    setDetailOpen(true);
  }, []);

  const openHost = useCallback((h: string) => {
    setView("inbox");
    setFilter("all");
    setQuery("");
    setHostFilter(h);
    setDetailOpen(false);
  }, []);

  const select = useCallback((id: string, open = false) => {
    setSelectedId(id);
    if (open) setDetailOpen(true);
  }, []);

  const toggleCheck = useCallback((id: string) => {
    setChecked((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  }, []);

  const decide = useCallback(
    (itemId: string, optionId: string) => {
      const rec = s.decide(itemId, optionId);
      if (!rec) return;
      toast.success(`Recorded for ${itemId}`, {
        description: rec.optionLabel,
        action: { label: "Undo", onClick: () => s.undoDecision(rec) },
      });
    },
    [s],
  );

  const toggleSeen = useCallback(
    (ids: string[]) => {
      const anyNew = ids.some((id) => {
        const it = s.items.find((x) => x.id === id);
        return it && s.isNew(it);
      });
      if (anyNew) s.markSeen(ids);
      else s.markUnseen(ids);
      toast(`${ids.length === 1 ? ids[0] : `${ids.length} items`} marked ${anyNew ? "seen" : "new"}`);
    },
    [s],
  );

  // Global keyboard map. Typing fields and open dialogs keep their own keys.
  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (e.metaKey || e.ctrlKey || e.altKey) return;
      const t = e.target as HTMLElement;
      const typing = t.closest("input, textarea, [contenteditable=true]");
      const dialog = document.querySelector('[role="dialog"], [role="alertdialog"]');
      if (typing || dialog || document.querySelector('[role="menu"]')) return;
      const inRadio = t.getAttribute("role") === "radio";

      const idx = visible.findIndex((i) => i.id === selectedId);
      const move = (d: number) => {
        if (!isListView || visible.length === 0) return;
        const next = visible[Math.max(0, Math.min(visible.length - 1, idx < 0 ? 0 : idx + d))];
        setSelectedId(next.id);
      };

      const navKey = NAV.find((n) => n.key === e.key);
      if (navKey) {
        e.preventDefault();
        goView(navKey.id);
        return;
      }
      switch (e.key) {
        case "j":
          move(1);
          break;
        case "k":
          move(-1);
          break;
        case "ArrowDown":
          if (inRadio) return;
          e.preventDefault();
          move(1);
          break;
        case "ArrowUp":
          if (inRadio) return;
          e.preventDefault();
          move(-1);
          break;
        case "Enter":
        case "o":
          if (inRadio || t.closest("button, a")) return;
          if (isListView && selectedId) {
            e.preventDefault();
            setDetailOpen(true);
          }
          break;
        case "x":
          if (isListView && selectedId) toggleCheck(selectedId);
          break;
        case "e":
          if (!isListView) return;
          if (checked.size) toggleSeen([...checked]);
          else if (selectedId) toggleSeen([selectedId]);
          break;
        case "d":
          if (!isListView || !selected?.decision) {
            toast("No open decision on this item");
            return;
          }
          setDetailOpen(true);
          setDecisionFocus((n) => n + 1);
          break;
        case "/":
          if (!isListView) goView("inbox");
          e.preventDefault();
          window.setTimeout(() => searchRef.current?.focus(), 0);
          break;
        case "?":
          setShortcutsOpen(true);
          break;
        case "Escape":
          if (!wide && detailOpen) setDetailOpen(false);
          else if (checked.size) setChecked(new Set());
          else if (hostFilter) setHostFilter(null);
          else if (filter !== "all") setFilter("all");
          break;
        default:
          if (view === "inbox" && /^[!@#$%^]$/.test(e.key)) {
            // Shift+1..6 picks a filter.
            const i = "!@#$%^".indexOf(e.key);
            setFilter(FILTERS[i].id);
            setChecked(new Set());
          }
      }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [visible, selectedId, selected, isListView, checked, wide, detailOpen, hostFilter, filter, view, goView, toggleCheck, toggleSeen]);

  const showDetailInline = wide && isListView;
  const showDetailOverlay = !wide && isListView && detailOpen && selected;

  return (
    <TooltipProvider delay={400}>
      <div className="flex h-dvh overflow-hidden">
        <Sidebar onShortcuts={() => setShortcutsOpen(true)} view={view} onView={goView} counts={counts} />

        <main inert={!!showDetailOverlay} className="flex min-w-0 flex-1 flex-col">
          {!isListView && <header className="flex h-14 shrink-0 items-center border-b px-6">
            <h1 className="text-base font-semibold tracking-tight">{titles[view]}</h1>
          </header>}

          {isListView ? (
            <div className="flex min-h-0 flex-1">
              <div className={cn("flex min-h-0 w-full flex-col lg:w-[352px] lg:shrink-0 lg:border-r xl:w-[390px]")}>
                <ListPane
                  ref={searchRef}
                  title={titles[view]}
                  items={visible}
                  filterCounts={filterCounts}
                  filter={filter}
                  onFilter={(value) => {setFilter(value); setChecked(new Set());}}
                  showFilters={view === "inbox"}
                  query={query}
                  onQuery={(value) => {setQuery(value); setChecked(new Set());}}
                  hostFilter={hostFilter}
                  onClearHost={() => setHostFilter(null)}
                  selectedId={selectedId}
                  onSelect={select}
                  checked={checked}
                  onToggleCheck={toggleCheck}
                  onCheckAll={() => setChecked(new Set(visible.map((i) => i.id)))}
                  onClearChecks={() => setChecked(new Set())}
                  onMarkSeen={(ids) => toggleSeen(ids.filter((id) => s.isNew(s.items.find((x) => x.id === id)!)))}
                  onMarkUnseen={(ids) => {
                    s.markUnseen(ids);
                    toast(`${ids.length} marked new`);
                  }}
                  isNew={s.isNew}
                  decidedIds={decidedIds}
                />
              </div>
              {showDetailInline &&
                (selected ? (
                  <Detail
                    item={selected} worker={worker}
                    decided={s.decided[selected.id]}
                    onDecide={decide}
                    onUndo={s.undoDecision}
                    onOpenHost={openHost}
                    decisionFocusToken={decisionFocus}
                  />
                ) : (
                  <div className="flex flex-1 items-center justify-center bg-card text-[13px] text-muted-foreground">
                    Select an item, or press <Kbd className="mx-1">j</Kbd> to start.
                  </div>
                ))}
            </div>
          ) : view === "fleet" ? (
            <FleetView hosts={s.hosts} items={s.items} onOpenItem={openItem} onOpenHost={openHost} />
          ) : view === "evidence" ? (
            <EvidenceView items={s.items} onOpenItem={openItem} />
          ) : (
            <HistoryView items={s.items} reports={s.reports} onAcknowledge={(id) => s.acknowledgeReport(id)} onOpenItem={openItem} />
          )}
        </main>

        {showDetailOverlay && (
          <div className="fixed inset-0 z-40 flex animate-in duration-200 ease-out-quint slide-in-from-right-8 fade-in-0 sm:left-[60px]">
            <Detail
              item={selected} worker={worker}
              decided={s.decided[selected.id]}
              onDecide={decide}
              onUndo={s.undoDecision}
              onBack={() => setDetailOpen(false)}
              onOpenHost={openHost}
              decisionFocusToken={decisionFocus}
            />
          </div>
        )}

        <MobileNav view={view} onView={goView} counts={counts} />
      </div>

      <ShortcutsDialog open={shortcutsOpen} onOpenChange={setShortcutsOpen} />
      <Toaster
        position={wide ? "bottom-right" : "top-center"}
        toastOptions={{
          classNames: {
            toast: "!rounded-lg !border-border !bg-popover !text-foreground !font-sans !shadow-lg",
            description: "!text-muted-foreground",
            actionButton: "!bg-foreground !text-background",
          },
        }}
      />
    </TooltipProvider>
  );
}

function ShortcutsDialog({ open, onOpenChange }: { open: boolean; onOpenChange: (o: boolean) => void }) {
  const rows: [string[], string][] = [
    [["1", "–", "5"], "Switch view"],
    [["j", "k"], "Next / previous item (or ↓ ↑)"],
    [["Enter"], "Open item"],
    [["x"], "Select item"],
    [["e"], "Mark seen / new"],
    [["d"], "Jump to the decision"],
    [["/"], "Search"],
    [["⇧1", "–", "⇧6"], "Filter: All … Exceptions"],
    [["Esc"], "Back, clear selection, then filters"],
    [["?"], "This list"],
  ];
  return (
    <Dialog open={open} onOpenChange={onOpenChange}>
      <DialogContent className="sm:max-w-md">
        <DialogHeader>
          <DialogTitle>Keyboard</DialogTitle>
          <DialogDescription>Every action is also a click. Decisions always ask before using your authority.</DialogDescription>
        </DialogHeader>
        <dl className="grid grid-cols-[auto_1fr] items-center gap-x-6 gap-y-2.5 text-[13px]">
          {rows.map(([keys, label]) => (
            <div key={label} className="contents">
              <dt className="flex items-center gap-1">
                {keys.map((k, i) => (k === "–" ? <span key={i} className="text-muted-foreground">–</span> : <Kbd key={i} className="font-mono">{k}</Kbd>))}
              </dt>
              <dd className="text-muted-foreground">{label}</dd>
            </div>
          ))}
        </dl>
      </DialogContent>
    </Dialog>
  );
}
