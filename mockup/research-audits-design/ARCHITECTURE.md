# Research, Audits & Architecture Plans — System Architecture

> **Status:** Design & Mockup Proposal (`design/research-audits-architect` based on `main` `9fa3134`)
> **Owner:** Coord Execution & Owner Board
> **Target Migration:** `crates/intake/migrations/0024_studies.sql` (`PRAGMA user_version = 24`, leaving `0023` for parallel CI Journey work)
> **Single Writer:** `crates/intake/src/execution/studies.rs`

---

## 1. Problem Statement & Design Goals

Today, when the owner asks Main to run an audit (CI footprint, modular-monolith architecture, tooling/build speed, database queries, security, UX) or draft an architectural plan, workers write Markdown files into `~/coord/reports/` alongside scratch files (`pr-body-first.md`, `takeover-*.md`, review receipts, temporary logs). Four structural gaps follow:

1. **No structured record or lifecycle.** An audit has no canonical ID, domain, owner ask, status (`queued` → `in_progress` → `ready_for_review` → `accepted` → `in_execution` → `completed` / `superseded` / `archived`), or completion rollup.
2. **Findings vanish into prose.** Severity-ranked findings (`critical`/`high`/`medium`/`low`/`info`) live only inside Markdown tables; accepted P0/P1 findings can quietly go unstaffed with no dropped-work visibility.
3. **No execution graph.** There is no queryable link between a commissioned study, its findings, the follow-up work items (`W####`), pull requests (`#PR`), architecture decision records (`ADR-####`), and owner questions (`T####`).
4. **No executive UX in the Owner Board.** `FeatureFiles` (`Files`) is a filesystem gallery restricted to `HTML` and `Image` previews (`src/owner/artifacts.rs:ArtifactKind`). Markdown audits are invisible on the board and indistinguishable from scratch files on disk.

### Non-Negotiable Constraints (from Coord Architecture)

- **SQLite-first, single-writer store:** All metadata, lifecycle state, findings, and execution links live in `coord.sqlite`, written solely by `crates/intake/src/execution/studies.rs` (enforced by `crates/intake/tests/ownership.rs`). Zero prose-file scraping at read time.
- **Signal vs. noise boundary:** Only explicitly registered studies (`coord study create ...`) appear in the curated Owner Board view. Unregistered scratch `.md` files in `~/coord/reports/` never leak into the UI.
- **2-tool MCP invariant:** Coordinator access extends `coord_read` and `coord_write` with `workflow: "study"` — never a 3rd MCP tool.
- **No direct browser write to worker hosts:** Full report artifacts are served through Coord's authenticated loopback server with `O_NOFOLLOW`, root allowlisting, bounded byte reads, and SHA-256 verification.

---

## 2. Information Architecture & Owner Board Sectioning

### Option Comparison: Where Does It Live in the Navigation?

| Dimension | Option A — Upgrade `Files` → `Library` (tabs: Audits · Plans · Research · Raw Files) | **Option B — Dedicated top-level `Studies` tab beside `Releases` + keep `Files` for visual attachments** |
| :--- | :--- | :--- |
| **Sidebar grammar** | Replaces `Files` (9 items total) | Preserves Coord's 1-word noun grammar (`Overview · Summary · Questions · Work · Releases · Studies · Files · Requests · Messages · Operations`, 10 items) |
| **Badge semantics** | Ambiguous — mixing "2 audits ready for review" with raw screenshot count blurs urgency | Crisp — `counts.studies` shows **only** `ready_for_review` items, matching `counts.questions` (actionable decisions) and `counts.summary` (unread briefings) |
| **Mental model** | Conflates governance records (SQLite entities with findings, owners, acceptance actions) with filesystem attachments (`FeatureFiles` gallery) | Clean separation: **`Studies`** = curated executive governance & knowledge base; **`Files`** = visual mockups & screenshot attachments |
| **Existing deep links** | Requires remapping `OwnerContext.files(W####)` and mixed URL/tab state inside `FeatureFiles.tsx` | Zero regression: `OwnerContext.files(W####)` continues opening `FeatureFiles`; new `OwnerContext.study(AUD-042)` opens the study reader directly |
| **Mobile (`390×844`)** | Nested sub-tabs inside `More → Library` add an extra tap depth | `More → Studies` shows live badge count directly in the sheet; first 4 bottom-bar tabs (`Overview · Summary · Questions · Work`) stay untouched |
| **Executive scan speed** | Requires switching away from visual gallery or mixing card paradigms | Dedicated 1ms-glance KPI strip (`Ready for review · In progress · Open P0/P1 findings · Accepted plans in flight`) + sectioned tabs (`All · Audits · Architecture Plans · Research`) |

