import assert from "node:assert/strict";
import test from "node:test";
import { landing } from "./landing.ts";
import { buildReleaseCockpit, cockpit, liveProductionInfo } from "./release-cockpit.ts";
import { reconcileBriefingProduction } from "./summary.ts";

const production = { version: "0.26.2", sha: "e1922a9b", at: "2026-12-17T12:12:07Z" };
const previous = { state: "deployed", live: "deadbeef", title: "Release 0.26.0", mergedAt: "2026-12-15T00:00:00Z" };
const data = { tasks: [{ prs: [previous] }] };

test("a direct production hotfix precedes release PRs", () => {
  const view = cockpit({ ...data, production });
  assert.equal(view.liveVersion, "0.26.2");
  assert.deepEqual(view.nextVersion, { version: "0.26.3", inferred: true });
  assert.equal(view.current.sha, production.sha);
  assert.equal(view.current.at, Date.parse(production.at));
  assert.deepEqual(view.current.items, []);
  assert.equal(view.deploys[1].sha, previous.live);
});

test("a production message updates a matching deploy without losing its PR", () => {
  const view = cockpit({ ...data, production: { sha: previous.live, message: "Hotfix v0.26.2", at: production.at } });
  assert.equal(view.deploys.length, 1);
  assert.equal(view.current.version, "0.26.2");
  assert.equal(view.current.at, Date.parse(production.at));
  assert.equal(view.current.items[0].pr, previous);
});

test("legacy snapshots infer the next patch from release PRs", () => {
  const view = cockpit(data);
  assert.equal(view.liveVersion, "0.26.0");
  assert.deepEqual(view.nextVersion, { version: "0.26.1", inferred: true });
  assert.deepEqual(cockpit({ ...data, production: null }), view);
});

test("overview and releases agree across a production hotfix and later merges", async () => {
  const { registerHooks } = await import("node:module");
  const hooks = registerHooks({
    resolve(specifier, context, next) {
      return next(specifier === "./release-cockpit" ? "./release-cockpit.ts" : specifier, context);
    },
  });
  const { landing } = await import("./landing.ts").finally(() => hooks.deregister());
  const now = Date.parse("2026-12-17T14:00:00Z");
  const merge = { n: 2, title: "Search", state: "merged on main", rawState: "merged", mergedAt: production.at };
  const prs = [{ ...previous, n: 1 }, merge];
  for (const count of [0, 1]) {
    const snapshot = {
      modified: now,
      production: { ...production, version: "0.26.3" },
      tasks: [{ id: "W1", title: "Search", prs }],
    };
    const overview = landing(snapshot, now);
    const releases = cockpit(snapshot);
    assert.equal(overview.liveVersion, "0.26.3");
    assert.equal(overview.liveVersion, releases.liveVersion);
    assert.deepEqual(overview.nextVersion, { version: "0.26.4", inferred: true });
    assert.deepEqual(overview.nextVersion, releases.nextVersion);
    assert.equal(overview.mergedWaiting.length, count);
    assert.equal(overview.waitingToShip, count);
    assert.equal(releases.waitingToShip, count);
    assert.deepEqual(overview.mergedWaiting.flatMap(item => item.prs), releases.next.map(item => item.pr.n));
    prs.push({ ...merge, n: 3, mergedAt: "2026-12-17T13:00:00Z" });
  }
});

test("parity: 1 deploy cutoff, 2 post-cutoff merged PRs, and 1 pre-cutoff unrecorded PR yield identical liveVersion and waitingToShip across landing, release-cockpit, and summary", () => {
  const cutoffIso = "2026-12-18T10:00:00Z";
  const now = Date.parse("2026-12-18T12:15:00Z");
  const snapshot = {
    modified: now,
    production: { version: "0.26.4", sha: "9f8e7d6c5b4a", at: cutoffIso },
    tasks: [
      {
        id: "W100",
        title: "Release 0.26.3",
        state: "live",
        prs: [
          {
            n: 100,
            title: "Release 0.26.3",
            state: "deployed",
            rawState: "merged",
            live: "1111aaaa",
            mergedAt: "2026-12-17T22:00:00Z",
          },
        ],
      },
      {
        id: "W101",
        title: "Pre-cutoff unrecorded merge",
        state: "merged",
        prs: [
          {
            n: 101,
            title: "fix: pre-cutoff merge without deploy tag",
            state: "merged on main",
            rawState: "merged",
            mergedAt: "2026-12-18T09:15:00Z",
          },
        ],
      },
      {
        id: "W102",
        title: "Post-cutoff feature A",
        state: "merged",
        prs: [
          {
            n: 102,
            title: "feat: voucher header layout",
            state: "merged on main",
            rawState: "merged",
            mergedAt: "2026-12-18T10:30:00Z",
          },
        ],
      },
      {
        id: "W103",
        title: "Post-cutoff bugfix B",
        state: "merged",
        prs: [
          {
            n: 103,
            title: "fix: timezone rounding",
            state: "merged on main",
            rawState: "merged",
            mergedAt: "2026-12-18T11:45:00Z",
          },
        ],
      },
    ],
  };

  const olderFrozenEdition = {
    slot: "06:00",
    headline: {
      kpis: {
        live_prod: { value: "0.26.3", note: "1111aaa · healthy" },
      },
    },
    release_pulse: {
      live_version: "0.26.3",
      live_commit: "1111aaa",
      next_version: "0.26.4",
      candidate_status: "ready",
      candidate_label: "Ready to cut",
      ready_pr_count: 1,
      summary: "Frozen at 06:00",
    },
  };

  const cockpitView = buildReleaseCockpit(snapshot);
  const liveInfo = liveProductionInfo(snapshot);
  const landingView = landing(snapshot, now);
  const summaryView = reconcileBriefingProduction(olderFrozenEdition, snapshot);

  assert.equal(cockpitView.unrecorded.length, 1);
  assert.equal(cockpitView.next.length, 2);

  assert.equal(cockpitView.liveVersion, "0.26.4");
  assert.equal(liveInfo.liveVersion, "0.26.4");
  assert.equal(landingView.liveVersion, "0.26.4");
  assert.equal(summaryView.liveVersion, "0.26.4");

  assert.equal(cockpitView.waitingToShip, 2);
  assert.equal(liveInfo.waitingToShip, 2);
  assert.equal(landingView.waitingToShip, 2);
  assert.equal(landingView.mergedWaiting.length, 2);
  assert.equal(summaryView.waitingToShip, 2);
  assert.equal(summaryView.reconciled, true);
  assert.equal(summaryView.nextVersion, "0.26.5");

  const archiveSummary = reconcileBriefingProduction(olderFrozenEdition, snapshot, { archive: true });
  assert.equal(archiveSummary.liveVersion, "0.26.3");
  assert.equal(archiveSummary.waitingToShip, 1);
  assert.equal(archiveSummary.reconciled, false);
});
