import { describe, it } from "node:test";
import assert from "node:assert/strict";
import {
  STUDY_NARRATIVE_MAX_CHARS,
  STUDY_RECOMMENDATION_MAX_CHARS,
  STUDY_SUMMARY_MAX_CHARS,
  STUDY_VISUAL_BLOCK_TYPES,
  STUDY_VISUAL_MAX_BLOCKS,
  STUDY_VISUAL_MAX_BYTES,
  STUDY_VISUAL_MAX_DEPTH,
  STUDY_VISUAL_MAX_NODES,
  STUDY_VISUAL_MIN_BLOCKS,
  STUDY_VISUAL_SCHEMA,
  actOnFinding,
  buildStudiesListPath,
  checkStudyDigestibility,
  compileStudyVisualToSpec,
  computeFindingsRollup,
  countStudyLogicalNodes,
  createStudy,
  decideStudy,
  extractStudyToc,
  formatFindingRollup,
  getStudy,
  isStudyId,
  layoutArchitectureDiagram,
  listStudies,
  parseStudyVisual,
  resolveDocumentTheme,
  sortFindingsBySeverity,
} from "./studies.ts";

describe("studies canonical constants", () => {
  it("matches Rust crates/domain/src/constants.rs bounds and 14 primitives", () => {
    assert.equal(STUDY_VISUAL_SCHEMA, "coord.study_visual.v1");
    assert.equal(STUDY_VISUAL_MAX_BYTES, 48 * 1024);
    assert.equal(STUDY_VISUAL_MIN_BLOCKS, 2);
    assert.equal(STUDY_VISUAL_MAX_BLOCKS, 12);
    assert.equal(STUDY_VISUAL_MAX_DEPTH, 5);
    assert.equal(STUDY_VISUAL_MAX_NODES, 80);
    assert.equal(STUDY_SUMMARY_MAX_CHARS, 280);
    assert.equal(STUDY_RECOMMENDATION_MAX_CHARS, 220);
    assert.equal(STUDY_NARRATIVE_MAX_CHARS, 420);
    assert.equal(STUDY_VISUAL_BLOCK_TYPES.length, 14);
    assert.deepEqual(STUDY_VISUAL_BLOCK_TYPES.slice(-4), [
      "ArchitectureDiagram",
      "BenchmarkCompare",
      "PhaseRoadmap",
      "FindingCards",
    ]);
  });
});

