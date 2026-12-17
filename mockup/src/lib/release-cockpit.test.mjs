import assert from "node:assert/strict";
import test from "node:test";
import { cockpit } from "./release-cockpit.ts";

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
    assert.deepEqual(overview.mergedWaiting.flatMap(item => item.prs), releases.next.map(item => item.pr.n));
    prs.push({ ...merge, n: 3, mergedAt: "2026-12-17T13:00:00Z" });
  }
});