### Recommendation: **Option B — Dedicated Top-Level `Studies` Tab**

Add **`Studies`** (Lucide icon: `BookOpenCheck`) immediately after `Releases` and above `Files` in `mockup/src/board.tsx`:

```
Overview · Summary · Questions · Work · Releases · [Studies (2)] · Files · Requests · Messages · Operations
```

**Why Option B wins cleanly:**
1. **Executive signal stays elevated.** Audits and architectural plans are owner-commissioned governance artifacts that require review, acceptance, and tracking into `Work` — they are peers of `Releases` and `Questions`, not raw file attachments.
2. **Noise stays permanently excluded.** `~/coord/reports/pr-body-first.md`, `takeover-*.md`, and temporary worker dumps never enter `studies`. If a worker writes a report without registering it via `coord study`, it remains an unregistered file on disk — never polluting the Owner Board.
3. **Zero friction with `FeatureFiles`.** `Files` retains its exact role as the visual mockup/screenshot gallery (`HTML` + `Image`) linked from `Questions` (`ScreenshotCompare`) and `Work`.

### In-Page Sectioning & UX Hierarchy

Inside `Studies`, the layout optimizes for a **1-millisecond executive scan** followed by deep drill-down without losing list context:

1. **Header & Primary Action:** Title (`Studies`) + subtitle (`Research, Audits & Architecture Plans`) + single primary CTA **`Commission study`** (opens a 2-click modal that drafts/dispatches a structured audit/plan request to Main Coordinator).
2. **Executive KPI Strip (4 clickable filter metrics):**
   - **Ready for review** (`attention` tone) — studies awaiting owner acceptance/decision.
   - **In progress** (`blocked`/indigo tone) — active worker investigations (`queued` + `in_progress`).
   - **Open critical / high findings** (`exception` tone) — count of `open` or unstaffed `accepted` `critical`/`high` findings across all non-archived studies.
   - **Accepted plans in flight** (`progress` tone) — `accepted` + `in_execution` studies actively converting findings into landed `W####` / `#PR` work.
3. **Sectioned Kind Tabs + Domain Filter Chips + Instant Search:**
   - Primary tabs: **`All`** · **`Audits`** · **`Architecture Plans`** · **`Research`** (with live counts).
   - Domain chips: `All domains` · `CI` · `Architecture` · `Tooling` · `Database` · `Security` · `Performance` · `Product` · `UX`.
   - Status filter + instant search across ID (`AUD-042`), title, executive summary, linked `W####` / `#PR` / `ADR-####`, and finding text.
4. **High-Scannability Study Rows / Cards:**
   - Top line: Monospace ID badge (`AUD-042` / `PLN-018` / `RES-011`), kind indicator, domain pill, lifecycle status pill, updated relative timestamp.
   - Headline & 1-line executive takeaway (strictly concise — never a wall of prose).
   - Bottom metadata bar: Findings progress meter (`19/19 fixed` or `2 critical · 3 high open`), assigned worker (`WCI9`), linked references (`W1642`, `#3050`, `ADR-0152`).
