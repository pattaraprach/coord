import { WorkerIcon } from "./WorkerIcon";
import { DetailDialog } from "./DetailDialog";
import { Check, ChevronsUpDown, Maximize2, Server } from "lucide-react";
import type { Snapshot, Workspace } from "@/lib/snapshot";

export function ProjectSwitcher({ workspace, interactive }: { workspace: Workspace; interactive: boolean }) {
  const { current, projects } = workspace;
  const name = projects.find((item) => item.id === current)?.name;
  const trigger = (
    <button
      type="button"
      disabled={!interactive || projects.length < 2}
      aria-label={`Switch project, current project ${name} (${current})`}
      title={`${name} (${current})`}
      className="mx-3 mb-2 flex min-h-11 w-[calc(100%-1.5rem)] cursor-pointer items-center gap-2 rounded-lg border bg-background px-3 text-[13px] hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-default"
    >
      <span className="text-xs text-muted-foreground">Project</span>
      <span className="truncate font-medium">{name}</span>
      {interactive && projects.length > 1 && <ChevronsUpDown className="ml-auto size-4 shrink-0" aria-hidden />}
    </button>
  );
  if (!interactive || projects.length < 2) return trigger;
  return (
    <DetailDialog
      title="Switch project"
      trigger={trigger}
      disabled={!interactive || projects.length < 2}
      className="sm:max-w-md"
    >
      {projects.map(({ id, name }) => (
        <a
          key={id}
          href={`/p/${id}/`}
          aria-current={id === current ? "page" : undefined}
          className="flex min-h-11 items-center gap-3 rounded-md px-3 py-2 text-sm hover:bg-muted focus-visible:ring-2 focus-visible:ring-inset focus-visible:ring-ring aria-[current=page]:bg-accent"
        >
          <span className="min-w-0 flex-1 [overflow-wrap:anywhere]">
            {name}
            <span className="block text-xs text-muted-foreground">{id}</span>
          </span>
          {id === current && <Check className="size-4 shrink-0" aria-hidden />}
        </a>
      ))}
    </DetailDialog>
  );
}

