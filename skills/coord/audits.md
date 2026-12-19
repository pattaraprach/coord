# Audits, Architecture Plans & Research (`coord study`)

Run this 5-step protocol for every owner-commissioned audit (CI, architecture, tooling, database, security, performance, UX), architecture plan, or research study. Every delivered study renders on the Owner Board as a standalone, scannable GenUI HTML page.

## 1. Register before dispatch

Create the SQLite study record first so it receives a canonical ID (`AUD-###`, `PLN-###`, `RES-###`) and appears on the Owner Board immediately:

```bash
coord study create <audit|plan|research> --domain <domain> --title "<title>" --ask "<owner ask>" --who "<WORKER>"
```

Use one of the canonical domains (`ci`, `architecture`, `tooling`, `database`, `security`, `performance`, `product`, `ux`). Add `--task W####` or `--issue ERP-###` when linked up front.

**Done when:** `coord study create` returns the minted `<STUDY_ID>` with `status: in_progress` (or `queued`).

## 2. Brief the worker with the GenUI study contract

Pass `<STUDY_ID>` and store all study source files in `$COORD_STUDIES_DIR/<STUDY_ID>/` (default `/var/lib/coord/studies/<STUDY_ID>/`, referenced as `studies/<STUDY_ID>/...`) — **NEVER** inside git-tracked `~/coord/reports/` (which breaks `bin/sync`). Require two files under `$COORD_STUDIES_DIR/<STUDY_ID>/`:

1. `visual.json` — valid `coord.study_visual.v1` JSON (`2..=12` blocks, `<= 48 KiB`, depth `<= 5`, `<= 80` logical nodes).
2. `findings.json` — severity-ranked `[{code, severity, title, evidence, proposed_fix}]` (`title <= 140`, `evidence <= 320`, `fix <= 320` chars, citing exact `file:line` or measured output).

Enforce digestibility and visual block selection in the brief:
- Cap `summary` at `<= 280` chars (1–2 crisp sentences), `recommendation` at `<= 220` chars (1 concrete decision line), and every open narrative field outside `EvidenceDrawer` at `<= 420` chars.
- Match blocks to the study kind:
  - **Architecture Plan:** `MetricStrip`, clickable `ArchitectureDiagram`, `OptionMatrix`, `PhaseRoadmap`, and collapsed `EvidenceDrawer`.
  - **Audit:** `MetricStrip`, `BenchmarkCompare`, `FindingCards`, `RiskList`, and collapsed `EvidenceDrawer`.
  - **Research:** `SummaryCallout`, `MetricStrip`, `BeforeAfter` or `FlowDiagram`, and collapsed `EvidenceDrawer`.
- Place raw logs, SQL, diffs, and deep prose inside collapsed `EvidenceDrawer` items (`defaultOpen: false`), with any synced appendix under `$COORD_STUDIES_DIR/<STUDY_ID>/` (referenced as `studies/<STUDY_ID>/...`) or `docs/`, never inside git-tracked `~/coord/reports/`.

**Done when:** The worker brief names `<STUDY_ID>`, both output paths under `$COORD_STUDIES_DIR/<STUDY_ID>/`, the `coord.study_visual.v1` limits, and the kind-appropriate blocks.

## 3. Verify evidence and publish `ready_for_review`

Inspect `visual.json` and `findings.json` yourself before publishing:
- Verify every `critical` and `high` finding and every benchmark metric against real code, logs, or command output.
- Ingest findings and publish `ready_for_review` (or send the equivalent MCP `coord_write` with `workflow: "study"`):

```bash
STUDIES_DIR="${COORD_STUDIES_DIR:-/var/lib/coord/studies}"
coord study finding add <STUDY_ID> --from-json "$STUDIES_DIR/<STUDY_ID>/findings.json"
coord study update <STUDY_ID> --status ready_for_review \
  --summary "<<=280 chars>" --recommendation "<<=220 chars>" \
  --visual-json "@$STUDIES_DIR/<STUDY_ID>/visual.json" \
  --artifact studies/<STUDY_ID>/report.md --reviewer main
```

**Done when:** `coord study show <STUDY_ID>` returns `status: ready_for_review`, a populated `html_digest`, and all verified findings.

## 4. Link owner decisions through Questions

When the owner must pick an option or approve breaking scope:
- Open one concise question referencing `<STUDY_ID>` without duplicating study prose: `coord oq add REF "<decision>" --study <STUDY_ID> --body "<1-2 sentence ask>" --choice ... --rec ... --why ... --explainer-json @file`.
- Link the question back on the study: `coord study link <STUDY_ID> --question REF`.
- Surface newly `ready_for_review` studies in the next Owner Summary (`studies_ready`).

**Done when:** Every open owner decision links bidirectionally between `oq` and `<STUDY_ID>` with zero duplicated prose.

## 5. Track accepted P0/P1 findings to live completion

Once the owner accepts the study or specific findings:
1. Create a `W####` task for every accepted `critical` or `high` finding and link both sides: `coord study finding set <STUDY_ID> <CODE> --status tasked --task W####` and `coord study link <STUDY_ID> --task W####`.
2. Advance the study to `in_execution`.
3. When a linked `W####` ships live, record its fix and PR: `coord study finding set <STUDY_ID> <CODE> --status fixed --pr <N>`.
4. Mark the study `completed` once every non-`wontfix` finding is `fixed` (or retire it via `coord study supersede <OLD_ID> --by <NEW_ID>`).

**Done when:** Zero accepted `critical`/`high` findings remain unstaffed and every live `W####` / `#PR` fix is recorded on `<STUDY_ID>`.
