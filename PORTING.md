# Rust Port Notes (`.mjs` → `coord` Rust Monolith)

Status: **Rust port complete (Slices 1, 2, 3, 3a, 3b, and 4). `.mjs` remains frozen.** All core monitor, sync, check-policy, check-digest, result-evidence, CI-health/monitor-stopped, Main deterministic checks, GitHub PR sync/deploy, 60s monitor loop, `LaunchAgent` supervision, single-DB answers store (`0011_answers.sql`), native Rust feedback CLI, and loopback HTTP/1.1 owner server live inside the single `coord` Rust binary with zero new Cargo dependencies and full test, clippy (`-D warnings -F clippy::too_many_lines`), rustdoc, architecture, ownership, and AST zero-N+1 proofs.

## Slice 1 · Freshness, Placement & Notice Safety

| Original `.mjs` | Rust Equivalent | Notes |
| --- | --- | --- |
| `adapters/workboard.mjs` (`readFreshness`, `parseTimestamp`, `isExpired`) | `coord_domain::freshness::{evaluate_sync_state, evaluate_mtime, parse_iso_utc_millis, is_stale}` | Pure `std` Rust (zero deps); `SyncStatus`, `FreshnessState`, `FreshnessSource` are `#[non_exhaustive]` enums. |
| `scripts/operations.mjs` (`staleTracker`) | `coord_domain::is_stale` + `FreshnessPolicy` | Explicit `FreshnessPolicy` replaces ambient `process.env.COORD_TRACKER_MAX_AGE`. |
| `scripts/placement.mjs` (`capacityWaits`, `placementChecks`) | `coord_domain::placement::{parse_capacity_clause, evaluate_capacity_waits, placement_checks}` + `coord_intake::placement` (`coord <db> placement`) | Handles named waits, unlabeled `launch capacity: ...`, launcher alias matching (`pat-dev3` vs `pat-dev3-ts`), open host listing, and `"Host blocked only by admit"`. |
| `scripts/check-digest.mjs` (`compareKey`, `isSafeItem`, urgent ID check) | `coord_domain::check_key::{normalize_message_action, is_safe_notice_id, is_safe_notice_reason, is_urgent_check_id}` | Pure string validation with zero regex dependency. |
| External `~/.rsh-coord/work.db` `sync_state` | `crates/intake/migrations/0009_tracker_sync.sql` (`tracker_sync_state`) + `coord_intake::administer` (`record_sync`, `tracker_freshness`) | Owned by `execution/tracker.rs` and `execution/workboard_sync.rs` inside `coord.sqlite`. |

## Slice 2 · Check Policy, Status Clocks, Check Digest & Result Evidence

| Original `.mjs` | Rust Equivalent | Notes |
| --- | --- | --- |
| `scripts/check-policy.mjs` + `scripts/status-age.mjs` + `adapters/identifiers.mjs` (`waitingPr`) | `coord_domain::check_policy::{Thresholds, evaluate_status_clocks, restore_missing_tasks, waiting_pr, waiting_pr_for_task}` | Pre-indexes tasks and PRs once per scan (`BTreeMap`, O(N log N)); zero external deps; 500-task scale test included. |
| `scripts/check-digest.mjs` (diffing, 30m `Still blocked` follow-ups, cooldown bypass, 420-char urgent inline notices) | `coord_domain::check_digest::{compare_key, diff_digest, apply_followups, has_opportunity_change, build_check_notice, format_check_notice}` | Uses `DiffScope` and `RecipientScope` enums (zero `bool` params); 500-item scale test included. |
| `scripts/result-evidence.mjs` | `coord_domain::check_digest::build_result_evidence_packet` | Emits exact `JSON.stringify`-compatible UTF-8 payloads for both `fingerprint` (invariant `I8d`) and `stable_fingerprint` (`merged -> live` dedup). |
| `.briefings.sqlite` (`status_clocks`, `check_digest`, `check_receipt`, `check_followup`, `topic_reports`) | `crates/intake/migrations/0010_monitor_state.sql` + `crates/intake/src/execution/digest_store.rs` (`administer`: `save_status_clocks`, `publish_digest`, `mark_checks_seen`, `record_topic_report`, `load_topic_reports`) | Single-DB `coord.sqlite` (`PRAGMA user_version = 10`); all multi-row writes/reads use set-based `json_each(?)` batch SQL (O(1) statements). |

