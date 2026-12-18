import assert from "node:assert/strict";
import test from "node:test";
import { expandRefs, selectFiles, taskScope } from "./inventory.ts";

const makeTask = (overrides = {}) => ({
  id: "W1577",
  title: "ERP-214 Handling fee restyle on booking page",
  next: "Review mockup",
  who: "alice",
  waits: "",
  state: "in-progress",
  quiet: false,
  prs: [{ n: 3025, state: "open", rawState: "open", live: "", branch: "feat/fee", base: "main" }],
  issues: [{ identifier: "ERP-214", url: "https://example.test/ERP-214" }],
  touched: "2026-12-18T00:00:00Z",
  eta: "",
  ...overrides,
});

const makeItem = (overrides = {}) => ({
  id: "id-default",
  path: "reports/handling-fee-restyle/mockup/Main.dc.html",
  kind: "html",
  title: "Main.dc",
  group: "handling fee restyle",
  refs: [],
  approved: false,
  updated: 1_700_000_000_000,
  ...overrides,
});

const tasks = [
  makeTask({
    id: "W1530",
    title: "Transfer supplier selection cleanup",
    prs: [{ n: 3008, state: "open", rawState: "open", live: "", branch: "feat/transfer", base: "main" }],
    issues: [{ identifier: "ERP-168", url: "https://example.test/ERP-168" }],
  }),
  makeTask({
    id: "W1577",
    title: "ERP-214 Handling fee restyle on booking line",
    prs: [{ n: 3025, state: "open", rawState: "open", live: "", branch: "feat/fee", base: "main" }],
    issues: [{ identifier: "ERP-214", url: "https://example.test/ERP-214" }],
  }),
  makeTask({
    id: "W1602",
    title: "FX cleanup for supplier rule view",
    prs: [{ n: 3040, state: "open", rawState: "open", live: "", branch: "feat/fx", base: "main" }],
    issues: [],
  }),
  makeTask({
    id: "W1610",
    title: "Billed by drawer alignment on mobile",
    prs: [],
    issues: [],
  }),
  makeTask({
    id: "W1699",
    title: "Fix button color on empty modal",
    prs: [],
    issues: [],
  }),
];

const references = {
  W1530: ["#3008", "ERP-168"],
  "#3008": ["ERP-168", "W1530"],
  "ERP-168": ["#3008", "W1530"],
  W1577: ["#3025", "ERP-214", "T1218M.9"],
  "#3025": ["ERP-214", "T1218M.9", "W1577"],
  "ERP-214": ["#3025", "T1218M.9", "W1577"],
};

const items = [
  makeItem({
    id: "file-transfer",
    path: "reports/transfer-supplier/mockup.html",
    title: "mockup",
    group: "transfer supplier",
    refs: ["#3008"],
    updated: 1_700_000_005_000,
  }),
  makeItem({
    id: "file-handling-fee",
    path: "reports/handling-fee-restyle/mockup/Main.dc.html",
    title: "Main.dc",
    group: "handling fee restyle",
    refs: [],
    updated: 1_700_000_004_000,
  }),
  makeItem({
    id: "file-handling-missing",
    path: "reports/legacy/mac-only-handling.png",
    kind: "image",
    title: "mac only handling",
    group: "legacy",
    refs: ["W1577"],
    missing: true,
    updated: 0,
  }),
  makeItem({
    id: "file-fx",
    path: "reports/fx-cleanup-mockup/FxRule.dc.html",
    title: "FxRule.dc",
    group: "fx cleanup mockup",
    refs: [],
    updated: 1_700_000_003_000,
  }),
  makeItem({
    id: "file-billed-by",
    path: "reports/billed-by-mockup/mobile-panel.png",
    kind: "image",
    title: "mobile panel",
    group: "billed by mockup",
    refs: [],
    updated: 1_700_000_002_000,
  }),
];

test("taskScope collects task id first followed by PRs and issue keys", () => {
  const scope = taskScope(tasks[1]);
  assert.equal(scope, "W1577 #3025 ERP-214");
});

