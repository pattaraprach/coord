import assert from "node:assert/strict";
import test from "node:test";
import { readdirSync, readFileSync, statSync } from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";
import { landing } from "../mockup/src/lib/landing.ts";
import { buildReleaseCockpit, liveProductionInfo } from "../mockup/src/lib/release-cockpit.ts";
import { reconcileBriefingProduction } from "../mockup/src/lib/summary.ts";

const root = fileURLToPath(new URL("..", import.meta.url));
const mockupSrc = join(root, "mockup", "src");

// Files intentionally outside the UI counts/releases single-truth scope (owned separately).
const excludedPaths = new Set([
  "mockup/src/lib/worker-activity.ts",
  "mockup/src/components/WorkerStrip.tsx",
]);

function walkSourceFiles(dir) {
  const out = [];
  for (const entry of readdirSync(dir)) {
    const full = join(dir, entry);
    const rel = relative(root, full).replaceAll("\\", "/");
    if (rel.startsWith("mockup/src/appearance/") || rel.startsWith("mockup/src/world/")) continue;
    const st = statSync(full);
    if (st.isDirectory()) {
      out.push(...walkSourceFiles(full));
    } else if (/\.(ts|tsx)$/.test(entry) && !entry.endsWith(".test.ts") && !entry.endsWith(".test.tsx")) {
      if (!excludedPaths.has(rel)) out.push({ full, rel });
    }
  }
  return out;
}

const sourceFiles = walkSourceFiles(mockupSrc);

