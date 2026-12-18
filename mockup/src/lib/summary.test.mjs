import assert from "node:assert/strict";
import test from "node:test";
import {
  buildMonthGrid,
  editionToMarkdown,
  findCatchUpEdition,
  formatDateDisplay,
  formatDateShort,
  formatMonthLabel,
  formatReadTimestamp,
  isArchiveDate,
  monthKeyFromDate,
  nextScheduledBangkokSlot,
  openDecisionCount,
  reconcileBriefingDecisions,
  reconcileBriefingProduction,
  selectSlotForDay,
  shiftMonth,
} from "./summary.ts";

const baseEdition = {
  schema_version: "coord.owner_summary.v1",
  edition_id: "2026-12-18-0600",
  project: "royalsilkholidays/rsh-erp",
  date: "2026-12-18",
  date_display: "Fri, 18 Dec 2026",
  date_short: "Fri 18 Dec",
  slot: "06:00",
  slot_display: "06:00 AM",
  edition_kind: "morning",
  title: "Morning Briefing",
  subtitle: "Overnight report · while you slept",
  window: {
    from: "2026-12-17T21:00:00+07:00",
    to: "2026-12-18T06:00:00+07:00",
    label: "Since yesterday 21:00 BKK",
  },
  published_at: "2026-12-18T06:01:14+07:00",
  published_display: "06:01 BKK",
  next_slot: { slot: "12:00", label: "Midday Pulse", countdown_label: "12:00 BKK" },
  headline: {
    takeaway: "0.26.3 shipped cleanly overnight.",
    kpis: {
      live_prod: { value: "0.26.3", note: "8e4c2a1 · healthy" },
      merged_since_last: { value: "+3", note: "Queued for 0.26.4" },
      needs_ok: { value: 1, note: "1 gates 0.26.4 cut" },
      at_risk: { value: 1, note: "1 held" },
    },
  },
  release_pulse: {
    live_version: "0.26.3",
    live_commit: "8e4c2a1",
    next_version: "0.26.4",
    candidate_status: "approvals_needed",
    candidate_label: "Approvals needed",
    ready_pr_count: 3,
    summary: "Approving #3010 unlocks 0.26.4.",
  },
  decisions: [
    {
      id: "DEC-3010",
      task_id: "RSH-418",
      pr: 3010,
      question: "Approve Itinerary v5 for 0.26.4?",
      recommendation: "Approve",
      rationale: "All 14 PDF checks passed.",
      impact_if_deferred: "Holds 0.26.4 cut until midday",
    },
  ],
  moved: {
    shipped_to_prod: [
      {
        version: "0.26.3",
        commit: "8e4c2a1",
        time_display: "22:18 BKK",
        summary: "Sell-price speedup.",
        prs: [3004],
      },
    ],
    merged_ready: [
      {
        pr: 3008,
        task_id: "RSH-412",
        category: "Feature",
        title: "Manage Airport Rep roster",
        time_display: "01:42",
      },
    ],
    notable_progress: [
      {
        id: "NP-1",
        pr: 3009,
        badge: "Auto-repaired",
        tone: "progress",
        headline: "Cleared stale cache",
        detail: "All 42 checks passed.",
      },
    ],
  },
  risks: [
    {
      id: "RSK-1",
      status: "held",
      status_label: "Owner hold",
      title: "Transfers picker awaiting locale scope",
      ref: "#3011 · RSH-415",
      impact: "Parked off 0.26.4",
      mitigation: "Branch kept rebased.",
    },
  ],
  next_shift: {
    window_label: "06:00 → 12:00 BKK",
    title: "Morning shift plan",
    items: [
      {
        order: 1,
        mode: "gated",
        gate_ref: "DEC-3010",
        title: "Merge Itinerary v5 (#3010)",
        detail: "Cuts 0.26.4 staging candidate.",
      },
    ],
  },
};

test("formats ISO dates and month labels deterministically", () => {
  assert.equal(formatDateDisplay("2026-12-18"), "Fri, 18 Dec 2026");
  assert.equal(formatDateShort("2026-12-18"), "Fri 18 Dec");
  assert.equal(monthKeyFromDate("2026-12-18"), "2026-12");
  assert.equal(formatMonthLabel("2026-12"), "December 2026");
  assert.equal(shiftMonth("2026-12", 1), "2027-01");
  assert.equal(shiftMonth("2026-01", -1), "2025-12");
});

test("builds Monday-first month calendar grids accurately", () => {
  const grid = buildMonthGrid("2026-04");
  assert.equal(grid.length, 32);
  assert.equal(grid[0].iso, null);
  assert.equal(grid[1].iso, null);
  assert.equal(grid[2].iso, "2026-04-01");
  assert.equal(grid[31].iso, "2026-04-30");
});

