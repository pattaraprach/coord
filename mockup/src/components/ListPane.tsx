import { forwardRef, useEffect, useRef } from "react";
import { ListFilter, Check, CircleDashed, Clock3, Eye, EyeOff, Search, X } from "lucide-react";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import { Kbd } from "@/components/ui/kbd";
import { Menu } from "@base-ui/react/menu";
import type { Item } from "@/data/fixtures";
import { signalMeta } from "@/lib/signal";
import type { Filter } from "@/lib/store";
import { cn } from "@/lib/utils";

export const FILTERS: { id: Filter; label: string }[] = [
  { id: "all", label: "All" },
  { id: "you", label: "Needs you" },
  { id: "changed", label: "New" },
  { id: "due", label: "Due checks" },
  { id: "blocked", label: "Blocked" },
  { id: "exception", label: "Exceptions" },
];

interface Props {
  title: string;
  items: Item[];
  filterCounts: Record<Filter, number>;
  filter: Filter;
  onFilter: (f: Filter) => void;
  showFilters: boolean;
  query: string;
  onQuery: (q: string) => void;
  hostFilter: string | null;
  onClearHost: () => void;
  selectedId: string | null;
  onSelect: (id: string, open?: boolean) => void;
  checked: Set<string>;
  onToggleCheck: (id: string) => void;
  onCheckAll: () => void;
  onClearChecks: () => void;
  onMarkSeen: (ids: string[]) => void;
  onMarkUnseen: (ids: string[]) => void;
  isNew: (it: Item) => boolean;
  decidedIds: Set<string>;
}

export const ListPane = forwardRef<HTMLInputElement, Props>(function ListPane(p, searchRef) {
  const listRef = useRef<HTMLUListElement>(null);

  // Keep the keyboard-selected row in view.
  useEffect(() => {
    if (!p.selectedId) return;
    const el = listRef.current?.querySelector<HTMLElement>(`[data-id="${p.selectedId}"]`);
    el?.scrollIntoView({ block: "nearest" });
  }, [p.selectedId]);

  const checkedIds = [...p.checked];
  const allNewChecked = checkedIds.length > 0 && checkedIds.every((id) => p.items.find((i) => i.id === id && p.isNew(i)));

  return (
    <section aria-label={p.title} className="flex min-h-0 flex-1 flex-col">
      <div className="px-4 pb-3">
        <div className="flex h-14 items-center gap-2">
          <h1 className="text-[17px] font-semibold tracking-tight">{p.title}</h1>
          <span className="text-[13px] text-muted-foreground">{p.items.length}</span>
          {p.showFilters && <Menu.Root>
            <Menu.Trigger className="ml-auto flex h-8 items-center gap-1.5 rounded-md px-2 text-[13px] font-medium hover:bg-muted" aria-label="Filter inbox">
              <ListFilter className="size-4" />{FILTERS.find(f=>f.id===p.filter)?.label}
            </Menu.Trigger>
            <Menu.Portal>
              <Menu.Positioner align="end" sideOffset={4} className="z-50">
                <Menu.Popup className="w-48 rounded-xl border bg-popover p-1 text-[13px] shadow-lg">
                  {FILTERS.map(f=><Menu.Item key={f.id} onClick={()=>p.onFilter(f.id)}
                    className="flex cursor-default items-center gap-2 rounded-lg px-2 py-2 outline-none data-highlighted:bg-muted">
                    <Check className={cn("size-3.5",p.filter!==f.id&&"invisible")} />{f.label}
                    <span className="ml-auto text-muted-foreground">{p.filterCounts[f.id]}</span>
                  </Menu.Item>)}
                </Menu.Popup>
              </Menu.Positioner>
            </Menu.Portal>
          </Menu.Root>}
        </div>
        <div className="relative">
          <Search className="pointer-events-none absolute top-1/2 left-2.5 size-3.5 -translate-y-1/2 text-muted-foreground" aria-hidden />
          <Input
            ref={searchRef}
            value={p.query}
            onChange={(e) => p.onQuery(e.target.value)}
            onKeyDown={(e) => {
              if (e.key === "Escape") {
                p.onQuery("");
                (e.target as HTMLInputElement).blur();
              }
              if (e.key === "ArrowDown" || e.key === "Enter") {
                e.preventDefault();
                (e.target as HTMLInputElement).blur();
                if (p.items[0]) p.onSelect(p.items[0].id);
              }
            }}
            placeholder="Search"
            aria-label="Search"
            className="h-9 bg-muted/60 pr-8 pl-8 shadow-none"
          />
          {p.query ? (
            <button
              type="button"
              onClick={() => p.onQuery("")}
              aria-label="Clear search"
              className="absolute top-1/2 right-2 -translate-y-1/2 rounded p-0.5 text-muted-foreground hover:text-foreground"
            >
              <X className="size-3.5" />
            </button>
          ) : (
            <Kbd className="absolute top-1/2 right-2 -translate-y-1/2 bg-transparent font-mono">/</Kbd>
          )}
        </div>

        {p.hostFilter && (
          <div className="mt-2 flex items-center gap-2 text-[12px] text-muted-foreground">
            On host
            <Badge variant="invert-light" className="font-mono">
              {p.hostFilter}
              <button type="button" onClick={p.onClearHost} aria-label={`Clear host filter ${p.hostFilter}`} className="-mr-0.5 opacity-60 hover:opacity-100">
                <X className="size-3" />
              </button>
            </Badge>
          </div>
        )}
      </div>

      {/* Bulk bar: only reversible, local actions. Decisions are never bulk. */}
      <div inert={!p.checked.size}
        className={cn(
          "grid transition-[grid-template-rows] duration-200 ease-out-quint",
          p.checked.size ? "grid-rows-[1fr]" : "grid-rows-[0fr]",
        )}
      >
        <div className="overflow-hidden">
          <div className="flex items-center gap-2 border-b bg-foreground px-4 py-2 text-[12px] text-background lg:px-5">
            <span className="tabular font-medium">{p.checked.size} selected</span>
            <span className="opacity-50">·</span>
            <button type="button" className="opacity-80 hover:opacity-100" onClick={p.onCheckAll} tabIndex={p.checked.size ? 0 : -1}>
              Select all {p.items.length}
            </button>
            <div className="ml-auto flex items-center gap-1">
              <Button
                size="xs"
                variant="ghost"
                tabIndex={p.checked.size ? 0 : -1}
                className="text-background hover:bg-background/15 hover:text-background"
                onClick={() => (allNewChecked ? p.onMarkSeen(checkedIds) : p.onMarkUnseen(checkedIds))}
              >
                {allNewChecked ? <Eye data-icon="inline-start" /> : <EyeOff data-icon="inline-start" />}
                {allNewChecked ? "Mark seen" : "Mark new"}
                <Kbd className="ml-1 bg-background/15 text-background">e</Kbd>
              </Button>
              <Button
                size="icon-xs"
                variant="ghost"
                tabIndex={p.checked.size ? 0 : -1}
                aria-label="Clear selection"
                className="text-background hover:bg-background/15 hover:text-background"
                onClick={p.onClearChecks}
              >
                <X />
              </Button>
            </div>
          </div>
        </div>
      </div>

      {p.items.length === 0 ? (
        <div className="flex flex-1 flex-col items-center justify-center gap-2 px-8 text-center">
          <CircleDashed className="size-6 text-muted-foreground/60" strokeWidth={1.5} />
          <p className="font-medium">Nothing matches</p>
          <p className="max-w-[28ch] text-[13px] text-muted-foreground">
            Try a different search or filter.
          </p>
        </div>
      ) : (
        <ul
          ref={listRef}
          role="listbox"
          tabIndex={0}
          aria-label={`${p.title} list`}
          aria-activedescendant={p.selectedId ? `opt-${p.selectedId}` : undefined}
          className="min-h-0 flex-1 overflow-y-auto overscroll-contain px-2 pb-20 sm:pb-4"
        >
          {p.items.map((it) => (
            <Row
              key={it.id}
              item={it}
              selected={p.selectedId === it.id}
              checked={p.checked.has(it.id)}
              isNew={p.isNew(it)}
              decided={p.decidedIds.has(it.id)}
              onSelect={() => p.onSelect(it.id, true)}
              onToggleCheck={() => p.onToggleCheck(it.id)}
            />
          ))}
        </ul>
      )}
    </section>
  );
});

