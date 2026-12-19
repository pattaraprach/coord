# Coordinator Tools, 2-Tool MCP, Skills & Hooks Contract

> **Scope:** Exact CLI (`coord study`), 2-Tool MCP (`coord_read` / `coord_write` — strictly 2 tools), Coordinator Skill (`skills/coord/`), and 3-Layer Digestibility Hook (`hooks/`) contract for **Research, Audits & Architecture Plans** using `coord.study_visual.v1`.
> **Authoring Discipline:** Follows `writing-for-agents` — single source of truth, progressive disclosure, leading words, positive instructions, and checkable completion criteria.

---

## 1. CLI Contract (`coord study ...`)

Registered in `PASSTHROUGH_COMMANDS` (`src/main.rs`, alongside `work`, `oq`, `followup`), so `with_default_db` resolves `COORD_DB` / `/var/lib/coord/coord.sqlite` automatically. Running `coord study` with no args prints usage JSON.

### 1.1 Commands & Digestibility Validation

| Command | Behavior & Hard Enforcement |
| :--- | :--- |
| `coord study create <kind> --domain <d> --title "..." --ask "..." [--who <worker>] [--task W####] [--issue ERP-###]` | Mints sequential ID (`AUD-###`, `PLN-###`, `RES-###`) inside `BEGIN IMMEDIATE`. Sets `in_progress` if `--who` given, else `queued`. Rejects titles `> 160` chars. |
| `coord study update <ID> [--status <S>] [--summary "..."] [--recommendation "..."] [--visual-json @file\|JSON] [--artifact <path>] [--who <worker>] [--reviewer <name>]` | Partial patch on an existing study. Enforces:<br>• `--summary` `<= 280` chars (1–2 crisp sentences)<br>• `--recommendation` `<= 220` chars (1 concrete decision line)<br>• `--visual-json` validates against `coord.study_visual.v1` (`<= 48 KiB`, `2..=12` blocks, depth `<= 5`, `<= 80` logical nodes, narrative block text `<= 420` chars)<br>• Transitioning to `ready_for_review` **fails (`invalid_input`)** unless `--summary`, `--recommendation`, and valid `--visual-json` are present!<br>• Recomputes canonical standalone HTML `html_digest` SHA-256 on every visual/metadata update. |
| `coord study finding add <ID> --code <C1> --severity <critical\|high\|medium\|low\|info> --title "..." [--evidence "..."] [--fix "..."] [--status <S>] [--task W####] [--pr N] [--question REF]` | Adds one structured finding (or batch via `--from-json @findings.json`). Enforces `title <= 140`, `evidence <= 320`, `fix <= 320` chars so findings stay scannable. |
| `coord study finding set <ID> <CODE> [--status <S>] [--severity <sev>] [--title "..."] [--evidence "..."] [--fix "..."] [--task W####] [--pr N] [--question REF]` | Updates finding by `(study_id, code)`. Setting `--status tasked` requires `--task W####`. Recomputes `html_digest`. |
| `coord study list [--kind ...] [--domain ...] [--status ...] [--q <term>] [--open-only] [--limit N]` | Lists studies with computed finding rollups (`total`, `resolved`, `open_critical`, `open_high`, `unstaffed_accepted_p0_p1`). Omits `visual_json` body for compact token budget. |
| `coord study show <ID> [--include-visual]` | Returns full study metadata, findings ordered by severity, `html_digest`, and (when `--include-visual` is passed) the `coord.study_visual.v1` payload. |
| `coord study link <ID> [--task W####]... [--pr N]... [--issue ERP-###]... [--adr 0152]... [--question REF]...` | Idempotently appends deduplicated execution graph links. |
| `coord study supersede <OLD_ID> --by <NEW_ID>` | Marks `<OLD_ID>` as `superseded` with `superseded_by = <NEW_ID>`. |
| `coord study render <ID> [--theme studio\|midnight] [--out path.html]` | Renders the exact same CSP-safe standalone HTML document served by `GET /api/studies/{id}/document` for local inspection or attachment. |

### 1.2 Concrete CLI Flow