type Roster = NonNullable<NonNullable<Snapshot["operations"]>["workers"]>[number];
function WorkerList({ row, now }: { row: Roster; now: number }) {
  const fresh = now >= row.at && now - row.at < 120;
  const reading = fresh ? row.health : undefined;
  const disk = reading && (
    <span className={reading.lowDisk ? "font-semibold text-attention-ink" : undefined}>
      {reading.diskMiB == null ? "Disk unknown" : (reading.diskMiB / 1024).toFixed(1) + " GiB disk free"}
      {reading.lowDisk && " · Below " + reading.floorGiB + " GiB"}
    </span>
  );
  if (!fresh || row.status !== "ok") {
    return (
      <p className="w-full text-xs text-muted-foreground">
        {disk}
        {disk && " · "}
        {fresh && row.status === "no-cli" ? "Capacity only · Paseo unavailable" : "Worker status unknown"}
      </p>
    );
  }
  const agents = row.agents ?? [];
  const idle = agents.filter((a) => a.status === "idle").length;
  const visible = agents.filter((a) => a.status !== "idle");
  return (
    <div className="w-full space-y-1.5 pt-1 text-xs">
      <p className="flex flex-wrap items-center gap-1 text-muted-foreground">
        {idle > 0 && <WorkerIcon state="held" label="Idle" compact />}
        {disk}
        {disk && " · "}
        {agents.filter((a) => a.status === "running").length} running · {idle} idle
        {reading &&
          (reading.permits === null
            ? " · Permissions unknown"
            : reading.permits > 0 && (
                <span className="font-semibold text-attention-ink"> · {reading.permits} awaiting permission</span>
              ))}
      </p>
      {visible.map((a) => (
        <div key={a.id} className="flex items-center gap-2">
          {a.status === "running" ? <WorkerIcon state="running" compact /> : <span className="size-2 rounded-full bg-attention"/>}
          <b>{a.label ?? a.id.slice(0, 8)}</b>
          <span className="text-muted-foreground">
            {a.label && a.id.slice(0, 8)} {a.provider}
          </span>
          <span className="ml-auto">{a.status}</span>
        </div>
      ))}
    </div>
  );
}
export function Fleet({
  dispatch,
  workers = [],
  now,
}: {
  dispatch: Snapshot["dispatch"];
  workers?: Roster[];
  now: number;
}) {
  if (!dispatch || dispatch.fleet_unavailable || !dispatch.hosts.length) {
    return (
      <p className="text-[13px] text-muted-foreground">
        Shared workers · {dispatch?.fleet_unavailable ? "Capacity unavailable" : "No hosts reporting yet"}
      </p>
    );
  }
  const running = workers
    .filter((w) => w.status === "ok" && now - w.at < 120)
    .reduce((n, w) => n + (w.agents?.filter((a) => a.status === "running").length ?? 0), 0);
  const pressure = workers.filter((w) => now >= w.at && now - w.at < 120 && w.health?.lowDisk).length;
  const permits = workers.reduce(
    (sum, w) => sum + (now >= w.at && now - w.at < 120 ? (w.health?.permits ?? 0) : 0),
    0,
  );
  const unknown = workers.some((w) => now - w.at >= 120 || w.status === "unknown");
  const hosts = dispatch.hosts.map((host) => ({
    ...host,
    age: Math.max(0, now - host.observed_at),
    expired: !host.fresh || now - host.observed_at >= 120,
  }));
  const stale = hosts.filter((host) => host.expired).length;
  const reserved = hosts.reduce((sum, host) => sum + host.reserved, 0);
  const slots = hosts.reduce((sum, host) => sum + host.slots, 0);
  const monitoring = slots === 0 && hosts.every((host) => host.host.startsWith("observed-"));
  return (
    <DetailDialog
      title={monitoring ? "Worker hosts · monitoring only" : "Shared workers"}
      trigger={
        <button
          type="button"
          className="flex flex-wrap items-center gap-1 rounded-md px-1 py-2 text-left text-[13px] cursor-pointer text-muted-foreground hover:bg-muted"
        >
          <Server className="mx-1 inline size-4" aria-hidden /> {monitoring ? "Worker hosts" : "Shared workers"}
          <span className={stale ? "ml-2 text-attention-ink" : "ml-2 text-foreground tabular"}>
            {stale
              ? `${stale} stale · capacity unknown`
              : monitoring
                ? workers.length
                  ? running + " running" + (unknown ? " · partial" : "")
                  : hosts.length + " reporting · monitoring only"
                : `${reserved} of ${slots} reserved`}
          </span>
          {pressure > 0 && <span className="text-attention-ink"> · {pressure} low on disk</span>}
          {permits > 0 && <span className="text-attention-ink"> · {permits} awaiting permission</span>}
          <Maximize2 className="ml-1 size-3.5" aria-hidden />
        </button>
      }
    >
      <ul className="divide-y [&>li]:py-2">
        {hosts.map((host) => (
          <li key={host.host} className="flex flex-wrap justify-between gap-x-3">
            <span className="min-w-0 [overflow-wrap:anywhere]">{host.host.replace(/^observed-/, "")}</span>
            <span className="tabular">
              {host.expired
                ? "Reading expired"
                : host.slots
                  ? host.reserved + " reserved"
                  : host.free_mb != null && host.cpu_idle != null
                    ? (host.free_mb / 1024).toFixed(1) + " GiB available · " + host.cpu_idle + "% CPU idle"
                    : "Monitoring only"}{" "}
              · {host.age >= 60 ? Math.floor(host.age / 60) + "m" : host.age + "s"} ago
            </span>
            {workers
              .filter((w) => "observed-" + w.host === host.host)
              .map((row) => (
                <WorkerList key={row.host} row={row} now={now} />
              ))}
          </li>
        ))}
      </ul>
      <p className="mt-2 text-muted-foreground">
        {monitoring
          ? "The existing scheduler controls launches. Coord has no launch slots."
          : "All projects share these slots. Each worker also checks CPU and memory before starting."}
      </p>
    </DetailDialog>
  );
}
