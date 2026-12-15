import { useState } from "react";
import { type Snapshot, sourceName, time } from "@/lib/snapshot";
import { Button } from "@/components/ui/button";

type Props = {
  rotation: NonNullable<Snapshot["rotation"]>;
  onRotate?: (generation: number) => Promise<void>;
};

export function Rotation({ rotation: { active, candidate }, onRotate }: Props) {
  const [error, setError] = useState(false);
  if (!active && !candidate) return null;
  const expired = active?.reason === "expired";
  return (
    <section
      aria-label="Coordinator handoff"
      className="flex flex-wrap items-center justify-between gap-3 border-b pb-3 text-sm"
    >
      <div className="min-w-0 space-y-1">
        {active && (
          <p className="break-all">
            <strong>{expired ? "Coordinator expired" : "Coordinator"}</strong> · {sourceName(active.session)} · #
            {active.generation}
          </p>
        )}
        {candidate ? (
          <p className="break-all text-attention-ink" role="status">
            {candidate.expired ? "Candidate expired" : "Waiting for check-in"} · {sourceName(candidate.session)} · #
            {candidate.generation}
          </p>
        ) : (
          active && (
            <p className={active.reason ? "text-attention-ink" : "text-muted-foreground"}>
              {expired
                ? "Connect a fresh coordinator to resume."
                : active.reason
                  ? "Refresh requested (" + active.reason + ") · Access ends " + time(active.expires_at)
                  : "Next refresh due " + time(active.rotate_at)}
            </p>
          )
        )}
        {error && <p role="alert">Check the current coordinator and refresh the board.</p>}
      </div>
      {onRotate && active && !candidate && !active.reason && (
        <Button
          size="sm"
          variant="outline"
          onClick={async () => {
            setError(false);
            try {
              await onRotate(active.generation);
            } catch {
              setError(true);
            }
          }}
        >
          Request handoff
        </Button>
      )}
    </section>
  );
}
