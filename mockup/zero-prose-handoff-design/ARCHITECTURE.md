# Zero-Prose Automatic Handoff & Profile-Failover Orchestrator

> **Document Class:** Build-Ready Systems Architecture & Safety Specification (`PLN-001`)
>
> **Target Branch:** `design/zero-prose-handoff-architect` (based on `main` `3dd0214`)
>
> **Scope:** Design specification only. Replaces legacy sidecar continuity (`scripts/continuity.mjs`, `scripts/handoff.mjs`, `scripts/transfer.py`, `.continuity.sqlite`, `.continuity.json`) and prose `HANDOFF.md` workflows with a single-writer SQLite state machine, a deterministic ~450-token boot packet, and a runtime-agnostic failover supervisor embedded in `coord.service`.

---

## Executive Summary

Coord’s current coordinator rotation splits state across four brittle surfaces:
1. `coordinator_terms` in `coord.sqlite` (`crates/intake/src/execution/handoffs.rs`),
2. Legacy sidecar files `.continuity.sqlite` and `.continuity.json` (`scripts/continuity.mjs`),
3. An external Python pointer-flipper (`scripts/transfer.py`) plus `.coordinator.mcp.json` (`scripts/handoff.mjs`), and
4. An orphaned frontend contract where `mockup/src/board.tsx` posts to `/api/automatic` and `/api/replace` while `src/http_server.rs` only handles `POST /api/rotate` (which currently only calls `signal` without spawning anything).

Worse, any handoff that asks an outgoing session to author a prose `HANDOFF.md` fails catastrophically on the exact events that matter most: **hard quota exhaustion (429 / usage limit)**, **provider errors**, and **sudden process death**.

This architecture eliminates prose handoffs entirely:
- **Continuous rolling intent (`coordinator_checkpoint`)** persists at most 4 tiny capped slots (`<= 900` chars / `< 250` tokens) inside `coord.sqlite` *before* any failure occurs.
- **Deterministic boot packet (`coord boot-packet` / MCP `coord_read { workflow: "boot" }`)** projects live SQLite state + rolling intent into a hard-capped `<= 2,200`-char (~450–550 token) structured brief — serving **startup, post-compaction regrounding (`hooks/coord-reground.sh`), and cross-session handoff** from one canonical source of truth.
- **Single-writer handoff state machine (`coordinator_handoffs` + `coordinator_profiles`)** lives inside `coord.sqlite` (migration `0025_handoff_checkpoint.sql`) and drives an ordered failover ring (`claude-m -> claude-p -> claude`) with 60-minute per-profile cooldowns and crash-safe leasing.
- **Runtime-agnostic spawner trait (`CoordinatorRuntime`)** decouples the supervisor from Paseo so `PaseoCoordinatorRuntime` runs on local VPS `ws://127.0.0.1:6767/ws` today and a future `T3CodeCoordinatorRuntime` plugs in with zero schema, boot-packet, or UI changes.

---

## System Topology & Ownership Boundaries

```
+-----------------------------------------------------------------------------+
|                          coord.service (single binary)                      |
|                                                                             |
|  +-----------------------+    notify_board()     +-----------------------+  |
|  |  Axum HTTP + SSE      |<----------------------|  HandoffSupervisor    |  |
|  |  src/http_server.rs   |                       |  execution/           |  |
|  |  POST /api/rotate     |---enqueue/toggle----->|  handoff_supervisor.rs|  |
|  |  GET  /api/board      |                       +-----------+-----------+  |
|  |  (src/owner/view.rs)  |                                   |              |
|  +-----------+-----------+                 +-----------------+-----------+  |
|              |                             |                             |  |
|              v                             v                             v  |
|  +-----------------------+    +-------------------------+   +------------+  |
|  |  coord.sqlite (WAL)   |    |  LivePresenceStore      |   | Coordinator|  |
|  |  0025_handoff_...sql  |    |  paseo/live_presence.rs |   | Runtime    |  |
|  |  - coordinator_terms  |    |  (in-memory WS stream)  |   | Trait      |  |
|  |  - coordinator_checkpt|    +-------------------------+   +-----+------+  |
|  |  - coordinator_handoff|                                        |         |
|  |  - coordinator_profile|                   +--------------------+------+  |
|  +-----------+-----------+                   |                           |  |
|              |                               v                           v  |
|              | Read-only projection    +-----------+               +------+ |
|              v                         | Paseo     |               |t3code| |
|  +-----------------------+             | Runtime   |               |(next)| |
|  |  coord boot-packet    |             | ws:6767   |               +------+ |
|  |  - CLI & MCP boot     |             +-----+-----+                        |
|  |  - hooks/coord-reground                   |                              |
|  +-----------------------+                   v                              |
|                                  ~/coord-run/coord-id (atomic tmp+rename)   |
+-----------------------------------------------------------------------------+
```

### Decision Owners (ADR 0001 Compliance)

Every new SQL table belongs to the `execution` feature in `crates/intake/tests/ownership.rs` and has exactly one permitted writer module:

| Table | Feature Owner | Sole Permitted Writer | Notes |
|---|---|---|---|
| `coordinator_terms` | `execution` | `execution/handoffs.rs` | Unchanged; monotonic generation & `Active`/`Candidate` authorization |
| `coordinator_notes` | `execution` | `execution/handoffs.rs` | Unchanged; legacy advisory notes |
| `coordinator_checkpoint` | `execution` | `execution/handoff_store.rs` | Rolling 4-slot intent (`<= 900` chars) |
| `coordinator_handoffs` | `execution` | `execution/handoff_store.rs` | Single-row active transfer state machine + automation policy |
| `coordinator_profiles` | `execution` | `execution/handoff_store.rs` | Ordered failover ring + per-profile cooldown |

> **Atomic Cross-Module Flip Rule:** During the `flipping` step, `handoff_supervisor.rs` opens one writer connection and calls `db::begin_immediate(&mut conn)`. Inside that single transaction, it invokes `handoffs::activate_and_retire_prior(&mut conn, ...)` (in `execution/handoffs.rs`) and `handoff_store::mark_active(&mut conn, ...)` (in `execution/handoff_store.rs`), then calls `db::commit(&mut conn)`. This preserves strict per-file table write authority in `crates/intake/tests/ownership.rs` while guaranteeing single-transaction atomicity.