```bash
# 1. Register study FIRST before dispatching worker
coord study create plan \
  --domain product \
  --title "Research, Audits & Architecture Plans Hub" \
  --ask "Design standalone pages, GenUI visual plans, and digestibility gates for Owner Board" \
  --who "WARCH1 8b3a20c1 pat-dev3"

# 2. Verify worker's visual.json + findings.json and mark ready_for_review
coord study update PLN-018 \
  --status ready_for_review \
  --summary "Adds a dedicated top-level Studies page with full-width Standalone GenUI pages (coord.study_visual.v1) and hard anti-text-wall gates." \
  --recommendation "Approve Option B (top-level Studies tab beside Releases) and authorize Phase 1 (0024_studies.sql + CLI)." \
  --visual-json @~/coord/reports/studies/PLN-018/visual.json \
  --artifact reports/studies/PLN-018/ARCHITECTURE.md \
  --reviewer main

coord study finding add PLN-018 --from-json ~/coord/reports/studies/PLN-018/findings.json
```

---

## 2. Two-Tool MCP Contract (`coord_read` + `coord_write`)

**Hard Invariant:** Strictly **2 MCP tools** (`coord_read` and `coord_write` in `src/mcp.rs`). **Never add a 3rd MCP tool.** Add `"study"` to `BOARD_READS` and `BOARD_WRITES` in `src/mcp.rs`.

### 2.1 `coord_read` — `workflow: "study"`

```json
{
  "name": "coord_read",
  "arguments": {
    "workflow": "study",
    "input": {
      "action": "list",
      "kind": "plan",
      "status": "ready_for_review",
      "limit": 20
    }
  }
}
```

Single study fetch (pass `"include_visual": true` only when inspecting/editing the GenUI blocks):

```json
{
  "name": "coord_read",
  "arguments": {
    "workflow": "study",
    "input": {
      "action": "show",
      "id": "PLN-018",
      "include_visual": true
    }
  }
}
```

### 2.2 `coord_write` — `workflow: "study"`

Accepts structured `visual` JSON directly (mirroring how `oq` accepts `"explainer"` in `OqWriteArgs` in `src/mcp.rs`, zero shell escaping):

```json
{
  "name": "coord_write",
  "arguments": {
    "workflow": "study",
    "input": {
      "action": "update",
      "id": "AUD-042",
      "status": "ready_for_review",
      "executive_summary": "Backend CI spends 61% of runner minutes on cold EF migrations and uncached NuGet restores; 5 fixes cut p95 PR time from 18m 40s to 7m 15s.",
      "recommendation": "Approve C1 (Postgres template DB) + C2 (NuGet lockfile cache) for W1642; keep full nightly matrix untouched.",
      "reviewer": "main",
      "visual": {
        "schema": "coord.study_visual.v1",
        "blocks": [
          {
            "type": "MetricStrip",
            "items": [
              { "label": "p95 PR time", "value": "18m → 7m", "note": "-61% wall clock", "tone": "good" },
              { "label": "Runner minutes", "value": "-58%", "note": "74m → 31m / PR", "tone": "good" },
              { "label": "Critical open", "value": "1", "note": "C1 template DB", "tone": "risk" },
              { "label": "Coverage kept", "value": "100%", "note": "Zero tests dropped", "tone": "info" }
            ]
          },
          {
            "type": "BenchmarkCompare",
            "title": "Measured CI Impact (14-Day Sample · 142 Runs)",
            "items": [
              { "label": "p95 PR wall-clock", "before": 1120, "after": 435, "unit": "s", "beforeLabel": "18m 40s", "afterLabel": "7m 15s", "delta": "-61%", "tone": "good" },
              { "label": "Runner minutes / PR", "before": 74.2, "after": 31.0, "unit": "min", "beforeLabel": "74.2 min", "afterLabel": "31.0 min", "delta": "-58%", "tone": "good" }
            ]
          },
          {
            "type": "FindingCards",
            "title": "Actionable Audit Findings",
            "source": "sqlite"
          },
          {
            "type": "EvidenceDrawer",
            "title": "Raw CI Run Evidence & SQL Timings",
            "summary": "142 GitHub Actions runs + migration profiler output",
            "defaultOpen": false,
            "items": [
              { "kind": "code", "title": "backend-ci.yml:114-142", "language": "text", "content": "dotnet ef database update runs cold on all 6 shards (+4m10s each)" }
            ]
          }
        ]
      }
    }
  }
}
```

**Schema Enforcement (`StudyWriteInput`, `#[serde(deny_unknown_fields)]`):**
- `action`: `"create" | "update" | "finding_add" | "finding_set" | "link" | "supersede"` (or CLI passthrough `args: string[]`).
- `visual`: validated against `coord.study_visual.v1` (`<= 48 KiB`, `2..=12` blocks, depth `<= 5`, `<= 80` nodes, block types in the 14-primitive allowlist, open narrative strings `<= 420` chars).
- `executive_summary`: max `280` chars; `recommendation`: max `220` chars.

