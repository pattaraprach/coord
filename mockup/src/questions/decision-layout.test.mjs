import { describe, it } from "node:test";
import assert from "node:assert/strict";
import { decisionLayout, parseInlineNumberedList, reportLine } from "./decision-layout.ts";

describe("decisionLayout — hold classification & text-wall prevention", () => {
  it("keeps a 1,120-char T1218M.18-style single-line body out of holds and extracts 4 structured points", () => {
    const body =
      "Release 0.26.4 is ready to cut from main with four merged changes queued since the last deploy. " +
      "Main's additions: " +
      "(1) PR #3040 fixes hotel voucher currency rounding when multi-leg booking totals cross two tax bands and adds regression coverage for EUR and THB invoices across split reservations; " +
      "(2) PR #3041 (on hold) adds automated supplier rate-sheet sync with fallback caching so stale rows never overwrite active contract prices during nightly imports and logs drift alerts; " +
      "(3) PR #3042 hardens invoice PDF header wrapping across long guest names and multi-currency summary footers without changing any database schema or external webhook payloads; " +
      "(4) PR #3043 clears expired preview session tokens during the nightly reconciliation sweep with audit counters verified after every run (e.g. for T1218M.18 test runs on v0.26.4 staging). " +
      "All four PRs passed staging checks with zero SQL migrations, and QA confirmed no regressions on the booking checkout or voucher export flows. " +
      "Confirm whether we should ship the combined release tonight or hold #3041 for next week's cut while promoting the other three fixes now.";

    assert.equal(body.includes("\n"), false);
    assert.equal(body.length, 1120);

    const result = decisionLayout(body);

    assert.equal(result.holds.length, 0);
    assert.equal(result.report.length, 1);
    assert.equal(result.report[0], body);
    assert.equal(result.isLong, true);
    assert.equal(result.points.length, 4);
    assert.equal(
      result.lead,
      "Release 0.26.4 is ready to cut from main with four merged changes queued since the last deploy. Main's additions:",
    );
    assert.equal(
      result.points[0],
      "PR #3040 fixes hotel voucher currency rounding when multi-leg booking totals cross two tax bands and adds regression coverage for EUR and THB invoices across split reservations",
    );
    assert.equal(
      result.points[1],
      "PR #3041 (on hold) adds automated supplier rate-sheet sync with fallback caching so stale rows never overwrite active contract prices during nightly imports and logs drift alerts",
    );
    assert.equal(
      result.points[2],
      "PR #3042 hardens invoice PDF header wrapping across long guest names and multi-currency summary footers without changing any database schema or external webhook payloads",
    );
    assert.equal(
      result.points[3],
      "PR #3043 clears expired preview session tokens during the nightly reconciliation sweep with audit counters verified after every run (e.g. for T1218M.18 test runs on v0.26.4 staging).",
    );
    for (const point of result.points) {
      assert.equal(point.endsWith(";"), false, `point should not end with semicolon: ${point}`);
    }
    assert.equal(
      result.tail,
      "All four PRs passed staging checks with zero SQL migrations, and QA confirmed no regressions on the booking checkout or voucher export flows. Confirm whether we should ship the combined release tonight or hold #3041 for next week's cut while promoting the other three fixes now.",
    );
  });

  it("classifies a genuine short standalone hold notice into holds", () => {
    const result = decisionLayout("PR #3041 is on hold until you approve.");
    assert.deepEqual(result.holds, ["PR #3041 is on hold until you approve."]);
    assert.deepEqual(result.report, []);
    assert.deepEqual(result.points, []);
    assert.equal(result.lead, undefined);
    assert.equal(result.isLong, false);
  });

  it("enforces the 220-character boundary for standalone hold notices", () => {
    const prefix = "PR #3041 is on hold: ";
    const atLimit = prefix + "a".repeat(220 - prefix.length);
    const overLimit = prefix + "a".repeat(221 - prefix.length);

    assert.equal(atLimit.length, 220);
    assert.equal(overLimit.length, 221);

    const shortResult = decisionLayout(atLimit);
    assert.equal(shortResult.holds.length, 1);
    assert.equal(shortResult.report.length, 0);

    const longResult = decisionLayout(overLimit);
    assert.equal(longResult.holds.length, 0);
    assert.equal(longResult.report.length, 1);
    assert.equal(longResult.lead, overLimit);
  });

  it("keeps long non-numbered prose mentioning '(on hold)' in report so Full details stays available", () => {
    const body =
      "We reviewed the full staging queue across twenty-five merged pull requests and confirmed that #3041 (on hold) is the only item still waiting for supplier credentials. " +
      "Every remaining pull request passed integration tests on the preview environment without database changes, feature-flag toggles, or breaking API adjustments. " +
      "Promoting the clean subset tonight reduces backlog risk before Friday while keeping the pending supplier integration isolated until credentials arrive from the vendor.";

    assert.ok(body.length > 460);
    const result = decisionLayout(body);
    assert.equal(result.holds.length, 0);
    assert.equal(result.report.length, 1);
    assert.equal(result.points.length, 0);
    assert.equal(result.lead, body);
    assert.equal(result.isLong, true);
  });
});

