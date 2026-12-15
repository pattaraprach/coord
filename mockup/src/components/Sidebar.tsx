import { Keyboard, Gavel, History, Inbox, Server, ShieldCheck, type LucideIcon } from "lucide-react";

import { Kbd } from "@/components/ui/kbd";
import { Tooltip, TooltipContent, TooltipTrigger } from "@/components/ui/tooltip";

import { cn } from "@/lib/utils";
import type { View } from "@/lib/store";

export const NAV: { id: View; label: string; icon: LucideIcon; key: string }[] = [
  { id: "inbox", label: "Inbox", icon: Inbox, key: "1" },
  { id: "decisions", label: "Decisions", icon: Gavel, key: "2" },
  { id: "fleet", label: "Work & fleet", icon: Server, key: "3" },
  { id: "evidence", label: "Evidence", icon: ShieldCheck, key: "4" },
  { id: "history", label: "History", icon: History, key: "5" },
];

interface Props {
  view: View;
  onView: (v: View) => void;
  counts: Partial<Record<View, number>>;
}

export function Sidebar({ view, onView, counts, onShortcuts }: Props & { onShortcuts: () => void }) {
  return (
    <nav aria-label="Primary" className="hidden w-[60px] shrink-0 flex-col items-center gap-2 border-r bg-sidebar py-3 sm:flex">
      <div aria-label="Coord" className="mb-4 grid size-8 place-items-center rounded-lg bg-foreground text-white">
        <CoordMark />
      </div>
      {NAV.map(({id,icon: Icon,label,key}) => (
        <Tooltip key={id}>
          <TooltipTrigger render={<button type="button" aria-label={label} onClick={() => onView(id)}
            aria-current={view === id ? "page" : undefined}
            className="relative grid size-9 place-items-center rounded-lg text-muted-foreground hover:bg-muted aria-[current=page]:bg-foreground/8 aria-[current=page]:text-foreground" />}>
            <Icon className="size-[18px]" strokeWidth={1.75} aria-hidden />
            {id==="decisions" && counts.decisions && <span className="absolute right-1 top-1 size-1.5 rounded-full bg-blue-600 ring-2 ring-sidebar" />}
          </TooltipTrigger>
          <TooltipContent side="right">{label} <Kbd>{key}</Kbd></TooltipContent>
        </Tooltip>
      ))}
      <button type="button" aria-label="Keyboard shortcuts" onClick={onShortcuts}
        className="mt-auto grid size-9 place-items-center rounded-lg text-muted-foreground hover:bg-muted"><Keyboard className="size-[18px]" /></button>
    </nav>
  );
}

export function MobileNav({ view, onView, counts }: Props) {
  return (
    <nav
      aria-label="Primary"
      className="fixed inset-x-0 bottom-0 z-30 flex border-t bg-card/95 pb-[env(safe-area-inset-bottom)] backdrop-blur sm:hidden"
    >
      {NAV.map((n) => {
        const active = view === n.id;
        const count = counts[n.id];
        return (
          <button
            key={n.id}
            type="button"
            onClick={() => onView(n.id)}
            aria-current={active ? "page" : undefined}
            className={cn(
              "relative flex flex-1 flex-col items-center gap-1 py-2 text-[10.5px] font-medium text-muted-foreground transition-colors",
              active && "text-foreground",
            )}
          >
            <n.icon className="size-5" strokeWidth={1.75} aria-hidden />
            <span className="truncate">{n.label.split(" ")[0]}</span>
            {count ? (
              <span className="tabular absolute top-1 right-[calc(50%-20px)] rounded-full bg-foreground px-1 text-[9px] leading-[14px] text-white">
                {count}
              </span>
            ) : null}
          </button>
        );
      })}
    </nav>
  );
}

export function CoordMark({ className }: { className?: string }) {
  // Two linked rings: an event and the dependency it resolves.
  return (
    <svg viewBox="0 0 24 24" className={cn("size-6 shrink-0", className)} aria-hidden>
      <circle cx="9" cy="12" r="5.25" fill="none" stroke="currentColor" strokeWidth="1.6" />
      <circle cx="15" cy="12" r="5.25" fill="none" stroke="currentColor" strokeWidth="1.6" />
    </svg>
  );
}