---

## 3. Coordinator Skills (`writing-for-agents` Design)

### 3.1 Context Pointer in `skills/coord/SKILL.md`

Add one front-loaded pointer line under `## Coordinator`:

```markdown
For owner-commissioned **audits** (CI, architecture, tooling, DB, security, performance, UX), **architecture plans**, or **research studies**, read [the study protocol](audits.md) before dispatching a worker.
```

### 3.2 Minimal Section in `skills/coord/vps.md`

```markdown
## Studies (`coord study`)

- Register every owner-commissioned audit, architecture plan, or research study with `coord study create` before launching the worker; follow [the study protocol](audits.md).
- Every `ready_for_review` study must ship a validated `coord.study_visual.v1` GenUI payload (`--visual-json`), concise summary (`<= 280` chars), and recommendation (`<= 220` chars). Deep logs/SQL/diffs stay inside collapsed `EvidenceDrawer` blocks.
- Keep finding statuses (`open -> accepted -> tasked -> fixed|wontfix`) synced whenever a linked `W####` starts or ships live.
```

### 3.3 Disclosed Reference: `skills/coord/audits.md`

Ready-to-land reference (~68 lines, imperative, positive framing, checkable completion criteria):

```markdown
# Audits, Architecture Plans & Research (`coord study`)

Run this 5-step protocol for every owner-commissioned audit, architecture plan, or research study. Every delivered study renders as a standalone GenUI HTML page — never a wall of Markdown prose.

## 1. Register before dispatch

Create the SQLite study record first so it has a canonical ID (`AUD-###`, `PLN-###`, `RES-###`) and appears on the Owner Board immediately:

`coord study create <audit|plan|research> --domain <domain> --title "<title>" --ask "<owner ask>" --who "<WORKER>"`

**Done when:** `coord study create` returns the minted ID and `status: in_progress` (or `queued`).

## 2. Brief the worker with the GenUI study contract

Pass `<STUDY_ID>` and require two files under `~/coord/reports/studies/<STUDY_ID>/`:
1. `visual.json` — valid `coord.study_visual.v1` JSON (`<= 48 KiB`, `2..=12` blocks, depth `<= 5`, `<= 80` logical nodes).
2. `findings.json` — severity-ranked `[{code, severity, title, evidence, proposed_fix}]` (`title <= 140`, `evidence <= 320`, `fix <= 320` chars, citing exact `file:line` or measured output).

Enforce digestibility in the brief:
- `executive_summary <= 280` chars (1–2 sentences) and `recommendation <= 220` chars (1 decision line).
- Choose visual blocks that match the study kind:
  - **Architecture Plan:** `MetricStrip` + clickable `ArchitectureDiagram` + `OptionMatrix` + `PhaseRoadmap` + collapsed `EvidenceDrawer`.
  - **Audit (CI / Arch / Tooling / DB / Security):** `MetricStrip` + `BenchmarkCompare` + `FindingCards` + `RiskList` + collapsed `EvidenceDrawer`.
  - **Research:** `SummaryCallout` + `MetricStrip` + `BeforeAfter` / `FlowDiagram` + collapsed `EvidenceDrawer`.
- Keep every open narrative field `<= 420` chars; place raw logs, SQL, diffs, and long prose inside collapsed `EvidenceDrawer` items (`defaultOpen: false`) or an optional appendix `report.md`.

**Done when:** Worker brief includes `<STUDY_ID>`, output paths, and the `coord.study_visual.v1` schema rules.

## 3. Verify evidence and publish `ready_for_review`

Inspect `visual.json` and `findings.json` yourself:
- Verify every `critical`/`high` finding and benchmark metric against real code, logs, or command output.
- Publish atomically:
  - `coord study finding add <ID> --from-json ~/coord/reports/studies/<ID>/findings.json`
  - `coord study update <ID> --status ready_for_review --summary "<<=280 chars>" --recommendation "<<=220 chars>" --visual-json @~/coord/reports/studies/<ID>/visual.json --reviewer main`

**Done when:** `coord study show <ID>` returns `status: ready_for_review`, valid `html_digest`, and populated findings.

## 4. Link owner decisions through Questions (zero duplicate prose)