test("exact ref match resolves W1530 -> #3008 via catalog.references", () => {
  const refs = expandRefs(["W1530"], references, tasks);
  const res = selectFiles(items, tasks, "", "Available", "W1530", refs, references);
  assert.equal(res.matchMode, "exact");
  assert.deepEqual(
    res.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-transfer"],
  );
  assert.equal(res.groups[0].task?.id, "W1530");
});

test("direct search finds files by task ID, PR number, issue key, and plain keywords", () => {
  const byTask = selectFiles(items, tasks, "W1530", "Available", "", new Set(), references);
  assert.deepEqual(
    byTask.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-transfer"],
  );

  const byPrHash = selectFiles(items, tasks, "#3008", "Available", "", new Set(), references);
  assert.deepEqual(
    byPrHash.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-transfer"],
  );

  const byBarePr = selectFiles(items, tasks, "3008", "Available", "", new Set(), references);
  assert.deepEqual(
    byBarePr.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-transfer"],
  );

  const byIssue = selectFiles(items, tasks, "ERP-168", "Available", "", new Set(), references);
  assert.deepEqual(
    byIssue.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-transfer"],
  );

  const byHandlingFee = selectFiles(items, tasks, "handling fee", "Available", "", new Set(), references);
  assert.deepEqual(
    byHandlingFee.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-handling-fee"],
  );

  const byFx = selectFiles(items, tasks, "fx rule", "Available", "", new Set(), references);
  assert.deepEqual(
    byFx.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-fx"],
  );

  const byBilledBy = selectFiles(items, tasks, "billed by", "Available", "", new Set(), references);
  assert.deepEqual(
    byBilledBy.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-billed-by"],
  );

  // Typing W1577 directly also resolves to the related handling-fee mockup when no exact available ref exists
  const byTaskFallback = selectFiles(items, tasks, "W1577", "Available", "", new Set(), references);
  assert.equal(byTaskFallback.matchMode, "related");
  assert.deepEqual(
    byTaskFallback.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-handling-fee"],
  );
});

test("smart keyword fallback matches related files when 0 available exact refs exist and avoids false positives", () => {
  // W1577 only has a missing legacy ref on disk -> fallback finds reports/handling-fee-restyle/mockup/Main.dc.html
  const handlingScope = taskScope(tasks[1]);
  const handling = selectFiles(
    items,
    tasks,
    "",
    "Available",
    handlingScope,
    expandRefs(handlingScope.split(" "), references, tasks),
    references,
  );
  assert.equal(handling.matchMode, "related");
  assert.deepEqual(
    handling.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-handling-fee"],
  );
  assert.ok(
    handling.matchedTerms.includes("handling fee"),
    `expected 'handling fee' in ${JSON.stringify(handling.matchedTerms)}`,
  );

  // W1602 ("FX cleanup...") matches reports/fx-cleanup-mockup/FxRule.dc.html only
  const fx = selectFiles(items, tasks, "", "Available", "W1602", expandRefs(["W1602"], references, tasks), references);
  assert.equal(fx.matchMode, "related");
  assert.deepEqual(
    fx.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-fx"],
  );

  // W1610 ("Billed by...") matches reports/billed-by-mockup/mobile-panel.png only
  const billed = selectFiles(
    items,
    tasks,
    "",
    "Available",
    "W1610",
    expandRefs(["W1610"], references, tasks),
    references,
  );
  assert.equal(billed.matchMode, "related");
  assert.deepEqual(
    billed.groups.flatMap((g) => g.files.map((f) => f.id)),
    ["file-billed-by"],
  );

  // W1699 ("Fix button color on empty modal") has only generic stop words -> must NOT false-match anything
  const unrelated = selectFiles(
    items,
    tasks,
    "",
    "Available",
    "W1699",
    expandRefs(["W1699"], references, tasks),
    references,
  );
  assert.equal(unrelated.matchMode, "none");
  assert.deepEqual(unrelated.groups, []);
});