describe("parseStudyVisual — all 14 primitives", () => {
  it("parses and compiles all 10 shared + 4 study primitives cleanly", () => {
    const first = parseStudyVisual({
      schema: STUDY_VISUAL_SCHEMA,
      summary: "Complete architecture & audit brief.",
      blocks: [
        {
          id: "callout",
          toc: "Decision Frame",
          type: "SummaryCallout",
          tone: "info",
          badge: "Architecture",
          title: "Single-writer studies store",
          text: "All mutations flow through `execution/studies.rs` inside `BEGIN IMMEDIATE` transactions.",
        },
        {
          id: "metrics",
          toc: "Key Metrics",
          type: "MetricStrip",
          title: "14-Day Telemetry",
          items: [
            { label: "p95 Latency", value: "7m 15s", note: "-61%", tone: "good" },
            { label: "Cache Hit", value: "93%", note: "+79 pts", tone: "info" },
          ],
        },
        {
          id: "arch",
          toc: "System Architecture",
          type: "ArchitectureDiagram",
          title: "Single-Writer Flow",
          defaultSelectedId: "writer",
          layers: [
            { id: "edge", label: "Clients" },
            { id: "core", label: "Domain Writer" },
            { id: "store", label: "Storage" },
          ],
          nodes: [
            {
              id: "ui",
              label: "Owner Board UI",
              sublabel: "@json-render/react",
              badge: "CLIENT",
              layer: "edge",
              tone: "info",
              owner: "mockup/src/studies/StudyStandalonePage.tsx",
              files: ["StudyStandalonePage.tsx", "StudyVisual.tsx"],
              invariant: "CSP-safe declarative rendering with zero eval.",
              deps: ["GET /api/studies/{id}"],
            },
            {
              id: "writer",
              label: "execution/studies.rs",
              sublabel: "Validator + TX",
              badge: "SINGLE WRITER",
              layer: "core",
              tone: "brand",
              decision_owner: "Execution Module",
              owned_files: "crates/intake/src/execution/studies.rs",
              hard_invariant: "Sole SQL writer for studies and study_findings.",
              allowed_dependencies: "crates/domain, rusqlite",
            },
            {
              id: "db",
              label: "coord.sqlite",
              sublabel: "Migration 0024",
              badge: "STORAGE",
              layer: "store",
              tone: "good",
            },
          ],
          edges: [
            { from: "ui", to: "writer", label: "REST API" },
            { from: "writer", to: "db", label: "SQLite TX", kind: "merge" },
          ],
        },
        {
          id: "bench",
          toc: "Benchmark Impact",
          type: "BenchmarkCompare",
          title: "Before vs After CI Timings",
          unit: "min",
          items: [
            { label: "p95 PR Latency", before: 18.7, after: 7.25, unit: "min" },
            {
              label: "DB bootstrap",
              beforePct: 100,
              afterPct: 4,
              beforeLabel: "4m 10s",
              afterLabel: "1.4 s",
              delta: "-99%",
            },
          ],
        },
        {
          id: "roadmap",
          toc: "Phased Rollout",
          type: "PhaseRoadmap",
          title: "Rollout Slices",
          phases: [
            {
              phase: 1,
              title: "Domain + SQLite 0024",
              status: "done",
              risk: "low",
              summary: "Ship `0024_studies.sql` and single writer.",
              ownedFiles: ["crates/domain/src/studies.rs", "0024_studies.sql"],
              verificationGate: "cargo test --test ownership",
            },
            {
              num: 2,
              title: "Standalone GenUI Frontend",
              status: "in_progress",
              risk: "medium",
              files: ["mockup/src/studies/StudyVisual.tsx"],
              gate: "npm run build + unit tests",
            },
          ],
        },
        {
          id: "findings",
          toc: "Audit Findings",
          type: "FindingCards",
          title: "Severity-Ranked Findings",
        },
        {
          id: "flow",
          type: "FlowDiagram",
          title: "Review Pipeline",
          nodes: [
            { id: "draft", label: "Worker Draft", status: "done" },
            { id: "review", label: "Owner Review", status: "current" },
          ],
          edges: [{ from: "draft", to: "review", label: "ready" }],
        },
        {
          id: "options",
          type: "OptionMatrix",
          title: "Placement Decision",
          options: [
            {
              label: "Option A — Fold into Files",
              recommended: false,
              badge: "Not recommended",
              scores: [{ k: "Ergonomics", v: "Cramped drawer", tone: "risk" }],
              pros: ["9 sidebar items"],
              cons: ["Mixes plans with screenshots"],
            },
            {
              label: "Option B — Dedicated Studies",
              recommended: true,
              badge: "Recommended",
              scores: [{ k: "Ergonomics", v: "Full-width page", tone: "good" }],
              pros: ["Clean badge count"],
              cons: ["Adds 1 sidebar item"],
            },
          ],
        },
        {
          id: "ba",
          type: "BeforeAfter",
          title: "Report Format",
          before: { kind: "text", label: "Before", text: "Raw markdown dump in reports/." },
          after: { kind: "text", label: "After", text: "Structured GenUI blocks in SQLite." },
        },
        {
          id: "timeline",
          type: "StepTimeline",
          title: "Lifecycle",
          steps: [
            { label: "Queued", status: "done" },
            { label: "Ready for review", status: "current" },
            { label: "Accepted", status: "pending" },
          ],
        },
        {
          id: "risks",
          type: "RiskList",
          title: "Risks",
          items: [
            {
              title: "Schema drift",
              severity: "medium",
              reversibility: "Reversible",
              mitigation: "Pinned by Rust and TS tests.",
            },
          ],
        },
        {
          id: "evidence",
          type: "EvidenceDrawer",
          title: "Schema DDL",
          summary: "0024_studies.sql",
          items: [{ title: "DDL", lang: "sql", content: "CREATE TABLE studies (id TEXT PRIMARY KEY);" }],
        },
      ],
    });

    assert.equal(first.ok, true);
    if (!first.ok) return;
    assert.equal(first.validCount, 12);
    assert.equal(first.errorCount, 0);

    // Check BenchmarkCompare auto-calculation
    const benchEntry = first.blocks[3];
    assert.equal(benchEntry.ok, true);
    if (benchEntry.ok && benchEntry.block.type === "BenchmarkCompare") {
      assert.equal(benchEntry.block.props.items[0].delta, "-61%");
      assert.equal(benchEntry.block.props.items[0].beforeLabel, "18.7 min");
      assert.equal(benchEntry.block.props.items[0].afterLabel, "7.25 min");
      assert.equal(benchEntry.block.props.items[0].tone, "good");
    }

    // Compile to @json-render/core Spec
    const spec = compileStudyVisualToSpec(first);
    assert.equal(spec.root, "study-visual-root");
    assert.equal(spec.elements["study-visual-root"].children?.length, 12);
    assert.equal(spec.elements["block-2"].type, "ArchitectureDiagram");
    assert.equal(spec.elements["block-3"].type, "BenchmarkCompare");
    assert.equal(spec.elements["block-4"].type, "PhaseRoadmap");
    assert.equal(spec.elements["block-5"].type, "FindingCards");

    // Second envelope covers remaining 2 shared primitives (FileRef + ScreenshotCompare)
    const second = parseStudyVisual({
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        { type: "FileRef", fileId: "study_arch_01.png", label: "Architecture Sketch", kind: "image" },
        {
          type: "ScreenshotCompare",
          title: "Before / After UI",
          before: { fileId: "shot_before.png", label: "Before" },
          after: { fileId: "shot_after.png", label: "After" },
        },
      ],
    });
    assert.equal(second.ok, true);
    if (!second.ok) return;
    assert.equal(second.validCount, 2);
    assert.equal(second.errorCount, 0);
  });
});

