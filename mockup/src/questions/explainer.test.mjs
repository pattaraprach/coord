import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  EXPLAINER_SCHEMA_VERSION,
  MAX_EXPLAINER_NODES,
  compileExplainerToSpec,
  countLogicalNodes,
  layoutFlowDiagram,
  parseExplainer,
} from "./explainer.ts";

describe("parseExplainer — all 10 primitives", () => {
  it("validates every supported primitive across two valid envelopes", () => {
    const first = parseExplainer(
      {
        schema: EXPLAINER_SCHEMA_VERSION,
        summary: "Compact visual brief covering metrics, topology, trade-offs, diff, timeline, risks, evidence.",
        blocks: [
          {
            type: "SummaryCallout",
            tone: "warn",
            badge: "Staging Gate",
            title: "Hold production release until #3025 is verified",
            text: "25 merged PRs wait on main; only `#3025` is required tonight.",
          },
          {
            type: "MetricStrip",
            items: [
              { label: "PRs queued", value: "25", note: "since 0.26.3", tone: "warn" },
              { label: "Hotfix scope", value: "1 PR", note: "#3025 only", tone: "good" },
              { label: "SQL migrations", value: "0", tone: "info" },
            ],
          },
          {
            type: "FlowDiagram",
            title: "Promotion path",
            direction: "LR",
            defaultSelectedId: "staging",
            nodes: [
              {
                id: "pr",
                label: "PR #3025",
                sublabel: "Language fix",
                badge: "Ready",
                status: "done",
                detail: {
                  summary: "Isolated language fallback fix.",
                  refs: ["#3025"],
                  facts: [{ key: "Migrations", value: "None" }],
                },
              },
              {
                id: "staging",
                label: "Staging QA",
                status: "current",
              },
              {
                id: "prod",
                label: "Production",
                status: "blocked",
              },
            ],
            edges: [
              { from: "pr", to: "staging", label: "merge", kind: "merge" },
              { from: "staging", to: "prod", label: "owner ok", kind: "blocked" },
            ],
          },
          {
            type: "OptionMatrix",
            title: "Release options",
            criteria: [
              { id: "blast", label: "Blast radius" },
              { id: "speed", label: "Time to live" },
            ],
            options: [
              {
                choiceKey: "hotfix",
                label: "Cherry-pick #3025",
                subtitle: "Lowest risk tonight",
                recommended: true,
                badge: "Recommended",
                scores: {
                  blast: { text: "1 PR", tone: "good" },
                  speed: { text: "15 min", tone: "good" },
                },
                pros: ["Zero schema changes"],
                cons: ["Still need full 0.26.4 cut later"],
              },
              {
                choiceKey: "cut-all",
                label: "Cut full 0.26.4",
                scores: {
                  blast: { text: "25 PRs", tone: "risk" },
                  speed: { text: "60+ min", tone: "warn" },
                },
              },
            ],
          },
          {
            type: "BeforeAfter",
            title: "Edit dialog date sync",
            mode: "split",
            before: {
              kind: "wireframe",
              label: "Current (bug)",
              badge: "6-month span",
              tone: "risk",
              heading: "Edit Itinerary Line",
              banner: { text: "Changing Start date keeps old End date.", tone: "warn" },
              rows: [
                { label: "Start Date", value: "10 Mar 2026", badge: "Edited", tone: "info" },
                { label: "End Date", value: "10 Sep 2026", badge: "Stale", tone: "risk", muted: true },
              ],
              footer: "Creates invalid 184-day span silently",
            },
            after: {
              kind: "fields",
              label: "Proposed fix",
              badge: "Auto-shift",
              tone: "good",
              fields: [
                { key: "Start Date", value: "10 Mar 2026" },
                { key: "End Date", value: "10 Mar 2026 (preserved duration)", changed: true, tone: "good" },
              ],
            },
            highlights: ["Preserves line duration when Start moves"],
          },
          {
            type: "StepTimeline",
            title: "Rollout steps",
            steps: [
              { label: "Branch hotfix", status: "done", meta: "Done" },
              { label: "Owner sign-off", status: "current", detail: "Pick option below" },
              { label: "Deploy production", status: "pending" },
            ],
          },
          {
            type: "RiskList",
            title: "Risk check",
            items: [
              {
                title: "Duplicate migration if rebased poorly",
                severity: "medium",
                reversibility: "partial",
                ref: "#3031",
                mitigation: "Run idempotent migration check in CI before cut.",
              },
              {
                title: "UI copy regression",
                severity: "low",
                reversibility: "reversible",
                mitigation: "Pure frontend change; revert in 5 minutes.",
              },
            ],
          },
          {
            type: "EvidenceDrawer",
            title: "Supporting SQL & routes",
            summary: "2 files · 1 SQL snippet",
            defaultOpen: false,
            items: [
              {
                kind: "kv",
                pairs: [{ key: "Route", value: "/api/admin/debug-machine", mono: true }],
              },
              {
                kind: "refs",
                items: [{ ref: "#3031", label: "Admin remove debug machine", note: "4 SQL ops", tone: "good" }],
              },
              {
                kind: "code",
                title: "Cleanup SQL",
                language: "sql",
                content: "DELETE FROM debug_machines WHERE id = $1;",
              },
            ],
          },
        ],
      },
      ["hotfix", "cut-all"],
    );

    assert.equal(first.ok, true);
    if (!first.ok) return;
    assert.equal(first.validCount, 8);
    assert.equal(first.errorCount, 0);

    const spec = compileExplainerToSpec(first);
    assert.equal(spec.root, "explainer-root");
    assert.equal(spec.elements["explainer-root"].children?.length, 8);
    assert.equal(spec.elements["block-0"].type, "SummaryCallout");
    assert.equal(spec.elements["block-7"].type, "EvidenceDrawer");

    // Second envelope covers FileRef, ScreenshotCompare, BeforeAfter[text|screenshot]
    const second = parseExplainer({
      schema: EXPLAINER_SCHEMA_VERSION,
      blocks: [
        {
          type: "FileRef",
          fileId: "img_itinerary_v5.png",
          label: "Itinerary v5 mockup",
          caption: "Updated Days view header",
          kind: "image",
        },
        {
          type: "ScreenshotCompare",
          title: "Days view v4 vs v5",
          before: { fileId: "shot-v4:before", label: "Current v4" },
          after: { fileId: "shot-v5:after", label: "Proposed v5" },
          note: "Captured on desktop 1440px",
        },
        {
          type: "BeforeAfter",
          before: { kind: "text", label: "Before", text: "Plain prose notice", meta: "v4" },
          after: { kind: "screenshot", label: "After", fileId: "shot_after_01.png", alt: "Updated dialog" },
        },
      ],
    });

    assert.equal(second.ok, true);
    if (!second.ok) return;
    assert.equal(second.validCount, 3);
    assert.equal(second.errorCount, 0);
  });
});

