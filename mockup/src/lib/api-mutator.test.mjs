import assert from "node:assert/strict";
import { afterEach, describe, it } from "node:test";
import {
  CoordApiError,
  TAILSCALE_PROXY_TOKEN,
  buildAuthHeaders,
  normalizeCoordApiUrl,
} from "./api-mutator.ts";
import { actOnFinding, decideStudy, listStudies } from "./studies.ts";

const originalFetch = globalThis.fetch;

afterEach(() => {
  globalThis.fetch = originalFetch;
});

describe("api-mutator & Orval generated client", () => {
  it("normalizes /api/* paths to relative ./api/* and builds auth headers", () => {
    assert.equal(normalizeCoordApiUrl("/api/studies"), "./api/studies");
    assert.equal(normalizeCoordApiUrl("./api/studies"), "./api/studies");
    assert.deepEqual(buildAuthHeaders("secret-token"), { Authorization: "Bearer secret-token" });
    assert.deepEqual(buildAuthHeaders(TAILSCALE_PROXY_TOKEN), {});
    assert.deepEqual(buildAuthHeaders(""), {});
  });

  it("routes listStudies, decideStudy, and actOnStudyFinding through Orval + coordFetch", async () => {
    const calls = [];
    globalThis.fetch = async (url, init) => {
      calls.push({ url, init });
      return new Response(JSON.stringify({ ok: true, items: [], counts: { total: 0 } }), {
        status: 200,
        headers: { "Content-Type": "application/json" },
      });
    };

    await listStudies("owner-key-1", { kind: "audit", q: "ci" });
    await decideStudy(TAILSCALE_PROXY_TOKEN, "AUD-001", { decision: "accept", note: "Ship" });
    await actOnFinding("owner-key-1", "AUD-001", "C1", { action: "fixed" });

    assert.equal(calls.length, 3);
    assert.equal(calls[0].url, "./api/studies?kind=audit&q=ci");
    assert.equal(calls[0].init.method, "GET");
    assert.equal(calls[0].init.headers.get("Authorization"), "Bearer owner-key-1");

    assert.equal(calls[1].url, "./api/studies/AUD-001/decision");
    assert.equal(calls[1].init.method, "POST");
    assert.equal(calls[1].init.headers.get("Authorization"), null);
    assert.deepEqual(JSON.parse(calls[1].init.body), { decision: "accept", note: "Ship" });

    assert.equal(calls[2].url, "./api/studies/AUD-001/findings/C1");
    assert.equal(calls[2].init.method, "POST");
    assert.deepEqual(JSON.parse(calls[2].init.body), { action: "fixed" });
  });

  it("maps 401 and JSON error responses to typed CoordApiError", async () => {
    globalThis.fetch = async () =>
      new Response(JSON.stringify({ error: "unauthorized" }), { status: 401 });
    await assert.rejects(
      () => listStudies("bad-key"),
      (err) => err instanceof CoordApiError && err.status === 401 && err.message === "Owner key required",
    );

    globalThis.fetch = async () =>
      new Response(JSON.stringify({ error: "invalid_input", message: "bad domain" }), { status: 400 });
    await assert.rejects(
      () => listStudies("key"),
      (err) => err instanceof CoordApiError && err.status === 400 && err.code === "invalid_input",
    );
  });
});