> **Cross-Feature Read Rule for `boot-packet`:** `receipts` is owned by `messaging` (`crates/intake/tests/ownership.rs:69`). `execution/boot_packet.rs` MUST NOT execute raw `SELECT ... FROM receipts`; instead it calls a read-only helper `crate::messaging::recent_owner_messages(conn, 5)` so static SQL ownership enforcement remains green.

---

## Component 1: Zero-Prose Continuous State (`0025_handoff_checkpoint.sql`)

All legacy sidecar continuity stores (`.continuity.sqlite`, `.continuity.json`) are replaced by three `STRICT` tables inside `coord.sqlite`.

### 1.1 Migration DDL (`crates/intake/migrations/0025_handoff_checkpoint.sql`)

```sql
-- Zero-prose coordinator rolling intent, single-row handoff state machine,
-- and ordered profile failover ring.
-- Single writer: crates/intake/src/execution/handoff_store.rs.

CREATE TABLE coordinator_checkpoint (
    project         TEXT PRIMARY KEY CHECK (length(trim(project)) > 0),
    focus_now       TEXT NOT NULL DEFAULT '' CHECK (length(focus_now) <= 200),
    watching_for    TEXT NOT NULL DEFAULT '' CHECK (length(watching_for) <= 200),
    standing_orders TEXT NOT NULL DEFAULT '' CHECK (length(standing_orders) <= 300),
    next_action     TEXT NOT NULL DEFAULT '' CHECK (length(next_action) <= 200),
    updated_by      TEXT NOT NULL DEFAULT '',
    updated_at      INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0)
) STRICT;

CREATE TABLE coordinator_handoffs (
    singleton             INTEGER PRIMARY KEY CHECK (singleton = 1),
    generation            INTEGER NOT NULL DEFAULT 0 CHECK (generation >= 0),
    from_session          TEXT NOT NULL DEFAULT '',
    to_session            TEXT NOT NULL DEFAULT '',
    from_profile          TEXT NOT NULL DEFAULT '',
    to_profile            TEXT NOT NULL DEFAULT '',
    trigger               TEXT NOT NULL DEFAULT 'owner' CHECK (
        trigger IN ('owner', 'quota_limit', 'error', 'age_hygiene')
    ),
    phase                 TEXT NOT NULL DEFAULT 'active' CHECK (
        phase IN (
            'queued',
            'spawning',
            'booting',
            'awaiting_accept',
            'flipping',
            'active',
            'failed'
        )
    ),
    auto_enabled          INTEGER NOT NULL DEFAULT 0 CHECK (auto_enabled IN (0, 1)),
    hygiene_interval_secs INTEGER NOT NULL DEFAULT 28800 CHECK (
        hygiene_interval_secs >= 1800 AND hygiene_interval_secs <= 86400
    ),
    operation_id          TEXT NOT NULL DEFAULT '',
    lease_owner           TEXT NOT NULL DEFAULT '',
    lease_until           INTEGER NOT NULL DEFAULT 0 CHECK (lease_until >= 0),
    attempt               INTEGER NOT NULL DEFAULT 0 CHECK (attempt >= 0),
    window_start_at       INTEGER NOT NULL DEFAULT 0 CHECK (window_start_at >= 0),
    window_attempts       INTEGER NOT NULL DEFAULT 0 CHECK (window_attempts >= 0),
    problem               TEXT NOT NULL DEFAULT '',
    created_at            INTEGER NOT NULL DEFAULT 0 CHECK (created_at >= 0),
    updated_at            INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0)
) STRICT;

CREATE TABLE coordinator_profiles (
    profile        TEXT PRIMARY KEY CHECK (
        length(trim(profile)) > 0 AND length(profile) <= 48
    ),
    priority       INTEGER NOT NULL UNIQUE CHECK (priority >= 1),
    label          TEXT NOT NULL CHECK (length(trim(label)) > 0 AND length(label) <= 80),
    provider       TEXT NOT NULL CHECK (length(trim(provider)) > 0),
    model          TEXT NOT NULL CHECK (length(trim(model)) > 0),
    thinking       TEXT NOT NULL DEFAULT '',
    mode_id        TEXT NOT NULL DEFAULT 'bypassPermissions',
    enabled        INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    cooldown_until INTEGER NOT NULL DEFAULT 0 CHECK (cooldown_until >= 0),
    last_error     TEXT NOT NULL DEFAULT '' CHECK (length(last_error) <= 240),
    updated_at     INTEGER NOT NULL DEFAULT 0 CHECK (updated_at >= 0)
) STRICT;

CREATE INDEX idx_coordinator_profiles_ring
    ON coordinator_profiles (enabled, priority ASC);

PRAGMA user_version = 25;
```

### 1.2 Rolling Intent Contract (`coordinator_checkpoint`)

Inspired by Letta / Google ADK memory blocks, `coordinator_checkpoint` holds **only** live operational intent that cannot be derived from existing relational tables:

| Slot | Hard Cap | Purpose | Example |
|---|---|---|---|
| `focus_now` | `<= 200` chars | Current active priority | `"Landing PR #1842 after backend shard fix; watching W1530"` |
| `watching_for` | `<= 200` chars | Pending async events / blockers | `"CI green on PR #1842; worker pat-dev-ts W1531 finish"` |
| `standing_orders` | `<= 300` chars | Durable owner preferences not in DB holds | `"Hold prod deploy until 21:00 BKK; prefer Opus for audits"` |
| `next_action` | `<= 200` chars | Immediate next step on wake | `"Run train advance once #1842 checks pass; draft 12:00 brief"` |

- **Total worst-case size:** `900` Unicode scalar characters (`< 250` tokens).
- **Update path:** Main updates slots incrementally via `coord checkpoint set --focus-now ... --watching-for ... --standing-orders ... --next-action ...` or MCP `coord_write { workflow: "checkpoint", input: { ... } }` (partial-patch semantics: omitted fields retain their existing values).
- **Zero-prose guarantee:** Because intent is updated continuously during normal turns (e.g., at the end of each pass or owner interaction), an abrupt quota-429 death loses **zero** state and never prompts the dead session for a summary.
- **Validation:** Pure domain validator in `crates/domain/src/handoff.rs` enforces Unicode scalar caps (`chars().count()`) and strips control characters before SQLite writes.

