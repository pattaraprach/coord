import { DetailDialog } from "./DetailDialog";
import { Maximize2 } from "lucide-react";
import { type Snapshot, words } from "@/lib/snapshot";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import type { Navigate } from "./Briefing";

type Data = NonNullable<Snapshot["operations"]>;
type Props = { data: Data; rotation: Snapshot["rotation"]; go: Navigate };

export function handoffAction(state: string | undefined, rotation: Snapshot["rotation"]) {
  if (rotation?.candidate?.expired || state === "expired") return "Select a new session. The handoff expired.";
  if (state === "missing") return "Restore the coordinator selection file to prepare the next connection.";
  if (state === "refused" || state === "blocked") {
    return "Handoff blocked. Check the selected session and the private MCP configuration.";
  }
  if (rotation?.active?.reason === "expired") {
    return rotation.candidate
      ? "Coordinator access expired. The selected candidate must review and accept the handoff."
      : "Coordinator access expired. Select a new session to resume work.";
  }
}

export function Operations({ data: { alerts, intake, handoff, checkDelivery }, rotation, go }: Props) {
  const groups = new Map<string, Data["alerts"]>();
  for (const item of alerts) {
    const group = groups.get(item.kind);
    if (group) group.push(item);
    else groups.set(item.kind, [item]);
  }
  const hint = handoffAction(handoff?.state, rotation);
  const unavailable = intake.topics?.filter((topic) => topic.stage === "unavailable").length;
  if (!hint && !alerts.length && !intake.pending) return null;

  return (
    <section aria-label="Operational checks" className="space-y-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <h2 className="text-sm font-semibold">Needs attention</h2>
        {!!intake.pending && (
          <div className="flex flex-wrap items-center gap-1">
            {intake.gapCount !== undefined && (
              <Button variant="ghost" size="sm" onClick={() => go("requests", "request")}>
                {intake.topics?.length} request topics · {intake.gapCount} known work gaps
                {!!unavailable && " · " + unavailable + " unchecked"}
              </Button>
            )}
            <Button variant="ghost" size="sm" onClick={() => go("messages", intake.unresolved ? "unlinked" : "")}>
              {intake.unresolved} unclassified messages
            </Button>
            {!!intake.context?.length && (
              <Button variant="ghost" size="sm" onClick={() => go("messages", "context")}>
                {intake.context.length} likely context
              </Button>
            )}
          </div>
        )}
      </div>
      {hint && (
        <p role="status" className="text-[13px] text-attention-ink">
          {hint}
        </p>
      )}
      {!!alerts.length && (
        <div className="divide-y border-y">
          {Array.from(groups, ([kind, items]) => (
            <DetailDialog
              key={kind}
              title={kind === "submitted evidence" ? "Ready for review" : words(kind)}
              trigger={
                <button
                  type="button"
                  className="w-full text-left flex cursor-pointer items-center gap-2 py-2 text-[13px]"
                >
                  <Maximize2 aria-hidden className="size-4 shrink-0 text-muted-foreground" />
                  <span className="font-medium first-letter:uppercase">
                    {kind === "submitted evidence" ? "Ready for review" : words(kind)}
                  </span>
                  <Badge variant="warning-light">{items.length}</Badge>
                  {kind === "coordinator check" && checkDelivery && checkDelivery !== "clear" && (
                    <span className="text-xs text-muted-foreground">Last notice · {checkDelivery}</span>
                  )}
                  <span className="min-w-0 whitespace-normal text-muted-foreground">{items[0].action}</span>
                </button>
              }
            >
              <ul className="divide-y text-[13px] [overflow-wrap:anywhere]">
                {items.map((item) => (
                  <li key={item.id} className="space-y-1 py-2">
                    <p>
                      {kind === "message review" || kind === "suggested requests" ? (
                        <button
                          className="cursor-pointer font-medium underline"
                          onClick={() => go("messages", item.id)}
                        >
                          {item.id}
                        </button>
                      ) : (
                        <span className="font-medium">{item.id}</span>
                      )}{" "}
                      · {words(item.actor)} · {item.action}
                    </p>
                    {item.detail && <p className="whitespace-pre-wrap text-muted-foreground">{item.detail}</p>}
                  </li>
                ))}
              </ul>
            </DetailDialog>
          ))}
        </div>
      )}
    </section>
  );
}
