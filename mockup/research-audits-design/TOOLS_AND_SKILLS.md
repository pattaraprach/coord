# Coordinator Tools, 2-Tool MCP, Skills & Hooks Contract

> **Scope:** Exact CLI, MCP (`coord_read` / `coord_write` — strictly 2 tools), Coordinator Skill (`skills/coord/`), and Hook (`hooks/`) design for **Research, Audits & Architecture Plans**.
> **Authoring Discipline:** Follows `writing-for-agents` — single source of truth, progressive disclosure, leading words, positive instructions, and checkable completion criteria.

---

## 1. CLI Contract (`coord study ...`)

Registered as a passthrough subcommand in `src/main.rs` (`PASSTHROUGH_COMMANDS`, alongside `work`, `oq`, `followup`), so `with_default_db` resolves `COORD_DB` / `/var/lib/coord/coord.sqlite` automatically. Running `coord study` with no arguments prints usage JSON (the environment is the source of truth for flags).

### 1.1 Commands & Flags

| Command | Purpose & Behavior |
| :--- | :--- |
| `coord study create <kind> --domain <d> --title "..." --ask "..." [--who <worker>] [--task W####] [--issue ERP-###] [--project <repo>]` | Mints next sequential ID (`audit -> AUD-###`, `plan -> PLN-###`, `research -> RES-###`) inside `BEGIN IMMEDIATE`. Sets initial status to `in_progress` if `--who` is supplied, else `queued`. Returns full study JSON including minted `id`. |
| `coord study update <ID> [--status <S>] [--summary "..."] [--recommendation "..."] [--artifact <path>] [--who <worker>] [--reviewer <name>] [--title "..."] [--domain <d>] [--force]` | Partial patch on an existing study. When `--artifact` is given, verifies file exists under an allowed root (`COORD_REPORTS`, `COORD_HANDOFF`, repo `docs/`), resolves `artifact_file_id`, and stores its current `artifact_sha256`. Enforces state invariants (`ready_for_review` requires non-empty `executive_summary` and, for `audit`/`plan`, `artifact_path`). |
| `coord study finding add <ID> --code <C1> --severity <critical\|high\|medium\|low\|info> --title "..." [--evidence "..."] [--fix "..."] [--status <open\|accepted\|tasked\|fixed\|wontfix>] [--task W####] [--pr N] [--question REF]` | Inserts (or fails on duplicate `(study_id, code)`) one structured finding row in `study_findings`. Also supports `--from-json @findings.json` for atomic batch ingestion of all findings from a worker report. |
| `coord study finding set <ID> <CODE> [--status <S>] [--severity <sev>] [--title "..."] [--evidence "..."] [--fix "..."] [--task W####] [--pr N] [--question REF]` | Updates an existing finding by `(study_id, code)`. Setting `--status tasked` requires `--task W####` (or existing `linked_task_id`). Setting `--status fixed` records timestamp and checks if all actionable findings are resolved. |
| `coord study list [--kind audit\|plan\|research] [--domain <d>] [--status <S>] [--q <term>] [--open-only] [--limit N]` | Lists studies with computed finding rollup counts (`total`, `open`, `tasked`, `fixed`, `wontfix`, `open_critical`, `open_high`). Default order: `ready_for_review` first, then `in_execution`, `accepted`, `in_progress`, `queued`, sorted by `updated_at DESC`. |
| `coord study show <ID>` | Returns complete study JSON, all `study_findings` ordered by severity (`critical -> info`) then `code`, computed progress metrics, and `artifact_sha256` freshness check. |
| `coord study link <ID> [--task W####]... [--pr N]... [--issue ERP-###]... [--adr 0152]... [--question REF]...` | Idempotently appends deduplicated links into `linked_*_json` arrays. Validates token formats (`W\d+`, positive PR int, `ADR-\d+` or `\d{4}`). |
| `coord study supersede <OLD_ID> --by <NEW_ID> [--reason "..."]` | Transitions `<OLD_ID>` to `superseded` and records `superseded_by = <NEW_ID>`. Rejects self-supersede or missing target `<NEW_ID>`. |

### 1.2 Concrete CLI Examples