### 1.3 Failover Ring (`coordinator_profiles`)

Profiles are ordered by `priority ASC` (e.g., `1: claude-m`, `2: claude-p`, `3: claude`):
- Seeded/configured via `coord handoff profile set` or `COORD_HANDOFF_PROFILES` bootstrap JSON on daemon startup (idempotent upsert that preserves active `cooldown_until` values!).
- When a profile hits `SessionHealth::QuotaExhausted(msg)`, `handoff_store::mark_profile_cooldown` sets `cooldown_until = now + 3600` (60 min default, configurable via `COORD_PROFILE_COOLDOWN_SECS`) and records truncated `last_error`.
- Next-profile selection picks the lowest-`priority` row with `enabled = 1 AND cooldown_until <= now`:
  - On `quota_limit` / `error`: excludes `from_profile` (which just entered cooldown).
  - On `owner` (without explicit `target_profile`) or `age_hygiene`: prefers the highest-priority non-cooled profile (naturally failing *back* to primary `claude-m` once its cooldown expires!).
  - On explicit owner selection (`target_profile`): validates the requested profile exists and is `enabled = 1`; clears its cooldown if the owner explicitly passes `force: true`.

---

## Component 2: Deterministic ~450-Token Boot Packet (`coord boot-packet`)

### 2.1 Single Source of Truth (Fixes C2/C6 Drift)

Today, `hooks/coord-reground.sh` executes 192 lines of embedded Python with raw SQLite queries against `answer_items`, `owner_questions`, `tracker_tasks`, `owner_summaries`, `studies`, and `study_findings`. Meanwhile, `crates/intake/src/execution/resume.rs` builds a different paginated JSON snapshot for `coord_resume`.

`coord boot-packet` unifies **all three** wake scenarios into one pure read-only SQLite projection (`crates/intake/src/execution/boot_packet.rs`):
1. **Fresh session startup** (`SessionStart` hook)
2. **Post-compaction regrounding** (`SessionStart` / `PreCompact` hook)
3. **Cross-session handoff GUPP Turn 1** (delivered by `HandoffSupervisor` in `booting` phase)

### 2.2 Projection Inputs & Exact Table Mapping

All reads run inside a single `db::open_reader(db_path)` snapshot transaction (`BEGIN` read transaction in WAL mode, zero write lock contention, fail-open on pre-v25 DBs via `PRAGMA user_version` checks):

| Section | Source Table / API | Query Filter & Limit |
|---|---|---|
| **0. Header & Authority** | `coordinator_terms`, `coordinator_handoffs` | Active generation, session short ID, active profile, candidate generation if booting |
| **1. Rolling Intent** | `coordinator_checkpoint` | All 4 slots (`focus_now`, `watching_for`, `standing_orders`, `next_action`) |
| **2. Pending Answers** | `answer_items` | `WHERE stage IN ('sent','ack','progress') ORDER BY at DESC LIMIT 6` (`batch/ref`, `choice`, `stage`) |
| **3. Open Actionable OQs** | `owner_questions` | `WHERE status='open' AND kind != 'later' AND ref NOT LIKE 'P%' ORDER BY updated_at DESC LIMIT 6` (`ref`, truncated `title`) |
| **4. Studies & P0/P1 Findings** | `studies`, `study_findings` | `studies WHERE status='ready_for_review'` (up to 4 IDs) + `study_findings WHERE status='accepted' AND severity IN ('critical','high') AND trim(linked_task_id)=''` (up to 4 `study_id/code`) |
| **5. Unstaffed Active Work** | `tracker_tasks` | `WHERE state IN ('building','active') AND trim(who)='' ORDER BY id ASC LIMIT 6` |
| **6. Merge Train & Holds** | `train_queue`, `owner_holds` | `train_queue WHERE state IN ('running','queued') ORDER BY position ASC LIMIT 3` + all `owner_holds` (`#pr: reason`) |
| **7. Bangkok Summary Slot** | `owner_summaries` + `coord_domain::BRIEFING_SLOTS` | Latest published `(date, slot)` + any missed slots today (`06:00`, `12:00`, `21:00` `UTC+07:00`) + next upcoming slot |
| **8. Fleet & Top Alerts** | `coord.sqlite.rust-monitor.json` (+ optional `LivePresenceStore`) | Active/running worker count per host + top 3 operational alerts (low disk, host down, CI pressure, stale tracker) |
| **9. Last 5 Owner Messages** | `crate::messaging::recent_owner_messages` | Last 5 non-relay owner receipts (`id`, first 90 chars of `text`), excluding automated tags (`[ledger]`, `[train]`, `[coord-*]`, `[owner-answers*]`, `[owner-summary*]`) |

### 2.3 Hard Budget & Deterministic Priority Truncation

- **Hard ceiling:** `BOOT_PACKET_MAX_CHARS = 2_200` Unicode scalar chars (~450–550 tokens).
- **Assembly tiers (never overflows 2,200 chars):**
  - **Tier 1 (Pinned, always included, ~1,150 chars max):** Header/generation/profile + `coordinator_checkpoint` (4 slots) + Pending `answer_items` + `owner_holds`.
  - **Tier 2 (Operational cues, ~650 chars budget):** Open OQs + Studies/P0-P1 findings + Unstaffed `building` tasks + Train head + Bangkok briefing slot + Fleet count/alerts.
  - **Tier 3 (Context tail, remaining budget up to 2,200 chars):** Last 5 owner messages (each capped at 90 chars; drops oldest message first if budget is tight, appending `+N more` indicator).
- **Output formats:**
  - `coord <db> boot-packet --compact` → Tight structured Markdown (`<= 2,200` chars) suitable for GUPP Turn 1 and `additionalContext`.
  - `coord <db> boot-packet --compact --hook-json` → Wraps compact Markdown in Claude Code `{"hookSpecificOutput":{"hookEventName":...,"additionalContext":...}}` JSON.
  - `coord <db> boot-packet --json` / MCP `coord_read { workflow: "boot" }` → Structured JSON containing both the typed sections and `compact_markdown` + `char_count`.

