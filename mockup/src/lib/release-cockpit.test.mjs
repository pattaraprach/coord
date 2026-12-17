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
