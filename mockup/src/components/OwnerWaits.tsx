import { ChevronRight, Ghost } from "lucide-react";
import type { OwnerWait } from "@/lib/owner-wait";
import type { Briefings } from "./Briefing";
import { WorkItem } from "./WorkItem";

export function GhostSection({ stale, data, open = false }: { stale: OwnerWait[]; data: Briefings; open?: boolean }) {
  if (!stale.length) return null;
  return (
    <details open={open} className="group/ghosts rounded-lg border bg-muted/30">
      <summary className="flex cursor-pointer list-none items-center gap-2 px-3 py-2.5 text-sm font-medium [&::-webkit-details-marker]:hidden">
        <ChevronRight className="size-4 text-muted-foreground transition-transform group-open/ghosts:rotate-90" aria-hidden />
        <Ghost className="size-4 text-muted-foreground" aria-hidden />
        Stale / closed-PR ghosts ({stale.length})
        <span className="ml-auto text-xs font-normal text-muted-foreground max-sm:hidden">Coordinator cleanup · not waiting on you</span>
      </summary>
      <div className="divide-y border-t px-3">
        {stale.map((w) => (
          <WorkItem key={w.task.id} task={w.task} data={data} wait={w} />
        ))}
      </div>
    </details>
  );
}