### 2.4 Simplified `hooks/coord-reground.sh` (~12 lines)

```bash
#!/usr/bin/env bash
set -uo pipefail
DB="${COORD_DB:-/var/lib/coord/coord.sqlite}"
BIN="${COORD_BIN:-$(command -v coord || true)}"
[ -f "$DB" ] && [ -n "$BIN" ] && [ -x "$BIN" ] || exit 0
exec "$BIN" "$DB" boot-packet --compact --hook-json 2>/dev/null || exit 0
```

- Fails open (`exit 0`) if `coord` binary or DB is missing.
- Zero SQL duplication; any schema update in `boot_packet.rs` automatically updates startup, compaction, and handoff simultaneously.

---

## Component 3: Runtime-Agnostic Spawner Trait (`CoordinatorRuntime`)

### 3.1 Trait Definition (`crates/intake/src/execution/handoff_supervisor.rs`)

```rust
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionHealth {
    /// Agent is actively executing a turn or tool call.
    Running,
    /// Agent is alive, unarchived, and idle (no active turn or pending permission).
    Idle,
    /// Provider hit rate/usage/billing quota (triggers immediate profile cooldown + failover).
    QuotaExhausted(String),
    /// Non-quota terminal or repeated turn error (triggers immediate failover).
    Errored(String),
    /// Agent does not exist, was archived, or runtime no longer tracks it.
    Missing,
}

#[derive(Debug, Clone)]
pub struct SpawnSpec {
    /// Deterministic UUID per (from_generation, attempt); passed as idempotencyKey + agentId.
    pub operation_id: String,
    pub profile: String,
    pub provider: String,
    pub model: String,
    pub thinking: String,
    pub mode_id: String,
    pub title: String,
    pub cwd: PathBuf,
    pub workspace_id: String,
    pub generation: i64,
    /// GUPP Turn 1 prompt embedding the deterministic boot packet.
    pub initial_prompt: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnedSession {
    /// Canonical Coord session URI (e.g. `paseo/<server_id>/<uuid>` or `t3code/<id>`).
    pub session_id: String,
    /// Runtime-native identifier written to `~/coord-run/coord-id` on flip.
    pub runtime_id: String,
    pub profile: String,
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("runtime unavailable: {0}")]
    Unavailable(String),
    #[error("runtime rejected request: {0}")]
    Rejected(String),
    #[error("delivery unconfirmed: {0}")]
    DeliveryUncertain(String),
}

pub trait CoordinatorRuntime: Send + Sync {
    fn spawn_coordinator<'a>(
        &'a self,
        spec: &'a SpawnSpec,
    ) -> Pin<Box<dyn Future<Output = Result<SpawnedSession, RuntimeError>> + Send + 'a>>;

    fn check_health<'a>(
        &'a self,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SessionHealth, RuntimeError>> + Send + 'a>>;

    fn archive_session<'a>(
        &'a self,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), RuntimeError>> + Send + 'a>>;
}
```

### 3.2 `PaseoCoordinatorRuntime` (Local VPS `ws://127.0.0.1:6767/ws`)

Existing RPCs in `crates/intake/src/paseo/client.rs` & `protocol.rs`:
- `hosts.list.request` / `hosts.list.response` (`list_hosts`)
- `fetch_agent_request` / `fetch_agent_response` (`fetch_agent`)
- `fetch_agent_timeline_request` / `fetch_agent_timeline_response` (`fetch_timeline`)
- `send_agent_message_request` / `send_agent_message_response` (`send_agent_message`)
- Live WebSocket stream (`LivePresenceStore` via `fetch_agents_request` + `agent_update` + `agent_status` + `agent_stream`)

**Two new correlated WS RPCs to add in `crates/intake/src/paseo/protocol.rs` & `client.rs`** (matching the exact wire fields already proven in `adapters/paseo/continuity.mjs:99-112`):

1. **`create_agent_request` / `create_agent_response`**
   - Request payload: `requestId`, `agentId: spec.operation_id`, `idempotencyKey: spec.operation_id`, `workspaceId`, `config: { provider, cwd, model, thinkingOptionId, modeId, title }`, `labels: { coordTransfer: spec.operation_id, coordProfile: spec.profile, coordGeneration: spec.generation.to_string() }`.
   - Before calling `create_agent_request`, `spawn_coordinator` first calls `fetch_agent(&spec.operation_id)`: if an unarchived agent with `labels.coordTransfer == spec.operation_id` already exists (from a prior crash right after spawn!), it **reuses** it without spawning a second agent!
   - Then delivers GUPP Turn 1 via existing `send_agent_message` with deterministic `message_id = format!("coord-boot-{}", spec.operation_id)` so retries are deduplicated by Paseo.
2. **`archive_agent_request` / `archive_agent_response`**
   - Request payload: `requestId`, `agentId`, `force: false` (or `true` when archiving an errored/quota-dead session).
   - Treats "already archived" or "not found" as `Ok(())` (idempotent cleanup).

**Optional CLI Fallback (`PaseoCliFallback`):**
- If a local Paseo daemon rejects `create_agent_request` or `archive_agent_request` with `unknown_message_type` / `unsupported`, `PaseoCoordinatorRuntime` can optionally fall back (when `COORD_PASEO_CLI_FALLBACK=1`) to:
  - `paseo run --no-wait --json --provider <provider>/<model> --thinking <thinking> --mode <mode> --workspace <ws> --cwd <cwd> --title <title> --label coordTransfer=<op> <prompt>`
  - `paseo archive --force --json <agent_id>`
- **Why WS RPC is primary:** Only `create_agent_request` accepts an explicit `agentId` + `idempotencyKey`, giving strict daemon-side idempotency against double-spawn across network drops.

