import { ChevronRight, Radio } from "lucide-react";
import type { Snapshot } from "@/lib/snapshot";
import { DetailDialog } from "./DetailDialog";
import { WorkerIcon } from "./WorkerIcon";
import { Badge } from "./reui/badge";

type Host = NonNullable<NonNullable<Snapshot["operations"]>["workers"]>[number];

function activeRoster(hosts: Host[], now: number) {
  const fresh = hosts.filter((host) => host.status === "ok" && host.agents && now >= host.at && now - host.at < 120);
  const agents = fresh.flatMap(({ host, agents }) =>
    (agents ?? []).map((agent) => ({ ...agent, host, name: agent.label || agent.id.slice(0, 8) })),
  );
  const running = agents.filter((agent) => agent.status === "running");
  const idle = agents.filter((agent) => agent.status === "idle");
  const other = agents.filter((agent) => agent.status !== "idle" && agent.status !== "running");
  const unknown = hosts.filter((host) => !fresh.includes(host));
  return { running, idle, other, unknown };
}

export function WorkerStrip({ data, now }: { data: Snapshot; now: number }) {
  const hosts = data.operations?.workers;
  if (!hosts?.length) return null;
  const { running, idle, other, unknown } = activeRoster(hosts, now);
  const unavailable = unknown.length === hosts.length;
  const visible = running.length ? running.slice(0, 5) : idle.slice(0, 1);
  const status = unavailable ? "Status unknown" : running.length + " running";
  const scope = unavailable ? "" : idle.length + " idle";
  const missing = unknown.length ? unknown.length + (unknown.length === 1 ? " host unknown" : " hosts unknown") : "";

  const attention = other.length ? other.length + " to check" : "";

  return (
    <DetailDialog
      title="Worker activity"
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
          <span className="flex min-w-0 flex-1 items-center justify-evenly gap-3 sm:gap-6">
            {visible.map(({ name, host, id }, index) => (
              <span
                key={host + id}
                title={name + " · " + host}
                className={`min-w-0 items-center gap-2 ${["flex", "hidden sm:flex", "hidden lg:flex", "hidden xl:flex", "hidden 2xl:flex"][index]}`}
              >
                <WorkerIcon state={running.length ? "running" : "held"} label={running.length ? "Running" : "Idle"} />
                <span className="hidden min-w-0 min-[390px]:block">
                  <span className="block max-w-24 truncate text-xs font-medium">{name}</span>
                  <span className="block truncate text-xs text-muted-foreground">{host}</span>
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
          {[...running, ...other, ...idle].map(({ name, id, status, provider, host }) => (
            <li key={host + id} className="flex min-w-0 items-center gap-3 py-2">
              {status === "running" && <WorkerIcon state="running" />}
              {status === "idle" && <WorkerIcon state="held" label="Idle" />}
              <span className="min-w-0 flex-1 text-sm font-medium">
                {name}
                <span className="block text-xs font-normal text-muted-foreground">
                  {[host, provider, name !== id.slice(0, 8) ? id.slice(0, 8) : ""].filter(Boolean).join(" · ")}
                </span>
              </span>
              <Badge
                variant={status === "running" ? "success-light" : status === "idle" ? "secondary" : "warning-light"}
              >
                {status.replaceAll("_", " ")}
              </Badge>
            </li>
          ))}
        </ul>
      </div>
    </DetailDialog>
  );
}
