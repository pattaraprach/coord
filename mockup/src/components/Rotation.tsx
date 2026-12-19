import { useState } from "react";
import {
  AUTO_PROFILE_VALUE,
  ROTATION_PHASE_LABELS,
  buildRotateRequest,
  defaultTargetProfile,
  eligibleTargetProfiles,
  formatProfileStatus,
  isProfileInCooldown,
  isRotationInProgress,
  nextHealthyProfile,
  rotationPhaseLabel,
  sortCoordinatorProfiles,
  sourceName,
  time,
  type Continuity,
  type CoordinatorProfile,
  type RotateRequest,
  type Snapshot,
} from "@/lib/snapshot";
import { Badge } from "@/components/reui/badge";
import { Button } from "@/components/ui/button";
import { Checkbox } from "@/components/ui/checkbox";
import {
  Dialog,
  DialogContent,
  DialogDescription,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from "@/components/ui/dialog";
import { AlertTriangle, RefreshCw, RotateCcw } from "lucide-react";

export {
  AUTO_PROFILE_VALUE,
  ROTATION_PHASE_LABELS,
  buildRotateRequest,
  defaultTargetProfile,
  eligibleTargetProfiles,
  formatProfileStatus,
  isProfileInCooldown,
  isRotationInProgress,
  nextHealthyProfile,
  rotationPhaseLabel,
  sortCoordinatorProfiles,
  type Continuity,
  type CoordinatorProfile,
  type RotateRequest,
};

type Props = {
  rotation: NonNullable<Snapshot["rotation"]>;
  operations?: Snapshot["operations"];
  now?: number;
  onRotate?: (request: RotateRequest) => Promise<void>;
};

type ConfirmState =
  | {
      kind: "rotate";
      generation: number;
      policy: string;
      profile: string;
      force: boolean;
      retry: boolean;
    }
  | {
      kind: "set_auto";
      generation: number;
      policy: string;
      automatic: boolean;
      hygieneIntervalSecs?: number;
    };

function profileBadgeVariant(
  profile: CoordinatorProfile,
  nowSec: number,
): "success-light" | "warning-light" | "secondary" | "outline" {
  if (profile.status === "active") return "success-light";
  if (isProfileInCooldown(profile, nowSec)) return "warning-light";
  if (profile.status === "disabled") return "secondary";
  return "outline";
}

function profileChipTone(profile: CoordinatorProfile, nowSec: number): string {
  if (profile.status === "active") return "border-progress/30 bg-progress-soft/50";
  if (isProfileInCooldown(profile, nowSec)) return "border-attention/30 bg-attention-soft/40";
  if (profile.status === "disabled") return "border-border bg-muted/30 opacity-60";
  return "border-border bg-muted/40";
}

export function Rotation({ rotation: { active, candidate }, operations, now, onRotate }: Props) {
  const [confirm, setConfirm] = useState<ConfirmState | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState(false);

  const flow = operations?.continuity;
  const timer = operations?.handoff?.heartbeat;
  if (!active && !candidate) return null;

  const currentNow = now ?? Math.floor(Date.now() / 1000);
  const expired = active?.reason === "expired";
  const isFailed = flow?.phase === "failed";
  const inProgress = isRotationInProgress(flow?.phase);
  const sortedProfiles = sortCoordinatorProfiles(flow?.profiles);
  const enabledProfiles = eligibleTargetProfiles(flow?.profiles);
  const nextHealthy = nextHealthyProfile(flow?.profiles, currentNow);

  const showControls =
    !!onRotate &&
    !!flow &&
    !!active &&
    !candidate &&
    (!expired || isFailed) &&
    (flow.phase === "available" ||
      flow.phase === "active" ||
      isFailed ||
      inProgress ||
      flow.problem === "Request expired");

  const showAutoToggle =
    !!flow &&
    !!active &&
    !expired &&
    (flow.phase === "active" || isFailed || inProgress) &&
    (flow.generation === undefined || flow.generation === active.generation);

  const selectedProfile =
    confirm?.kind === "rotate" && confirm.profile
      ? enabledProfiles.find((profile) => profile.id === confirm.profile) ?? null
      : null;
  const selectedLabel = selectedProfile?.label ?? nextHealthy?.label ?? flow?.label ?? "fresh coordinator";
  const selectedProfileCooling = selectedProfile ? isProfileInCooldown(selectedProfile, currentNow) : false;

  const dispatchRotate = async (request: RotateRequest) => {
    if (!onRotate) return;
    setError(false);
    setBusy(true);
    try {
      await onRotate(buildRotateRequest(request));
    } catch {
      setError(true);
    } finally {
      setBusy(false);
    }
  };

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
        {flow && flow.phase !== "available" ? (
          <p
            role={isFailed ? "alert" : "status"}
            className={
              isFailed
                ? "flex flex-wrap items-center gap-1.5 font-medium text-attention-ink"
                : flow.problem
                  ? "flex flex-wrap items-center gap-1.5 text-attention-ink"
                  : "flex flex-wrap items-center gap-1.5 text-muted-foreground"
            }
          >
            {isFailed ? (
              <AlertTriangle className="size-3.5 shrink-0" aria-hidden />
            ) : inProgress ? (
              <RefreshCw className="size-3.5 shrink-0 animate-spin" aria-hidden />
            ) : null}
            <span>
              {rotationPhaseLabel(flow.phase, flow.problem)}
              {flow.pass?.confirmed
                ? " · Pass confirmed " + time(flow.pass.confirmed / 1000)
                : flow.pass
                  ? " · Pass " + flow.pass.state
                  : null}
              {flow.next ? " · Next " + time(flow.next / 1000) : null}
            </span>
          </p>
        ) : (
          timer && (
            <p className="text-muted-foreground">
              Pass {timer.state}
              {timer.next ? " · Next " + time(Date.parse(timer.next) / 1000) : null}
            </p>
          )
        )}
        {sortedProfiles.length > 0 && (
          <div className="flex flex-wrap items-center gap-1.5 pt-1" role="list" aria-label="Failover profile ring">
            {sortedProfiles.map((profile) => {
              const cooling = isProfileInCooldown(profile, currentNow);
              const statusText = formatProfileStatus(profile, currentNow);
              return (
                <span
                  key={profile.id}
                  role="listitem"
                  title={profile.lastError ? `${profile.label} — ${profile.lastError}` : profile.label}
                  className={`inline-flex items-center gap-1.5 rounded-md border px-2 py-0.5 text-xs ${profileChipTone(profile, currentNow)}`}
                >
                  <span className="font-medium text-foreground">{profile.label}</span>
                  <Badge size="xs" variant={profileBadgeVariant(profile, currentNow)} className="tabular">
                    {statusText}
                  </Badge>
                  {cooling && onRotate && (
                    <button
                      type="button"
                      disabled={busy}
                      title={`Clear cooldown for ${profile.label}${profile.lastError ? ` (${profile.lastError})` : ""}`}
                      aria-label={`Clear cooldown for ${profile.label}`}
                      className="inline-flex cursor-pointer items-center gap-0.5 rounded px-1 py-0.5 text-[11px] font-medium text-attention-ink transition-colors hover:bg-attention-soft focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-not-allowed disabled:opacity-50"
                      onClick={() => void dispatchRotate({ action: "clear_cooldown", profile: profile.id })}
                    >
                      <RotateCcw className="size-3" aria-hidden />
                      <span>Clear</span>
                    </button>
                  )}
                </span>
              );
            })}
          </div>
        )}
        {error && (
          <p role="alert" className="text-exception-ink">
            Check the current coordinator and refresh the board.
          </p>
        )}
      </div>
      {showControls && flow && active && (
        <div className="flex flex-wrap items-center gap-2">
          {showAutoToggle && (
            <Button
              size="sm"
              variant="outline"
              disabled={busy || inProgress}
              onClick={() => {
                setError(false);
                setConfirm({
                  kind: "set_auto",
                  generation: active.generation,
                  policy: flow.policy,
                  automatic: !flow.automatic,
                  hygieneIntervalSecs: flow.hygieneIntervalSecs,
                });
              }}
            >
              Auto handoff · {flow.automatic ? "On" : "Off"}
            </Button>
          )}
          <Button
            variant="outline"
            size="sm"
            disabled={busy || inProgress}
            onClick={() => {
              setError(false);
              setConfirm({
                kind: "rotate",
                generation: active.generation,
                policy: flow.policy,
                profile: defaultTargetProfile(flow.profiles, undefined, currentNow),
                force: false,
                retry: isFailed,
              });
            }}
          >
            <RefreshCw className={inProgress ? "animate-spin" : undefined} />
            {isFailed ? "Retry handoff" : "Start fresh coordinator"}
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
                  {confirm?.kind === "rotate"
                    ? confirm.retry
                      ? "Retry coordinator handoff?"
                      : `Hand over to ${selectedLabel}?`
                    : confirm?.automatic
                      ? "Turn on automatic handoff?"
                      : "Turn off automatic handoff?"}
                </DialogTitle>
                <DialogDescription>
                  {confirm?.kind === "rotate" ? (
                    <>
                      This starts one fresh model session and delivers a deterministic SQLite boot packet. Unless
                      forced, Coord waits for the current turn to finish. The new coordinator must accept its boot
                      packet before taking over. Workers keep running.
                      {flow.minutes ? ` Automatic hygiene runs every ${flow.minutes} minutes.` : null}
                    </>
                  ) : confirm?.automatic ? (
                    <>
                      When a hygiene refresh is due or a quota/error failover triggers, Coord can start a fresh
                      coordinator session from your enabled failover ring. Routine hygiene waits for an idle session at
                      least 30 minutes old; quota or error failover runs immediately. The next refresh is due{" "}
                      {time(active.rotate_at)}. Workers keep running.
                    </>
                  ) : (
                    "Future handoffs will require your confirmation. The current session and scheduled passes continue."
                  )}
                </DialogDescription>
              </DialogHeader>
              {confirm?.kind === "rotate" && (
                <div className="space-y-3 py-1">
                  {enabledProfiles.length > 0 && (
                    <label className="block space-y-1.5 text-sm">
                      <span className="font-medium text-foreground">Target profile</span>
                      <select
                        value={confirm.profile}
                        onChange={(e) =>
                          setConfirm((prev) =>
                            prev?.kind === "rotate" ? { ...prev, profile: e.target.value } : prev,
                          )
                        }
                        className="block w-full rounded-lg border border-input bg-background px-3 py-2 text-sm text-foreground focus-visible:outline-none focus-visible:ring-2 focus-visible:ring-ring"
                      >
                        <option value={AUTO_PROFILE_VALUE}>
                          {nextHealthy
                            ? `Auto (next healthy in ring · ${nextHealthy.label})`
                            : "Auto (next healthy in ring)"}
                        </option>
                        {enabledProfiles.map((profile) => (
                          <option key={profile.id} value={profile.id}>
                            {profile.label} ({formatProfileStatus(profile, currentNow)})
                          </option>
                        ))}
                      </select>
                    </label>
                  )}
                  <label className="flex cursor-pointer items-start gap-2.5 text-sm">
                    <Checkbox
                      checked={confirm.force}
                      onCheckedChange={(checked) =>
                        setConfirm((prev) =>
                          prev?.kind === "rotate" ? { ...prev, force: checked === true } : prev,
                        )
                      }
                      className="mt-0.5"
                    />
                    <span className="space-y-0.5">
                      <span className="block font-medium text-foreground">Skip drain wait (force now)</span>
                      <span className="block text-xs text-muted-foreground">
                        {selectedProfileCooling
                          ? "Bypass the 120s drain wait and clear this profile's cooldown."
                          : "Start immediately without waiting up to 120s for the current turn to finish."}
                      </span>
                    </span>
                  </label>
                </div>
              )}
              <DialogFooter>
                <Button variant="outline" onClick={() => setConfirm(null)}>
                  Cancel
                </Button>
                <Button
                  disabled={busy || confirm?.generation !== active.generation || confirm?.policy !== flow.policy}
                  onClick={async () => {
                    if (!confirm) return;
                    const pending = confirm;
                    setConfirm(null);
                    if (pending.kind === "rotate") {
                      await dispatchRotate({
                        action: "rotate",
                        generation: pending.generation,
                        policy: pending.policy,
                        profile: pending.profile || undefined,
                        force: pending.force || undefined,
                      });
                    } else {
                      await dispatchRotate({
                        action: "set_auto",
                        generation: pending.generation,
                        policy: pending.policy,
                        automatic: pending.automatic,
                        hygieneIntervalSecs: pending.hygieneIntervalSecs,
                      });
                    }
                  }}
                >
                  {confirm?.kind === "rotate"
                    ? confirm.retry
                      ? "Retry handoff"
                      : "Start handoff"
                    : confirm?.automatic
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
          disabled={busy}
          onClick={() => void dispatchRotate({ action: "rotate", generation: active.generation })}
        >
          Request handoff
        </Button>
      )}
    </section>
  );
}