test("selects preferred slot, latest published slot, and missed catch-up editions", () => {
  const midday = { ...baseEdition, edition_id: "2026-12-18-1200", slot: "12:00", edition_kind: "midday" };
  const day = {
    editions: [baseEdition, midday],
    slots: {
      "06:00": { status: "published", edition_id: baseEdition.edition_id },
      "12:00": { status: "published", edition_id: midday.edition_id },
      "21:00": { status: "pending" },
    },
  };
  assert.equal(selectSlotForDay(day), "12:00");
  assert.equal(selectSlotForDay(day, "06:00"), "06:00");

  const missedDay = {
    editions: [midday],
    slots: {
      "06:00": { status: "missed", reason: "Host reboot" },
      "12:00": { status: "published", edition_id: midday.edition_id },
    },
  };
  assert.equal(selectSlotForDay(missedDay, "06:00"), "06:00");
  assert.equal(findCatchUpEdition(missedDay.editions, "06:00")?.edition_id, midday.edition_id);
});

test("evaluates archive state, open decisions, read timestamps, and next Bangkok slot", () => {
  assert.equal(isArchiveDate("2026-12-17", "2026-12-18"), true);
  assert.equal(isArchiveDate("2026-12-18", "2026-12-18"), false);
  assert.equal(openDecisionCount(baseEdition, false), 1);
  assert.equal(openDecisionCount(baseEdition, true), 0);
  assert.equal(formatReadTimestamp(Date.parse("2026-12-18T02:15:00Z") / 1000), "09:15 BKK");
  assert.equal(nextScheduledBangkokSlot(Date.parse("2026-12-18T02:00:00Z")).slot, "12:00");
  assert.equal(nextScheduledBangkokSlot(Date.parse("2026-12-18T15:00:00Z")).slot, "06:00");
});

