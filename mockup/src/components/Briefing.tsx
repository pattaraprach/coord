import type { Pull, ReleasePlan, Change } from "@/lib/releases";
export type NextStep = {
  decisionReview?: { ref: string };
  id: string;
  title: string;
  next: string;
  who: string;
  waits: string;
  state: string;
  quiet: boolean;
};
export type Issue = { identifier: string; url: string; startDate?: string; dueDate?: string };
type CoordinatorCheck = { reconciled?: boolean; actor?: string; warnAt?: number; reason: string; action: string; dueAt: number };
export type Task = NextStep & {
  lane?: string;
  agent?: {id:string; host:string; label:string | null; status:string};
  scope?: { size: string; risk: string; selected?: number };
  clock?: {
    since: number;
    history: { state: string; since: number; until: number }[];
    drafts: { n: number; since: number }[];
    check?: CoordinatorCheck;
    conditions?: CoordinatorCheck[];
  };
  display?: { kind: string; title: string };
  issues?: Issue[];
  prs: Pull[];
  created?: string;
  touched: string;
  eta: string;
};
export type Summary = {
  coordinatorChecks?: (CoordinatorCheck & { id: string })[];
  dropped: { id: string; title: string; note: string | null }[];
  readAt: number;
  modified: number;
  comparedAt: number | null;
  changed: { id: string; before: string; state: string }[];
  missing: string[];
  nextSteps: NextStep[];
  needsAttention: string[];
  drafts: number[];
  counts: Record<string, number>;
  coverage?: "active";
  total: number;
  unmatched: number;
  merged: number[];
  dependent: number[];
  deployed: number[];
  blockers: number[];
  unknownBase: number[];
  openChecksPassed: number[];
};
export type Briefings = {
  production?: {
    version?: string | null;
    sha?: string | null;
    at?: string | null;
    message?: string | null;
  } | null;
  references?: Record<string, number[]>;
  releasePlan?: ReleasePlan;
  releaseWindow?: unknown;
  journeys?: Record<string, Change[]>;
  unavailable: boolean;
  latest: Summary | null;
  history: (Summary & { slot: number })[];
  sinceSaved?: Pick<Summary, "changed" | "comparedAt">;
  hours?: number[];
  next: number;
  tasks: Task[];
  modified: number | null;
};

export const time = (ms: number) =>
  new Date(ms).toLocaleString("en-GB", {
    timeZone: "Asia/Bangkok",
    day: "numeric",
    month: "short",
    hour: "2-digit",
    minute: "2-digit",
  });
export function Evidence({ tasks }: { tasks: Task[] }) {
  return tasks.map((task) => (
    <div key={task.id} className="space-y-1 rounded-md bg-muted/50 p-3 text-xs">
      <p className="font-medium">
        {task.id} · {task.title}
      </p>
      <p>
        Board marked {task.state} {task.who && " · " + task.who} {task.quiet && " · Quiet for 12h"}
      </p>
      {task.next && <p>{task.next}</p>}
      {task.waits && <p>Waiting on {task.waits}</p>}
      <p className="text-muted-foreground">
        {task.prs.length
          ? task.prs
              .map(
                (pr) =>
                  "#" +
                  pr.n +
                  " " +
                  pr.state +
                  (pr.state === "deployed" ? " " + pr.live : pr.base ? " → " + pr.base : ""),
              )
              .join(" · ")
          : "No linked PR recorded"}
      </p>
    </div>
  ));
}

type Page = "questions" | "files" | "work" | "releases" | "requests" | "messages" | "overview" | "summary";
export type Navigate = (page: Page, filter?: string) => void;