describe("parseExplainer — per-block isolation & top-level fallback", () => {
  it("isolates a single malformed or unknown block while keeping valid siblings", () => {
    const result = parseExplainer(
      {
        schema: EXPLAINER_SCHEMA_VERSION,
        blocks: [
          {
            type: "SummaryCallout",
            tone: "info",
            title: "Valid first block",
            text: "This block should still render.",
          },
          {
            type: "MetricStrip",
            items: [{ label: "Too few items", value: "1" }],
          },
          {
            type: "FutureWidgetV2",
            payload: { hello: "world" },
          },
          {
            type: "RiskList",
            items: [
              {
                title: "Valid trailing block",
                severity: "low",
                reversibility: "reversible",
                mitigation: "Easy rollback.",
              },
            ],
          },
        ],
      },
      ["a", "b"],
    );

    assert.equal(result.ok, true);
    if (!result.ok) return;
    assert.equal(result.validCount, 2);
    assert.equal(result.errorCount, 2);
    assert.equal(result.blocks[0].ok, true);
    assert.equal(result.blocks[1].ok, false);
    assert.equal(result.blocks[2].ok, false);
    assert.equal(result.blocks[3].ok, true);

    const spec = compileExplainerToSpec(result);
    assert.equal(spec.elements["block-0"].type, "SummaryCallout");
    assert.equal(spec.elements["block-1"].type, "BlockFallback");
    assert.equal(spec.elements["block-2"].type, "BlockFallback");
    assert.equal(spec.elements["block-3"].type, "RiskList");
  });

  it("rejects mismatched OptionMatrix choiceKey at block level without crashing siblings", () => {
    const result = parseExplainer(
      {
        schema: EXPLAINER_SCHEMA_VERSION,
        blocks: [
          {
            type: "SummaryCallout",
            tone: "good",
            title: "Sibling stays valid",
            text: "Still renders cleanly.",
          },
          {
            type: "OptionMatrix",
            criteria: [{ id: "risk", label: "Risk" }],
            options: [
              { choiceKey: "not-a-real-choice", label: "Ghost option", scores: { risk: { text: "High" } } },
              { choiceKey: "a", label: "Real option", scores: { risk: { text: "Low" } } },
            ],
          },
        ],
      },
      ["a", "b"],
    );

    assert.equal(result.ok, true);
    if (!result.ok) return;
    assert.equal(result.validCount, 1);
    assert.equal(result.errorCount, 1);
    assert.equal(result.blocks[1].ok, false);
    if (!result.blocks[1].ok) {
      assert.match(result.blocks[1].error, /does not match any question choice/);
    }
  });

  it("returns top-level invalid fallback on wrong schema, missing/empty blocks, or oversized payload", () => {
    const wrongSchema = parseExplainer({ schema: "coord.question_explainer.v99", blocks: [] });
    assert.equal(wrongSchema.ok, false);

    const emptyBlocks = parseExplainer({ schema: EXPLAINER_SCHEMA_VERSION, blocks: [] });
    assert.equal(emptyBlocks.ok, false);

    const nonObject = parseExplainer("not-an-object");
    assert.equal(nonObject.ok, false);

    const hugeText = "x".repeat(30_000);
    const oversized = parseExplainer({
      schema: EXPLAINER_SCHEMA_VERSION,
      blocks: [{ type: "SummaryCallout", tone: "info", title: "Big", text: hugeText }],
    });
    assert.equal(oversized.ok, false);
    if (!oversized.ok) {
      assert.match(oversized.error, /24 KB/);
    }

    const tooDeepArrays = parseExplainer({
      schema: EXPLAINER_SCHEMA_VERSION,
      blocks: [{ type: "SummaryCallout", extra: [[[[[[["too deep"]]]]]]] }],
    });
    assert.equal(tooDeepArrays.ok, false);
    if (!tooDeepArrays.ok) {
      assert.match(tooDeepArrays.error, /nesting depth/i);
    }
  });
});

