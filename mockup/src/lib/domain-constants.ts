export const TERMINAL_TASK_STATES = ["live", "done", "merged", "dropped", "parked"] as const;
export type TerminalTaskState = (typeof TERMINAL_TASK_STATES)[number];

const TERMINAL_TASK_STATE_SET: ReadonlySet<string> = new Set(TERMINAL_TASK_STATES);

export function normalizeTaskState(state: string | null | undefined): string {
  const lower = (state ?? "").trim().toLowerCase();
  return lower === "active" ? "building" : lower;
}

export function isTerminalTaskState(state: string | null | undefined): boolean {
  return TERMINAL_TASK_STATE_SET.has(normalizeTaskState(state).toLowerCase());
}

export const FAILED_CI_CONCLUSIONS = [
  "failure",
  "timed_out",
  "cancelled",
  "action_required",
  "startup_failure",
] as const;
export type FailedCiConclusion = (typeof FAILED_CI_CONCLUSIONS)[number];

const FAILED_CI_CONCLUSION_SET: ReadonlySet<string> = new Set(FAILED_CI_CONCLUSIONS);

export function isCiFailed(conclusion: string | null | undefined): boolean {
  return FAILED_CI_CONCLUSION_SET.has((conclusion ?? "").trim().toLowerCase());
}

export type QuestionLike = {
  ref?: string | null;
  kind?: string | null;
  choices?: readonly (readonly [string, string])[];
};

export const LOOK_QUESTION_OPTIONS: readonly (readonly [string, string])[] = [
  ["ok", "Looks good"],
  ["change", "Request changes"],
] as const;

export const MANUAL_CHOICE_KEY = "manual" as const;

export function isManualChoiceKey(key: string | null | undefined): boolean {
  const k = (key ?? "").trim().toLowerCase();
  return k === MANUAL_CHOICE_KEY || k === "custom";
}

export function questionOptions(question: QuestionLike | undefined): readonly (readonly [string, string])[] {
  if (!question) return [];
  if ((question.kind ?? "").trim().toLowerCase() === "look") return LOOK_QUESTION_OPTIONS;
  return question.choices ?? [];
}

export function isParkedQuestion(question: Pick<QuestionLike, "ref" | "kind">): boolean {
  const kind = (question.kind ?? "").trim().toLowerCase();
  return kind === "later" || /^P\d+$/i.test((question.ref ?? "").trim());
}

export function isActionableQuestion(question: QuestionLike): boolean {
  return !isParkedQuestion(question) && questionOptions(question).length > 0;
}