5. **Slide-Over / Split Reader Drawer (Click any study):**
   - **Decision Banner & Metadata Ribbon:** Owner ask, assigned worker, reviewer, artifact file path + SHA-256 verification badge, linked tasks/PRs/issues/ADRs/questions.
   - **Executive Summary & Recommendation Callout:** Lead takeaway + concrete recommended direction.
   - **Inner Reader Tabs:**
     - **Findings (`N`)** — filterable by severity & status; each finding shows code (`C1`, `H2`), severity badge, title, evidence snippet, proposed fix, linked `W####`/`#PR`, and one-click owner actions (`Accept & Create Task`, `Ask Question`, `Mark Won't Fix`) that update the progress meter live.
     - **Full Report & Diagrams** — sanitized Markdown typography, inline architecture SVG/Mermaid diagrams, benchmark tables, and a collapsible raw Markdown source viewer.
   - **Sticky Owner Decision Bar:** `Accept Study` / `Accept Plan`, `Request Revision`, `Supersede / Archive`.

---

## 3. SQLite-First Data Model (`0024_studies.sql`)

### Single-Writer Ownership & Schema Invariants

- **Migration file:** `crates/intake/migrations/0024_studies.sql` (`PRAGMA user_version = 24`).
- **Table owner:** `execution` module, single writer `crates/intake/src/execution/studies.rs`.
- **Ownership test registration (`crates/intake/tests/ownership.rs`):**
  - Add `("studies", "execution")` and `("study_findings", "execution")` to `OWNERS`.
  - Add `"studies" | "study_findings" => file == "execution/studies.rs"` to `permitted_execution_crud`.
  - Any other module attempting `INSERT`/`UPDATE`/`DELETE` fails `cargo test --test ownership`.

### DDL Specification (`0024_studies.sql`)