```bash
# 1. Register audit BEFORE launching the audit worker
coord study create audit \
  --domain ci \
  --title "CI Footprint & Runner Budget Audit" \
  --ask "Owner asked to audit GitHub Actions minutes, cache misses, and redundant backend test shards" \
  --who "WCI9 4c8b12a0 pat-dev2"

# -> {"ok":true,"id":"AUD-042","status":"in_progress",...}

# 2. Ingest verified report + findings and mark ready for review
coord study update AUD-042 \
  --status ready_for_review \
  --summary "Backend CI spends 61% of runner minutes on cold NuGet/DB rebuilds and duplicate migration runs; 5 fixes cut p95 PR time from 18m to 7m." \
  --recommendation "Adopt shared Postgres template DB cache and path-filtered integration shards (est. -58% runner minutes)." \
  --artifact reports/studies/AUD-042/ci-footprint-audit.md \
  --reviewer "main"

coord study finding add AUD-042 \
  --code C1 --severity critical \
  --title "Cold EF Core migration runs on every matrix shard (6x redundant)" \
  --evidence ".github/workflows/backend-ci.yml:114-142 runs dotnet ef database update per shard (+4m10s each)" \
  --fix "Build one template DB image per migration hash and clone with CREATE DATABASE TEMPLATE"

# 3. Link accepted finding to a spawned work item & PR
coord study finding set AUD-042 C1 --status tasked --task W1642
coord study link AUD-042 --task W1642 --pr 3050 --adr 0152

# 4. Mark finding fixed once live
coord study finding set AUD-042 C1 --status fixed --pr 3050
```

---

## 2. Two-Tool MCP Contract (`coord_read` + `coord_write`)

**Hard Invariant:** Coord exposes **strictly 2 tools** (`coord_read` and `coord_write` in `src/mcp.rs`). **Never add a 3rd MCP tool.** Add `"study"` to `BOARD_READS` and `BOARD_WRITES` in `src/mcp.rs`.

### 2.1 `coord_read` — `workflow: "study"`

Read-only queries. Accepts either CLI-style `args` (matching `work` / `oq` / `followup`) **or** structured filter keys (`#[serde(deny_unknown_fields)]`):

```json
{
  "name": "coord_read",
  "arguments": {
    "workflow": "study",
    "input": {
      "action": "list",
      "kind": "audit",
      "domain": "ci",
      "status": "ready_for_review",
      "q": "cache",
      "limit": 20
    }
  }
}
```

Single study detail:

```json
{
  "name": "coord_read",
  "arguments": {
    "workflow": "study",
    "input": {
      "action": "show",
      "id": "AUD-042"
    }
  }
}
```

CLI-passthrough parity (also accepted by `coord_read`):

```json
{
  "workflow": "study",
  "input": { "args": ["list", "--status", "ready_for_review"] }
}
```

**Read Schema (`StudyReadInput`, `#[serde(deny_unknown_fields)]`):**
```json
{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "args": { "type": "array", "items": { "type": "string" } },
    "action": { "type": "string", "enum": ["list", "show", "stats"] },
    "id": { "type": "string", "pattern": "^(AUD|PLN|RES)-[0-9]{3,}$" },
    "kind": { "type": "string", "enum": ["audit", "plan", "research"] },
    "domain": { "type": "string", "enum": ["ci", "architecture", "tooling", "database", "security", "performance", "product", "ux"] },
    "status": { "type": "string", "enum": ["queued", "in_progress", "ready_for_review", "accepted", "in_execution", "completed", "superseded", "archived"] },
    "q": { "type": "string" },
    "open_only": { "type": "boolean" },
    "limit": { "type": "integer", "minimum": 1, "maximum": 100 }
  }
}
```

### 2.2 `coord_write` — `workflow: "study"`

Writes to `studies` / `study_findings` via `crates/intake/src/execution/studies.rs`. Supports structured JSON (preferred for findings & summaries — zero shell-escaping bugs) as well as CLI-style `args`:

**Create study:**
```json
{
  "name": "coord_write",
  "arguments": {
    "workflow": "study",
    "input": {
      "action": "create",
      "kind": "audit",
      "domain": "architecture",
      "title": "Modular Monolith Split-Truth Architecture Audit",
      "owner_request": "Audit where business rules duplicate between API controllers and background workers",
      "assigned_worker": "WARCH2 91e2a0f1 pat-dev3",
      "linked_tasks": ["W1655"]
    }
  }
}
```

