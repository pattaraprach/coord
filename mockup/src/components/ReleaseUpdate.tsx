import { useContext } from "react";
import { ChevronRight } from "lucide-react";
import { Answers } from "@/questions/state";
import { releaseSignal, type landing } from "@/lib/landing";
import { time, type Briefings } from "./Briefing";
import { DetailDialog } from "./DetailDialog";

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
  const groups = [...new Set(draft?.changes.map(change => change.group))];
  if (!latest && !other.length && !draft) return null;
  return (
    <div className="space-y-1 text-xs">
      {other.length > 0 && <p className="text-attention-ink">
        Open release notes · {other.map(n => n.version + " #" + n.n).join(", ")} · Scope unconfirmed
      </p>}
      {draft && <DetailDialog title={"Draft release notes · " + plan.version} trigger={
        <button className="flex items-center gap-1 text-primary hover:underline">
          Draft notes · {draft.changes.length} changes <ChevronRight size={12} />
        </button>
      }>
        <p className="text-xs text-muted-foreground">Local revision {draft.hash.slice(0, 8)} · May include earlier fixes. Deployment is tracked separately.</p>
        {groups.map(group => <section key={group} className="mt-4">
          <h3 className="font-semibold">{group}</h3>
          <ul className="divide-y">{draft.changes.filter(c => c.group === group).map((change, i) =>
            <li className="py-2" key={i}>{change.title} <span className="text-xs text-muted-foreground">
              {change.prs.map(n => "#" + n).join(", ")}
            </span></li>
          )}</ul>
        </section>)}
      </DetailDialog>}
      {latest && plan && <DetailDialog title={"Release updates · " + plan?.decisionRef} trigger={
        <button className="w-full text-left text-primary hover:underline">
          <span className="inline-flex items-center gap-1">Main · {time(latest.at)} <ChevronRight size={12} /></span>
          {(!compact || latest.at > Date.parse(plan.updated)) &&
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
