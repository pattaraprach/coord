import { describeWorkers, freshWorker, hostName, latestWorkers, type RosterAgent } from "@/lib/worker-activity";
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

function summarizeRoster(rows: Roster[], now: number) {
  const freshOk = rows.filter((row) => row.status === "ok" && row.agents && freshWorker(row.at, now));
  const rawAgents: RosterAgent[] = freshOk.flatMap((row) =>
    (row.agents ?? []).map((agent) => ({ ...agent, host: row.host })),
  );
  const described = describeWorkers(rawAgents, []);
  const running = described.filter((agent) => agent.status === "running");
  const idle = described.filter((agent) => agent.status === "idle");
  const other = described.filter((agent) => agent.status !== "running" && agent.status !== "idle");
  return { running, idle, other, visible: [...running, ...other] };
}

function WorkerList({ row, now }: { row: Roster; now: number }) {
  const fresh = freshWorker(row.at, now);
  const reading = fresh ? row.health : undefined;
  const disk = reading && (
    <span className={reading.lowDisk ? "font-semibold text-attention-ink" : undefined}>
      {reading.diskMiB == null ? "Disk unknown" : (reading.diskMiB / 1024).toFixed(1) + " GiB disk free"}
      {reading.lowDisk && " · Below " + reading.floorGiB + " GiB"}
    </span>
  );
  if (!fresh || row.status !== "ok" || !row.agents) {
    return (
      <p className="w-full text-xs text-muted-foreground">
        {disk}
        {disk && " · "}
        {fresh && row.status === "no-cli" ? "Capacity only · Paseo unavailable" : "Worker status unknown"}
      </p>
    );
  }
  const { running, idle, other, visible } = summarizeRoster([row], now);
  return (
    <div className="w-full space-y-1.5 pt-1 text-xs">
      <p className="flex flex-wrap items-center gap-1 text-muted-foreground">
        {idle.length > 0 && <span className="mr-1.5 shrink-0 overflow-hidden"><WorkerIcon state="held" label="Idle" compact /></span>}
        {disk}
        {disk && " · "}
        {running.length} running · {idle.length} idle{other.length > 0 && ` · ${other.length} to check`}
        {reading &&
          (reading.permits === null
            ? " · Permissions unknown"
            : reading.permits > 0 && (
                <span className="font-semibold text-attention-ink"> · {reading.permits} awaiting permission</span>
              ))}
      </p>
      {visible.map((a) => (
        <div key={a.id} className="flex items-center gap-2">
          {a.status === "running" ? <WorkerIcon state="running" label={a.phase} compact /> : <span className="size-2 rounded-full bg-attention"/>}
          <b>{a.code || a.label || a.id.slice(0, 8)}</b>
          <span className="text-muted-foreground">
            {a.label && a.id.slice(0, 8)} {a.provider}
          </span>
          <span className="ml-auto">{a.phase}</span>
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
  if (!workers.length && (!dispatch || dispatch.fleet_unavailable || !dispatch.hosts.length)) {
    return (
      <p className="text-[13px] text-muted-foreground">
        Shared workers · {dispatch?.fleet_unavailable ? "Capacity unavailable" : "No hosts reporting yet"}
      </p>
    );
  }
  const capacity = new Map(dispatch?.hosts.map(h => [hostName(h.host), h]));
  const roster = latestWorkers(workers);
  const hosts = Array.from(new Set([...capacity.keys(), ...roster.keys()]), host => {
    const row = roster.get(host);
    const record = capacity.get(host);
    const observed = row?.at ?? record?.observed_at ?? 0;
    return {
      cpu_idle: row?.cpu_idle ?? record?.cpu_idle,
      free_mb: row?.free_mb ?? record?.free_mb,
      host,
      row,
      slots: record?.slots ?? 0,
      reserved: record?.reserved ?? 0,
      age: Math.max(0, now - observed),
      expired: row ? !freshWorker(row.at, now) : !record?.fresh || now - observed >= 120,
    };
  });
  const current = hosts.flatMap(h => h.row && !h.expired ? [h.row] : []);
  const { running, idle, other } = summarizeRoster(current, now);
  const runningCount = running.length;
  const idleCount = idle.length;
  const otherCount = other.length;
  const pressure = current.filter(w => w.health?.lowDisk).length;
  const permits = current.reduce((sum, w) => sum + (w.health?.permits ?? 0), 0);
  const unknown = current.some(w => w.status !== "no-cli" && (w.status !== "ok" || !w.agents));
  const stale = hosts.filter((host) => host.expired).length;
  const reserved = hosts.reduce((sum, host) => sum + host.reserved, 0);
  const slots = hosts.reduce((sum, host) => sum + host.slots, 0);
  const monitoring = slots === 0;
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
                  ? `${runningCount} running · ${idleCount} idle`
                    + (otherCount > 0 ? ` · ${otherCount} to check` : "")
                    + (unknown ? " · partial" : "")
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
            <span className="min-w-0 [overflow-wrap:anywhere]">{host.host}</span>
            <span className="tabular">
              {host.expired
                ? "Reading expired"
                : host.slots
                  ? host.reserved + " reserved"
                  : host.free_mb != null || host.cpu_idle != null
                    ? [
                        host.free_mb != null && (host.free_mb / 1024).toFixed(1) + " GiB available",
                        host.cpu_idle != null && host.cpu_idle + "% CPU idle",
                      ].filter(Boolean).join(" · ")
                    : "Monitoring only"}{" "}
              · {host.age >= 60 ? Math.floor(host.age / 60) + "m" : host.age + "s"} ago
            </span>
            {host.row && <WorkerList row={host.row} now={now} />}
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