**Update study + batch-ingest findings atomically:**
```json
{
  "name": "coord_write",
  "arguments": {
    "workflow": "study",
    "input": {
      "action": "update",
      "id": "AUD-043",
      "status": "ready_for_review",
      "executive_summary": "Found 4 split-truth boundaries where invoice totals diverge between HTTP handlers and nightly reconciliation.",
      "recommendation": "Consolidate calculation into Billing.Domain.InvoiceCalculator and add ownership ratchet test.",
      "artifact_path": "reports/studies/AUD-043/split-truth-audit.md",
      "reviewer": "main",
      "findings": [
        {
          "code": "C1",
          "severity": "critical",
          "title": "Rounding mode diverges between API and settlement job",
          "evidence": "BillingController.cs:218 uses AwayFromZero; SettlementJob.cs:94 uses ToEven",
          "proposed_fix": "Route both callers through MoneyRounding.Standard() in Billing.Domain"
        }
      ]
    }
  }
}
```

**Update single finding / Link / Supersede:**
```json
{
  "workflow": "study",
  "input": {
    "action": "finding_set",
    "id": "AUD-043",
    "code": "C1",
    "status": "tasked",
    "linked_task_id": "W1660"
  }
}
```
```json
{
  "workflow": "study",
  "input": {
    "action": "supersede",
    "id": "PLN-011",
    "superseded_by": "PLN-018"
  }
}
```

**Write Schema (`StudyWriteInput`, `#[serde(deny_unknown_fields)]`):**
```json
{
  "type": "object",
  "additionalProperties": false,
  "properties": {
    "args": { "type": "array", "items": { "type": "string" } },
    "action": { "type": "string", "enum": ["create", "update", "finding_add", "finding_set", "link", "supersede"] },
    "id": { "type": "string", "pattern": "^(AUD|PLN|RES)-[0-9]{3,}$" },
    "kind": { "type": "string", "enum": ["audit", "plan", "research"] },
    "domain": { "type": "string", "enum": ["ci", "architecture", "tooling", "database", "security", "performance", "product", "ux"] },
    "status": { "type": "string" },
    "title": { "type": "string" },
    "owner_request": { "type": "string" },
    "executive_summary": { "type": "string" },
    "recommendation": { "type": "string" },
    "assigned_worker": { "type": "string" },
    "reviewer": { "type": "string" },
    "artifact_path": { "type": "string" },
    "superseded_by": { "type": "string", "pattern": "^(AUD|PLN|RES)-[0-9]{3,}$" },
    "code": { "type": "string" },
    "severity": { "type": "string", "enum": ["critical", "high", "medium", "low", "info"] },
    "evidence": { "type": "string" },
    "proposed_fix": { "type": "string" },
    "linked_task_id": { "type": "string" },
    "linked_pr": { "type": "integer", "minimum": 1 },
    "linked_question_ref": { "type": "string" },
    "linked_tasks": { "type": "array", "items": { "type": "string" } },
    "linked_prs": { "type": "array", "items": { "type": "integer", "minimum": 1 } },
    "linked_issues": { "type": "array", "items": { "type": "string" } },
    "linked_adrs": { "type": "array", "items": { "type": "string" } },
    "linked_questions": { "type": "array", "items": { "type": "string" } },
    "findings": {
      "type": "array",
      "items": {
        "type": "object",
        "required": ["code", "severity", "title"],
        "additionalProperties": false,
        "properties": {
          "code": { "type": "string" },
          "severity": { "type": "string", "enum": ["critical", "high", "medium", "low", "info"] },
          "title": { "type": "string" },
          "evidence": { "type": "string" },
          "proposed_fix": { "type": "string" },
          "status": { "type": "string", "enum": ["open", "accepted", "tasked", "fixed", "wontfix"] }
        }
      }
    },
    "force": { "type": "boolean" }
  }
}
```

**MCP Tool Description Delta (`src/mcp.rs`):**
- `coord_read`: append `study(action?: list|show|stats, ...)` to the existing description string.
- `coord_write`: append `study(action: create|update|finding_add|finding_set|link|supersede, ...)` to the existing description string.

---

## 3. Coordinator Skills (`writing-for-agents` Design)

Following `writing-for-agents`:
- **Context load discipline:** Keep `skills/coord/SKILL.md` minimal — add a **single front-loaded context pointer** naming the exact branches (`audit`, `architecture plan`, `research study`) that trigger loading `skills/coord/audits.md`.
- **Single source of truth:** Put the 5-step study protocol and worker output template **only** in `skills/coord/audits.md`. Never duplicate it in `SKILL.md` or `vps.md`.
- **Positive prompting & checkable completion criteria:** State exact target states ("register study first, inject `STUDY_ID`, verify every finding cites `file:line`") rather than vague warnings.

