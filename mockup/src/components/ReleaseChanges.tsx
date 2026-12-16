import { useState } from "react";
import { ChevronLeft, ChevronRight } from "lucide-react";
import type { landing } from "@/lib/landing";
import type { ReleasePlan } from "@/lib/releases";
import { DetailDialog } from "./DetailDialog";
import { Button } from "./ui/button";
import { Input } from "./ui/input";

type Draft = NonNullable<NonNullable<ReturnType<typeof landing>["plan"]>["notes"]>;
type Change = Draft["changes"][number];

function highlights(changes: Change[], plan?: ReleasePlan) {
  const picks = new Set<Change>();
  if (!plan?.invalid && !plan?.overlap) {
    for (const id of plan?.pins ?? []) {
      const train = plan?.trains.find(t => t.id === id);
      const prs = new Set(train?.stages.flatMap(s => s.prs));
      const entry = changes.find(c => c.prs.some(n => prs.has(n)));
      if (entry) picks.add(entry);
      if (picks.size === 2) break;
    }
  }
  for (const group of ["New", "Updates", "Fixes"]) {
    const next = changes.filter(c => c.group === group && !picks.has(c)).sort((a,b) => b.prs.length - a.prs.length)[0];
    if (next) picks.add(next);
  }
  return [...new Set([...picks, ...changes])].slice(0, 5);
}

function ChangeList({ draft }: { draft: Draft }) {
  const [filter, setFilter] = useState("");
  const [area, setArea] = useState("");
  const [offset, setOffset] = useState(0);
  const [term, setTerm] = useState("");
  const current = draft.changes.filter(c => !c.earlier);
  const older = draft.changes.filter(c => c.earlier);
  const groups = [...new Set(current.map(c => c.group))];
  const choices: [string, Change[]][] = [
    ["", current],
    ...groups.map((g): [string, Change[]] => [g, current.filter(c => c.group === g)]),
  ];
  if (older.length) choices.push(["Earlier", older]);
  const matching = (choices.find(([g]) => g === filter)?.[1] ?? current).filter(c =>
    [c.area,c.title,c.detail,...c.prs.map(n => "#" + n)].join(" ").toLowerCase().includes(term.trim().toLowerCase())
  );
  const areas = [...new Set(matching.map(c => c.area).filter(Boolean))];
  const rows = matching.filter(c => !area || c.area === area);
  const size = 4;
  const visible = rows.slice(offset, offset + size);
  return <div className="space-y-3 text-sm">
    <div className="flex flex-wrap items-center justify-between gap-2">
      <div className="flex flex-wrap gap-1" role="group" aria-label="Type of change">
        {choices.map(([g, list]) =>
          <Button key={g} size="xs" variant={filter === g ? "default" : "ghost"} aria-pressed={filter === g}
            onClick={() => { setFilter(g); setArea(""); setOffset(0); }}>{g || "All"} · {list.length}</Button>
        )}
      </div>
      <Input className="h-8 w-full sm:w-52" aria-label="Find a release change" placeholder="Search area, change or PR" value={term} onChange={e => { setTerm(e.target.value); setArea(""); setOffset(0); }} />
    </div>
    <div className="flex flex-wrap items-center gap-1" role="group" aria-label="Work area">
      <Button size="xs" variant={!area ? "secondary" : "ghost"} aria-pressed={!area}
        onClick={() => { setArea(""); setOffset(0); }}>All areas</Button>
      {areas.map(a => a && <Button key={a} size="xs" variant={area === a ? "secondary" : "ghost"} aria-pressed={area === a}
        onClick={() => { setArea(a); setOffset(0); }}>{a} · {matching.filter(c => c.area === a).length}</Button>)}
    </div>
    <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-muted-foreground">
      <p>{draft.previous ? filter === "Earlier" ? "Already listed through " + draft.previous : "Draft since " + draft.previous
        : "Draft may include earlier fixes"} · {draft.hash.slice(0, 8)}</p>
      {rows.length > size && <div className="flex items-center gap-2">
        <span aria-live="polite" className="tabular">{offset + 1}–{offset + visible.length} of {rows.length}</span>
        <Button size="xs" variant="outline" aria-label="Previous changes" disabled={!offset}
          onClick={() => setOffset(offset-size)}><ChevronLeft /></Button>
        <Button size="xs" variant="outline" aria-label="Next changes" disabled={offset + size >= rows.length}
          onClick={() => setOffset(offset+size)}><ChevronRight /></Button>
      </div>}
    </div>
    {rows.length === 0 && <p role="status">No changes match this filter.</p>}
    <ul className="divide-y border-y">
      {visible.map((change, i) => <li className="space-y-1 px-2 py-2 sm:py-3 odd:bg-muted/30 max-sm:text-[13px] max-sm:leading-4" key={i}>
        <div className="flex flex-wrap items-baseline justify-between gap-x-3">
          <span className="font-medium">{change.title}</span>
          <span className="text-xs text-muted-foreground">{[change.area, change.group, change.prs.map(n => "#" + n).join(", ")].filter(Boolean).join(" · ")}</span>
        </div>
        {change.detail && <p className="leading-4 sm:leading-5 text-muted-foreground">{change.detail}</p>}
      </li>)}
    </ul>
  </div>;
}

export function ReleaseChanges({ draft, version, plan, compact }: {
  draft: Draft; version?: string; plan?: ReleasePlan; compact?: boolean;
}) {
  if (!compact) return <ChangeList key={draft.hash + draft.previous} draft={draft} />;
  const current = draft.changes.filter(c => !c.earlier);
  return <div className="space-y-2">
    <p className="font-medium text-muted-foreground">{draft.previous ? "Draft since " + draft.previous : "Draft · may include earlier fixes"}</p>
    <ul className="space-y-1.5 text-[13px] leading-snug">
      {highlights(current, plan).map((change,i) => <li key={i} className={"flex items-start gap-2 " + (i >= 3 ? "max-sm:hidden" : "")}>
        <span aria-hidden className="mt-1.5 size-1.5 shrink-0 rounded-full bg-primary" />
        {change.title}
      </li>)}
    </ul>
    <DetailDialog title={"What’s in " + version + " · Draft"} className="sm:max-w-3xl" trigger={
      <button className="flex items-center gap-1 font-medium text-primary hover:underline">
        {current.length ? "See all " + current.length + " changes" : "See earlier changes"} <ChevronRight size={12} />
      </button>
    }>
      <ChangeList key={draft.hash + draft.previous} draft={draft} />
    </DetailDialog>
  </div>;
}
