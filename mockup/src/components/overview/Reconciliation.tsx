import { ArrowRight, ListChecks } from "lucide-react";
import type { Snapshot } from "@/lib/snapshot";
import { time, type Briefings, type Navigate } from "../Briefing";
import { DetailDialog } from "../DetailDialog";
import { WorkItem } from "../WorkItem";
import { Button } from "../ui/button";

export function Reconciliation({ data, briefing, go }: { data: Snapshot; briefing: Briefings; go: Navigate }) {
  const intake = data.operations?.intake;
  const report = briefing.latest;
  if (!report) return null;
  const topics = intake?.topics ?? [];
  const results = topics.filter(t => t.stage === "proof").length;
  const automatic = topics.filter(t => t.automatic).length;
  const decisions = briefing.tasks.filter(t => t.decisionReview);

  const changed = briefing.tasks.filter(t => !t.decisionReview && t.clock?.conditions?.some(c => c.reconciled));
  const recovered = briefing.tasks.flatMap(t => t.prs.filter(p => p.recoveredMerge));
  const other = briefing.tasks.filter(t => report.needsAttention.includes(t.id) && !changed.includes(t));
  return (
    <DetailDialog title="Reconciliation" trigger={
      <Button size="xs" variant="ghost" className="text-attention-ink">
        <ListChecks /> Reconciliation
      </Button>
    }>
      <div className="space-y-4 text-sm">
        <p className="text-xs text-muted-foreground">
          {intake?.compared ? "Checked " + time(report.readAt) + " Bangkok · " + topics.length + " requests" + (automatic ? " · " + automatic + " automatically linked" : "") :
            "Current comparison unavailable. Keep the last checks open."}
        </p>
        {intake && <div className="divide-y rounded-lg border">
          <button className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-muted" onClick={() => go("messages", "unlinked")}>
            <span className="flex-1">Messages that still need interpretation</span>
            <strong>{intake.unresolved}</strong><ArrowRight size={14} />
          </button>
          <button className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-muted" onClick={() => go("requests")}>
            <span className="flex-1">Requests with missing or dropped work</span>
            <strong>{intake.compared ? intake.gapCount : "Unknown"}</strong><ArrowRight size={14} />
          </button>
          <button className="flex w-full items-center gap-2 px-3 py-2 text-left hover:bg-muted" onClick={() => go("requests", "proof")}>
            <span className="flex-1">Work marked complete · check the result</span>
            <strong>{intake.compared ? results : "Unknown"}</strong><ArrowRight size={14} />
          </button>
        </div>}
        {intake?.compared && !!changed.length && <section>
          <h3 className="font-medium">Coordinator follow-up · {changed.length}</h3>
          <p className="text-xs text-muted-foreground">The original workboard status remains in place.</p>
          <div className="divide-y">
            {changed.map(t => <div className="py-2" key={t.id}>
              <p className="font-medium">{t.id} · {t.display?.title || t.title}</p>
              {t.clock?.conditions?.filter(c => c.reconciled).map(c =>
                <p key={c.reason} className="mt-1 text-xs text-attention-ink">{c.reason} · {c.action}</p>)}
            </div>)}
          </div>
        </section>}
        {intake?.compared && !!decisions.length && <section>
          <h3 className="font-medium">Answered but still on hold · {decisions.length}</h3>
          <p className="mt-1 text-xs text-muted-foreground">The coordinator checks whether the answer resolves the hold before asking again.</p>
          <ul className="mt-2 divide-y border-y">
            {decisions.map(t => <li key={t.id} className="flex items-baseline justify-between gap-3 py-2">
              <span>{t.id} · {t.display?.title || t.title}</span>
              <span className="shrink-0 text-xs text-attention-ink">{t.decisionReview?.ref} · {t.lane || "Unassigned"}</span>
            </li>)}
          </ul>
        </section>}
        {intake?.compared && !!recovered.length && <section>
          <h3 className="font-medium">Confirmed on main from Git · {recovered.length}</h3>
          <p className="mt-1 text-xs text-muted-foreground">{recovered.map(p => "#" + p.n + " · " + p.recoveredMerge?.slice(0,8)).join("   /   ")}</p>
        </section>}
        {!!report.missing.length && <p>Missing references · {report.missing.join(", ")}</p>}
        {!!other.length && <section>
          <h3 className="font-medium">Other workboard checks · {other.length}</h3>
          {other.map(t => <WorkItem task={t} key={t.id} data={briefing} />)}
        </section>}
      </div>
    </DetailDialog>
  );
}