```sql
-- Curated Research, Audits & Architecture Plans registry.
-- Single writer: crates/intake/src/execution/studies.rs.

CREATE TABLE IF NOT EXISTS studies (
    id                 TEXT PRIMARY KEY
                       CHECK (
                           id GLOB 'AUD-[0-9][0-9][0-9]*'
                           OR id GLOB 'PLN-[0-9][0-9][0-9]*'
                           OR id GLOB 'RES-[0-9][0-9][0-9]*'
                       ),
    project            TEXT NOT NULL,
    kind               TEXT NOT NULL
                       CHECK (kind IN ('audit', 'plan', 'research')),
    domain             TEXT NOT NULL
                       CHECK (domain IN (
                           'ci', 'architecture', 'tooling', 'database',
                           'security', 'performance', 'product', 'ux'
                       )),
    status             TEXT NOT NULL DEFAULT 'queued'
                       CHECK (status IN (
                           'queued', 'in_progress', 'ready_for_review',
                           'accepted', 'in_execution', 'completed',
                           'superseded', 'archived'
                       )),
    title              TEXT NOT NULL CHECK (length(trim(title)) > 0),
    executive_summary  TEXT NOT NULL DEFAULT '',
    recommendation     TEXT NOT NULL DEFAULT '',
    owner_request      TEXT NOT NULL DEFAULT '',
    assigned_worker    TEXT NOT NULL DEFAULT '',
    reviewer           TEXT NOT NULL DEFAULT '',
    artifact_path      TEXT NOT NULL DEFAULT '',
    artifact_file_id   TEXT NOT NULL DEFAULT '',
    artifact_sha256    TEXT NOT NULL DEFAULT '',
    superseded_by      TEXT REFERENCES studies(id) ON DELETE SET NULL,
    linked_tasks_json  TEXT NOT NULL DEFAULT '[]'
                       CHECK (json_valid(linked_tasks_json) AND json_type(linked_tasks_json) = 'array'),
    linked_prs_json    TEXT NOT NULL DEFAULT '[]'
                       CHECK (json_valid(linked_prs_json) AND json_type(linked_prs_json) = 'array'),
    linked_issues_json TEXT NOT NULL DEFAULT '[]'
                       CHECK (json_valid(linked_issues_json) AND json_type(linked_issues_json) = 'array'),
    linked_adrs_json   TEXT NOT NULL DEFAULT '[]'
                       CHECK (json_valid(linked_adrs_json) AND json_type(linked_adrs_json) = 'array'),
    linked_questions_json TEXT NOT NULL DEFAULT '[]'
                       CHECK (json_valid(linked_questions_json) AND json_type(linked_questions_json) = 'array'),
    search_text        TEXT NOT NULL DEFAULT '',
    created_at         INTEGER NOT NULL,
    updated_at         INTEGER NOT NULL,
    reviewed_at        INTEGER
);

CREATE TABLE IF NOT EXISTS study_findings (
    id                  INTEGER PRIMARY KEY AUTOINCREMENT,
    study_id            TEXT NOT NULL REFERENCES studies(id) ON DELETE CASCADE,
    code                TEXT NOT NULL CHECK (length(trim(code)) > 0),
    severity            TEXT NOT NULL
                        CHECK (severity IN ('critical', 'high', 'medium', 'low', 'info')),
    title               TEXT NOT NULL CHECK (length(trim(title)) > 0),
    evidence            TEXT NOT NULL DEFAULT '',
    proposed_fix        TEXT NOT NULL DEFAULT '',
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

### Key Schema Design Decisions

1. **Prefix-typed deterministic IDs (`AUD-###`, `PLN-###`, `RES-###`).** Allocated inside `BEGIN IMMEDIATE` by scanning the maximum numeric suffix for that prefix in `studies` (`AUD-001`, `AUD-002`, ...). Zero separate counter table to drift; immediately legible in chat, ledger lines, `W####` notes, and PR titles.
2. **SQLite metadata + linked on-disk Markdown/HTML artifact body.**
   - Why not stuff 40 KB Markdown reports into SQLite columns? Because workers naturally author Markdown reports, Mermaid/SVG diagrams, and companion HTML mockups in `~/coord/reports/studies/<ID>/` (or repo `docs/architecture/`). Keeping the full prose body on disk avoids bloating `coord.sqlite` and lets workers edit with normal file tools while SQLite holds the **authoritative structured index**: status, executive summary, recommendation, findings checklist, links, and `artifact_sha256`.
   - `artifact_file_id` links directly into Coord's safe artifact reader so `GET /api/studies/{id}/artifact` verifies `O_NOFOLLOW`, bounded size (`MAX_STUDY_ARTIFACT_BYTES = 512 KiB`), and SHA-256 freshness before serving `text/markdown; charset=utf-8` or sandboxed `text/html`.
3. **Computed rollups (zero stale counters).** Findings progress (`total`, `open`, `accepted`, `tasked`, `fixed`, `wontfix`, `open_critical`, `open_high`, `unstaffed_accepted_p0_p1`) is aggregated in SQL from `study_findings` on read. Progress bars (`14/16 fixed`) can never drift from actual finding rows.
4. **Lifecycle state machine (validated in `coord_domain::studies`):**

```
queued ──► in_progress ──► ready_for_review ──► accepted ──► in_execution ──► completed
                                │                  │              │
                                ▼                  ▼              ▼
                           in_progress          archived      superseded (with superseded_by)
                         (revision requested)
```

- Transition rules enforced in Rust (`crates/domain/src/studies.rs`):
  - `ready_for_review` requires non-empty `executive_summary` and (for `audit` / `plan`) non-empty `artifact_path`.
  - `superseded` requires a valid `superseded_by` study ID (cannot self-supersede).
  - `completed` warns/blocks if any finding with `status IN ('accepted', 'tasked')` is not yet `fixed` or `wontfix` (unless `--force` is passed with reason).
  - Auto-promotion helper: when the first finding on an `accepted` study transitions to `tasked`, `studies.status` may advance to `in_execution`; when the last non-`wontfix` finding transitions to `fixed`, Coordinator receives a PostToolUse nudge to close the study as `completed`.

5. **Safe pre-migration reads.** Following `crates/intake/src/execution/owner_summary.rs`, every read function checks `PRAGMA user_version >= 24` (or `sqlite_master` table existence) and returns an empty list cleanly if the DB has not migrated yet.

