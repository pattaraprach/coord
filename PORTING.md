# Rust Port Notes (`.mjs` → `coord` Rust Monolith)

Status: **`.mjs` frozen for new features.** Slice 1 is ported into `coord-domain` and `coord-intake` with full test, clippy, rustdoc, and table-ownership enforcement.

## Slice 1 · API Mapping

| Original `.mjs` | Rust Equivalent | Notes |
| --- | --- | --- |
| `adapters/workboard.mjs` (`readFreshness`, `parseTimestamp`, `isExpired`) | `coord_domain::freshness::{evaluate_sync_state, evaluate_mtime, parse_iso_utc_millis, is_stale}` | Pure `std` Rust (zero external dependencies); `SyncStatus`, `FreshnessState`, `FreshnessSource` are `#[non_exhaustive]` enums. |
| `scripts/operations.mjs` (`staleTracker`) | `coord_domain::is_stale` + `FreshnessPolicy` | Explicit `FreshnessPolicy` replaces ambient `process.env.COORD_TRACKER_MAX_AGE`. |
| `scripts/placement.mjs` (`capacityWaits`, `placementChecks`) | `coord_domain::placement::{parse_capacity_clause, evaluate_capacity_waits, placement_checks}` + `coord_intake::placement` (`coord <db> placement`) | Handles named waits, unlabeled `launch capacity: ...`, launcher alias matching (`pat-dev3` vs `pat-dev3-ts`), open host listing, and `"Host blocked only by admit"`. |
| `scripts/check-digest.mjs` (`compareKey`, `isSafeItem`, urgent ID check) | `coord_domain::check_key::{normalize_message_action, is_safe_notice_id, is_safe_notice_reason, is_urgent_check_id}` | Pure string validation with zero regex dependency. |
| External `~/.rsh-coord/work.db` `sync_state` | `crates/intake/migrations/0009_tracker_sync.sql` (`tracker_sync_state`) + `coord_intake::administer` (`record_sync`, `tracker_freshness`) | Owned exclusively by `execution/tracker.rs` inside `coord.sqlite` (enforced by `crates/intake/tests/ownership.rs`). |

## Slice 1 · Test Mapping

| Original `.mjs` Test | Rust Test |
| --- | --- |
| `verification/workboard-freshness.test.mjs` | `coord_domain::freshness::tests::*` + `crates/intake/tests/tracker_sync.rs::tracker_sync_state_transitions_between_fresh_degraded_stale_and_recovered` |
| `verification/placement.test.mjs` (clause parsing, open hosts, admit-only check) | `coord_domain::placement::tests::*` + `crates/intake/tests/tracker_sync.rs::placement_endpoint_matches_open_launch_waits_and_admit_only_blockers` |
| `verification/check-digest.test.mjs` & `verification/reconciliation-results.test.mjs` (notice safety & closed-state normalization) | `coord_domain::check_key::tests::*` |
| `crates/intake/tests/ownership.rs` | Updated `OWNERS` + added rejection cases proving foreign modules cannot read or write `tracker_sync_state`. |

## Deliberate Differences & Preserved Quirks

- **Typed enums instead of magic strings**: `HostStatus`, `CapacityWaitState`, `FreshnessState`, `FreshnessSource`, and `SyncStatus` make invalid states unrepresentable in Rust; wire formatting happens only at JSON serialization boundaries in `coord-intake`.
- **Single-DB ownership**: `tracker_sync_state` lives inside `coord.sqlite` (`PRAGMA user_version = 9`) rather than an external SQLite file, moving toward ADR 0001's one-DB-per-project design.
- **Preserved quirk**: `parse_capacity_clause` intentionally preserves the strict rejection of ambiguous multi-clause strings (`capacity V7; capacity V8`), trailing uncolonized prose (`capacity V7 if needed`), and `host capacity or ...` alternatives.

## Remaining Port Roadmap

- **Slice 2 (Check Digest, Reconciliation & Briefings)**: Port `scripts/check-digest.mjs`, `scripts/result-evidence.mjs`, `scripts/reconciliation.mjs`, and `scripts/status-age.mjs` into `coord-intake` tables inside `coord.sqlite` (eliminating `.briefings.sqlite`).
- **Slice 3 (GitHub PR Sync & Monitor Loop)**: Move GitHub PR synchronization (retiring external `~/.rsh-coord/work.py`) and the 60s monitor loop (`scripts/watch`) into `coord`, leaving only a thin replaceable runtime adapter (Paseo/T3).
- **Slice 4 (Owner HTTP Server & Answers)**: Port `scripts/owner.mjs` and `scripts/answer-store.mjs` into Axum inside the single `coord` binary (eliminating `.answers.sqlite` and Node server runtime on VPS).
