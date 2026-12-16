import { useMemo, useState } from "react";
import { Gantt } from "./reui/gantt/gantt";
import { GanttView } from "./reui/gantt/gantt-view";
import type { GanttEvent } from "./reui/gantt/gantt-types";
import type { Briefings, Task } from "./Briefing";
import { activity, issueDates, label, WorkDetail, WorkItem } from "./WorkItem";
import { Dialog, DialogContent, DialogTitle } from "./ui/dialog";
import { Button } from "./ui/button";

function chart(rows: Task[], data: Briefings) {
  const resources: { id: string; title: string }[] = [];
  const events: GanttEvent[] = [];
  const missing: Task[] = [];
  for (const task of rows) {
    const points = activity(task, data);
    const dates = issueDates(task);
    if (!points.length && !dates.length) {
      missing.push(task);
      continue;
    }
    const id = task.id;
    resources.push({ id, title: id + " · " + label(task) });
    if (points.length)
      events.push({
        id,
        resourceId: id,
        title: label(task),
        start: new Date(points[points.length - 1].at),
        end: new Date(points[0].at),
        readOnly: true,
        color: "var(--progress)",
      });
    for (const item of dates)
      events.push({
        id: id + item.title,
        resourceId: id,
        title: item.title,
        start: new Date(item.at),
        end: new Date(item.at),
        readOnly: true,
        color: "var(--blocked)",
      });
  }
  return { resources, events, missing };
}
export function WorkGantt({ rows, data }: { rows: Task[]; data: Briefings }) {
  const { resources, events, missing } = useMemo(() => chart(rows, data), [rows, data]);
  const [scale, setScale] = useState<"month" | "week">("month");
  const [selected, setSelected] = useState<string>();
  const task = rows.find((t) => t.id === selected);
  const anchor = new Date(data.latest?.readAt ?? Date.now());
  return (
    <div className="space-y-3">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <p className="max-w-xl text-xs leading-5 text-muted-foreground">
          <span className="font-medium text-progress-ink">Observed activity</span> · First to last recorded event. A
          diamond marks one event. <span className="font-medium text-blocked-ink">Issue markers</span> show verified
          issue dates. Times in Bangkok.
        </p>
        <div className="flex gap-1">
          {(["week", "month"] as const).map((s) => (
            <Button
              className="capitalize"
              variant={scale === s ? "secondary" : "ghost"}
              aria-pressed={scale === s}
              size="sm"
              key={s}
              onClick={() => setScale(s)}
            >
              {s}
            </Button>
          ))}
        </div>
      </div>
      {!!events.length && (
        <Gantt
          key={scale}
          resources={resources}
          events={events}
          defaultScale={scale}
          defaultDate={anchor}
          timeZone="Asia/Bangkok"
          i18n={{ labels: { resources: "Work" } }}
          initialCenter="anchor"
          className="h-[min(60dvh,600px)] min-h-64 overflow-hidden rounded-lg border"
          barLabel="auto"
          rowCheckboxes={false}
          treePanel={{ width: window.innerWidth < 600 ? 112 : 260, minWidth: 90 }}
          interactions={{ drag: false, resize: false, selectSlot: false }}
          onResourceClick={(ctx) => setSelected(ctx.resource.id)}
          onEventClick={(o) => setSelected(o.event.resourceId)}
        >
          <GanttView />
        </Gantt>
      )}
      {!!missing.length && (
        <>
          <h2>Without dated activity · {missing.length}</h2>
          {missing.map((t) => (
            <WorkItem key={t.id} task={t} data={data} />
          ))}
        </>
      )}
      <Dialog
        open={!!task}
        onOpenChange={(open) => {
          if (!open) setSelected(undefined);
        }}
      >
        {task && (
          <DialogContent className="max-h-[90dvh] overflow-auto sm:max-w-xl">
            <DialogTitle className="pr-9">{label(task)}</DialogTitle>
            <WorkDetail task={task} data={data} />
          </DialogContent>
        )}
      </Dialog>
    </div>
  );
}