When the owner must pick an option or approve breaking scope:
- Publish a concise `coord oq add REF "<decision>" --study <ID> --body "<1-2 sentence ask>" --choice ... --rec ... --why ... --explainer-json @file` referencing `<ID>`.
- Link back: `coord study link <ID> --question REF`.
- Highlight newly `ready_for_review` studies in the next Owner Summary slot (`studies_ready`).

**Done when:** Every open owner decision links bidirectionally to `<ID>`.

## 5. Track accepted findings to live completion

Once the owner accepts the study or findings:
1. Create a `W####` task for every accepted `critical`/`high` finding and link it: `coord study finding set <ID> <CODE> --status tasked --task W####` + `coord study link <ID> --task W####`.
2. Advance the study to `in_execution`.
3. When a linked `W####` ships live, mark its finding fixed (`coord study finding set <ID> <CODE> --status fixed --pr <N>`).
4. Close the study as `completed` once every non-`wontfix` finding is `fixed` (or `coord study supersede <OLD> --by <NEW>`).

**Done when:** Zero accepted `critical`/`high` findings remain unstaffed and every live fix is recorded on `<ID>`.
```

---

## 4. Coordinator Hooks Design (3-Layer Guardrails)

### 4.1 `hooks/coord-tool-guard.sh` (`PreToolUse` — `Bash|mcp__coord__coord_write`)

Zero-false-positive hard blocks (`exit 2`) mirroring the existing `oq` `>350` char guard:

1. **Block `ready_for_review` without `--visual-json` / `visual`:**
   `BLOCKED by coord-tool-guard: Studies ready_for_review require --visual-json (coord.study_visual.v1, 2..=12 GenUI blocks) so the Owner Board renders a digestible standalone page instead of raw prose.`
2. **Block oversized summary (`> 280` chars) or recommendation (`> 220` chars):**
   `BLOCKED by coord-tool-guard: --summary is 412 chars (max 280). Keep summary to 1-2 sentences and place detail in --visual-json blocks (MetricStrip, ArchitectureDiagram, BenchmarkCompare, EvidenceDrawer).`
3. **Block oversized open narrative blocks (`> 420` chars) inside inline `--visual-json` / MCP `visual`:**
   `BLOCKED by coord-tool-guard: Visual block #2 text exceeds 420 chars. Move long logs, SQL, diffs, or prose into a collapsed EvidenceDrawer.`
4. **Block raw worker host paths (`/home/pat/...`, `/Volumes/...`) on `--artifact`:**
   Requires a synced path under `reports/studies/<ID>/` or repo `docs/`.

### 4.2 `hooks/coord-event-checklist.sh` (`UserPromptSubmit`)

Triggers on commissioned audit / architecture plan / research prompts (`<60` tokens):

```bash
# g) Commissioned audit, architecture plan, or research study
shopt -s nocasematch
re_study='(run|do|assign|start|write|design|commission|need|create) .{0,30}(audit|architecture plan|arch plan|research study|system design)|CI audit|architecture audit|tooling audit'
if [[ "$p" =~ $re_study ]]; then
  parts+=("Study protocol (skills/coord/audits.md):
- 1. Register first: coord study create <audit|plan|research> --domain <d> --title \"...\" --ask \"...\" --who <worker>
- 2. Require visual.json (coord.study_visual.v1, 2..=12 GenUI blocks) + findings.json (no text walls; summary <=280, rec <=220)
- 3. Verify evidence & publish ready_for_review so Owner Board renders the standalone GenUI HTML page.")
fi
shopt -u nocasematch
```

### 4.3 `hooks/coord-post-nudge.sh` (`PostToolUse` — `Bash|mcp__coord__coord_write`)

1. After `coord study update <ID> --status ready_for_review`: if `study_findings` count is `0` on an `audit`, nudge `Ingest findings via coord study finding add <ID> --from-json ...`; else nudge `Ready on Studies page (standalone HTML digest verified). Link coord oq add --study <ID> if owner decision needed.`
2. After `coord work set <W####> --state live`: query `study_findings WHERE linked_task_id = ? AND status = 'tasked'`; if found, emit `W1642 is live — mark linked finding fixed: coord study finding set AUD-042 C2 --status fixed`.

### 4.4 `hooks/coord-reground.sh` (`SessionStart`)

Guarded by `PRAGMA table_info(studies)`; emits one compact line (`<20` tokens) only when actionable:

```text
Studies: 2 ready_for_review (PLN-018, AUD-042); 1 unstaffed accepted P0/P1 (AUD-041/C2)
```