**`check_health` Implementation:**
1. Parse `runtime_id` from `paseo/<server_id>/<uuid>`.
2. Fast-path check `LivePresenceStore::snapshot_at(now)`: if entry is present with active `LiveWorkerPhase::is_working()`, return `SessionHealth::Running` with zero WS RPC overhead.
3. Authoritative check via `PaseoClient::fetch_agent(runtime_id)` (extending `AgentSnapshot` in `protocol.rs` with optional `active_turn: Option<Value>` and `last_error: Option<String>`):
   - `None` or `archived_at.is_some()` → `SessionHealth::Missing`.
   - `status == "error"` or `last_error.is_some()` → inspect `last_error` plus last 5 timeline entries (`fetch_timeline` tail) against case-insensitive quota regex (`429`, `rate_limit`, `rate limit`, `usage limit`, `quota`, `credit balance`, `spending limit`, `hit your limit`, `overloaded_error`):
     - Match → `SessionHealth::QuotaExhausted(truncated_msg)`.
     - No match → `SessionHealth::Errored(truncated_msg)`.
   - `status == "running"` or `active_turn.is_some()` or `!pending_permissions.is_empty()` → `SessionHealth::Running`.
   - `status == "idle"` → `SessionHealth::Idle`.

### 3.3 Future `T3CodeCoordinatorRuntime` Plug-In Proof

Because `HandoffSupervisor` depends **solely** on `Arc<dyn CoordinatorRuntime>`, migrating Coord’s coordinator runtime from Paseo to `t3code` requires implementing only one adapter file (`crates/intake/src/t3code/runtime.rs`):

| Trait Method | `PaseoCoordinatorRuntime` (Today) | `T3CodeCoordinatorRuntime` (Tomorrow) |
|---|---|---|
| `spawn_coordinator` | WS `fetch_agent(op)` + `create_agent_request(idempotencyKey=op)` + `send_agent_message` | `t3code` local API `POST /sessions` (`idempotency_key=op`, `profile`, `cwd`, `initial_prompt`) returning `t3code/<session_id>` |
| `check_health` | `LivePresenceStore` + WS `fetch_agent` + quota classifier | `t3code` `GET /sessions/<id>` status + error/rate-limit event classifier |
| `archive_session` | WS `archive_agent_request` | `t3code` `POST /sessions/<id>/archive` |
| Pointer file | Atomic rename `~/coord-run/coord-id` (runtime ID) | Same atomic rename `~/coord-run/coord-id` (or `t3code` session pointer) |
| Schema / Boot Packet / UI | **Zero changes** | **Zero changes** |

---

## Component 4: Crash-Proof State Machine & Safety Invariants

### 4.1 6-Step Atomic Handoff State Machine

```
                      [trigger: owner | age_hygiene | quota_limit | error]
                                             |
                                             v
+--------+  drain/immediate  +----------+  spawn OK  +---------+  GUPP sent  +-----------------+
| queued |------------------>| spawning |----------->| booting |------------>| awaiting_accept |
+--------+                   +----------+            +---------+             +--------+--------+
    |                             |                       |                           |
    | 30m timeout /               | all profiles cooled   | send err /                | candidate calls
    | no profile                  | OR >=3 fails in 30m   | boot timeout (180s)       | coord_ready /
    v                             v                       v                           | coord accept
+-------------------------------------------------------------------+                 v
|                            failed (HALTED)                        |            +----------+
|  Surfaces urgent Owner Board alert; waits for owner intervention  |            | flipping |
+-------------------------------------------------------------------+            +----+-----+
                                                                                      |
                                                     atomic pointer rename +          |
                                                     BEGIN IMMEDIATE:                 |
                                                       coordinator_terms activate +   |
                                                       retire old + handoff='active'  |
                                                     then archive_session(old)        |
                                                                                      v
                                                                                 +--------+
                                                                                 | active |
                                                                                 +--------+
```

### 4.2 Detailed Phase Transitions

Every state transition is executed by `HandoffSupervisor::tick` (running inside `coord.service` alongside `watch_with_presence` on a 5-second tick + immediate wakeup channel from `POST /api/rotate` and `LivePresenceStore` status changes):

1. **Lease Acquisition (`BEGIN IMMEDIATE`):**
   - Supervisor generates a random `lease_owner` UUID and claims `coordinator_handoffs` only if `lease_until <= now`.
   - Sets `lease_until = now + 90`. Every subsequent phase save asserts `WHERE singleton = 1 AND lease_owner = ?` (fencing token, matching `scripts/continuity.mjs:238-242`).
2. **`queued → spawning`:**
   - **In-flight drain check:**
     - If `trigger IN ('owner', 'age_hygiene')` (unless `force == true`): call `runtime.check_health(from_session)`. If `Running` and `now - created_at < 120`: set `problem = "Waiting for current turn to finish"`, release lease, retry next tick. (If still running after 120s on `age_hygiene`, keep waiting up to 30 min request expiry; on `owner`, respect the 120s drain cap then proceed or require confirmation.)
     - If `trigger IN ('quota_limit', 'error')` or `check_health` returns `QuotaExhausted | Errored | Missing`: **skip drain immediately**! If `QuotaExhausted`, mark `from_profile` in 60-min cooldown first.
   - **Circuit-breaker check:**
     - Reset `(window_start_at, window_attempts)` if `now - window_start_at >= 1800` (30 min).
     - If `window_attempts >= 3`: transition to `failed` with `problem = "Handoff halted: 3 failed attempts in 30m"` and emit Owner Board alert.
   - **Profile selection:**
     - Pick next eligible profile from `coordinator_profiles` (`enabled = 1 AND cooldown_until <= now`).
     - If none available: transition to `failed` with `problem = "All coordinator profiles in cooldown"` and emit Owner Board alert.
   - **Idempotency key persistence BEFORE side effects (`BEGIN IMMEDIATE`):**
     - Compute `next_gen = active_generation + 1`, `attempt = attempt + 1`, `operation_id = Uuid::new_v4()`.
     - Persist `phase = 'spawning'`, `to_profile`, `operation_id`, `attempt`, `window_attempts += 1`, `updated_at = now` **and commit BEFORE calling `spawn_coordinator`**.
