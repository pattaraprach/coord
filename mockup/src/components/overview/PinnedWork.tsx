import { Pin } from "lucide-react";
import type { Briefings } from "../Briefing";
import { DetailDialog } from "../DetailDialog";
import { PinButton, usePins } from "../Pins";
import { stateLabel, WorkDetail } from "../WorkItem";
import { Button } from "../ui/button";

export function PinnedWork({ data }: { data: Briefings }) {
  const pins = usePins();
  if (!pins || (!pins.ids.length && !pins.changed && !pins.warning)) return null;
  const items = pins.ids.map(id => ({ id, task: data.tasks.find(t => t.id === id) }));
  return (
    <section aria-label="Pinned work" className="flex items-center gap-2 border-t pt-2 text-xs">
      <DetailDialog title="Pinned work" trigger={
        <button className="flex shrink-0 flex-col items-center gap-1 rounded-md px-1 py-1.5 font-medium hover:bg-accent">
          <Pin size={14} />Pinned {items.length}
        </button>
      }>
        <p className="text-xs text-muted-foreground">Open a work item to pin it. Your changes stay in this browser for this project.</p>
        <ul className="my-3 divide-y">
          {items.map(({ id, task }) => (
            <li key={id} className="flex items-center justify-between gap-2 py-2">
              {task ? <DetailDialog title={task.title} trigger={
                <button className="text-left hover:underline">{id} · {task.title}</button>
              }><WorkDetail task={task} data={data} /></DetailDialog> : <span>{id} · Missing from current board</span>}
              <PinButton id={id} />
            </li>
          ))}
        </ul>
        {pins.changed && <Button variant="outline" size="sm" onClick={pins.reset}>Restore workboard pins</Button>}
      </DetailDialog>
      {pins.warning && <span role="alert" className="text-attention-ink">{pins.warning}</span>}
      <div className="grid min-w-0 flex-1 grid-cols-2 gap-1.5 @xl:grid-cols-4">
        {items.slice(0, 4).map(({ id, task }) => task ? (
          <DetailDialog key={id} title={task.title} trigger={
            <button title={task.title} className="min-w-0 rounded-md bg-muted/65 px-2 py-1 text-left hover:bg-accent">
              <span className="block truncate font-medium">{task.title}</span>
              <span className="block truncate text-muted-foreground">{id} · {stateLabel(task.state)}</span>
            </button>
          }><WorkDetail task={task} data={data} /></DetailDialog>
        ) : <span key={id} className="text-attention-ink">{id} · Missing</span>)}
      </div>
    </section>
  );
}
