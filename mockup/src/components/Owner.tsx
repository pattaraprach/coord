import { createContext, useContext, useState, type ReactNode } from "react";
import { Button } from "@/components/ui/button";
import { Input } from "@/components/ui/input";
import type { Submission } from "@/lib/snapshot";
import { Dialog, DialogContent, DialogHeader, DialogTitle, DialogDescription } from "@/components/ui/dialog";
import type { Suggestion } from "./Suggestions";

type Result = {
  name: string;
  criteria: string[];
  status: string;
  next_action: string;
  evidence: { sha256: string; environment: string }[];
};
export type Request = {
  id: number;
  title: string;
  revision: number;
  status: string;
  missing: string[];
  next_action: string | null;
  deliverables: Result[];
  receipts: number[];
  cancellation: string | null;
};
type Inspection = { version: number; unresolved: string[]; original_text: string };
export type Action =
  | { kind: "link"; id: number; suggestion: Suggestion }
  | { kind: "capture" }
  | { kind: "resolve"; id: number; suggestion?: Suggestion; attach?: number }
  | { kind: "review"; request: Request; result: Result; proof?: Submission }
  | { kind: "history"; id: number };
type Owner = { open: (action: Action) => void };
export const OwnerContext = createContext<Owner | null>(null);
export function OwnerButton({ action, children }: { action: Action; children: ReactNode }) {
  const owner = useContext(OwnerContext);
  return (
    owner && (
      <Button variant="outline" size="sm" onClick={() => owner.open(action)}>
        {children}
      </Button>
    )
  );
}

export async function api<T>(key: string, path: string, input?: object): Promise<T> {
  const response = await fetch("./api/" + path, {
    method: input ? "POST" : "GET",
    headers: { Authorization: "Bearer " + key, "Content-Type": "application/json" },
    body: input && JSON.stringify(input),
    cache: "no-store",
    redirect: "error",
  });
  if (!response.ok)
    throw Error(
      response.status === 401
        ? "Owner key required"
        : response.status === 409
          ? "Check the exact passage and current revision. Reopen the message if it changed."
          : "Unable to complete the request. Check the monitor and reload.",
    );
  return response.json();
}

export type Editor = { action: Action; detail?: Inspection; id: string };
export async function editor(key: string, action: Action): Promise<Editor> {
  const detail = "id" in action ? await api<Inspection>(key, "inspect", { id: action.id }) : undefined;
  return { action, detail, id: crypto.randomUUID() };
}
const field = "block w-full rounded-lg border bg-background px-3 py-2 text-sm";
const lines = (s: string) =>
  s
    .split("\n")
    .map((l) => l.trim())
    .filter(Boolean);

