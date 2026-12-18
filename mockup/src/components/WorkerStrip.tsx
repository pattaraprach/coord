import { ChevronRight, Radio } from "lucide-react";
import type { Snapshot } from "@/lib/snapshot";
import { describeWorkers, freshWorker, latestWorkers, type RosterAgent } from "@/lib/worker-activity";
import { DetailDialog } from "./DetailDialog";
import { WorkerIcon } from "./WorkerIcon";
import { Badge } from "./reui/badge";

type Host = NonNullable<NonNullable<Snapshot["operations"]>["workers"]>[number];

function activeRoster(hosts: Host[], now: number, data: Snapshot) {
  const fresh = hosts.filter((host) => host.status === "ok" && host.agents && freshWorker(host.at, now));
  const rawAgents: RosterAgent[] = fresh.flatMap(({ host, agents }) =>
    (agents ?? []).map((agent) => ({ ...agent, host })),
  );
  const described = describeWorkers(rawAgents, data.briefing?.tasks ?? []);
  const running = described.filter((agent) => agent.status === "running");
  const idle = described.filter((agent) => agent.status === "idle");
  const other = described.filter((agent) => agent.status !== "idle" && agent.status !== "running");
  const unknown = hosts.filter((host) => !fresh.includes(host));
  return { running, idle, other, unknown };
}

export function WorkerStrip({ data, now }: { data: Snapshot; now: number }) {
  const hosts = [...latestWorkers(data.operations?.workers ?? []).values()].filter((host) => host.status !== "no-cli");
  if (!hosts.length) return null;
  const { running, idle, other, unknown } = activeRoster(hosts, now, data);
  const unavailable = unknown.length === hosts.length;
  const visible = running.length ? running.slice(0, 4) : idle.slice(0, 2);
  const status = unavailable ? "Status unknown" : running.length + " running";
  const scope = unavailable ? "" : idle.length + " idle";
  const missing = unknown.length ? unknown.length + (unknown.length === 1 ? " host unknown" : " hosts unknown") : "";

  const attention = other.length ? other.length + " to check" : "";

  return (
    <DetailDialog
      title="Worker activity"
      className="sm:max-w-2xl"
      trigger={
        <button
          type="button"
          aria-label={["Worker activity", status, scope, missing, attention].filter(Boolean).join(" · ")}
          className="coord-panel flex w-full min-w-0 cursor-pointer items-center gap-3 px-3 py-2 text-left focus-visible:outline-2 focus-visible:outline-ring sm:gap-5 sm:px-5"
        >
          <span className="shrink-0">
            <span className="block text-sm font-semibold">Workers</span>
            <span className="block text-xs text-muted-foreground tabular">{status}</span>
          </span>
          <span className="flex min-w-0 flex-1 items-center justify-evenly gap-3 sm:gap-5">
            {visible.map((worker, index) => (
              <span
                key={worker.host + worker.id}
                title={[worker.headline, worker.phase, worker.code, worker.host].filter(Boolean).join(" · ")}
                className={`min-w-0 items-center gap-2 ${["flex", "hidden sm:flex", "hidden lg:flex", "hidden xl:flex"][index]}`}
              >
                <WorkerIcon
                  state={worker.status === "running" ? "running" : "held"}
                  label={worker.phase}
                />
                <span className="hidden min-w-0 min-[390px]:block">
                  <span className="block max-w-44 truncate text-xs font-medium">{worker.headline}</span>
                  <span className="block max-w-44 truncate text-xs text-muted-foreground">
                    {[worker.phase, worker.code || worker.host].filter(Boolean).join(" · ")}
                  </span>
                </span>
              </span>
            ))}
            {unavailable && <Radio className="size-5 text-attention-ink" />}
          </span>
          {!!running.length && !!idle.length && (
            <span className="hidden sm:block">
              <WorkerIcon state="held" label="Idle" />
            </span>
          )}
          <span className="text-right text-xs tabular">
            <span className="text-muted-foreground">{scope}</span>
            {missing && <span className="block text-attention-ink">{missing}</span>}
            {attention && <span className="block text-attention-ink">{attention}</span>}
          </span>
          <ChevronRight className="size-4 shrink-0 text-muted-foreground" />
        </button>
      }
    >
      <div className="space-y-3">
        {!!unknown.length && (
          <p className="text-sm text-attention-ink">
            No current worker report from {unknown.map((host) => host.host).join(", ")}.
          </p>
        )}
        {!unavailable && (
          <p className="text-sm text-muted-foreground">
            {running.length} running · {idle.length} idle{attention && " · " + attention}
          </p>
        )}
        <ul className="divide-y">
          {[...running, ...other, ...idle].map((worker) => (
            <li key={worker.host + worker.id} className="flex min-w-0 items-center gap-3 py-2.5">
              {worker.status === "running" ? (
                <WorkerIcon state="running" label={worker.phase} />
              ) : (
                <WorkerIcon state="held" label={worker.phase} />
              )}
              <span className="min-w-0 flex-1 space-y-0.5">
                <span className="block text-sm font-medium leading-snug [overflow-wrap:anywhere]">
                  {worker.headline}
                </span>
                {worker.detail && (
                  <span className="block line-clamp-2 text-xs text-muted-foreground [overflow-wrap:anywhere]">
                    {worker.detail}
                  </span>
                )}
                <span className="block text-xs font-normal text-muted-foreground tabular">
                  {[worker.code, worker.host, worker.provider, worker.id.slice(0, 8)].filter(Boolean).join(" · ")}
                </span>
              </span>
              <Badge variant={worker.phaseVariant}>{worker.phase}</Badge>
            </li>
          ))}
        </ul>
      </div>
    </DetailDialog>
  );
}
