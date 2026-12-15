import { useState } from "react";
import { Badge } from "@/components/reui/badge";

type NextStep = {
  id: string; title: string; next: string; who: string; waits: string; state: string; quiet: boolean;
};
type Pull = { n: number; state: string; base: string; live: string };
export type Task = NextStep & { prs: Pull[]; touched: string; eta: string };
type Summary = {
  dropped: { id: string; title: string; note: string | null }[]; readAt: number; modified: number; comparedAt: number | null;
  changed: { id: string; before: string; state: string }[];
  missing: string[]; nextSteps: NextStep[]; needsAttention: string[];
  drafts: number[]; counts: Record<string, number>; total: number; unmatched: number; merged: number[]; dependent: number[];
  deployed: number[]; blockers: number[]; unknownBase: number[]; openChecksPassed: number[];
};
export type Briefings = {
  unavailable: boolean; latest: Summary | null; history: (Summary & { slot: number })[]; next: number; tasks: Task[]; modified: number | null;
};

const time = (ms: number) => new Date(ms).toLocaleString("en-GB", {
  timeZone: "Asia/Bangkok", day: "numeric", month: "short", hour: "2-digit", minute: "2-digit",
});
const numbers = (rows: number[]) => rows.map(n => "#" + n).join(", ") || "None recorded";

export function Evidence({ tasks }: { tasks: Task[] }) {
  return tasks.map(task => (
    <div key={task.id} className="space-y-1 rounded-md bg-muted/50 p-3 text-xs">
      <p className="font-medium">{task.id} · {task.title}</p>
      <p>Board marked {task.state} {task.who && " · " + task.who} {task.quiet && " · Quiet for 12h"}</p>
      {task.next && <p>{task.next}</p>}
      {task.waits && <p>Waiting on {task.waits}</p>}
      <p className="text-muted-foreground">{task.prs.length ? task.prs.map(pr =>
        "#" + pr.n + " " + pr.state + (pr.state === "deployed" ? " " + pr.live : pr.base ? " → " + pr.base : "")
      ).join(" · ") : "No linked PR recorded"}</p>
    </div>
  ));
}

export function Briefing({ data, now }: { data: Briefings; now: number }) {
  const [index, setIndex] = useState(data.latest ? -1 : 0);
  const report = index === -1 ? data.latest : data.history[index];
  const overdue = now >= data.next;
  return <section aria-labelledby="briefing" className="space-y-3">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <h2 className="font-semibold" id="briefing">Work briefing</h2>
      {!!report && <select className="rounded-md border px-2 py-1 text-xs" aria-label="Briefing time" value={index}
        onChange={event => setIndex(Number(event.target.value))}>
        {data.latest && <option value={-1}>Latest read</option>}
        {data.history.map((record, i) => <option key={record.slot} value={i}>{time(record.slot)} Bangkok</option>)}
      </select>}
    </div>
    {data.unavailable && <p role="alert" className="text-exception-ink">Workboard unavailable. Check the last saved briefing date.</p>}
    {report && <>
      <p className="text-xs text-muted-foreground">Read {time(report.readAt)} · {overdue ? "Refresh overdue since " : "Next briefing "}{time(data.next)} · Bangkok</p>
      {(report.readAt - report.modified > 1800000 || (index === -1 && data.modified && now - data.modified > 1800000)) &&
        <p className="text-xs text-attention-ink">The workboard file may be out of date. No recent write was observed.</p>}
      <div className="divide-y rounded-lg border text-[13px] [overflow-wrap:anywhere]">
        <div className="space-y-2 p-3">
          <p><strong>{report.total} candidate {report.total === 1 ? "match" : "matches"}</strong> · {report.nextSteps.length} open · {report.unmatched} unmatched {report.unmatched === 1 ? "request" : "requests"}</p>
          <p>{Object.entries(report.counts).map(([state, count]) => count + " " + state).join(" · ")}</p>
          {report.comparedAt ? <details>
            <summary className="cursor-pointer">{report.changed.length} {report.changed.length === 1 ? "change" : "changes"} since {time(report.comparedAt)}</summary>
            {report.changed.map(c => <p key={c.id} className="mt-1">{c.id} · {c.before === c.state ? c.state + " · details updated" : c.before + " → " + c.state}</p>)}
          </details> : <p className="text-xs text-muted-foreground">First briefing. Changes will appear at the next scheduled time.</p>}
          {!!report.missing.length && <p>Missing workboard IDs · {report.missing.join(", ")}</p>}
          {report.dropped.map(task => <details key={task.id}>
            <summary className="cursor-pointer text-attention-ink">Dropped · {task.id} · {task.title}</summary>
            <p className="mt-1">Latest workboard note · {task.note || "None recorded"}</p>
          </details>)}
          {!!report.needsAttention.length && <p className="text-attention-ink">Needs attention · {report.needsAttention.join(", ")}</p>}
        </div>
        <div className="space-y-2 p-3">
          <h3 className="font-medium">Next steps</h3>
          {!report.nextSteps.length && <p>No open task recorded in the linked set.</p>}
          {report.nextSteps.slice(0, 3).map(row => <details key={row.id}>
            <summary className="cursor-pointer">{row.id} · {row.title} <Badge size="sm" variant="secondary">{row.state}</Badge></summary>
            <p className="my-1">{row.who || "Unassigned"} · {row.next || "No next step recorded"}</p>
            {row.waits && <p>Waiting on {row.waits}</p>}
          </details>)}
          {report.nextSteps.length > 3 && <details>
            <summary className="cursor-pointer text-muted-foreground">All {report.nextSteps.length} next steps</summary>
            {report.nextSteps.map(row => <p key={row.id} className="mt-2"><strong>{row.id} · {row.state}</strong> · {row.who || "Unassigned"} · {row.next || row.title}</p>)}
          </details>}
        </div>
        <details className="space-y-2 p-3">
          <summary className="cursor-pointer font-medium">Release plan · {report.merged.length} merged on main awaiting deployment evidence</summary>
          <p>No confirmed release date in this source. Counts cover linked PRs only.</p>
          <p>Verify deployment · {numbers(report.merged)}</p>
          <p>Open on main with passing checks · {numbers(report.openChecksPassed)}</p>
          <p>Drafts · {numbers(report.drafts)}</p>
          <p>Failing checks or conflicts · {numbers(report.blockers)}</p>
          <p>Merged into a feature branch · {numbers(report.dependent)}</p>
          {!!report.unknownBase.length && <p>Unknown target branch · {numbers(report.unknownBase)}</p>}
          <p>Deployment recorded · {numbers(report.deployed)}</p>
        </details>
      </div>
    </>}
  </section>;
}