describe("parseStudyVisual — schema bounds & resilient per-block isolation", () => {
  it("isolates a single malformed or unknown block while keeping valid siblings", () => {
    const parsed = parseStudyVisual({
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        {
          id: "metrics",
          type: "MetricStrip",
          items: [
            { label: "Speed", value: "2.1s" },
            { label: "Size", value: "238 KB" },
          ],
        },
        {
          id: "bad-block",
          type: "UnknownWidgetV9",
          foo: "bar",
        },
        {
          id: "dup-arch",
          type: "ArchitectureDiagram",
          nodes: [
            { id: "same", label: "Node A" },
            { id: "same", label: "Node B" },
          ],
        },
        {
          id: "findings",
          type: "FindingCards",
          title: "Findings",
        },
      ],
    });

    assert.equal(parsed.ok, true);
    if (!parsed.ok) return;
    assert.equal(parsed.validCount, 2);
    assert.equal(parsed.errorCount, 2);
    assert.equal(parsed.blocks[0].ok, true);
    assert.equal(parsed.blocks[1].ok, false);
    assert.equal(parsed.blocks[2].ok, false);
    assert.equal(parsed.blocks[3].ok, true);

    const spec = compileStudyVisualToSpec(parsed);
    assert.equal(spec.elements["block-0"].type, "MetricStrip");
    assert.equal(spec.elements["block-1"].type, "BlockFallback");
    assert.equal(spec.elements["block-2"].type, "BlockFallback");
    assert.equal(spec.elements["block-3"].type, "FindingCards");
  });

  it("enforces schema discriminator, min/max blocks, byte cap, depth cap, and node cap", () => {
    assert.equal(parseStudyVisual({ schema: "wrong.v1", blocks: [] }).ok, false);

    // Below min blocks (< 2)
    const tooFew = parseStudyVisual({
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [{ type: "FindingCards" }],
    });
    assert.equal(tooFew.ok, false);

    // Above max blocks (> 12)
    const tooMany = parseStudyVisual({
      schema: STUDY_VISUAL_SCHEMA,
      blocks: Array.from({ length: 13 }, () => ({ type: "FindingCards" })),
    });
    assert.equal(tooMany.ok, false);

    // Exceeds 48 KiB
    const oversized = parseStudyVisual({
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        { type: "FindingCards", title: "A" },
        { type: "EvidenceDrawer", title: "Huge", items: [{ kind: "code", language: "text", content: "x".repeat(50_000) }] },
      ],
    });
    assert.equal(oversized.ok, false);

    // Exceeds depth > 5 (root=1 -> block=2 -> a=3 -> b=4 -> c=5 -> d=6)
    const tooDeep = parseStudyVisual({
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        { type: "FindingCards" },
        { type: "FindingCards", extra: { a: { b: { c: { d: 1 } } } } },
      ],
    });
    assert.equal(tooDeep.ok, false);

    // Exceeds 80 logical nodes (8 blocks * (1 + 10 phases) = 88 > 80)
    const tooManyNodes = parseStudyVisual({
      schema: STUDY_VISUAL_SCHEMA,
      blocks: Array.from({ length: 8 }, () => ({
        type: "PhaseRoadmap",
        phases: Array.from({ length: 10 }, (_, i) => ({ title: `Phase ${i + 1}` })),
      })),
    });
    assert.equal(tooManyNodes.ok, false);
  });

  it("rejects open narrative fields exceeding 420 chars at block level", () => {
    const parsed = parseStudyVisual({
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        { type: "FindingCards" },
        {
          type: "SummaryCallout",
          tone: "warn",
          title: "Too long",
          text: "a".repeat(STUDY_NARRATIVE_MAX_CHARS + 1),
        },
      ],
    });
    assert.equal(parsed.ok, true);
    if (!parsed.ok) return;
    assert.equal(parsed.validCount, 1);
    assert.equal(parsed.errorCount, 1);
  });
});