describe("parseInlineNumberedList — pure inline prose parser", () => {
  it("strips trailing semicolons and list conjunctions like '; and' between items", () => {
    const parsed = parseInlineNumberedList(
      "Main's additions: (1) Fix date range sync; (2) Tighten auth cookie scope; and (3) Add smoke tests. Ready for sign-off.",
    );
    assert.deepEqual(parsed, {
      lead: "Main's additions:",
      points: [
        "Fix date range sync",
        "Tighten auth cookie scope",
        "Add smoke tests.",
      ],
      tail: "Ready for sign-off.",
    });
  });

  it("handles period-separated single-sentence items with a concluding tail", () => {
    const parsed = parseInlineNumberedList(
      "Changes: (1) Updated retry backoff. (2) Added timeout badge. (3) Cleaned up stale logs. All staging checks are green.",
    );
    assert.deepEqual(parsed, {
      lead: "Changes:",
      points: [
        "Updated retry backoff.",
        "Added timeout badge.",
        "Cleaned up stale logs.",
      ],
      tail: "All staging checks are green.",
    });
  });

  it("does not split multi-sentence points into a false tail", () => {
    const parsed = parseInlineNumberedList(
      "Options: (1) Ship hotfix tonight. Only PR #3025 is included. (2) Cut full release Friday. Includes all queued PRs.",
    );
    assert.deepEqual(parsed, {
      lead: "Options:",
      points: [
        "Ship hotfix tonight. Only PR #3025 is included.",
        "Cut full release Friday. Includes all queued PRs.",
      ],
      tail: undefined,
    });
  });

  it("ignores single markers, non-sequential markers, and function-call parentheses", () => {
    assert.equal(parseInlineNumberedList("See note (1) for the full release timeline."), null);
    assert.equal(parseInlineNumberedList("Items: (1) First item; (3) Skipped second."), null);
    assert.equal(parseInlineNumberedList("Items: (2) Second; (3) Third."), null);
    assert.equal(parseInlineNumberedList("Calls retry(1) then backoff(2) on failure."), null);
  });

  it("extracts more than 4 sequential points cleanly without dropping items", () => {
    const parsed = parseInlineNumberedList(
      "Queue: (1) Item A; (2) Item B; (3) Item C; (4) Item D; (5) Item E.",
    );
    assert.equal(parsed?.points.length, 5);
    assert.deepEqual(parsed?.points, ["Item A", "Item B", "Item C", "Item D", "Item E."]);
    assert.equal(parsed?.tail, undefined);
  });
});

describe("decisionLayout — short and multi-line regressions", () => {
  it("preserves normal short body behavior", () => {
    const result = decisionLayout("The regular report.");
    assert.equal(result.isLong, false);
    assert.equal(result.prompt, undefined);
    assert.equal(result.example, undefined);
    assert.deepEqual(result.holds, []);
    assert.deepEqual(result.builds, []);
    assert.deepEqual(result.report, ["The regular report."]);
    assert.equal(result.lead, "The regular report.");
    assert.deepEqual(result.points, []);
    assert.equal(result.tail, undefined);
  });

  it("preserves multi-line body separation of report, holds, builds, and prompt", () => {
    const result = decisionLayout(
      [
        "Three examples reviewed.",
        "TEST BUILD (sandbox): use the private preview",
        "On hold until you test.",
        "ONE CHOICE: The document repeats the name: 'Visit Main. Visit Main again.'",
      ].join("\n"),
    );
    assert.equal(result.example, "Visit Main. Visit Main again.");
    assert.equal(result.prompt, "The document repeats the name: 'Visit Main. Visit Main again.'");
    assert.equal(result.isLong, true);
    assert.deepEqual(result.report, ["Three examples reviewed."]);
    assert.deepEqual(result.holds, ["On hold until you test."]);
    assert.deepEqual(result.builds, ["TEST BUILD (sandbox): use the private preview"]);
    assert.equal(result.lead, "Three examples reviewed.");
    assert.deepEqual(result.points, []);
  });

  it("keeps short genuine hold separate when paired with a multi-line numbered summary", () => {
    const result = decisionLayout(
      [
        "Staging checks finished for release 0.26.4.",
        "Included: (1) Voucher rounding fix; (2) Invoice header fix; (3) Session cleanup.",
        "PR #3041 is on hold until you approve.",
        "No schema migrations required.",
      ].join("\n"),
    );
    assert.equal(result.isLong, true);
    assert.deepEqual(result.holds, ["PR #3041 is on hold until you approve."]);
    assert.equal(result.points.length, 3);
    assert.equal(result.lead, "Staging checks finished for release 0.26.4. Included:");
    assert.equal(result.tail, "No schema migrations required.");
    assert.equal(result.report.length, 3);
  });

  it("parses newline-separated numbered lines without mutating report", () => {
    const lines = [
      "Main's additions:",
      "(1) First fix;",
      "(2) Second fix;",
      "(3) Third fix.",
      "Zero migrations.",
    ];
    const result = decisionLayout(lines.join("\n"));
    assert.deepEqual(result.report, lines);
    assert.equal(result.lead, "Main's additions:");
    assert.deepEqual(result.points, ["First fix", "Second fix", "Third fix."]);
    assert.equal(result.tail, "Zero migrations.");
  });

  it("preserves reportLine before/after example parsing", () => {
    assert.deepEqual(
      reportLine("Fixed: 2 bugs. Examples: 'A' now reads 'B'; a toast said 'C', now 'D'."),
      {
        heading: "Fixed",
        body: "2 bugs.",
        changes: [
          { context: "", before: "A", after: "B" },
          { context: "a toast said ", before: "C", after: "D" },
        ],
      },
    );
  });
});