## Slice 3 (Storage Core) · Single-DB Workboard Sync & Deploy Promotion

| Original `~/.rsh-coord/work.py` / `.mjs` | Rust Equivalent | Notes |
| --- | --- | --- |
| `work.py sync` PR/task writes + truncation refusal | `crates/intake/src/execution/workboard_sync.rs::sync_workboard` (`administer`: `sync_workboard`) | Enforces `open_count < open_pr_limit` (500) before any write; batch upserts PRs + tasks via `json_each(?)` and advances `tracker_sync_state` in 1–3 SQL statements total. |
| `work.py deployed <sha>` | `crates/intake/src/execution/workboard_sync.rs::mark_deployed` (`administer`: `mark_deployed`) | 2 SQL statements total (batch `tracker_prs.live` + set-based `tracker_tasks` promotion); never touches `tracker_sync_state` and never holds a write lock during network I/O. |
| `adapters/workboard.mjs` task+PR read | `crates/intake/src/execution/workboard_sync.rs::load_workboard` (`administer`: `load_workboard`) | 2 SQL statements total (tasks + PRs), joined in memory via `BTreeMap`. |

## Architecture, Zero-N+1 & Performance Proofs

- **Crate dependency enforcement**: `tests/architecture.rs` enforces zero runtime deps on `coord-domain` and prohibits `coord -> sqlx` or reverse edges.
- **Table & query ownership**: `crates/intake/tests/ownership.rs` parses every static `sqlx::query*` literal via `syn` + `sqlparser` (`SQLiteDialect`), verifies every table in migrations `0001..0010` has exactly one owner, and rejects cross-module reads/writes on `tracker_sync_state`, `tracker_tasks`, `tracker_prs`, `check_digest`, `check_followup`, and `topic_reports`.
- **AST-level zero-N+1 proof**: `crates/intake/tests/monitor_batch_proof.rs::zero_n_plus_one_sql_queries_in_batch_sync_and_digest_modules` walks the `syn` AST of `workboard_sync.rs` and `digest_store.rs` and fails the build if any `sqlx::query*` call appears inside any `for`, `while`, or `loop`.
- **Scale & latency proof**: `monitor_batch_proof.rs` verifies 400-task/400-PR batch sync, 400-row joined load, 150-PR deploy promotion, 252-item digest publish + `merged -> live` dedup, and 200-digest batch topic-report lookup all complete in milliseconds, alongside 500-task `check_policy` and 500-item `check_digest` benchmarks in `coord-domain`.

## Deliberate Differences & Preserved Quirks

- **Typed enums instead of magic strings / booleans**: `HostStatus`, `CapacityWaitState`, `FreshnessState`, `FreshnessSource`, `SyncStatus`, `DiffScope`, `RecipientScope`, `CheckActor`, and `ConditionPriority` enforce invariants at compile time (`max-fn-params-bools = 0`).
- **Deterministic canonical keys in `coord-domain`**: `ActivityMarker::marker` and `check_digest::compare_key` use length-prefixed canonical strings rather than SHA-256/`JSON.stringify` so `coord-domain` keeps zero external dependencies and deterministic `BTreeMap` ordering.
- **Bit-exact result-evidence hashing**: `build_result_evidence_packet` emits RFC 8259 / `JSON.stringify`-identical UTF-8 bytes in `fingerprint_payload` and `stable_fingerprint_payload` for `sha2` hashing in `coord-intake`.

## Slice 3a · CI Health, Monitor-Stopped Check & Main Deterministic Checks