3. **`spawning → booting`:**
   - Build deterministic boot packet via `boot_packet::build_compact(db_path, now)` (`<= 2,200` chars).
   - Compose GUPP Turn 1 prompt:
     ```text
     [Coord handoff #<next_gen> profile=<to_profile>]
     You are the nominated coordinator candidate (read-only until accepted).
     Do NOT message workers or mutate board state yet.
     1. Review the deterministic boot packet below.
     2. Call `coord accept --generation <next_gen> --operation <operation_id>` (or MCP `coord_write` workflow="accept") to prove liveness and activate your term.
     3. Wait for activation confirmation, then resume normal supervision.

     <BOOT_PACKET>
     ```
   - Call `runtime.spawn_coordinator(&spec)`.
   - Inside `BEGIN IMMEDIATE`:
     - Call `handoffs::nominate(conn, &spawned.session_id, from_generation, now, hygiene_interval_secs, hygiene_interval_secs.max(DEFAULT_EXPIRY))` — inserting `coordinator_terms` row with `activated = NULL` (strictly `Access::Candidate`!).
     - Update `coordinator_handoffs` to `phase = 'booting'`, `to_session = spawned.session_id`, `updated_at = now`.
4. **`booting → awaiting_accept`:**
   - Once GUPP Turn 1 delivery is confirmed by `spawn_coordinator`, immediately advance to `phase = 'awaiting_accept'`.
   - Wait up to `BOOT_ACCEPT_TIMEOUT_SECS = 180` for the candidate to call `coord accept` (or `coord_ready`).
   - While waiting, supervisor polls `runtime.check_health(to_session)` each tick:
     - If candidate hits `QuotaExhausted`: immediately mark `to_profile` in 60-min cooldown, archive dead candidate, re-enter `queued` with `trigger = 'quota_limit'` to fail over to the next profile in the ring!
     - If candidate hits `Errored` or `Missing` or 180s timeout expires: archive candidate, mark attempt failed, re-enter `queued` (subject to the 3-in-30m circuit breaker).
5. **`awaiting_accept → flipping → active`:**
   - Triggered when the candidate invokes `coord accept --generation <next_gen> --operation <operation_id>` (or MCP `coord_write { workflow: "accept" }`):
     - Validates `operation_id` matches `coordinator_handoffs.operation_id`, `session == to_session`, and `Terms::authorize == Access::Candidate`.
     - Advances `coordinator_handoffs.phase = 'flipping'` (under `BEGIN IMMEDIATE`).
   - Supervisor executes the atomic cutover:
     1. **Atomic pointer file update** (`~/coord-run/coord-id`, same path as `COORD_COORDINATOR_FILE`):
        - Verify parent dir & pointer file ownership/permissions (`uid == euid`, `mode & 0o022 == 0`, not a symlink — preserving `scripts/transfer.py:26-29` and `scripts/handoff.mjs:20-23`).
        - Acquire `flock(LOCK_EX)` on parent dir, write `<runtime_id>\n` to `.coord-id.tmp.<uuid>` with `mode 0o600`, `fsync`, and `rename` over `coord-id`.
     2. **Atomic SQLite authority flip (`BEGIN IMMEDIATE`):**
        - `handoffs::activate(conn, candidate_binding, now)` sets `coordinator_terms.activated = now` for `generation = next_gen`.
        - `handoffs::retire_prior(conn, next_gen)` sets `coordinator_terms.retired = 1` for all `generation < next_gen`.
        - `handoff_store::mark_active(conn, next_gen, to_session, to_profile, now)` sets `coordinator_handoffs.phase = 'active'`, `generation = next_gen`, `from_session = to_session`, `from_profile = to_profile`, `to_session = ''`, `problem = ''`, `lease_until = 0`.
        - `COMMIT`.
     3. **SSE + Cache Invalidation:** Invalidate `BoardCache` and call `question_events.notify_board()`.
     4. **Post-flip cleanup (best-effort, non-blocking):** Call `runtime.archive_session(old_session)`. If archival fails, log warning and retry asynchronously without reverting the live coordinator.

### 4.3 Formal Proof of the 5 Safety Invariants

| # | Safety Invariant | Enforcement Mechanism | Why It Cannot Be Violated |
|---|---|---|---|
| **I1** | **No split-brain dual coordinators** | `coordinator_terms` `Active` vs `Candidate` authority (`handoffs.rs:93-106`) + atomic `BEGIN IMMEDIATE` flip | Before `flipping` commits, candidate has `Access::Candidate` (read-only; `handoffs.rs:230` rejects writes with `Denied("read-only candidate")`) while old session remains sole `Access::Active`. Inside the single SQLite `BEGIN IMMEDIATE` commit, `next_gen` becomes `activated` and all `< next_gen` become `retired = 1` (`expires() == 0`). Any concurrent write from the old session immediately fails with `Denied("expired or superseded coordinator")`. There is **zero** point in time where two generations hold `Access::Active`. |
| **I2** | **No double-spawn on `coord.service` crash/restart** | Persisted `operation_id` + `lease_until` BEFORE `spawn_coordinator` + daemon `idempotencyKey` | `operation_id` (UUID) is committed to `coordinator_handoffs` with `phase = 'spawning'` *before* invoking `runtime.spawn_coordinator`. If `coord.service` crashes before/during/after the WS call, on restart the supervisor waits for `lease_until` (or reclaims an expired lease), reads the same `operation_id`, and calls `fetch_agent(operation_id)` first. If Paseo already created the agent, it adopts it; if not, it sends `create_agent_request` with the same `idempotencyKey = operation_id`. |
| **I3** | **No quota-flap storm** | Per-profile `cooldown_until = now + 3600` + sliding 30-min `window_attempts <= 3` circuit breaker | Any `QuotaExhausted` response immediately stamps `cooldown_until = now + 3600` on that profile. The ring skips all cooled profiles. Once every enabled profile is in cooldown—or 3 attempts fail within 30 minutes—the supervisor transitions to terminal `phase = 'failed'`, stops spawning, and raises an urgent Owner Board alert (`kind: "handoff halted"`). |
| **I4** | **In-flight safety (graceful drain vs immediate failover)** | Trigger-aware drain gate via `LivePresenceStore` + `fetch_agent` | Routine `age_hygiene` (also gated on `active_age >= 1800s`, preserving `scripts/continuity.mjs:131`) and non-forced `owner` rotations wait up to 120s for `check_health(from_session) == Idle` before spawning/flipping, preventing mid-tool-call interruption. Conversely, `quota_limit`, `error`, and `Missing` bypass the drain gate and fail over immediately. |
| **I5** | **Zero-prose guarantee** | Continuous `coordinator_checkpoint` (`<= 900` chars) + deterministic `boot-packet` (`<= 2,200` chars) | No code path in `HandoffSupervisor` ever sends a "please write HANDOFF.md" prompt to `from_session`. The outgoing session can be dead, rate-limited, or mid-error and the successor still boots with 100% of canonical SQLite state + rolling intent. |