### 3.1 Context Pointer Addition to `skills/coord/SKILL.md`

Add one line under `## Coordinator` (right beside the existing `vps.md` pointer):

```markdown
For owner-commissioned **audits** (CI, architecture, tooling, DB, security, performance, UX), **architecture plans**, or **research studies**, read [the study protocol](audits.md) before dispatching a worker.
```

### 3.2 Minimal Section Addition to `skills/coord/vps.md`

Add 4 lines under `## Studies (coord study)` (caching only the unwritten convention; `coord study` usage remains the flag source of truth):

```markdown
## Studies (`coord study`)

- Register every owner-requested audit, architecture plan, or research study with `coord study create` before launching the worker; follow [the study protocol](audits.md).
- Store final report files under `~/coord/reports/studies/<STUDY_ID>/` so scratch files in `~/coord/reports/` stay separate from curated studies.
- Keep finding statuses (`open -> accepted -> tasked -> fixed|wontfix`) current whenever a linked `W####` starts or lands live.
```

### 3.3 New Disclosed Reference: `skills/coord/audits.md`

Below is the exact ready-to-land content for `skills/coord/audits.md` (~55 lines, tight, imperative, high demand):

```markdown
# Audits, Architecture Plans & Research (`coord study`)

Run this 5-step protocol for every owner-commissioned audit (CI, architecture, tooling, database, security, performance, UX), architecture plan, or technical research study.

## 1. Register before dispatch

Create the study record first so the work has a canonical ID (`AUD-###`, `PLN-###`, `RES-###`) and appears on the Owner Board immediately:

`coord study create <audit|plan|research> --domain <domain> --title "<title>" --ask "<owner ask>" --who "<WORKER>"`

**Done when:** `coord study create` returns an ID and `status: in_progress` (or `queued` if waiting for host capacity).

## 2. Brief the worker with the study contract

Include the minted `<STUDY_ID>` and require the worker to deliver two outputs under `~/coord/reports/studies/<STUDY_ID>/`:
1. `report.md` — concise executive summary, recommendation, evidence-backed findings, and optional architecture diagram.
2. `findings.json` — structured array of `[{code, severity, title, evidence, proposed_fix}]` where every finding cites exact `file:line`, command output, or metric.

Require the worker to return a short summary + both paths, keeping raw prose out of chat.

**Done when:** Worker brief specifies `<STUDY_ID>`, output folder, and required `findings.json` schema.

## 3. Verify and ingest before review

Inspect the worker's `report.md` and `findings.json` yourself:
- Verify every `critical` and `high` finding against real code, logs, or metrics (reject speculation).
- Ingest the report and findings atomically:
  - `coord study update <ID> --status ready_for_review --summary "<1-2 sentence takeaway>" --recommendation "<concrete action>" --artifact reports/studies/<ID>/report.md --reviewer main`
  - `coord study finding add <ID> --from-json ~/coord/reports/studies/<ID>/findings.json`

**Done when:** `coord study show <ID>` shows `status: ready_for_review`, verified `artifact_sha256`, and all severity-ranked findings populated.

## 4. Route decisions through Questions (zero duplicate prose)

When the study needs an owner decision (choosing between options, approving breaking scope, prioritizing findings):
- Publish a concise `coord oq add REF "<decision>" --study <ID> --body "<1-2 sentence decision>" --choice ... --rec ... --why ... --explainer-json @file` referencing `<ID>` rather than pasting report prose into `--body`.
- Link the question back: `coord study link <ID> --question REF`.
- Surface newly `ready_for_review` studies in the next scheduled Owner Summary slot (`studies_ready`).

**Done when:** Every owner decision needed by `<ID>` has a linked `oq` ref (or requires no decision and is ready on the Studies page).

## 5. Track findings to live completion

Once the owner accepts the study or specific findings:
1. Create a `W####` task for every accepted `critical`/`high` finding and link both sides:
   `coord study finding set <ID> <CODE> --status tasked --task W####` and `coord study link <ID> --task W####`.
2. Advance the study to `in_execution` once the first finding is tasked.
3. When a linked `W####` lands live, mark its findings fixed (`coord study finding set <ID> <CODE> --status fixed --pr <N>`).
4. Mark the study `completed` once every non-`wontfix` finding is `fixed` (or `superseded --by <NEW_ID>` when replaced).