test("source ratchet: no duplicate TERMINAL_STATES or inline terminal state lists outside domain-constants.ts", () => {
  const violations = [];
  const terminalListRe =
    /\[\s*["'](?:live|done|merged|dropped|parked)["'](?:\s*,\s*["'](?:live|done|merged|dropped|parked)["']){2,}\s*\]/;

  for (const { full, rel } of sourceFiles) {
    if (rel === "mockup/src/lib/domain-constants.ts") continue;
    const text = readFileSync(full, "utf8");
    if (/\b(?:TERMINAL_STATES|TERMINAL_TASK_STATES)\s*=/.test(text)) {
      violations.push(`${rel}: re-declares TERMINAL_STATES`);
    }
    const match = terminalListRe.exec(text);
    if (match) {
      violations.push(`${rel}: inline terminal state list ${match[0]}`);
    }
  }
  assert.deepEqual(violations, []);
});

test("source ratchet: no duplicate startup_failure or FAILED_CI_CONCLUSIONS outside domain-constants.ts", () => {
  const violations = [];
  for (const { full, rel } of sourceFiles) {
    if (rel === "mockup/src/lib/domain-constants.ts") continue;
    const text = readFileSync(full, "utf8");
    if (/["']startup_failure["']/.test(text) || /\bFAILED_CI_CONCLUSIONS\s*=/.test(text)) {
      violations.push(`${rel}: duplicates CI failure conclusion literals`);
    }
  }
  assert.deepEqual(violations, []);
});

test("source ratchet: no duplicate active->building normalizers outside domain-constants.ts", () => {
  const violations = [];
  for (const { full, rel } of sourceFiles) {
    if (rel === "mockup/src/lib/domain-constants.ts") continue;
    const text = readFileSync(full, "utf8");
    if (/===\s*["']active["']\s*\?\s*["']building["']/.test(text)) {
      violations.push(`${rel}: duplicates active -> building normalization`);
    }
  }
  assert.deepEqual(violations, []);
});

test("source ratchet: no duplicate semver PR-title scanners outside release-cockpit.ts", () => {
  const violations = [];
  for (const { full, rel } of sourceFiles) {
    if (rel === "mockup/src/lib/release-cockpit.ts") continue;
    const text = readFileSync(full, "utf8");
    if (/\b(?:latestShippedVersion|extractReleaseSemver|parseExactSemver)\b/.test(text)) {
      violations.push(`${rel}: duplicates semver release version scanner`);
    }
    if (/release(?:\s+notes)?[^\n]{0,80}\\d\+\.\\d\+\.\\d\+/.test(text)) {
      violations.push(`${rel}: inline semver PR-title regex`);
    }
  }
  assert.deepEqual(violations, []);
});

test("source ratchet: Overview.tsx has no legacy briefing.history dual-read and shares ownerWaitReferenceMs with WorkViews.tsx", () => {
  const overview = readFileSync(join(root, "mockup/src/components/Overview.tsx"), "utf8");
  const workViews = readFileSync(join(root, "mockup/src/components/WorkViews.tsx"), "utf8");

  assert.equal(overview.includes("briefing.history"), false, "Overview.tsx must not read legacy briefing.history");
  assert.match(overview, /\bownerWaitReferenceMs\b/);
  assert.match(workViews, /\bownerWaitReferenceMs\b/);
  assert.equal(/ownerWaits\([^,]+,\s*now\s*\*\s*1000/.test(overview), false);
  assert.equal(/ownerWaits\([^,]+,\s*data\.latest\?\.readAt\s*\?\?\s*Date\.now\(\)/.test(workViews), false);
});

test("release parity: landing, release-cockpit, and summary agree on liveVersion and post-cutoff waitingToShip", () => {
  const cutoff = "2026-12-18T10:00:00Z";
  const now = Date.parse("2026-12-18T13:00:00Z");
  const snapshot = {
    modified: now,
    production: { version: "0.26.4", sha: "deadbeef1234", at: cutoff },
    tasks: [
      {
        id: "W1",
        title: "Release 0.26.3",
        state: "live",
        prs: [{ n: 10, title: "Release 0.26.3", state: "deployed", rawState: "merged", live: "aaaabbbb", mergedAt: "2026-12-18T05:00:00Z" }],
      },
      {
        id: "W2",
        title: "Pre-cutoff unrecorded PR",
        state: "merged",
        prs: [{ n: 11, title: "fix: earlier unrecorded", state: "merged on main", rawState: "merged", mergedAt: "2026-12-18T08:30:00Z" }],
      },
      {
        id: "W3",
        title: "Post-cutoff PR 1",
        state: "merged",
        prs: [{ n: 12, title: "feat: first post-cutoff", state: "merged on main", rawState: "merged", mergedAt: "2026-12-18T10:30:00Z" }],
      },
      {
        id: "W4",
        title: "Post-cutoff PR 2",
        state: "merged",
        prs: [{ n: 13, title: "fix: second post-cutoff", state: "merged on main", rawState: "merged", mergedAt: "2026-12-18T11:30:00Z" }],
      },
    ],
  };

  const edition = {
    slot: "06:00",
    headline: { kpis: { live_prod: { value: "0.26.3", note: "aaaabbb · healthy" } } },
    release_pulse: {
      live_version: "0.26.3",
      live_commit: "aaaabbb",
      next_version: "0.26.4",
      candidate_status: "ready",
      candidate_label: "Ready to cut",
      ready_pr_count: 0,
      summary: "Morning snapshot",
    },
  };

  const rc = buildReleaseCockpit(snapshot);
  const info = liveProductionInfo(snapshot);
  const ld = landing(snapshot, now);
  const sm = reconcileBriefingProduction(edition, snapshot);

  assert.equal(rc.liveVersion, "0.26.4");
  assert.equal(info.liveVersion, rc.liveVersion);
  assert.equal(ld.liveVersion, rc.liveVersion);
  assert.equal(sm.liveVersion, rc.liveVersion);

  assert.equal(rc.waitingToShip, 2);
  assert.equal(rc.unrecorded.length, 1);
  assert.equal(info.waitingToShip, rc.waitingToShip);
  assert.equal(ld.waitingToShip, rc.waitingToShip);
  assert.equal(ld.mergedWaiting.length, rc.waitingToShip);
  assert.equal(sm.waitingToShip, rc.waitingToShip);
});
