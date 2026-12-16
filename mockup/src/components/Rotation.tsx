import { useState } from "react";
import { type Snapshot, sourceName, time } from "@/lib/snapshot";
import { Button } from "@/components/ui/button";

import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { RefreshCw } from "lucide-react";

const stages: Record<string, string> = {
  queued: "Waiting for the current coordinator to finish",
  routing: "Connecting the new coordinator",
  starting: "Preparing the briefing",
  awaiting: "Waiting for the new coordinator to accept",
  uncertain: "Briefing delivery unconfirmed",
  active: "New coordinator active",
};

type Props = {
  rotation: NonNullable<Snapshot["rotation"]>;
  operations?: Snapshot["operations"];
  onRotate?: (generation: number, policy?: string, automatic?: boolean) => Promise<void>;
};

export function Rotation({ rotation: { active, candidate }, operations, onRotate }: Props) {
  const [confirm, setConfirm] = useState<{ generation: number; policy: string; automatic?: boolean } | null>(null);
  const [busy, setBusy] = useState(false);
  const flow = operations?.continuity;
  const timer = operations?.handoff?.heartbeat;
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
            {candidate.expired ? "Candidate expired" : "Waiting for check-in"} · {sourceName(candidate.session)} ·
            #{candidate.generation}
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
        {flow && flow.phase !== "available" ? (
          <p role="status" className={flow.problem ? "text-attention-ink" : "text-muted-foreground"}>
            {flow.problem ?? stages[flow.phase]}
            {flow.pass?.confirmed
              ? " · Pass confirmed " + time(flow.pass.confirmed / 1000)
              : flow.pass
                ? " · Pass " + flow.pass.state
                : null}
            {flow.next ? " · Next " + time(flow.next / 1000) : null}
          </p>
        ) : (
          timer && (
            <p className="text-muted-foreground">
              Pass {timer.state}
              {timer.next ? " · Next " + time(Date.parse(timer.next) / 1000) : null}
            </p>
          )
        )}
        {error && <p role="alert">Check the current coordinator and refresh the board.</p>}
      </div>
      {onRotate &&
        flow &&
        active &&
        !expired &&
        !candidate &&
        (flow.phase === "available" || flow.phase === "active" || flow.problem === "Request expired") && (
          <div className="flex flex-wrap items-center gap-2">
            {flow.phase === "active" && flow.generation === active.generation && (
              <Button
                size="sm"
                variant="outline"
                disabled={busy}
                onClick={() => {
                  setError(false);
                  setConfirm({ generation: active.generation, policy: flow.policy, automatic: !flow.automatic });
                }}
              >
                Auto handoff · {flow.automatic ? "On" : "Off"}
              </Button>
            )}
            <Button
              variant="outline"
              size="sm"
              disabled={busy}
              onClick={() => {
                setError(false);
                setConfirm({ generation: active.generation, policy: flow.policy });
              }}
            >
              <RefreshCw />
              Start fresh coordinator
            </Button>
            <Dialog
              open={!!confirm}
              onOpenChange={(open) => {
                if (!open) setConfirm(null);
              }}
            >
              <DialogContent>
                <DialogHeader>
                  <DialogTitle>
                    {confirm?.automatic === undefined
                      ? `Hand over to ${flow.label}?`
                      : confirm.automatic
                        ? "Turn on automatic handoff?"
                        : "Turn off automatic handoff?"}
                  </DialogTitle>
                  <DialogDescription>
                    {confirm?.automatic === undefined ? (
                      <>
                        This starts one new model session and uses your account quota. Coord waits for the current
                        pass to finish. The new coordinator must accept the latest briefing before taking over.
                        Workers keep running. Coord schedules a pass every {flow.minutes} minutes.
                      </>
                    ) : confirm.automatic ? (
                      <>
                        Each time a refresh is due or a trusted compaction signal arrives, Coord can start a new{" "}
                        {flow.label} session using your quota. The current session must be idle, at least 30
                        minutes old and have a confirmed latest pass. The next refresh is due{" "}
                        {time(active.rotate_at)}. This continues until you turn it off or change the policy.
                        Workers keep running.
                      </>
                    ) : (
                      "Future handoffs will require your confirmation. The current session and scheduled passes continue."
                    )}
                  </DialogDescription>
                </DialogHeader>
                <DialogFooter>
                  <Button variant="outline" onClick={() => setConfirm(null)}>
                    Cancel
                  </Button>
                  <Button
                    disabled={busy || confirm?.generation !== active.generation || confirm?.policy !== flow.policy}
                    onClick={async () => {
                      if (!confirm) return;
                      setBusy(true);
                      setConfirm(null);
                      try {
                        await onRotate(confirm.generation, confirm.policy, confirm.automatic);
                      } catch {
                        setError(true);
                      } finally {
                        setBusy(false);
                      }
                    }}
                  >
                    {confirm?.automatic === undefined
                      ? "Start handoff"
                      : confirm.automatic
                        ? "Turn on"
                        : "Turn off"}
                  </Button>
                </DialogFooter>
              </DialogContent>
            </Dialog>
          </div>
        )}
      {onRotate && !flow && active && !candidate && !active.reason && (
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
