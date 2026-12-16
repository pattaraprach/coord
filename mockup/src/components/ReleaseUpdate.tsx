import { ReleaseChanges } from "./ReleaseChanges";
import { useContext } from "react";
import { ChevronRight } from "lucide-react";
import { Answers } from "@/questions/state";
import { releaseSignal, reportedTiming, type landing } from "@/lib/landing";
import { time, type Briefings } from "./Briefing";
import { DetailDialog } from "./DetailDialog";

export function useReportedTiming(data: Briefings, plan: ReturnType<typeof landing>["plan"], now: number) {
  const desk = useContext(Answers);
  if (!plan?.reported || plan.eta || !plan.decisionRef) return;
  const { updates } = releaseSignal(data, plan, desk?.history ?? []);
  return reportedTiming(updates[0], now);
}

export function ReleaseUpdate({ data, plan, compact }: {
  data: Briefings;
  plan: ReturnType<typeof landing>["plan"];
  compact?: boolean;
}) {
  const desk = useContext(Answers);
  const { notes, updates } = releaseSignal(data, plan, desk?.history ?? []);
  const latest = updates[0];
  const other = notes.filter(n => n.version !== plan?.version);
  const draft = plan?.notes;
  if (!latest && !other.length && !draft) return null;
  return (
    <div className="space-y-1 text-xs">
      {other.length > 0 && <p className="text-attention-ink">
        Open release notes · {other.map(n => n.version + " #" + n.n).join(", ")} · Scope unconfirmed
      </p>}
      {plan?.olderDraft && <p role="status" className="text-attention-ink">Earlier draft · Main reported a different revision. Check scope again after sync.</p>}
      {draft && <ReleaseChanges draft={draft} version={plan.version} plan={data.releasePlan} compact={compact} />}
      {latest && plan && <DetailDialog title={"Release updates · " + plan?.decisionRef} trigger={
        <button className="w-full text-left text-primary hover:underline">
          <span className="inline-flex items-center gap-1">Main · {time(latest.at)} <ChevronRight size={12} /></span>
          {((!plan.notes && !compact) || (latest.at > Date.parse(plan.updated) && !reportedTiming(latest, Date.now()))) &&
            <span className={compact ? "line-clamp-2 text-foreground" : "block text-foreground"}>{latest.detail}</span>}
        </button>
      }>
        <ul className="divide-y">
          {updates.map((update, i) => <li className="py-3" key={i}>
            <p className="text-xs text-muted-foreground">{time(update.at)} Bangkok · {i ? "Earlier" : "Latest"} · {update.stage}</p>
            <p className="mt-1 whitespace-pre-wrap">{update.detail}</p>
          </li>)}
        </ul>
      </DetailDialog>}
    </div>
  );
}