### 4.4 Crash-Recovery Matrix

| Crash Point | Durable DB State on Restart | Recovery Behavior |
|---|---|---|
| Crash in `queued` | `phase='queued'`, `operation_id=''` | Lease expires (<= 90s); supervisor resumes drain/spawn check cleanly. |
| Crash in `spawning` *before* Paseo RPC | `phase='spawning'`, `operation_id=X` | Supervisor calls `fetch_agent(X)` → `None` → calls `create_agent(idempotencyKey=X)` → advances to `booting`. |
| Crash in `spawning` *after* Paseo RPC, before DB save | `phase='spawning'`, `operation_id=X` | Supervisor calls `fetch_agent(X)` → finds existing agent `X` → nominates idempotently (`handoffs.rs:154-162`) → advances to `booting`. |
| Crash in `booting` / `awaiting_accept` | `phase='awaiting_accept'`, `to_session=X` | Supervisor checks `coordinator_terms` + candidate health; either receives `coord accept` or times out after 180s and fails over. |
| Crash in `flipping` *after* pointer rename, *before* DB commit | `phase='flipping'`, `coord-id` has new ID, DB still has old `Active` | Supervisor sees `phase='flipping'`, re-runs idempotent pointer write + atomic DB flip (`BEGIN IMMEDIATE`), commits `active`. |
| Crash in `active` *before* `archive_session(old)` | `phase='active'`, new coordinator live | Old session already lost `Access::Active` (`retired=1`). Background cleanup archives superseded session on next sweep. |

---

## Component 5: Owner Board `Rotation.tsx` & REST API Wiring

### 5.1 `operations.continuity` Contract (`src/owner/view.rs`)

`src/owner/view.rs::build_operations` reads `coordinator_handoffs` and `coordinator_profiles` from `coord.sqlite` (fail-open to `null` on pre-v25 DBs) and emits `operations.continuity` preserving every field `mockup/src/components/Rotation.tsx` already consumes, plus additive profile-ring fields:

```json
{
  "continuity": {
    "phase": "active",
    "policy": "ring:v1:7a9f2c1b",
    "label": "Claude Max (M)",
    "minutes": 480,
    "automatic": true,
    "generation": 14,
    "trigger": "age_hygiene",
    "problem": null,
    "pass": null,
    "next": 1797508800000,
    "activeProfile": "claude-m",
    "targetProfile": null,
    "attempt": 0,
    "updatedAt": 1797480000,
    "profiles": [
      {
        "id": "claude-m",
        "label": "Claude Max (M)",
        "priority": 1,
        "status": "active",
        "cooldownUntil": 0,
        "lastError": ""
      },
      {
        "id": "claude-p",
        "label": "Claude Pro (P)",
        "priority": 2,
        "status": "ready",
        "cooldownUntil": 0,
        "lastError": ""
      },
      {
        "id": "claude",
        "label": "Claude API Fallback",
        "priority": 3,
        "status": "cooldown",
        "cooldownUntil": 1797483600,
        "lastError": "429 usage limit reached"
      }
    ]
  }
}
```

**Phase Label Mapping in `Rotation.tsx`:**

| Backend `phase` | `Rotation.tsx` Status Copy | UI Action Availability |
|---|---|---|
| `queued` | `"Waiting for the current coordinator to finish"` | Disabled (in-progress spinner) |
| `spawning` | `"Starting fresh coordinator session"` | Disabled |
| `booting` | `"Sending deterministic boot packet"` | Disabled |
| `awaiting_accept` | `"Waiting for the new coordinator to accept"` | Disabled |
| `flipping` | `"Switching active coordinator authority"` | Disabled |
| `active` | `"New coordinator active"` (or quiet summary + next hygiene time) | `Start fresh coordinator`, `Auto handoff · On/Off`, profile picker |
| `failed` | `flow.problem` (urgent attention tone + Owner Board alert) | `Retry handoff` + profile cooldown reset |

### 5.2 Unified `POST /api/rotate` Contract (`src/http_server.rs`)

Replaces the disconnected `POST /api/automatic` and `POST /api/replace` calls in `mockup/src/board.tsx:649-652` with one clean, CSRF- and owner-auth-protected `POST /api/rotate` handler:

```typescript
// Request body variants accepted by POST /api/rotate:
type RotateRequest =
  // 1. Manual rotation (also backwards-compatible with legacy `{ generation }`)
  | {
      action?: "rotate";
      generation: number;
      policy?: string;
      profile?: string;   // optional target profile override ("claude-m" | "claude-p" | "claude")
      force?: boolean;    // bypass 120s drain wait & clear selected profile cooldown
    }
  // 2. Toggle automatic handoff / failover & optional hygiene interval
  | {
      action: "set_auto";
      generation: number;
      policy?: string;
      automatic: boolean;
      hygieneIntervalSecs?: number; // 1800..=86400
    }
  // 3. Clear a profile's cooldown early
  | {
      action: "clear_cooldown";
      profile: string;
    };
```

- **HTTP responses:**
  - `200 OK` with `{ "ok": true, "continuity": { ... } }`, invalidating `state.board_cache` and waking `HandoffSupervisor` via a `tokio::sync::Notify` handle (so manual rotations start in `< 50 ms` instead of waiting for the next poll cycle!).
  - `409 Conflict` if `generation` is stale, another handoff is already in progress, or no enabled profile is available.
  - `400 Bad Request` for invalid `profile`, `hygieneIntervalSecs`, or malformed body.
- **Live SSE updates:** Every supervisor phase transition (`queued → spawning → booting → awaiting_accept → flipping → active | failed`) calls `board_cache.invalidate()` and `question_events.notify_board()`, pushing `event: board` to all connected Owner Board tabs in real time.

### 5.3 Owner Board UI Enhancements (`mockup/src/components/Rotation.tsx`)

