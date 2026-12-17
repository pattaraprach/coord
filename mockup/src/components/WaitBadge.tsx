import { Ghost } from "lucide-react";
import { Badge } from "@/components/reui/badge";
import type { OwnerWait } from "@/lib/owner-wait";

export function WaitBadge({ wait }: { wait: OwnerWait }) {
  return (
    <span className="inline-flex flex-wrap items-center gap-1.5">
      {wait.active ? (
        <Badge variant="warning-light">Waiting on you</Badge>
      ) : (
        <Badge variant="secondary">
          <Ghost aria-hidden />
          {wait.ghostLabel}
        </Badge>
      )}
      <span className="tabular-nums">{wait.reason}</span>
    </span>
  );
}