describe("parseExplainer — strict fileId safety bounds", () => {
  it("rejects URLs, data URIs, and path traversal in FileRef, ScreenshotCompare, and BeforeAfter", () => {
    const badIds = [
      "https://evil.example/image.png",
      "http://localhost:8080/x.png",
      "data:image/svg+xml;base64,PHN2Zz4=",
      "file:///etc/passwd",
      "file:secret.png",
      "../etc/passwd",
      "dir/file.png",
      "safe..traversal",
    ];

    for (const badId of badIds) {
      const res = parseExplainer({
        schema: EXPLAINER_SCHEMA_VERSION,
        blocks: [
          { type: "FileRef", fileId: badId, label: "Unsafe file" },
          {
            type: "ScreenshotCompare",
            before: { fileId: badId, label: "Before" },
            after: { fileId: "valid_id_1", label: "After" },
          },
          {
            type: "BeforeAfter",
            before: { kind: "screenshot", label: "Before", fileId: badId, alt: "Bad" },
            after: { kind: "text", label: "After", text: "Safe" },
          },
        ],
      });

      assert.equal(res.ok, true);
      if (!res.ok) continue;
      assert.equal(res.validCount, 0, `Expected "${badId}" to be rejected in all 3 blocks`);
      assert.equal(res.errorCount, 3, `Expected 3 errors for "${badId}"`);
    }
  });
});