export function OwnerDialog({
  edit,
  project,
  requests,
  save,
  close,
}: {
  edit: Editor;
  project?: string;
  requests: Request[];
  save: (body: object) => Promise<void>;
  close: () => void;
}) {
  const { action, detail, id } = edit;
  const suggestion = action.kind === "resolve" ? action.suggestion : undefined;
  const attach = action.kind === "resolve" ? action.attach : undefined;
  const [choice, setChoice] = useState(action.kind === "review" ? "accept" : attach ? "amend" : "new");
  const [requestId, setRequestId] = useState(attach ?? 0);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const request = requests.find((r) => r.id === requestId);
  const submit = async (form: FormData) => {
    const read = (key: string) => String(form.get(key) ?? "").trim();
    const passage = read("passage");
    const reason = read("reason");
    const title = read("title");
    const deliverables = lines(read("outcomes"));
    const part =
      choice === "no_work"
        ? { kind: choice, passage, reason }
        : choice === "amend"
          ? { kind: choice, passage, request: requestId, base_revision: request?.revision, deliverables }
          : { kind: choice, passage, title, deliverables };
    const body =
      action.kind === "link"
        ? { id: action.id, key: action.suggestion.key, revision: action.suggestion.revision }
        : action.kind === "resolve"
          ? { receipt: action.id, expected_version: detail?.version, change_id: id, parts: [part] }
          : action.kind === "review"
            ? {
                request: action.request.id,
                revision: action.request.revision,
                kind: choice,
                ...(choice !== "cancel" && { deliverable: action.result.name }),
                ...(choice === "accept" && {
                  criteria: action.result.criteria,
                  ...(action.proof && {
                    submission: { attempt: action.proof.attempt, generation: action.proof.generation },
                  }),
                  sha256: read("digest"),
                  environment: read("environment"),
                }),
                ...(["waive", "cancel"].includes(choice) && { reason }),
              }
            : { id, text: read("text") };
    setBusy(true);
    try {
      await save(body);
    } catch (e) {
      setError(e instanceof Error ? e.message : "Save failed");
      setBusy(false);
    }
  };
  return (
    <Dialog
      open
      onOpenChange={(open) => {
        if (!open && !busy) close();
      }}
    >
      <DialogContent className="max-h-[90dvh] overflow-y-auto sm:max-w-lg">
        <DialogHeader>
          <DialogTitle>
            {action.kind === "capture"
              ? "Capture a message"
              : action.kind === "review"
                ? action.result.name
                : "Message #" + action.id}
          </DialogTitle>
          <DialogDescription>
            {project && <span className="block font-medium text-foreground">{project}</span>}
            {action.kind === "capture"
              ? "Save to Messages for review. No worker will start."
              : action.kind === "review"
                ? action.request.title + " · revision " + action.request.revision
                : action.kind === "link"
                  ? "Link the full message to “" +
                    action.suggestion.title +
                    "” as a follow-up. It will remain pending for owner review."
                  : action.kind === "history"
                    ? "Original wording"
                    : "Use the exact words you want to resolve. Other passages stay pending."}
          </DialogDescription>
        </DialogHeader>
        {detail && (
          <blockquote className="max-h-44 overflow-auto whitespace-pre-wrap rounded-lg bg-muted/60 p-3 text-[13px] [overflow-wrap:anywhere]">
            {detail.original_text}
          </blockquote>
        )}
        {action.kind !== "history" && (
          <form
            className="grid gap-4 text-[13px]"
            onSubmit={(e) => {
              e.preventDefault();
              void submit(new FormData(e.currentTarget));
            }}
          >
            {action.kind === "capture" && (
              <textarea name="text" aria-label="New message" className={field} rows={5} required maxLength={16000} />
            )}
            {action.kind === "resolve" && (
              <>
                <select
                  aria-label="Disposition"
                  className={field}
                  value={choice}
                  onChange={(e) => setChoice(e.target.value)}
                >
                  <option value="new">Create a request</option>
                  <option value="amend">Amend a request</option>
                  <option value="no_work">No work needed</option>
                </select>
                <label>
                  Passage
                  <textarea
                    name="passage"
                    className={field}
                    required
                    rows={3}
                    defaultValue={
                      suggestion?.evidence.find((e) => e.receipt === action.id)?.quote ?? detail?.unresolved[0]
                    }
                  />
                </label>
                {choice === "new" && (
                  <label>
                    Request title
                    <Input required name="title" defaultValue={suggestion?.title} />
                  </label>
                )}
                {choice === "amend" && (
                  <label>
                    Request
                    <select
                      className={field}
                      required
                      value={requestId || ""}
                      onChange={(e) => setRequestId(+e.target.value)}
                    >
                      <option value="">Choose a request</option>
                      {requests
                        .filter((r) => r.status !== "cancelled")
                        .map((r) => (
                          <option key={r.id} value={r.id}>
                            #{r.id} {r.title} · v{r.revision}
                          </option>
                        ))}
                    </select>
                  </label>
                )}
                {choice !== "no_work" && (
                  <label>
                    All required results, one per line
                    <textarea
                      key={choice + requestId}
                      required
                      className={field}
                      rows={4}
                      name="outcomes"
                      defaultValue={(choice === "amend"
                        ? request?.deliverables.map((d) => d.name)
                        : suggestion?.outcomes
                      )?.join("\n")}
                    />
                  </label>
                )}
              </>
            )}
            {action.kind === "review" && (
              <>
                <select
                  aria-label="Review action"
                  className={field}
                  value={choice}
                  onChange={(e) => setChoice(e.target.value)}
                >
                  <option value="accept">Accept evidence</option>
                  <option value="waive">Waive this result</option>
                  <option value="withdraw">Withdraw waiver</option>
                  <option value="cancel">Cancel entire request</option>
                </select>
                {choice === "accept" && (
                  <>
                    {action.proof && (
                      <div className="space-y-1 rounded-md bg-muted p-3 text-[13px] [overflow-wrap:anywhere]">
                        <p>
                          {action.proof.environment} · Attempt {action.proof.attempt}
                        </p>
                        <p>{action.proof.text}</p>
                        <p>Reported SHA-256 · {action.proof.sha256}</p>
                      </div>
                    )}
                    <p>
                      Verify the artifact and criteria first. Coord records your decision and the digest you supply.
                    </p>
                    {action.result.criteria.map((c) => (
                      <p key={c}>{c}</p>
                    ))}
                    <label>
                      Artifact SHA-256
                      <Input required name="digest" pattern="[a-f0-9]{64}" />
                    </label>
                    <label>
                      Environment
                      <Input required name="environment" />
                    </label>
                  </>
                )}
              </>
            )}
            {["waive", "cancel", "no_work"].includes(choice) && (
              <label>
                Reason
                <Input name="reason" required />
              </label>
            )}
            {action.kind !== "capture" && (
              <label className="flex items-start gap-2">
                <input type="checkbox" required key={choice + requestId} className="mt-0.5" />
                {choice === "cancel"
                  ? "Cancel this entire request and preserve outstanding results."
                  : "I reviewed the wording and confirm this change."}
              </label>
            )}
            {error && (
              <p role="alert" className="text-exception-ink">
                {error}
              </p>
            )}
            <Button type="submit" disabled={busy}>
              {busy
                ? "Saving…"
                : action.kind === "capture"
                  ? "Save message"
                  : action.kind === "link"
                    ? "Confirm link"
                    : "Save decision"}
            </Button>
          </form>
        )}
      </DialogContent>
    </Dialog>
  );
}
