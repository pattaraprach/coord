import assert from "node:assert/strict";
import test from "node:test";
import {
  FAILED_CI_CONCLUSIONS,
  TERMINAL_TASK_STATES,
  isActionableQuestion,
  isCiFailed,
  isManualChoiceKey,
  isParkedQuestion,
  isTerminalTaskState,
  normalizeTaskState,
  questionOptions,
} from "./domain-constants.ts";
import { failed, nextAction } from "./releases.ts";

test("TERMINAL_TASK_STATES and isTerminalTaskState include parked and normalize casing", () => {
  assert.deepEqual([...TERMINAL_TASK_STATES], ["live", "done", "merged", "dropped", "parked"]);
  for (const state of ["live", "done", "merged", "dropped", "parked", " PARKED ", "Live"]) {
    assert.equal(isTerminalTaskState(state), true, `expected ${state} to be terminal`);
  }
  for (const state of ["building", "active", "review", "waiting", "waiting-owner", "planned", "", null, undefined]) {
    assert.equal(isTerminalTaskState(state), false, `expected ${String(state)} to be non-terminal`);
  }
});

test("normalizeTaskState maps active to building while preserving canonical states", () => {
  assert.equal(normalizeTaskState("active"), "building");
  assert.equal(normalizeTaskState(" ACTIVE "), "building");
  assert.equal(normalizeTaskState("Active"), "building");
  assert.equal(normalizeTaskState("DONE"), "done");
  assert.equal(normalizeTaskState("  Waiting-Owner "), "waiting-owner");
  assert.equal(normalizeTaskState("building"), "building");
  assert.equal(normalizeTaskState("waiting-owner"), "waiting-owner");
  assert.equal(normalizeTaskState(null), "");
});

test("FAILED_CI_CONCLUSIONS and isCiFailed cover all 5 failed CI conclusions including cancelled", () => {
  assert.deepEqual([...FAILED_CI_CONCLUSIONS], [
    "failure",
    "timed_out",
    "cancelled",
    "action_required",
    "startup_failure",
  ]);
  for (const conclusion of FAILED_CI_CONCLUSIONS) {
    assert.equal(isCiFailed(conclusion), true);
    assert.equal(isCiFailed(conclusion.toUpperCase()), true);
  }
  for (const conclusion of ["success", "in_progress", "queued", "skipped", "neutral", "", null, undefined]) {
    assert.equal(isCiFailed(conclusion), false);
  }
});

test("releases.ts delegates failed CI and terminal stage checks (including parked) to domain-constants", () => {
  assert.equal(failed({ rawState: "open", checks: "cancelled" }), true);
  assert.equal(failed({ rawState: "open", checks: "startup_failure" }), true);
  assert.equal(failed({ rawState: "merged", checks: "failure" }), false);
  const action = nextAction(
    [],
    [
      { label: "Parked work", state: "parked", prs: [] },
      { label: "Active stage", state: "building", prs: [] },
    ],
  );
  assert.equal(action, "Active stage");
});

test("question helpers treat parked P* and choice-less items as non-actionable and look as actionable", () => {
  assert.equal(isParkedQuestion({ ref: "P4", kind: "q" }), true);
  assert.equal(isParkedQuestion({ ref: "T1.1", kind: "later" }), true);
  assert.equal(isParkedQuestion({ ref: "T1.1", kind: "q" }), false);

  assert.equal(isActionableQuestion({ ref: "P4", kind: "later", choices: [["ok", "OK"]] }), false);
  assert.equal(isActionableQuestion({ ref: "P4", kind: "q", choices: [["ok", "OK"]] }), false);
  assert.equal(isActionableQuestion({ ref: "T1.1", kind: "q", choices: [] }), false);
  assert.equal(isActionableQuestion({ ref: "L1", kind: "look", choices: [] }), true);
  assert.equal(isActionableQuestion({ ref: "T1.2", kind: "q", choices: [["a", "A"]] }), true);

  assert.deepEqual(questionOptions({ kind: "look", choices: [] }), [
    ["ok", "Looks good"],
    ["change", "Request changes"],
  ]);
  assert.equal(isManualChoiceKey("manual"), true);
  assert.equal(isManualChoiceKey("CUSTOM"), true);
  assert.equal(isManualChoiceKey("ok"), false);
});