---

## 4. Integration with Existing Coord Systems

### 4.1 Work Board (`W####`) & Dropped-Work Detection
- **Bidirectional references:** `studies.linked_tasks_json` holds study-level tasks (`["W1642","W1648"]`); `study_findings.linked_task_id` holds exact finding-level ownership (`F1 -> W1642`).
- **Owner Board cross-links:** Clicking a `W####` chip inside a study navigates to `Work` filtered to that task; clicking a `AUD-042` badge on a `Work` task navigates to `Studies` with `AUD-042` open.
- **Dropped-work watchdog (`crates/intake/src/execution/exceptions.rs`):** Surfaces a deterministic check when a study has `status IN ('accepted', 'in_execution')` and any `critical` or `high` finding sits in `status = 'accepted'` with empty `linked_task_id` for more than 24h. Accepted P0/P1 audit findings can no longer be silently forgotten.

### 4.2 Owner Questions (`oq`) — Zero Duplicate Prose
- Extend `oq add` / `oq update` with optional `--study <STUDY_ID>` (or link via `coord study link <ID> --question <REF>`).
- When a study needs an owner decision (e.g., picking Option A vs Option B from `PLN-018` or approving a breaking schema change from `AUD-042`), Main publishes a concise `oq` card using `--explainer-json` with a `FileRef` / `StudyRef` pointing to `AUD-042` instead of copy-pasting 1,500 words into `--body`.
- On the Owner Board, the Question card renders a live link badge `From PLN-018 · Open study`, and the Study drawer shows the linked question + recorded owner answer.

### 4.3 Scheduled Owner Summary Page (`06:00 / 12:00 / 21:00` BKK)
- Extend `coord.owner_summary.v1` with an optional `studies_ready` strip (max 3 newly `ready_for_review` studies since the previous slot, showing ID, domain, 1-line takeaway, and finding counts).
- Clicking an item in Summary jumps straight to `go("studies", "AUD-042")`.

### 4.4 Safe Artifact Serving (`src/owner/artifacts.rs` & `src/http_server.rs`)
- Keep `GET /api/files` / `GET /api/files/{id}` strictly focused on visual mockups & images (`Html | Image`).
- Add authenticated study HTTP endpoints in `src/owner/studies.rs` (wired in `src/http_server.rs`):
  - `GET /api/studies?kind=&domain=&status=&q=` — list studies with computed finding rollups + KPI counts.
  - `GET /api/studies/{id}` — single study detail, all `study_findings`, resolved linked task/PR statuses from `tracker_tasks`/`tracker_prs`.
  - `GET /api/studies/{id}/artifact` — safe `O_NOFOLLOW` read of `artifact_path` (validated against `COORD_REPORTS` / `COORD_HANDOFF` / configured repo `docs/` root, max `512 KiB`, `X-Artifact-Sha256-Match: true|false`, strict `ARTIFACT_CSP` on HTML).
  - `POST /api/studies/commission` — owner submits a new study request from the UI modal; creates a `queued` study row AND captures an owner request/notification for Main Coordinator (reuses existing SSE `question_events.notify_board()`).
  - `POST /api/studies/{id}/decision` — owner executes `accept | request_revision | archive | supersede` from the Reader Decision Bar (invalidates `board_cache`, notifies SSE).
  - `POST /api/studies/{id}/findings/{code}/action` — owner executes `accept_and_task | ask_question | wontfix` directly from the Findings table.

---

## 5. Phased Implementation Plan (Vertical Slices & Ratchets)

Every slice is independently shippable, testable via `scripts/verify`, and respects `AGENTS.md` ownership boundaries.