describe("checkStudyDigestibility", () => {
  it("passes within caps and reports clear violations when caps are exceeded", () => {
    const valid = checkStudyDigestibility({
      executive_summary: "Concise 2-sentence summary.",
      recommendation: "Approve Option B.",
      status: "ready_for_review",
      visual: {
        schema: STUDY_VISUAL_SCHEMA,
        blocks: [
          {
            type: "MetricStrip",
            items: [
              { label: "A", value: "1" },
              { label: "B", value: "2" },
            ],
          },
          { type: "FindingCards" },
        ],
      },
    });
    assert.equal(valid.ok, true);
    assert.equal(valid.blockCount, 2);

    const invalid = checkStudyDigestibility({
      executive_summary: "x".repeat(STUDY_SUMMARY_MAX_CHARS + 5),
      recommendation: "y".repeat(STUDY_RECOMMENDATION_MAX_CHARS + 5),
      status: "ready_for_review",
      visual: null,
    });
    assert.equal(invalid.ok, false);
    assert.equal(invalid.summaryWithinCap, false);
    assert.equal(invalid.recommendationWithinCap, false);
    assert.equal(invalid.violations.length, 3);
  });
});

describe("extractStudyToc & layoutArchitectureDiagram", () => {
  it("extracts ordered unique TOC sections starting with Executive Brief", () => {
    const visual = {
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        {
          id: "metrics",
          toc: "Key Metrics",
          type: "MetricStrip",
          items: [
            { label: "A", value: "1" },
            { label: "B", value: "2" },
          ],
        },
        { id: "metrics", type: "FindingCards", title: "Audit Findings" },
      ],
    };
    const toc = extractStudyToc({ visual, findings: [] });
    assert.equal(toc.length, 3);
    assert.equal(toc[0].id, "sec-brief");
    assert.equal(toc[1].id, "sec-metrics");
    assert.equal(toc[1].label, "Key Metrics");
    assert.equal(toc[2].id, "sec-metrics-2");
    assert.equal(toc[2].label, "Audit Findings");
  });

  it("computes deterministic SVG layouts for both auto-layered DAGs and explicit coordinates", () => {
    const autoLayout = layoutArchitectureDiagram({
      title: "Auto DAG",
      layers: [
        { id: "ui", label: "UI" },
        { id: "api", label: "API" },
      ],
      nodes: [
        { id: "n1", label: "Board", layer: "ui", files: [], deps: [] },
        { id: "n2", label: "Server", layer: "api", files: [], deps: [] },
      ],
      edges: [
        { from: "n1", to: "n2", label: "HTTP" },
        { from: "n2", to: "n1", label: "SSE" },
      ],
    });
    assert.equal(autoLayout.nodes.length, 2);
    assert.equal(autoLayout.edges.length, 2);
    assert.equal(autoLayout.layerBands.length, 2);
    assert.ok(autoLayout.edges.every((e) => e.path.startsWith("M ") && !e.path.includes("NaN")));
    assert.ok(autoLayout.edges.some((e) => e.isBackEdge));

    const explicitLayout = layoutArchitectureDiagram({
      layers: [],
      nodes: [
        { id: "a", label: "A", x: 10, y: 20, w: 180, h: 64, files: [], deps: [] },
        { id: "b", label: "B", x: 300, y: 20, w: 180, h: 64, files: [], deps: [] },
      ],
      edges: [{ from: "a", to: "b", label: "calls" }],
    });
    assert.equal(explicitLayout.nodes[0].x, 10);
    assert.equal(explicitLayout.nodes[1].x, 300);
    assert.ok(explicitLayout.width >= 480);
  });
});