function Row({
  item,
  selected,
  checked,
  isNew,
  decided,
  onSelect,
  onToggleCheck,
}: {
  item: Item;
  selected: boolean;
  checked: boolean;
  isNew: boolean;
  decided: boolean;
  onSelect: () => void;
  onToggleCheck: () => void;
}) {
  const s = signalMeta[item.signal];
  return (
    <li
      role="option"
      id={`opt-${item.id}`}
      aria-selected={selected}
      data-id={item.id}
      onClick={onSelect}
      className={cn(
        "group relative my-0.5 cursor-pointer rounded-lg px-3 py-3.5 hover:bg-muted/60",
        selected && "bg-muted hover:bg-muted",
        checked && "bg-blue-50",
      )}
    >
      <div className="flex gap-2">
        <span className={cn("absolute top-5 left-2.5 size-1.5 rounded-full bg-blue-600 group-hover:invisible",(!isNew||checked)&&"invisible")} />
        <button
          type="button"
          role="checkbox"
          aria-checked={checked}
          aria-label={`Select ${item.id}`}
          onClick={(e) => {
            e.stopPropagation();
            onToggleCheck();
          }}
          className={cn(
            "absolute top-[15px] left-[5px] flex size-4 shrink-0 items-center justify-center rounded-[4px] border border-input bg-card transition-[opacity,background-color,border-color] duration-150",
            "opacity-0 group-hover:opacity-100 focus-visible:opacity-100 focus-visible:ring-2 focus-visible:ring-ring/50 focus-visible:outline-none",
            checked && "opacity-100",
            checked && "border-foreground bg-foreground text-background",
          )}
        >
          {checked && <Check className="size-3" strokeWidth={3} />}
          <span className="absolute -inset-2" />
        </button>

        <div className="min-w-0 flex-1 pl-3">
          <span className="sr-only">{item.id}</span>
          <div className="flex items-center gap-2">
            <p className={cn("min-w-0 flex-1 truncate text-[14px] leading-5 tracking-[-0.01em]", isNew ? "font-semibold" : "font-medium")}>{item.title}</p>
            {item.checkDue && <Clock3 className="size-3.5 text-exception" aria-label="Due" />}
          </div>
          <p className="mt-1 truncate text-[13px] text-muted-foreground">{item.headline}</p>
          <div className="mt-1.5 flex items-center gap-1.5 text-xs text-muted-foreground">
            <span className={s.ink}>{decided ? "Decided" : s.label}</span>
            {item.host && <span className="truncate"> · {item.host}</span>}
          </div>
        </div>
      </div>
    </li>
  );
}