| Phase | Slice & Scope | Owned Files | Verification & Architecture Ratchets |
| :--- | :--- | :--- | :--- |
| **Phase 1** | **Domain rules + SQLite store + CLI** (`0024_studies.sql`, state machine, ID generator, `coord study ...` CLI) | `crates/domain/src/studies.rs`, `crates/intake/migrations/0024_studies.sql`, `crates/intake/src/execution/studies.rs`, `crates/intake/tests/ownership.rs`, `src/main.rs` | `cargo test --test ownership` proves single-writer enforcement; unit + disposable SQLite tests cover state transitions, concurrent ID minting, JSON checks, pre-migration read safety. |
| **Phase 2** | **2-Tool MCP + Coordinator Skill + Hooks** (`workflow: "study"` in `coord_read`/`coord_write`, `skills/coord/audits.md`, hook updates) | `src/mcp.rs`, `skills/coord/SKILL.md`, `skills/coord/vps.md`, `skills/coord/audits.md`, `hooks/coord-event-checklist.sh`, `hooks/coord-tool-guard.sh`, `hooks/coord-post-nudge.sh`, `hooks/coord-reground.sh`, `hooks/test-hooks.sh` | MCP test asserts **exactly 2 tools** (`coord_read`, `coord_write`) and rejects unknown study fields; `hooks/test-hooks.sh` covers positive triggers and zero-false-positive cases. |
| **Phase 3** | **Owner HTTP API + Safe Artifact Reader** (`/api/studies*`, `O_NOFOLLOW` Markdown reader, SSE invalidation) | `src/owner/studies.rs`, `src/owner/mod.rs`, `src/http_server.rs` | Integration tests verify auth key enforcement, symlink/traversal rejection, `512 KiB` cap, SHA-256 drift flag, and owner decision mutations. |
| **Phase 4** | **Owner Board UI (`Studies` page + Reader Drawer + Commission Modal)** | `mockup/src/components/Studies.tsx`, `mockup/src/lib/studies.ts`, `mockup/src/board.tsx` | React build + Vitest tests + Playwright visual verification at `1440×900` (Studio Light & Midnight Dark) and `390×844` mobile with 0 console errors & 0 horizontal overflow. |
| **Phase 5** | **Cross-System Rollups & Backfill** (dropped-work check for unstaffed P0/P1 findings, `oq --study`, Summary `studies_ready` highlight, optional one-time curator import script for top existing `~/coord/reports/*.md` audits) | `crates/intake/src/execution/exceptions.rs`, `crates/intake/src/execution/oq_rich.rs`, `crates/intake/src/execution/owner_summary.rs`, `scripts/import-legacy-studies.py` | Rejection tests for unstaffed P0/P1 findings; idempotent backfill dry-run test ensuring scratch files (`pr-body*.md`, `takeover-*.md`) are skipped. |

---

## 6. Failure Modes & Mitigations

| Failure Mode | Mitigation |
| :--- | :--- |
| Worker edits the Markdown report on disk after Main marks it `ready_for_review` | `artifact_sha256` is captured on `coord study update --artifact`. `GET /api/studies/{id}/artifact` computes current SHA-256 and sets `stale_artifact: true` in the header/UI so the owner sees if the file changed after review. |
| Worker dumps an audit straight into `~/coord/reports/` without registering it | Unregistered files never appear in `Studies`; `coord-event-checklist.sh` reminds Main at prompt time to call `coord study create` BEFORE dispatching any audit/plan worker. |
| Owner accepts an audit with 3 critical findings, then they stall unstaffed | `study_findings` tracks per-finding status; `coord-reground.sh` surfaces unstaffed accepted P0/P1 counts on every `SessionStart`, and `exceptions.rs` flags them after 24h. |
| Markdown artifact contains malicious HTML/script or symlink escape | Reader reuses `src/owner/artifacts.rs` `O_NOFOLLOW` + canonical root prefix check + `512 KiB` cap; frontend renders Markdown via a strict AST sanitizer with raw HTML disabled and HTML artifacts inside `sandbox=""` iframes. |
| Concurrent `coord study create` races on ID generation | Sequence allocation (`AUD-###`) runs inside `BEGIN IMMEDIATE` SQLite transaction using the same `busy_timeout(15s)` writer lock as `oq` and `work`. |