describe("layoutFlowDiagram — Kahn layering & cycle-safe fallback", () => {
  it("computes longest-path topological layers in LR and TB modes", () => {
    const nodes = [
      { id: "a", label: "Start" },
      { id: "b", label: "Fast path" },
      { id: "c", label: "Middle" },
      { id: "d", label: "Merge" },
    ];
    const edges = [
      { from: "a", to: "b" },
      { from: "a", to: "c" },
      { from: "c", to: "d" },
      { from: "b", to: "d" },
    ];

    const lr = layoutFlowDiagram(nodes, edges, "LR");
    assert.equal(lr.hasCycle, false);
    assert.equal(lr.nodes.length, 4);
    assert.equal(lr.edges.length, 4);
    const byId = new Map(lr.nodes.map((n) => [n.node.id, n]));
    assert.equal(byId.get("a")?.layer, 0);
    assert.equal(byId.get("b")?.layer, 1);
    assert.equal(byId.get("c")?.layer, 1);
    assert.equal(byId.get("d")?.layer, 2);
    assert.ok(lr.width > 0 && lr.height > 0);
    assert.ok(lr.edges.every((e) => e.path.startsWith("M ") && !e.path.includes("NaN")));

    const tb = layoutFlowDiagram(nodes, edges, "TB");
    assert.equal(tb.hasCycle, false);
    assert.equal(tb.direction, "TB");
    const tbById = new Map(tb.nodes.map((n) => [n.node.id, n]));
    assert.ok((tbById.get("d")?.y ?? 0) > (tbById.get("a")?.y ?? 0));
  });

  it("handles cyclic and self-loop graphs deterministically without hanging or producing NaN", () => {
    const nodes = [
      { id: "n1", label: "Step 1" },
      { id: "n2", label: "Step 2" },
      { id: "n3", label: "Step 3" },
    ];
    const edges = [
      { from: "n1", to: "n2", label: "next" },
      { from: "n2", to: "n3", label: "check" },
      { from: "n3", to: "n1", label: "retry", kind: "blocked" },
      { from: "n2", to: "n2", label: "poll", kind: "conditional" },
    ];

    const layout = layoutFlowDiagram(nodes, edges, "LR");
    assert.equal(layout.hasCycle, true);
    assert.equal(layout.nodes.length, 3);
    assert.equal(layout.edges.length, 4);
    assert.ok(Number.isFinite(layout.width) && layout.width > 0);
    assert.ok(Number.isFinite(layout.height) && layout.height > 0);
    for (const placed of layout.nodes) {
      assert.ok(Number.isFinite(placed.x) && Number.isFinite(placed.y));
    }
    for (const edge of layout.edges) {
      assert.ok(edge.path.startsWith("M ") && !edge.path.includes("NaN"));
      assert.ok(Number.isFinite(edge.labelX) && Number.isFinite(edge.labelY));
    }
    assert.ok(layout.edges.some((e) => e.isBackEdge));
  });
});

describe("parseExplainer — Rust/TS parity for manual choice and logical node boundaries", () => {
  it("accepts reserved manual choiceKey in OptionMatrix matching oq_rich.rs regression fixture", () => {
    const manualFixture = {
      schema: EXPLAINER_SCHEMA_VERSION,
      blocks: [
        {
          type: "OptionMatrix",
          criteria: [{ id: "c1", label: "Risk" }],
          options: [
            { choiceKey: "hotfix", label: "Hotfix", scores: {} },
            { choiceKey: "manual", label: "Custom", scores: {} },
          ],
        },
      ],
    };
    const ok = parseExplainer(manualFixture, ["hotfix"]);
    assert.equal(ok.ok, true);
    if (!ok.ok) return;
    assert.equal(ok.validCount, 1);
    assert.equal(ok.errorCount, 0);

    const unknownFixture = {
      schema: EXPLAINER_SCHEMA_VERSION,
      blocks: [
        {
          type: "OptionMatrix",
          criteria: [{ id: "c1", label: "Risk" }],
          options: [
            { choiceKey: "hotfix", label: "Hotfix", scores: {} },
            { choiceKey: "nonexistent", label: "Other", scores: {} },
          ],
        },
      ],
    };
    const bad = parseExplainer(unknownFixture, ["hotfix"]);
    assert.equal(bad.ok, true);
    if (!bad.ok) return;
    assert.equal(bad.validCount, 0);
    assert.equal(bad.errorCount, 1);
  });

  it("enforces exact 40/41 logical node boundary including ScreenshotCompare and BeforeAfter", () => {
    const compareBlocks = [
      {
        type: "ScreenshotCompare",
        before: { fileId: "shot_before.png", label: "Before" },
        after: { fileId: "shot_after.png", label: "After" },
      },
      {
        type: "BeforeAfter",
        before: { kind: "text", label: "Before", text: "Old" },
        after: { kind: "text", label: "After", text: "New" },
      },
    ];
    assert.equal(countLogicalNodes(compareBlocks), 6);

    const exact = {
      schema: EXPLAINER_SCHEMA_VERSION,
      blocks: [
        ...compareBlocks,
        {
          type: "MetricStrip",
          items: Array.from({ length: 33 }, (_, i) => ({ label: `m${i}`, value: `${i}` })),
        },
      ],
    };
    assert.equal(countLogicalNodes(exact.blocks), MAX_EXPLAINER_NODES);
    assert.equal(parseExplainer(exact).ok, true);

    const over = {
      schema: EXPLAINER_SCHEMA_VERSION,
      blocks: [
        ...compareBlocks,
        {
          type: "MetricStrip",
          items: Array.from({ length: 34 }, (_, i) => ({ label: `m${i}`, value: `${i}` })),
        },
      ],
    };
    assert.equal(countLogicalNodes(over.blocks), MAX_EXPLAINER_NODES + 1);
    assert.equal(parseExplainer(over).ok, false);
  });
});