describe("findings rollup, sorting & REST API path builders", () => {
  it("computes accurate rollups from findings array and summary fallback", () => {
    const findings = [
      {
        code: "M1",
        severity: "medium",
        title: "Medium item",
        evidence: "e",
        proposed_fix: "f",
        status: "fixed",
        linked_task_id: "W100",
        linked_pr: 12,
        linked_question_ref: "",
      },
      {
        code: "C1",
        severity: "critical",
        title: "Critical open",
        evidence: "e",
        proposed_fix: "f",
        status: "open",
        linked_task_id: "",
        linked_pr: null,
        linked_question_ref: "",
      },
      {
        code: "H1",
        severity: "high",
        title: "High unstaffed",
        evidence: "e",
        proposed_fix: "f",
        status: "accepted",
        linked_task_id: "",
        linked_pr: null,
        linked_question_ref: "",
      },
      {
        code: "L1",
        severity: "low",
        title: "Low wontfix",
        evidence: "e",
        proposed_fix: "f",
        status: "wontfix",
        linked_task_id: "",
        linked_pr: null,
        linked_question_ref: "",
      },
    ];

    const rollup = computeFindingsRollup(findings);
    assert.equal(rollup.total, 4);
    assert.equal(rollup.resolved, 2);
    assert.equal(rollup.pct, 50);
    assert.equal(rollup.openCritical, 1);
    assert.equal(rollup.openHigh, 1);
    assert.equal(rollup.unstaffedCriticalHigh, 1);
    assert.equal(formatFindingRollup(rollup), "2/4 resolved (50%)");

    const sorted = sortFindingsBySeverity(findings);
    assert.deepEqual(
      sorted.map((f) => f.code),
      ["C1", "H1", "M1", "L1"],
    );

    const fallbackRollup = computeFindingsRollup([], {
      total: 5,
      fixed: 2,
      wontfix: 1,
      critical_open: 1,
      high_open: 1,
    });
    assert.equal(fallbackRollup.resolved, 3);
    assert.equal(fallbackRollup.pct, 60);
    assert.equal(formatFindingRollup(fallbackRollup), "3/5 resolved (60%)");
    assert.equal(formatFindingRollup(computeFindingsRollup([])), "No findings yet");
  });

  it("builds locked REST API endpoints and recognizes study IDs", async () => {
    assert.equal(buildStudiesListPath(), "studies");
    assert.equal(
      buildStudiesListPath({ kind: "audit", domain: "ci", status: "ready_for_review", q: "cache" }),
      "studies?kind=audit&domain=ci&status=ready_for_review&q=cache",
    );
    assert.equal(isStudyId("AUD-042"), true);
    assert.equal(isStudyId("PLN-018"), true);
    assert.equal(isStudyId("res-011"), true);
    assert.equal(isStudyId("W1668"), false);
    assert.equal(resolveDocumentTheme("midnight"), "midnight");
    assert.equal(resolveDocumentTheme("studio"), "studio");

    const calls = [];
    const mockApi = async (token, path, input) => {
      calls.push({ token, path, input });
      return { ok: true };
    };

    await listStudies("tok", { kind: "plan" }, mockApi);
    await getStudy("tok", "PLN-018", mockApi);
    await createStudy("tok", { kind: "audit", domain: "ci", title: "T", owner_request: "Ask" }, mockApi);
    await decideStudy("tok", "PLN-018", { decision: "request_revision", note: "Add rollout gate" }, mockApi);
    await actOnFinding("tok", "AUD-042", "C1", { action: "accept_create_task" }, mockApi);

    assert.deepEqual(
      calls.map((c) => c.path),
      [
        "studies?kind=plan",
        "studies/PLN-018",
        "studies",
        "studies/PLN-018/decision",
        "studies/AUD-042/findings/C1",
      ],
    );
  });
});