| Legacy `.mjs` / Main Failure Pattern | Rust Equivalent | Notes |
| --- | --- | --- |
| `scripts/ci-pressure.mjs` + opaque `'CI pressure or unknown'` + dead-monitor spam | `coord_domain::ci_health::{summarize_ci_sample, evaluate_ci_fleet, AdmitBlockSignal, MonitorLiveness}` + `coord_intake::ci_health` (`coord <db> ci-health [unix-secs]`) | Names exact block signal per host (`CI pressure: defer-heavy (7806 MiB tests, Rsh.Erp.Architecture.Tests 7806 MiB)`, `CI reading stale (since HH:MM UTC)`), keeps `admit` fail-closed, and collapses dead-monitor stale readings (> 3 min) into one loud `monitor/stopped` check. |
| Main #3: `~/handoff/...` missing on picked host | `coord_domain::coordinator_checks::{extract_handoff_paths, check_brief_handoff_paths}` + `coord_intake::check_brief` (`coord <db> check-brief`) | Rejects missing or traversal paths with non-zero exit (`CommandReply::rejected`) and names which other fleet hosts hold the missing files. |
| Reviewer malformed `VERDICT` column (`R3003` `VERDICT APPROVE`) | `coord_domain::coordinator_checks::{parse_waiting_tsv, check_ledger_verdicts}` + `coord_intake::check_rules` | Flags invalid column 3 tokens (`VERDICT APPROVE`, `APPROVE`, etc.) and missing verdict words or 8–40 hex SHAs that `review_verdict.py` silently skips. |
| Main #1/#2/#5/#6/#7 deterministic checks | `coord_domain::coordinator_checks::{check_release_ci_starvation, check_ready_sql_budgets, check_ui_verify_pass, check_late_owner_approvals, check_sla_stalls}` + `coord_intake::check_rules` (`coord <db> check-rules [unix-secs]`) | Covers self-hosted runner starvation (`ci-full`, `ci-backend`, `ci-light`), queue-wait ETA quoting, SQL budget `existing/budget/after` counts on `READY`, UI `/verify PASS` mockup + geometry evidence, late owner approvals, and O(N log N) 10m reply / 15m review-launch / 2m first-tool SLAs (500-row benchmarked). |

## Slice 3b · Native Rust GitHub Sync, 60s Monitor Loop & `LaunchAgent` Supervision

| Legacy Script / Gap | Rust Equivalent | Notes |
| --- | --- | --- |
| `~/.rsh-coord/work.py sync` | `coord_domain::github_sync::reconcile_workboard_sync` + `coord_intake::gh_sync` (`coord <db> gh-sync <owner/repo>`) | Fetches open PRs (`gh pr list`) + missing closed/merged PR views concurrently (max 6 workers) outside `SQLite`, refuses truncation at limit (500), promotes merged tasks, and writes via O(1) `json_each(?)` batch SQL. Records failures in `tracker_sync_state` without advancing `last_success_at`. |
| `~/.rsh-coord/work.py deployed <sha>` | `coord_intake::gh_deployed` (`coord <db> gh-deployed <owner/repo> <sha>`) | Runs `gh api repos/<repo>/compare/<msha>...<sha>` concurrently (max 6 workers) outside `SQLite`, then marks live PRs + promotes `merged -> live` tasks in 2 SQL statements without touching `tracker_sync_state`. |
| `scripts/watch` 60s scheduler | `coord_intake::watch` (`coord <db> watch --repo <owner/repo> [--interval 60] [--once] [--monitor-json PATH] [--waiting-tsv PATH]`) | Runs native tick, GitHub batch sync, freshness check, CI-health/monitor-stopped evaluation, and ledger verdict checks on exact drift-free cadence; survives transient GitHub errors cleanly. |
| Interactive `Terminal.app` `Coord.command` fragility | `coord_domain::launchd::render_launchd_plist` + `coord _ launchd-plist` + `scripts/launchagent-ctl` | Generates validated macOS `launchd` `LaunchAgent` XML (`KeepAlive`, `ThrottleInterval=10`, `Umask=63`, `ProcessType=Background`, verified with `plutil -lint`), isolating Coord from `Terminal.app` restarts. |

## Slice 4 · Single-DB Answers Store, Native Feedback CLI & Loopback Owner HTTP Server

