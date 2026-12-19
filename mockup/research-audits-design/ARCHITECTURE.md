# Research, Audits & Architecture Plans — System Architecture

> **Status:** Design & Mockup Proposal v2 — Standalone Study Pages + Unified Generative UI + Hard Digestibility Gates (`design/research-audits-architect` based on `main` `9fa3134`)
> **Owner:** Coord Execution & Owner Board
> **Target Migration:** `crates/intake/migrations/0024_studies.sql` (`PRAGMA user_version = 24`, leaving `0023` for parallel CI Journey work)
> **Single Writer:** `crates/intake/src/execution/studies.rs`
> **GenUI Schema:** `coord.study_visual.v1` (extends Coord's existing `@json-render/react` catalog in `mockup/src/questions/Visual.tsx` + `explainer.ts`)

---

## 1. Problem Statement & Core Architectural Principles

Today, when the owner asks Main to run an audit (CI footprint, modular-monolith architecture, tooling/build speed, database queries, security, UX) or draft an architectural plan, workers dump long Markdown walls into `~/coord/reports/` mixed with scratch files (`pr-body-first.md`, `takeover-*.md`, temporary logs). Four structural failures follow:

1. **Unreadable prose walls.** Long `.md` dumps bury executive decisions, metrics, architecture boundaries, and P0/P1 findings under paragraphs of raw text.
2. **No dedicated standalone reading surface.** Architecture plans and audits deserve a full-width, executive-grade standalone document page (plus clean exportable/printable standalone HTML) — not a cramped side drawer or a raw file browser.
3. **No structured record, lifecycle, or findings graph.** Findings cannot be tracked (`open → accepted → tasked → fixed | wontfix`), linked to `W####` / `#PR` / `ADR-####` / `oq`, or caught by dropped-work checks when accepted P0/P1 items go unstaffed.
4. **No signal-vs-noise boundary.** `FeatureFiles` (`Files`) is a visual mockup/screenshot gallery (`HTML` + `Image` only in `src/owner/artifacts.rs`), while unregistered `.md` scratch files pollute `~/coord/reports/`.

### Non-Negotiable Constraints

- **SQLite-first, single-writer store:** All metadata, lifecycle state, `visual_json` (`coord.study_visual.v1`), `html_digest`, findings, and execution links live in `coord.sqlite`, written exclusively by `crates/intake/src/execution/studies.rs` (enforced by `crates/intake/tests/ownership.rs`).
- **One unified Generative UI engine:** Reuse Coord's existing `@json-render/react` + Zod catalog (`mockup/src/questions/explainer.ts`, `Visual.tsx`, `ExplainerPrimitives.tsx`) — **zero second visual engine**, 100% CSP-safe, zero `eval`, native Studio Light & Midnight Dark tokens.
- **Hard digestibility enforcement (zero text walls):** Executive summary (`<= 280 chars`), recommendation (`<= 220 chars`), mandatory `visual_json` (`>= 2` structured blocks on `ready_for_review`), and narrative block cap (`<= 420 chars`) enforced at Rust, Hook, and Skill layers.
- **2-tool MCP invariant:** Coordinator access extends `coord_read` and `coord_write` with `workflow: "study"` — never a 3rd MCP tool.

---

## 2. Information Architecture & Standalone Study Page UX

### Navigation Placement: Option B — Dedicated Top-Level `Studies` Tab

Compare **Option A** (fold Audits/Plans/Research into `Files` → `Library`) vs **Option B** (add dedicated top-level `Studies` tab beside `Releases` and keep `Files` strictly for visual mockups/screenshots):

| Dimension | Option A — Upgrade `Files` → `Library` | **Option B — Top-level `Studies` tab beside `Releases` (Recommended)** |
| :--- | :--- | :--- |
| **Sidebar grammar** | Replaces `Files` (9 items) | Preserves Coord's 1-word noun grammar (`Overview · Summary · Questions · Work · Releases · Studies · Files · Requests · Messages · Operations`) |
| **Badge semantics** | Mixes urgent reviews with screenshot counts | `counts.studies` shows **only** `ready_for_review` items, matching `counts.questions` and `counts.summary` |
| **Mental model** | Conflates governance docs with filesystem attachments | **`Studies`** = curated SQLite + GenUI plans/audits/research; **`Files`** = visual mockups/screenshots (`OwnerContext.files(W####)`) |
| **Deep links** | Requires remapping `FeatureFiles` routes | Zero regression on `Files`; adds `OwnerContext.study("PLN-018")` routing directly to the full-width Standalone Study Page |

### Two-Level Owner Board Experience (Zero Cramped Drawers!)

#### View 1 — Studies Index (`/studies`)
- **Executive KPI Strip (4 clickable filters):** `Ready for your review` · `In progress` · `Open critical / high findings` · `Accepted plans in flight`.
- **Sectioned Kind Tabs:** `All` · `Audits` (`CI · Arch · Tooling · DB · Security`) · `Architecture Plans` · `Research` + domain chips + status dropdown + instant search.
- **High-scannability Study Rows:** Monospace ID (`PLN-018`, `AUD-042`, `RES-011`), domain pill, lifecycle status, concise executive summary (`<= 280 chars`), findings rollup meter, assigned worker, linked `W####` / `#PR` / `ADR-####` / `OQ`, and **`Open Plan / Study →`** affordance.
- **2-Click `+ Commission study` Modal:** Pre-filled templates for CI, Architecture, Tooling, and DB audits that generate a `coord study create` dispatch for Main Coordinator.

#### View 2 — Dedicated Full-Width Standalone Study Page (`/studies/{ID}`)
Clicking any study transitions cleanly from the index into a **full-canvas Standalone Document Page** (replacing slide-over drawers completely):

1. **Top Document Bar:**
   - Breadcrumb `← All Studies / PLN-018` (returns to index without losing filter context).
   - **`Reader / Standalone HTML`** focus toggle — collapses the left Coord sidebar for full-bleed, distraction-free executive reading.
   - **`Open Standalone HTML`** — opens `GET /api/studies/{id}/document` in a clean browser tab (self-contained, CSP-safe, theme-aware HTML rendered from `coord.study_visual.v1` — zero raw Markdown walls).
   - **`Print / Save HTML`** — invokes clean `@media print` / standalone HTML download.
2. **Two-Column Executive Document Grid (Desktop) / Stacked Flow (Mobile `390×844`):**
   - **Sticky Left Table of Contents (`216px`):** Auto-generated from the GenUI blocks (`Executive Brief`, `Key Metrics`, `System Architecture`, `Design Trade-offs`, `Phased Rollout`, `Findings`, `Supporting Evidence`) with live scroll-spy highlight + compact execution metadata card (Worker, Reviewer, Verified SHA, linked `W####` / `#PR` / `ADR` / `OQ`).
   - **Generous Main Reading Canvas (`max-width: 920px`):** Renders the **Executive TL;DR + Recommendation** header followed by the live `@json-render/react` **`coord.study_visual.v1`** GenUI blocks — interactive SVG `ArchitectureDiagram`, `BenchmarkCompare` bars, `OptionMatrix`, `PhaseRoadmap`, actionable `FindingCards`, `RiskList`, and collapsed-by-default `EvidenceDrawer`.
3. **Pinned Bottom Owner Decision Bar:**
   - Always visible at the bottom of the standalone page: **`Accept Plan`** / **`Accept Study`**, **`Request Revision`**, **`Supersede / Archive`**, plus quick link to open/create a linked Owner Question.

---

## 3. Unified Generative UI Engine (`coord.study_visual.v1`)

Coord already ships a production, CSP-safe Generative UI renderer powered by `@json-render/core` + `@json-render/react` + Zod:
- `crates/domain/src/constants.rs` (`EXPLAINER_BLOCK_TYPES`, `EXPLAINER_SCHEMA_VERSION`)
- `mockup/src/questions/explainer.ts` (`BLOCK_SCHEMAS`, Zod validation, `countLogicalNodes`, `compileExplainerToSpec`)
- `mockup/src/questions/Visual.tsx` (`defineCatalog`, `defineRegistry`, `JSONUIProvider`, `Renderer`)
- `mockup/src/questions/ExplainerPrimitives.tsx` (10 accessible, Studio Light / Midnight Dark primitives)
- `crates/intake/tests/oq_rich.rs:1230` (cross-language drift test pinning Rust `EXPLAINER_BLOCK_TYPES` to TS `BLOCK_SCHEMAS`)

**Architecture Decision: Single Shared Catalog, Zero Second Visual Engine.**
Extract the shared Zod schemas + React primitives into `mockup/src/visual/` (re-exported by `mockup/src/questions/Visual.tsx` for 100% backwards compatibility on Questions) and register **4 Study/Plan primitives** alongside the 10 existing primitives:

### 3.1 Primitive Catalog (`14` total = `10` shared + `4` new)

| Primitive | Source | Purpose & Interactive Behavior |
| :--- | :--- | :--- |
| `SummaryCallout` | Shared (existing) | High-signal executive banner (recommendation, blast radius, decision frame; text `<= 360 chars`) |
| `MetricStrip` | Shared (existing) | 2–4 tabular-nums KPI tiles with tone (`good`, `warn`, `risk`, `info`, `neutral`) |
| `FlowDiagram` | Shared (existing) | Directed flow SVG with clickable node inspector |
| `OptionMatrix` | Shared (existing) | Side-by-side option comparison with pros/cons and recommended highlight |
| `BeforeAfter` | Shared (existing) | Split or toggle comparison of Current vs. Proposed wireframe/fields/text/screenshot |
| `StepTimeline` | Shared (existing) | Compact ordered stage rail with statuses (`done`, `current`, `blocked`, `pending`) |
| `RiskList` | Shared (existing) | Scannable risk rows with severity, reversibility pill (`reversible`/`partial`/`one-way`), mitigation |
| `EvidenceDrawer` | Shared (existing) | **Collapsed-by-default** tray for deep SQL, logs, diffs, key-value facts, and refs (keeps main canvas clean!) |
| `FileRef` | Shared (existing) | Safe Coord catalog reference resolved via `/api/files` |
| `ScreenshotCompare` | Shared (existing) | Interactive side-by-side or wipe visual comparison of two catalog screenshots |
| **`ArchitectureDiagram`** | **New (Study/Plan)** | Layered/DAG interactive inline SVG (`layers[]`, `nodes[]`, `edges[]`). Clicking/keyboard-selecting any node opens an inline inspector showing **Decision Owner**, **Owned File Path(s)**, **Hard Invariant**, and **Allowed Dependencies**. |
| **`BenchmarkCompare`** | **New (Study/Plan)** | Visual before/after horizontal comparison bars with tabular values and delta % badges (`18m 40s → 7m 15s · -61%`, `14 → 3 queries · -79%`). |
| **`PhaseRoadmap`** | **New (Study/Plan)** | Phased implementation cards (`phase`, `title`, `status`, `risk`, `ownedFiles[]`, `verificationGate`, `summary <= 220 chars`). |
| **`FindingCards`** | **New (Study/Plan)** | Severity-ranked actionable finding cards hydrated live from SQLite `study_findings` (`code`, `severity`, `title`, `evidence`, `proposed_fix`, `status`, linked `W####`/`#PR`/`OQ`) with `@json-render/react` action bindings: **`Accept & Create Task`**, **`Ask Question`**, **`Won't Fix`**, **`Mark Fixed`**. |

### 3.2 Budget & Safety Bounds (`coord.study_visual.v1`)

Defined once in `crates/domain/src/constants.rs` and mirrored in `mockup/src/visual/studyVisual.ts` (enforced by a Rust ↔ TS drift test matching `oq_rich.rs:1230`):

| Constant | Value | Rationale |
| :--- | :--- | :--- |
| `STUDY_VISUAL_SCHEMA_VERSION` | `"coord.study_visual.v1"` | Explicit schema discriminator |
| `STUDY_VISUAL_MAX_BYTES` | `48 * 1024` (48 KiB) | Rich enough for full multi-section plans while keeping SQLite rows & renders instant |
| `STUDY_VISUAL_MIN_BLOCKS` | `2` | Guarantees every study ready for review has structured visual depth (not a lone text box) |
| `STUDY_VISUAL_MAX_BLOCKS` | `12` | Caps document sprawl so every study stays scannable in <3 minutes |
| `STUDY_VISUAL_MAX_DEPTH` | `5` | Structural JSON depth bound; rejects recursive/nested layout trees |
| `STUDY_VISUAL_MAX_NODES` | `80` | Bounds total logical items (`blocks + nodes + metrics + findings + phases + risks`) |
| `STUDY_MAX_SUMMARY_CHARS` | `280` | Hard cap on `studies.executive_summary` (1–2 crisp sentences) |
| `STUDY_MAX_RECOMMENDATION_CHARS` | `220` | Hard cap on `studies.recommendation` (1 concrete decision line) |
| `STUDY_MAX_NARRATIVE_BLOCK_CHARS` | `420` | Hard cap on any open narrative/prose field inside `visual_json` (deep logs/SQL/diffs go inside collapsed `EvidenceDrawer`) |
| **CSP / Runtime Safety** | Zero `eval`, zero raw HTML injection, inline SVG only | Matches existing `ExplainerPrimitives.tsx` (`RichText` backtick-only formatter + strict Zod schemas) |

### 3.3 Server-Rendered Standalone HTML (`GET /api/studies/{id}/document`)

Every study can be opened, printed, or archived as a **clean, self-contained HTML document** without requiring the full React SPA:
- **Endpoint:** `GET /api/studies/{id}/document[?theme=studio|midnight]` (authenticated via Owner Key / Tailscale middleware in `src/http_server.rs`).
- **Renderer (`src/owner/studies_html.rs`):** Deterministic Rust HTML builder that renders `studies` metadata + validated `visual_json` (`coord.study_visual.v1`) + live `study_findings` using Coord's exact Studio Light & Midnight Dark CSS tokens, semantic inline SVG diagrams, horizontal `BenchmarkCompare` bars, print stylesheet (`@media print`), and strict CSP (`default-src 'none'; style-src 'unsafe-inline'; img-src data:; base-uri 'none'; form-action 'none'`).
- **Integrity (`html_digest`):** `studies.html_digest` stores the SHA-256 of the rendered canonical standalone HTML payload (recomputed whenever `visual_json`, metadata, or findings change) for `ETag` caching (`If-None-Match`) and tamper-evident review receipts.
- **No raw Markdown walls:** Optional companion `artifact_path` (`.md` or `.html`) stays accessible inside a collapsed `EvidenceDrawer` / appendix link, never replacing the clean GenUI HTML document as the primary reading experience.

---

## 4. Hard Digestibility Enforcement (3-Layer Zero Text-Wall Guarantee)

Just as Coord prevents wall-of-text Owner Questions via `MAX_UNSTRUCTURED_BODY_CHARS = 350` in `oq_rich.rs` and `coord-tool-guard.sh`, Studies enforce digestibility across **3 independent layers**:

| Layer | File | Hard Rule Enforced |
| :--- | :--- | :--- |
| **Layer 1: Rust Domain & SQLite Writer** | `crates/domain/src/studies.rs` + `crates/intake/src/execution/studies.rs` | Rejects (`invalid_input`) if `executive_summary > 280 chars`, `recommendation > 220 chars`, any open narrative field in `visual_json > 420 chars`, or transitioning to `ready_for_review` without a valid `coord.study_visual.v1` payload containing `2..=12` blocks (`<= 48 KiB`, depth `<= 5`, `<= 80` nodes) and (for `audit`) at least 1 `FindingCards` / `study_findings` entry. |
| **Layer 2: PreToolUse Hook Guard** | `hooks/coord-tool-guard.sh` (`Bash\|mcp__coord__coord_write`) | Immediately blocks (`exit 2`) any `coord study update ... --status ready_for_review` missing `--visual-json` / `visual`, exceeding `280`/`220` char summary/recommendation caps, or passing raw worker host paths (`/home/pat/...`) on `--artifact`. |
| **Layer 3: Skill & Worker Contract** | `skills/coord/audits.md` | Instructs Main to require every worker to produce `visual.json` (`coord.study_visual.v1`) + `findings.json` using the copy-pasteable compact template, keeping logs/SQL/diffs inside collapsed `EvidenceDrawer` items. |

---

## 5. SQLite-First Data Model (`0024_studies.sql`)

- **Migration:** `crates/intake/migrations/0024_studies.sql` (`PRAGMA user_version = 24`).
- **Single Writer:** `crates/intake/src/execution/studies.rs`.
- **Ownership Ratchet (`crates/intake/tests/ownership.rs`):** Register `("studies", "execution")` and `("study_findings", "execution")` in `OWNERS`, and map both exclusively to `file == "execution/studies.rs"` in `permitted_execution_crud`.

```sql
-- Curated Research, Audits & Architecture Plans registry with GenUI visual payloads.
-- Single writer: crates/intake/src/execution/studies.rs.

CREATE TABLE IF NOT EXISTS studies (
    id                    TEXT PRIMARY KEY
                          CHECK (
                              id GLOB 'AUD-[0-9][0-9][0-9]*'
                              OR id GLOB 'PLN-[0-9][0-9][0-9]*'
                              OR id GLOB 'RES-[0-9][0-9][0-9]*'
                          ),
    project               TEXT NOT NULL,
    kind                  TEXT NOT NULL
                          CHECK (kind IN ('audit', 'plan', 'research')),
    domain                TEXT NOT NULL
                          CHECK (domain IN (
                              'ci', 'architecture', 'tooling', 'database',
                              'security', 'performance', 'product', 'ux'
                          )),
    status                TEXT NOT NULL DEFAULT 'queued'
                          CHECK (status IN (
                              'queued', 'in_progress', 'ready_for_review',
                              'accepted', 'in_execution', 'completed',
                              'superseded', 'archived'
                          )),
    title                 TEXT NOT NULL CHECK (length(trim(title)) > 0 AND length(title) <= 160),
    executive_summary     TEXT NOT NULL DEFAULT ''
                          CHECK (length(executive_summary) <= 280),
    recommendation        TEXT NOT NULL DEFAULT ''
                          CHECK (length(recommendation) <= 220),
    owner_request         TEXT NOT NULL DEFAULT '',
    assigned_worker       TEXT NOT NULL DEFAULT '',
    reviewer              TEXT NOT NULL DEFAULT '',
    visual_json           TEXT NOT NULL DEFAULT ''
                          CHECK (
                              visual_json = ''
                              OR (json_valid(visual_json) AND json_type(visual_json) = 'object')
                          ),
    html_digest           TEXT NOT NULL DEFAULT '',
    artifact_path         TEXT NOT NULL DEFAULT '',
    artifact_file_id      TEXT NOT NULL DEFAULT '',
    artifact_sha256       TEXT NOT NULL DEFAULT '',
    superseded_by         TEXT REFERENCES studies(id) ON DELETE SET NULL,
    linked_tasks_json     TEXT NOT NULL DEFAULT '[]'
                          CHECK (json_valid(linked_tasks_json) AND json_type(linked_tasks_json) = 'array'),
    linked_prs_json       TEXT NOT NULL DEFAULT '[]'
                          CHECK (json_valid(linked_prs_json) AND json_type(linked_prs_json) = 'array'),
    linked_issues_json    TEXT NOT NULL DEFAULT '[]'
                          CHECK (json_valid(linked_issues_json) AND json_type(linked_issues_json) = 'array'),
    linked_adrs_json      TEXT NOT NULL DEFAULT '[]'
                          CHECK (json_valid(linked_adrs_json) AND json_type(linked_adrs_json) = 'array'),
    linked_questions_json TEXT NOT NULL DEFAULT '[]'
                          CHECK (json_valid(linked_questions_json) AND json_type(linked_questions_json) = 'array'),
    search_text           TEXT NOT NULL DEFAULT '',
    created_at            INTEGER NOT NULL,
    updated_at            INTEGER NOT NULL,
    reviewed_at           INTEGER
);

CREATE TABLE IF NOT EXISTS study_findings (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    study_id            TEXT NOT NULL REFERENCES studies(id) ON DELETE CASCADE,
    code                TEXT NOT NULL CHECK (length(trim(code)) > 0),
    severity            TEXT NOT NULL
                        CHECK (severity IN ('critical', 'high', 'medium', 'low', 'info')),
    title               TEXT NOT NULL CHECK (length(trim(title)) > 0 AND length(title) <= 140),
    evidence            TEXT NOT NULL DEFAULT '' CHECK (length(evidence) <= 320),
    proposed_fix        TEXT NOT NULL DEFAULT '' CHECK (length(proposed_fix) <= 320),
    status              TEXT NOT NULL DEFAULT 'open'
                        CHECK (status IN ('open', 'accepted', 'tasked', 'fixed', 'wontfix')),
    linked_task_id      TEXT NOT NULL DEFAULT '',
    linked_pr           INTEGER,
    linked_question_ref TEXT NOT NULL DEFAULT '',
    created_at          INTEGER NOT NULL,
    updated_at          INTEGER NOT NULL,
    UNIQUE (study_id, code)
);

CREATE INDEX IF NOT EXISTS idx_studies_proj_status
    ON studies(project, status, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_studies_proj_kind_domain
    ON studies(project, kind, domain, updated_at DESC);
CREATE INDEX IF NOT EXISTS idx_study_findings_study
    ON study_findings(study_id, status, severity);
CREATE INDEX IF NOT EXISTS idx_study_findings_task
    ON study_findings(linked_task_id) WHERE linked_task_id != '';

PRAGMA user_version = 24;
```

### Lifecycle State Machine (`crates/domain/src/studies.rs`)

```
queued ──► in_progress ──► ready_for_review ──► accepted ──► in_execution ──► completed
                                │                  │              │
                                ▼                  ▼              ▼
                           in_progress          archived      superseded (with superseded_by)
                         (revision requested)
```

- `ready_for_review` requires non-empty `executive_summary` (`<= 280`), non-empty `recommendation` (`<= 220`), and valid `visual_json` (`coord.study_visual.v1`, `>= 2` blocks).
- `superseded` requires a distinct valid `superseded_by` study ID.
- Pre-migration reads check `PRAGMA user_version >= 24` and return empty cleanly (matching `owner_summary.rs`).

---

## 6. Integration & HTTP API Surface

### Authenticated Owner Endpoints (`src/owner/studies.rs` + `src/owner/studies_html.rs`)

| Route | Purpose |
| :--- | :--- |
| `GET /api/studies?kind=&domain=&status=&q=` | List studies with computed finding rollups and KPI strip counts (omits heavy `visual_json` body for fast index load). |
| `GET /api/studies/{id}` | Full standalone study payload: metadata, validated `visual_json`, all `study_findings`, resolved task/PR states, and `html_digest`. |
| `GET /api/studies/{id}/document` | Self-contained, CSP-safe, Studio Light / Midnight Dark **Standalone HTML Document** rendered deterministically from `coord.study_visual.v1` + `ETag: W/"<html_digest>"`. |
| `GET /api/studies/{id}/artifact` | Optional verified appendix file read (`O_NOFOLLOW`, root allowlist, `512 KiB` cap, SHA-256 freshness header). |
| `POST /api/studies/commission` | Owner commissions a new study from the UI modal (`queued` row + Main Coordinator signal + SSE notify). |
| `POST /api/studies/{id}/decision` | Owner executes `accept | request_revision | complete | archive | supersede` from the pinned Decision Bar. |
| `POST /api/studies/{id}/findings/{code}/action` | Live `FindingCards` action (`accept_and_task | ask_question | wontfix | mark_fixed`), updating SQLite + recomputing `html_digest` + notifying SSE. |

### Cross-System Links
- **Work (`W####`) & Dropped-Work Watchdog:** `exceptions.rs` flags accepted `critical`/`high` findings with empty `linked_task_id` after 24h; clicking `W####` on a study opens `Work` filtered to that task and vice versa.
- **Owner Questions (`oq`):** `oq add --study AUD-042` links directly to the Standalone Study Page (`From AUD-042 · Open Study`) — zero duplicated prose.
- **Owner Summary (`06:00 / 12:00 / 21:00` BKK):** Optional `studies_ready` strip (max 3) deep-links straight into `/studies/{ID}`.

---

## 7. Phased Implementation Plan & Ratchets

| Phase | Vertical Slice | Owned Files | Verification & Ratchets |
| :--- | :--- | :--- | :--- |
| **Phase 1** | **Domain validation (`coord.study_visual.v1` + char caps) + SQLite `0024_studies.sql` + `coord study` CLI** | `crates/domain/src/constants.rs`, `crates/domain/src/studies.rs`, `crates/intake/migrations/0024_studies.sql`, `crates/intake/src/execution/studies.rs`, `crates/intake/tests/ownership.rs`, `src/main.rs` | `cargo test --test ownership` enforces single writer; unit + SQLite tests reject `>280` summary, `>220` recommendation, `>420` narrative blocks, `<2` visual blocks, `>48 KiB` payloads. |
| **Phase 2** | **2-Tool MCP (`workflow: "study"`) + `skills/coord/audits.md` + 3-layer Hook guards** | `src/mcp.rs`, `skills/coord/SKILL.md`, `skills/coord/vps.md`, `skills/coord/audits.md`, `hooks/coord-event-checklist.sh`, `hooks/coord-tool-guard.sh`, `hooks/coord-post-nudge.sh`, `hooks/coord-reground.sh`, `hooks/test-hooks.sh` | MCP test asserts **strictly 2 tools** (`coord_read`, `coord_write`); `hooks/test-hooks.sh` tests PreToolUse blocks on missing `--visual-json` and oversized summaries. |
| **Phase 3** | **Owner HTTP API + Deterministic Standalone HTML Renderer** (`/api/studies*`, `/api/studies/{id}/document`) | `src/owner/studies.rs`, `src/owner/studies_html.rs`, `src/owner/mod.rs`, `src/http_server.rs` | Auth tests, CSP header assertions on `/document`, `ETag`/`html_digest` tests, `O_NOFOLLOW` symlink rejection on `/artifact`. |
| **Phase 4** | **Unified `@json-render/react` Catalog Extension + Standalone Study Page UI** | `mockup/src/visual/*`, `mockup/src/questions/Visual.tsx`, `mockup/src/components/Studies.tsx`, `mockup/src/components/StudyPage.tsx`, `mockup/src/board.tsx` | Rust ↔ TS `STUDY_VISUAL_BLOCK_TYPES` drift test (mirroring `oq_rich.rs:1230`); Vitest unit tests for 4 new primitives; Playwright visual QA at `1440×900` (Studio Light + Midnight Dark) & `390×844` mobile. |
| **Phase 5** | **Cross-System Rollups & Curator Import** (`exceptions.rs` unstaffed P0/P1 watchdog, `oq --study`, Summary `studies_ready`) | `crates/intake/src/execution/exceptions.rs`, `crates/intake/src/execution/oq_rich.rs`, `crates/intake/src/execution/owner_summary.rs`, `scripts/import-legacy-studies.py` | Watchdog rejection tests + idempotent backfill test verifying scratch `.md` files are skipped. |
