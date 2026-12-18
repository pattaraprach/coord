import { options, type Question, type Tracked } from "./state";

export type Tab = "decide" | "coordinator" | "history";

export type Prep = "No choices yet" | "Parked note" | "Coordinator prep" | "Stalled" | "Coordinator follow-up";

export type Waiting =
  | { kind: "question"; id: string; ref: string; title: string; prep: Prep; detail: string; at: number; q: Question }
  | { kind: "followup"; id: string; ref: string; title: string; prep: Prep; detail: string; at: number; row: Tracked };

export type Decision =
  | { kind: "question"; id: string; q: Question }
  | { kind: "followup"; id: string; q: Question; row: Tracked };

const stageNames: Record<string, string> = {
  recording: "Checking the source",
  recorded: "Answer recorded",
  sending: "Sending to the coordinator",
  sent: "Waiting for the coordinator to acknowledge",
  ack: "Acknowledged, work not started",
  progress: "Coordinator working on it",
  proof: "Coordinator update",
};

export const rowId = (row: Tracked) => row.batch + "/" + row.ref;

export const actionable = (q: Question) => q.kind !== "later" && options(q).length > 0;

export const finished = (row: Tracked) => !!row.receiptOnly || ["verified", "conflict"].includes(row.stage);

export const needsOwner = (row: Tracked) =>
  !finished(row) && ((row.stage === "proof" && !row.flag) || row.flag === "Delivery uncertain");

export const parked = (q: Question) => q.kind === "later" || /^P\d+$/i.test(q.ref);

const lastAt = (row: Tracked) => row.history.at(-1)?.at ?? 0;

const updatedAt = (q: Question) => {
  const at = Date.parse(q.updated);
  return Number.isFinite(at) ? at : 0;
};

function prepOf(q: Question): Prep {
  if (parked(q)) return "Parked note";
  if (/\b(info|no action)\b/i.test(q.title)) return "Coordinator prep";
  return "No choices yet";
}

const prepDetail: Record<Prep, string> = {
  "No choices yet": "The coordinator has not prepared options yet.",
  "Parked note": "Parked by the coordinator for later. Nothing to decide now.",
  "Coordinator prep": "Information from the coordinator. No answer needed.",
  Stalled: "",
  "Coordinator follow-up": "",
};

export function triage(questions: Question[], history: Tracked[]) {
  const decide: Decision[] = [
    ...history.filter(needsOwner).map((row): Decision => ({ kind: "followup", id: rowId(row), q: row.question, row })),
    ...questions.filter(actionable).map((q): Decision => ({ kind: "question", id: q.ref, q })),
  ];
  const coordinator: Waiting[] = [
    ...questions
      .filter((q) => !actionable(q))
      .map((q): Waiting => {
        const prep = prepOf(q);
        return { kind: "question", id: q.ref, ref: q.ref, title: q.title, prep, detail: prepDetail[prep], at: updatedAt(q), q };
      }),
    ...history
      .filter((row) => !finished(row) && !needsOwner(row))
      .map((row): Waiting => ({
        kind: "followup",
        id: rowId(row),
        ref: row.ref,
        title: row.question.title,
        prep: row.flag ? "Stalled" : "Coordinator follow-up",
        detail: row.flag ? row.flag + " · " + (stageNames[row.stage] ?? row.stage) : (stageNames[row.stage] ?? row.stage),
        at: lastAt(row),
        row,
      })),
  ].sort((a, b) => b.at - a.at);
  const past = history.filter(finished);
  return { decide, coordinator, past };
}

export function outcome(row: Tracked) {
  if (row.stage === "conflict") return "Changed";
  if (row.reviewOutcome) return row.reviewOutcome.reference === row.ref ? "Merged" : "Replaced";
  if (row.receiptOnly) return row.choice === "change" ? "Changes requested" : "Approved";
  if (row.stage === "verified") return "Resolved";
  return "Answered";
}

export const answeredAt = (row: Tracked) => row.history[0]?.at ?? 0;
export const updatedOf = lastAt;
