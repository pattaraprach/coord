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