**Done when:** Zero accepted `critical`/`high` findings remain unstaffed, and every landed fix is reflected on `<ID>`.
```

---

## 4. Coordinator Hooks Design

Hooks remain lightweight, fail-open (except deterministic `PreToolUse` integrity blocks), and stay within the existing token budgets (`<80` tokens on `UserPromptSubmit`/`SessionStart`, `<=40` tokens on `PostToolUse`).

### 4.1 `hooks/coord-event-checklist.sh` (`UserPromptSubmit`)

Add clause **(g) Study / Audit commission trigger** (case-insensitive regex tuned to avoid matching generic mentions like "audit log" in SQL):

```bash
# g) Commissioned audit, architecture plan, or research study
shopt -s nocasematch
re_study='(run|do|assign|start|write|design|commission|need|create) .{0,30}(audit|architecture plan|arch plan|research study|system design)|CI audit|architecture audit|tooling audit'
if [[ "$p" =~ $re_study ]]; then
  parts+=("Study protocol (skills/coord/audits.md):
- 1. Register first: coord study create <audit|plan|research> --domain <d> --title \"...\" --ask \"...\" --who <worker>
- 2. Require report.md + findings.json under ~/coord/reports/studies/<ID>/
- 3. Verify evidence, ingest findings, set ready_for_review (link oq --study <ID> if decision needed).")
fi
shopt -u nocasematch
```

### 4.2 `hooks/coord-tool-guard.sh` (`PreToolUse` — `Bash|mcp__coord__coord_write`)

Add 2 zero-false-positive integrity guards for `coord study`:
1. **Block `ready_for_review` without `--summary` (or without `--artifact` for `audit`/`plan`).** Prevents half-baked studies from lighting up the Owner Board badge with an empty card.
2. **Block raw worker host paths on `--artifact`** (e.g. `/home/pat/...` or `/Volumes/...`). Require a synced path inside `COORD_REPORTS` (`reports/studies/<ID>/...`) or repo `docs/` so the Owner Board can always read the artifact safely.

### 4.3 `hooks/coord-post-nudge.sh` (`PostToolUse` — `Bash|mcp__coord__coord_write`)

Add 2 concise (`<=35` token) state-transition nudges:
1. **After `coord study update <ID> --status ready_for_review`:**
   - Queries `study_findings` count for `<ID>`. If `0` findings on an `audit`, emits:
     `AUD-042 is ready_for_review with 0 findings. Ingest findings via coord study finding add AUD-042 --from-json ...`
   - Otherwise emits:
     `AUD-042 ready_for_review. If owner approval is needed, link via coord oq add --study AUD-042.`
2. **After `coord work set <W####> --state live`:**
   - Queries `study_findings WHERE linked_task_id = ? AND status = 'tasked'`. If rows exist (e.g. `AUD-042/C1`), emits:
     `W1642 is live — mark linked finding fixed: coord study finding set AUD-042 C1 --status fixed`

### 4.4 `hooks/coord-reground.sh` (`SessionStart` — startup, resume, post-compaction)

Add block **#5 Studies** (guarded by `PRAGMA table_info(studies)` so pre-migration DBs remain silent):

```python
# 5. Studies ready for review or unstaffed accepted P0/P1 findings
study_cols = {r[1] for r in query_all("PRAGMA table_info(studies)")}
if "status" in study_cols:
    ready_studies = query_all(
        "SELECT id FROM studies WHERE status = 'ready_for_review' ORDER BY updated_at DESC LIMIT 4"
    )
    unstaffed_p01 = query_all(
        "SELECT f.study_id, f.code FROM study_findings f "
        "JOIN studies s ON s.id = f.study_id "
        "WHERE s.status IN ('accepted', 'in_execution') "
        "AND f.severity IN ('critical', 'high') "
        "AND f.status = 'accepted' AND trim(f.linked_task_id) = '' "
        "ORDER BY f.study_id, f.code LIMIT 6"
    )
    study_parts: list[str] = []
    if ready_studies:
        study_parts.append(f"{len(ready_studies)} ready_for_review ({', '.join(r[0] for r in ready_studies)})")
    if unstaffed_p01:
        codes = ", ".join(f"{sid}/{code}" for sid, code in unstaffed_p01)
        study_parts.append(f"{len(unstaffed_p01)} unstaffed accepted P0/P1 ({codes})")
    if study_parts:
        lines.append("Studies: " + "; ".join(study_parts))
```

Example `SessionStart` output line (adds `<20` tokens only when actionable):
```
Studies: 2 ready_for_review (AUD-042, PLN-018); 1 unstaffed accepted P0/P1 (AUD-041/C2)
```