test("exports structured Markdown digest matching executive layout", () => {
  const md = editionToMarkdown(baseEdition, "RSH ERP");
  assert.match(md, /^# RSH ERP — Morning Briefing \(06:00 BKK · Fri, 18 Dec 2026\)/);
  assert.match(md, /> 0\.26\.3 shipped cleanly overnight\./);
  assert.match(md, /## Decisions[\s\S]*Approve Itinerary v5 for 0\.26\.4\?/);
  assert.match(md, /Shipped v0\.26\.3/);
  assert.match(md, /Merged #3008/);
  assert.match(md, /## Morning shift plan/);
});

const middayDecisions = [
  {
    id: "T1218M.9",
    task_id: "W1577",
    pr: 3184,
    question: "Ship booking voucher S1–S3 layout fixes now?",
    recommendation: "Ship S1–S3 now",
    rationale: "S1–S3 passed all visual checks.",
    impact_if_deferred: "Delays voucher fix",
  },
  {
    id: "T1218M.10",
    task_id: "W1452",
    pr: 3189,
    question: "Approve automated supplier credit-note reconciliation?",
    recommendation: "Approve",
    rationale: "Dry-run matched 100% of invoices.",
    impact_if_deferred: "Keeps manual reconciliation",
  },
  {
    id: "T1218M.11",
    task_id: "W1453",
    pr: 3192,
    question: "Roll out unified guest name formatting everywhere?",
    recommendation: "Everywhere",
    rationale: "Matches vouchers and manifests.",
    impact_if_deferred: "Names stay inconsistent",
  },
];

test("reconciles all 3 midday decisions against live history with clean labels and zero open", () => {
  const reconciled = reconcileBriefingDecisions(middayDecisions, {
    checked: true,
    open: [],
    queuedRefs: [],
    history: [
      {
        ref: " t1218m.9 ",
        stage: "ack",
        choice: "s1-s3",
        note: "",
        question: {
          ref: "T1218M.9",
          title: "Ship booking voucher S1–S3?",
          kind: "q",
          choices: [
            ["s1-s3", "Ship S1–S3 now"],
            ["wait", "Wait for S4"],
          ],
          refs: ["W1577"],
        },
      },
      {
        ref: "T1218M.10",
        stage: "verified",
        choice: "approve",
        note: "",
        question: {
          ref: "T1218M.10",
          title: "Approve credit-note reconciliation?",
          kind: "q",
          choices: [
            ["approve", "Approve"],
            ["hold", "Hold"],
          ],
          refs: ["W1452"],
        },
      },
      {
        ref: "OTHER-REF",
        stage: "sent",
        choice: "everywhere",
        note: "",
        question: {
          ref: "OTHER-REF",
          title: "Guest name formatting",
          kind: "q",
          choices: [
            ["everywhere", "Everywhere"],
            ["vouchers", "Vouchers only"],
          ],
          refs: [" w1453 "],
        },
      },
    ],
  });

  assert.equal(reconciled.liveOpenCount, 0);
  assert.equal(reconciled.answeredCount, 3);
  assert.equal(reconciled.closedCount, 0);
  assert.equal(reconciled.extraOpenCount, 0);
  assert.deepEqual(
    reconciled.items.map((item) => ({
      id: item.decision.id,
      status: item.liveStatus,
      answer: item.answerLabel,
      stage: item.stageLabel,
    })),
    [
      { id: "T1218M.9", status: "answered", answer: "Ship S1–S3 now", stage: "Acknowledged" },
      { id: "T1218M.10", status: "answered", answer: "Approve", stage: "Verified" },
      { id: "T1218M.11", status: "answered", answer: "Everywhere", stage: "Sent" },
    ],
  );
});

test("reconciles partial answered, open, queued draft, coordinator-prep, conflict, and closed decisions", () => {
  const decisions = [
    ...middayDecisions,
    {
      id: "T1218M.3",
      task_id: "W1401",
      pr: 3110,
      question: "Keep overnight retry backoff at 30s?",
      recommendation: "Keep 30s",
      rationale: "Superseded before midday.",
      impact_if_deferred: "No impact",
    },
    {
      id: "T1218M.4",
      task_id: "W1402",
      pr: 3112,
      question: "Waiting on coordinator options",
      recommendation: "Wait",
      rationale: "Coordinator still drafting options.",
      impact_if_deferred: "None",
    },
  ];

  const reconciled = reconcileBriefingDecisions(decisions, {
    checked: true,
    queuedRefs: ["t1218m.10"],
    open: [
      {
        ref: "T1218M.9",
        title: "Ship S1–S3?",
        kind: "q",
        choices: [["s1-s3", "Ship S1–S3 now"]],
        refs: ["W1577"],
      },
      {
        ref: "T1218M.10",
        title: "Approve credit-note reconciliation?",
        kind: "q",
        choices: [["approve", "Approve"]],
        refs: ["W1452"],
      },
      {
        ref: "T1218M.4",
        title: "Waiting on coordinator options",
        kind: "q",
        choices: [],
        refs: ["W1402"],
      },
    ],
    history: [
      // Conflict row must be ignored so T1218M.9 stays open
      {
        ref: "T1218M.9",
        stage: "conflict",
        choice: "s1-s3",
        question: {
          ref: "T1218M.9",
          title: "Ship S1–S3?",
          kind: "q",
          choices: [["s1-s3", "Ship S1–S3 now"]],
          refs: ["W1577"],
        },
      },
      {
        ref: "T1218M.11",
        stage: "sending",
        choice: "everywhere",
        question: {
          ref: "T1218M.11",
          title: "Guest name formatting",
          kind: "q",
          choices: [["everywhere", "Everywhere"]],
          refs: ["W1453"],
        },
      },
    ],
  });

  const byId = Object.fromEntries(reconciled.items.map((item) => [item.decision.id, item]));
  assert.equal(byId["T1218M.9"].liveStatus, "open");
  assert.equal(byId["T1218M.9"].targetRef, "T1218M.9");
  assert.equal(byId["T1218M.9"].actionable, true);
  assert.equal(byId["T1218M.9"].waitingOnCoordinator, false);

  assert.equal(byId["T1218M.10"].liveStatus, "queued");
  assert.equal(byId["T1218M.10"].targetRef, "T1218M.10");

  assert.equal(byId["T1218M.11"].liveStatus, "answered");
  assert.equal(byId["T1218M.11"].answerLabel, "Everywhere");
  assert.equal(byId["T1218M.11"].stageLabel, "Sending");

  assert.equal(byId["T1218M.3"].liveStatus, "closed");

  assert.equal(byId["T1218M.4"].liveStatus, "open");
  assert.equal(byId["T1218M.4"].actionable, false);
  assert.equal(byId["T1218M.4"].waitingOnCoordinator, true);
  assert.equal(byId["T1218M.4"].targetRef, "T1218M.4");

  assert.equal(reconciled.liveOpenCount, 3); // 2 open + 1 queued
  assert.equal(reconciled.queuedCount, 1);
  assert.equal(reconciled.answeredCount, 1);
  assert.equal(reconciled.closedCount, 1);
});

test("formats manual and custom replies cleanly with note preview", () => {
  const reconciled = reconcileBriefingDecisions(middayDecisions.slice(0, 2), {
    checked: true,
    open: [],
    queuedRefs: [],
    history: [
      {
        ref: "T1218M.9",
        stage: "recorded",
        choice: "manual",
        note: "Hold until Monday",
        question: {
          ref: "T1218M.9",
          title: "Ship S1–S3?",
          kind: "q",
          choices: [["s1-s3", "Ship S1–S3 now"]],
          refs: ["W1577"],
        },
      },
      {
        ref: "T1218M.10",
        stage: "ack",
        choice: "custom",
        note: "   ",
        question: {
          ref: "T1218M.10",
          title: "Approve credit-note reconciliation?",
          kind: "q",
          choices: [["approve", "Approve"]],
          refs: ["W1452"],
        },
      },
    ],
  });

  assert.equal(reconciled.items[0].liveStatus, "answered");
  assert.equal(reconciled.items[0].answerLabel, "Manual reply · Hold until Monday");
  assert.equal(reconciled.items[0].stageLabel, "Recorded");

  assert.equal(reconciled.items[1].liveStatus, "answered");
  assert.equal(reconciled.items[1].answerLabel, "Manual reply");
  assert.equal(reconciled.items[1].stageLabel, "Acknowledged");
});

test("detects extraOpenDecisions opened after publish and respects unchecked/static fallbacks", () => {
  const live = {
    checked: true,
    queuedRefs: [],
    history: [],
    open: [
      {
        ref: "T1218M.9",
        title: "Already listed",
        kind: "q",
        choices: [["s1-s3", "Ship S1–S3 now"]],
        refs: ["W1577"],
      },
      {
        ref: "T1218M.12",
        title: "Enable PDF watermark on draft itineraries?",
        kind: "q",
        choices: [
          ["yes", "Yes"],
          ["no", "No"],
        ],
        refs: ["W1600"],
      },
      {
        ref: "L9",
        title: "Visual check on voucher header",
        kind: "look",
        choices: [],
        refs: ["W1601"],
      },
      {
        ref: "P4",
        title: "Parked idea for next quarter",
        kind: "later",
        choices: [["ok", "OK"]],
        refs: ["W1602"],
      },
      {
        ref: "T1218M.13",
        title: "Coordinator prep without choices",
        kind: "q",
        choices: [],
        refs: ["W1603"],
      },
    ],
  };

  const latest = reconcileBriefingDecisions(middayDecisions.slice(0, 1), live, {
    includeExtraOpen: true,
  });
  assert.deepEqual(
    latest.extraOpenDecisions.map((q) => q.ref),
    ["T1218M.12", "L9"],
  );
  assert.equal(latest.extraOpenCount, 2);

  const earlier = reconcileBriefingDecisions(middayDecisions.slice(0, 1), live, {
    includeExtraOpen: false,
  });
  assert.equal(earlier.extraOpenCount, 0);

  const unchecked = reconcileBriefingDecisions(
    [
      middayDecisions[0],
      { ...middayDecisions[1], resolved: true },
      { ...middayDecisions[2], resolution: { status: "held", label: "Held until Monday" } },
    ],
    { checked: false, open: [], history: [], queuedRefs: [] },
  );
  assert.equal(unchecked.items[0].liveStatus, "open");
  assert.equal(unchecked.items[1].liveStatus, "answered");
  assert.equal(unchecked.items[1].answerLabel, "Resolved");
  assert.equal(unchecked.items[2].liveStatus, "answered");
  assert.equal(unchecked.items[2].answerLabel, "Held until Monday");
  assert.equal(unchecked.liveOpenCount, 1);
  assert.equal(unchecked.extraOpenCount, 0);
});

test("excludes parked P* questions even if kind is q and choices are present", () => {
  const reconciled = reconcileBriefingDecisions([], {
    checked: true,
    queuedRefs: [],
    history: [],
    open: [
      {
        ref: "P12",
        title: "Parked idea mistakenly tagged kind q",
        kind: "q",
        choices: [["ok", "OK"]],
        refs: ["W1700"],
      },
      {
        ref: "T1218M.20",
        title: "Real actionable decision",
        kind: "q",
        choices: [["go", "Go"]],
        refs: ["W1701"],
      },
    ],
  });
  assert.deepEqual(
    reconciled.extraOpenDecisions.map((q) => q.ref),
    ["T1218M.20"],
  );
  assert.equal(reconciled.extraOpenCount, 1);
});

test("reconciles frozen live_prod KPI and markdown export against live briefing.production", () => {
  const live = {
    production: { version: "0.26.5", sha: "deadbeef1234", at: "2026-12-18T11:00:00Z" },
    tasks: [],
  };
  const prod = reconcileBriefingProduction(baseEdition, live);
  assert.equal(prod.liveVersion, "0.26.5");
  assert.equal(prod.liveCommit, "deadbee");
  assert.equal(prod.nextVersion, "0.26.6");
  assert.equal(prod.reconciled, true);
  assert.match(prod.liveNote, /deadbee.*was 0\.26\.3 at 06:00/);

  const md = editionToMarkdown(baseEdition, "RSH ERP", undefined, prod);
  assert.match(md, /- \*\*Live in prod:\*\* 0\.26\.5 \(deadbee/);
});