| Legacy `.mjs` / Separate SQLite | Rust Equivalent | Notes |
| --- | --- | --- |
| `scripts/answer-store.mjs` + `.answers.sqlite` | `crates/domain/src/answers.rs` + `crates/intake/migrations/0011_answers.sql` + `crates/intake/src/execution/answer_store.rs` | Single-DB `coord.sqlite` (`PRAGMA user_version = 11`); 6 `STRICT` tables (`answer_batches`, `answer_items`, `answer_events`, `answer_review_outcomes`, `answer_source_decisions`, `answer_source_reopened`); O(1) `json_each(?)` batch SQL (AST-verified zero N+1). |
| `scripts/answer-feedback.mjs` | `crates/intake/src/execution/feedback.rs` (`coord <db> feedback ...`) | Supports unified `admit [--ci-only] [HOST]`, alias-aware `ci [HOST]` (with `admissible_hosts` matching `admit`), topicless `reported message/<id> W<digits> "summary"`, `list`, `show BATCH [REF]`, `ack`, `progress`, `proof`, `verified`, `seen`, and `queue` with named CI block signals and single loud `monitor/stopped` check. |
| `scripts/owner.mjs` | `src/http_server.rs` (`coord <db> serve [--port 6767]`) | Loopback-only (`127.0.0.1`) HTTP/1.1 server with zero extra Cargo deps, constant-time Bearer owner-key auth (`0600` file check), `Host`/`Origin` enforcement, `128 KiB` body cap, security headers, and in-process `coord-intake` dispatch (no subprocess spawn per request). |
| `~/bin/launch-worker` #3 host-file mismatch & unified host rule | Wired to `coord _ check-brief`, `coord feedback admit --ci-only`, and `coord feedback ci` | Refuses worker launch (`exit 3`) when any `~/handoff/...` path named in the brief is missing on the picked host, prints `PLAN` + `BRIEF handoff` on `--show` even when no host is eligible, and shares the exact named CI block signals with `admit` and `ci`. |
| Main coordinator live adoption (2026-12-17 05:08Z) | `coord _ check-rules` (default `scope: active`), `coord-feedback admit`, `coord-feedback ci`, `launch-worker` | Main coordinator (`ebc9cd5f`) verified and adopted `check-rules` once per pass (defaulting to `~/coord/waiting.tsv`, open PRs from `~/.rsh-coord/work.db`, and rows since last `main PASS`; `--all` for full history) and unified `admit`/`ci`/`launch-worker` as the single host rule. |
| DB-strict dropped owner work & 30-min pending launch SLA (`0012_owner_work_watch.sql`) | `coord_domain::owner_work`, `crates/intake/src/execution/{owner_work_store.rs, legacy_import.rs}`, `coord-feedback dropped-work / queue-launch / start-launch / cancel-launch / link-owner / migrate-legacy`, merged automatically into `coord _ check-rules` | Strictly database-backed (zero `OWNER-ASKS.md` Markdown or `waiting.tsv` prose parsing): 4 new `STRICT` tables in `coord.sqlite` (`owner_work_links`, `owner_questions`, `pending_launches`, `tracker_task_notes`), O(1) `json_each(?)` batch SQL (AST-verified zero N+1), read-only DB-to-DB import from all 5 legacy SQLite DBs (`work.db`, `followup.db`, `owner-questions.db`, `.answers.sqlite`, `.briefings.sqlite`), auto-marks queued launches started when observed running on a host. |
| Concurrent Rust SSH host & CI observer + native `work` / `oq` / `followup` writers + `launchd` supervision | `crates/intake/src/execution/{host_observer.rs, tracker_cli.rs}`, `coord observe-hosts`, `coord work/oq/followup`, `coord-feedback fleet/checks`, `com.rsh.coord.watch` `LaunchAgent` | Concurrent 5-host SSH + `ci-probe.py` observation shadow-verified at 100% live parity with `monitor.json`; native Rust `oq add` fixes the `#3004` CODEOWNERS approval-gate refusal (allows `.github/workflows/`, `scripts/ci/`, `backend/Directory.Build.{props,targets}` alongside auth/permissions); `com.rsh.coord.watch` runs continuously under `launchd` off `Terminal.app` (~7.9s/cycle). |