- Preserves the compact single-bar `section[aria-label="Coordinator handoff"]` layout.
- Adds **Failover Ring Chips** inline beneath the coordinator status line showing each profile in priority order with status pill (`Active`, `Ready`, `Cooldown 42m`, `Disabled`) and click-to-clear cooldown when in cooldown.
- Adds an optional **Target Profile selector** inside the existing confirmation `Dialog` (defaulting to `"Auto (next healthy in ring)"`, or letting the owner pick `claude-m` / `claude-p` / `claude`).
- Updates `mockup/src/board.tsx` `onRotate` callback to route all actions (`rotate`, `set_auto`, `clear_cooldown`) cleanly to `POST /api/rotate`.

---

## Component 6: Phased Implementation Plan (Disjoint Worker Slices)

Three clean, non-overlapping slices designed for parallel execution after owner approval of `PLN-001`:

### Slice 1 — Core SQLite Schema, Boot Packet & Crash-Proof Supervisor
- **Owned Files:**
  - `crates/domain/src/handoff.rs` (pure enums, char-cap validators, quota-error classifier)
  - `crates/domain/src/lib.rs` (re-exports)
  - `crates/intake/migrations/0025_handoff_checkpoint.sql`
  - `crates/intake/src/execution/handoff_store.rs` (single writer for 3 new tables)
  - `crates/intake/src/execution/handoffs.rs` (`retire_prior` helper for atomic flip)
  - `crates/intake/src/execution/boot_packet.rs` (deterministic `<= 2,200`-char projection)
  - `crates/intake/src/execution/handoff_supervisor.rs` (`CoordinatorRuntime` trait + 6-step state machine + pointer flip)
  - `crates/intake/src/messaging/mod.rs` (read-only `recent_owner_messages` helper)
  - `crates/intake/tests/ownership.rs` (register 3 tables + rejection tests)
  - `crates/intake/tests/handoff_supervisor.rs` (mock runtime tests for all 5 invariants + fault injection)
- **Verification Gate:** `cargo test --locked -p coord-domain -p coord-intake` (including `ownership` and crash/split-brain/quota-storm tests) + `scripts/verify`.

### Slice 2 — Paseo Runtime Adapter, Daemon Integration, CLI, MCP & Owner HTTP/View
- **Owned Files:**
  - `crates/intake/src/paseo/protocol.rs` (`create_agent_request`/`response`, `archive_agent_request`/`response`, `AgentSnapshot` error/turn fields)
  - `crates/intake/src/paseo/client.rs` (`create_agent`, `archive_agent` correlated RPC methods)
  - `crates/intake/src/paseo/runtime.rs` (`PaseoCoordinatorRuntime` implementing `CoordinatorRuntime` + optional CLI fallback)
  - `crates/intake/src/execution/monitor_loop.rs` (spawn supervisor loop alongside `watch_with_presence`, sharing `LivePresenceStore` + `Notify` wakeup)
  - `src/main.rs` (`coord boot-packet`, `coord checkpoint set|show`, `coord accept`, `coord handoff status|rotate|profile`, unified daemon wiring)
  - `src/mcp.rs` (`coord_read { workflow: "boot" }`, `coord_write { workflow: "checkpoint" | "accept" }`)
  - `src/http_server.rs` (upgraded `POST /api/rotate` + supervisor wakeup + SSE `notify_board()`)
  - `src/owner/view.rs` (`operations.continuity` builder + `handoff halted` alert)
- **Verification Gate:** Integration tests with mock Paseo WS server + HTTP `/api/rotate` & `/api/board` contract tests + `scripts/verify`.

### Slice 3 — Owner Board `Rotation.tsx`, Reground Hook & Legacy Deprecation
- **Owned Files:**
  - `mockup/src/lib/snapshot.ts` (additive `continuity` profile ring types)
  - `mockup/src/components/Rotation.tsx` (6-phase labels, failover ring chips, target profile picker, cooldown reset)
  - `mockup/src/board.tsx` (unify `onRotate` onto `POST /api/rotate`)
  - `hooks/coord-reground.sh` (replace 192-line Python SQLite script with `coord boot-packet --compact --hook-json`)
  - `skills/coord/SKILL.md`, `skills/coord/vps.md` (document `coord checkpoint`, `coord boot-packet`, and zero-prose handoff)
  - `scripts/continuity.mjs`, `scripts/handoff.mjs`, `scripts/transfer.py` (deprecate / remove after live VPS burn-in)
- **Verification Gate:** `npm --prefix mockup test && npm --prefix mockup run build`, `hooks/coord-reground.sh` fixture smoke test, and live VPS shadow validation before removing legacy Node scripts.

---

## Verification & Negative-Control Matrix

| Test Case | Target Invariant | Method |
|---|---|---|
| `ownership::every_migrated_table_has_exactly_one_owner` | ADR 0001 single-writer | Automated `crates/intake/tests/ownership.rs` |
| `ownership::reject_foreign_handoff_writes` | Single-writer enforcement | Verify non-owner modules fail SQL ownership AST check |
| `split_brain_rejected_before_and_after_flip` | Invariant I1 | Candidate write before flip → `Denied`; old session write after flip → `Denied` |
| `crash_mid_spawn_reuses_operation_id` | Invariant I2 | Inject `fault::crash_if` before/after `spawn_coordinator`; assert `spawn_count == 1` across restart |
| `quota_429_rotates_ring_and_halts_when_exhausted` | Invariant I3 | Simulate 429 on `claude-m`, `claude-p`, `claude` → verify 60m cooldowns, halt at `phase='failed'`, alert emitted, zero extra spawns |
| `age_hygiene_drains_running_session_while_quota_fails_over_immediately` | Invariant I4 | Running session blocks `age_hygiene` up to 120s drain; `quota_limit` skips drain and spawns on tick 1 |
| `boot_packet_hard_cap_and_reground_parity` | Invariant I5 + C2/C6 | Seed large DB (50 OQs, 30 tasks, 20 receipts) → assert `compact_markdown.chars().count() <= 2200` and `coord-reground.sh` outputs valid hook JSON |
| `tla_handoff_model_and_negative_control` | Formal safety | Update `verification/` TLA+ model for 6-phase handoff + negative control removing candidate fence; run `scripts/test-models` |