describe("parseStudyVisual — Rust/TS parity for node counts, nested arrays, and UTF-8 bytes", () => {
  it("enforces exact 80/81 logical node boundary including ScreenshotCompare and BeforeAfter", () => {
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
    assert.equal(countStudyLogicalNodes(compareBlocks), 6);

    const exact = {
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        ...compareBlocks,
        {
          type: "MetricStrip",
          items: Array.from({ length: 73 }, (_, i) => ({ label: `m${i}`, value: `${i}` })),
        },
      ],
    };
    assert.equal(countStudyLogicalNodes(exact.blocks), STUDY_VISUAL_MAX_NODES);
    assert.equal(parseStudyVisual(exact).ok, true);

    const over = {
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        ...compareBlocks,
        {
          type: "MetricStrip",
          items: Array.from({ length: 74 }, (_, i) => ({ label: `m${i}`, value: `${i}` })),
        },
      ],
    };
    assert.equal(countStudyLogicalNodes(over.blocks), STUDY_VISUAL_MAX_NODES + 1);
    assert.equal(parseStudyVisual(over).ok, false);
  });

  it("rejects nested arrays exceeding depth 5 and matches exact multibyte UTF-8 byte boundary", () => {
    const deepArrays = {
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        { type: "FindingCards" },
        { type: "FindingCards", nested: [[[[[1]]]]] },
      ],
    };
    assert.equal(parseStudyVisual(deepArrays).ok, false);

    const base = {
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        { type: "FindingCards" },
        { type: "EvidenceDrawer", title: "UTF-8", items: [{ kind: "code", language: "text", content: "" }] },
      ],
    };
    const baseBytes = new TextEncoder().encode(JSON.stringify(base)).length;
    const remaining = STUDY_VISUAL_MAX_BYTES - baseBytes;
    const thaiCount = Math.floor(remaining / 3);
    const asciiPad = remaining % 3;

    const exactUtf8 = {
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        { type: "FindingCards" },
        {
          type: "EvidenceDrawer",
          title: "UTF-8",
          items: [{ kind: "code", language: "text", content: "ก".repeat(thaiCount) + "a".repeat(asciiPad) }],
        },
      ],
    };
    assert.equal(new TextEncoder().encode(JSON.stringify(exactUtf8)).length, STUDY_VISUAL_MAX_BYTES);
    assert.equal(parseStudyVisual(exactUtf8).ok, true);

    const overUtf8 = {
      schema: STUDY_VISUAL_SCHEMA,
      blocks: [
        { type: "FindingCards" },
        {
          type: "EvidenceDrawer",
          title: "UTF-8",
          items: [{ kind: "code", language: "text", content: "ก".repeat(thaiCount) + "a".repeat(asciiPad + 1) }],
        },
      ],
    };
    assert.equal(new TextEncoder().encode(JSON.stringify(overUtf8)).length, STUDY_VISUAL_MAX_BYTES + 1);
    assert.equal(parseStudyVisual(overUtf8).ok, false);
  });
});
