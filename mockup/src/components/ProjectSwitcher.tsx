import { Popover } from "@base-ui/react/popover";
import { Check, ChevronDown, Server } from "lucide-react";
import type { Snapshot, Workspace } from "@/lib/snapshot";

export function ProjectSwitcher({ workspace, interactive }: { workspace: Workspace; interactive: boolean }) {
  const { current, projects } = workspace;
  const name = projects.find((item) => item.id === current)?.name;
  return (
    <Popover.Root>
      <Popover.Trigger
        disabled={!interactive || projects.length < 2}
        aria-label={`Switch project, current project ${name} (${current})`}
        title={`${name} (${current})`}
        className="mx-3 mb-2 flex min-h-11 w-[calc(100%-1.5rem)] cursor-pointer items-center gap-2 rounded-lg border bg-background px-3 text-[13px] hover:bg-muted focus-visible:ring-2 focus-visible:ring-ring disabled:cursor-default"
      >
        <span className="text-xs text-muted-foreground">Project</span>
        <span className="truncate font-medium">{name}</span>
        {interactive && projects.length > 1 && <ChevronDown className="ml-auto size-4 shrink-0" aria-hidden />}
      </Popover.Trigger>
      <Popover.Portal>
        <Popover.Positioner align="start" sideOffset={4} className="z-50">
          <Popover.Popup
            aria-label="Switch project"
            className="max-h-[min(65dvh,var(--available-height))] w-[min(19rem,calc(100vw-1.5rem))] overflow-auto rounded-lg border bg-background p-1 shadow-md"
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
          </Popover.Popup>
        </Popover.Positioner>
      </Popover.Portal>
    </Popover.Root>
  );
}

export function Fleet({ dispatch, now }: { dispatch: Snapshot["dispatch"]; now: number }) {
  if (!dispatch || dispatch.fleet_unavailable || !dispatch.hosts.length) {
    return (
      <p className="text-[13px] text-muted-foreground">
        Shared workers · {dispatch?.fleet_unavailable ? "Capacity unavailable" : "No hosts reporting yet"}
      </p>
    );
  }
  const hosts = dispatch.hosts.map((host) => ({
    ...host,
    age: Math.max(0, now - host.observed_at),
    expired: !host.fresh || now - host.observed_at >= 120,
  }));
  const stale = hosts.filter((host) => host.expired).length;
  const reserved = hosts.reduce((sum, host) => sum + host.reserved, 0);
  const slots = hosts.reduce((sum, host) => sum + host.slots, 0);
  return (
    <details className="text-[13px]">
      <summary className="cursor-pointer text-muted-foreground">
        <Server className="mx-1 inline size-4" aria-hidden /> Shared workers
        <span className={stale ? "ml-2 text-attention-ink" : "ml-2 text-foreground tabular"}>
          {stale ? `${stale} stale · capacity unknown` : `${reserved} of ${slots} reserved`}
        </span>
      </summary>
      <ul className="mt-2 space-y-1 pl-5">
        {hosts.map((host) => (
          <li key={host.host} className="flex flex-wrap justify-between gap-x-3">
            <span className="min-w-0 [overflow-wrap:anywhere]">{host.host}</span>
            <span className="tabular">
              {host.reserved} reserved · {host.expired && "Reading expired · "}
              {host.age >= 60 ? Math.floor(host.age / 60) + "m" : host.age + "s"} ago
            </span>
          </li>
        ))}
      </ul>
      <p className="mt-2 pl-5 text-muted-foreground">
        All projects share these slots. Each worker also checks CPU and memory before starting.
      </p>
    </details>
  );
}
