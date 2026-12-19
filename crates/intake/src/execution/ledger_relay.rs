//! Single-writer native `SQLite` `ledger_entries` -> multi-coordinator push relay.
//!
//! Tracks per-coordinator cursors in `ledger_relay_cursors` (migration `0028_coordinators.sql`)
//! and delivers deduplicated, actionable ledger batches to the primary coordinator (`main`) and
//! every active registered secondary coordinator (`pp`, `alpha`, ...) via `paseo::routing` in
//! `queue` mode (local loopback or linked remote Paseo host).

use std::collections::{BTreeSet, HashMap};
use std::fmt::Write as _;
use std::path::Path;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};
use sqlx::SqliteConnection;
use tokio::sync::Mutex;

use crate::error::{AppError, CommandReply};
use crate::paseo::PaseoSessionsConfig;
use crate::paseo::routing::{
    PaseoRoutedTransport, ResolvedCoordinatorTarget, RoutedMessageRequest, RoutedMessageTransport,
    deterministic_message_id, resolve_coordinator_target_for_project,
};
use crate::{Reply, db};

use super::coordinator_registry;
use super::worker_roster::resolve_project;

/// Minimum `PRAGMA user_version` containing legacy `ledger_relay_state`.
pub const MIN_LEDGER_RELAY_SCHEMA_VERSION: i64 = 26;
/// Minimum `PRAGMA user_version` containing multi-coordinator `ledger_relay_cursors`.
pub const MIN_LEDGER_RELAY_CURSORS_SCHEMA_VERSION: i64 = 28;
/// Maximum actionable entries included in one pushed ledger batch.
pub const MAX_BATCH_LINES: usize = 25;
/// Maximum UTF-8 byte size of one pushed ledger batch message.
pub const MAX_BATCH_BYTES: usize = 3_500;
/// Maximum rows scanned per relay pass from `ledger_entries`.
const SCAN_LIMIT: i64 = 200;
/// Maximum characters retained per entry line text after collapsing newlines.
const MAX_LINE_TEXT_CHARS: usize = 260;
/// Maximum characters stored in `ledger_relay_cursors.last_error` (`CHECK (length(last_error) <= 300)`).
const MAX_ERROR_CHARS: usize = 300;
/// Hard timeout wrapping one Paseo transport send.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// Initial failure retry backoff in seconds (`15, 30, 60, 120, 180`).
const BASE_BACKOFF_SECS: i64 = 15;
/// Maximum failure retry backoff in seconds.
const MAX_BACKOFF_SECS: i64 = 180;
/// Maximum exponent applied to [`BASE_BACKOFF_SECS`] (`2^4 = 16`).
const MAX_BACKOFF_EXPONENT: u32 = 4;

/// Statuses classified as pure telemetry or chatter that are never relayed.
const SKIPPED_STATUSES: &[&str] = &[
    "WORKING",
    "PROGRESS",
    "ACK",
    "STARTED",
    "CHECKPOINT",
    "GATE",
    "WATCH",
    "STATUS",
    "LAUNCH",
    "PR-OWNER",
    "STACK-TAKEN",
    "STACK-OK",
    "STACK-WAIT",
    "STACK-FREE",
    "STACK-HOLD",
    "HEARTBEAT",
    "SYNC",
    "QUIET",
];

/// Substrings that promote a broadcast `FYI`/`NOTE`/`PASS` line to actionable for primary.
const ACTIONABLE_SIGNAL_KEYWORDS: &[&str] = &[
    "ERP-", "ROY-", "BLOCKED", "FAIL", "ERROR", "URGENT", "APPROV", "READY", "VERDICT", "MERGED",
    "HOLD",
];

/// In-process serialization lock between watch-cycle relay and background push-loop relay.
fn relay_process_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Configuration for delivering pending `ledger_entries` to active coordinators.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerRelayConfig {
    /// Local Paseo daemon WebSocket port (`COORD_PASEO_PORT`).
    pub paseo_port: u16,
    /// Fallback coordinator pointer configuration (`COORD_COORDINATOR_SERVER` + `COORD_COORDINATOR_FILE`).
    pub sessions: Option<PaseoSessionsConfig>,
    /// Project key owning cursor rows in `ledger_relay_cursors`.
    pub project: String,
}

impl LedgerRelayConfig {
    /// Create a relay configuration for `project` targeting `paseo_port` and `sessions`.
    pub fn new(paseo_port: u16, sessions: Option<PaseoSessionsConfig>, project: &str) -> Self {
        Self {
            paseo_port,
            sessions,
            project: resolve_project(Some(project)),
        }
    }
}

/// Outcome of one `ledger_entries` relay pass.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LedgerRelayOutcome {
    /// No active coordinator target could be resolved from registry, pointer file, or env.
    NoCoordinator,
    /// First run initialized `last_ledger_id = MAX(id)` without replaying historical rows.
    Bootstrapped {
        /// Initialized cursor value.
        cursor: i64,
    },
    /// Previous send failed and retry backoff has not elapsed yet.
    CoolingDown {
        /// Seconds remaining until the next send attempt is allowed.
        retry_in_secs: i64,
    },
    /// No actionable rows remained; cursor advanced past any trailing non-actionable rows.
    Clear {
        /// Current cursor value after skipping non-actionable rows.
        advanced_to: i64,
    },
    /// One deduplicated batch was accepted by the coordinator transport and cursor advanced.
    Sent {
        /// Number of deduplicated actionable entries included in the delivered batch.
        count: usize,
        /// First ledger entry ID in the delivered batch.
        first_id: i64,
        /// Last ledger entry ID in the delivered batch.
        last_id: i64,
        /// UTF-8 byte length of the delivered message.
        bytes: usize,
        /// New cursor stored in `ledger_relay_cursors.last_ledger_id`.
        advanced_to: i64,
    },
    /// Transport delivery failed or timed out; cursor stayed unchanged and backoff incremented.
    Uncertain {
        /// First ledger entry ID in the unconfirmed batch.
        first_id: i64,
        /// Last ledger entry ID in the unconfirmed batch.
        last_id: i64,
        /// Transport error detail.
        error: String,
    },
}

impl LedgerRelayOutcome {
    /// Compact JSON representation for watch cycle reports and diagnostics.
    pub fn to_json(&self) -> Value {
        match self {
            Self::NoCoordinator => json!({ "outcome": "no-coordinator" }),
            Self::Bootstrapped { cursor } => {
                json!({ "outcome": "bootstrapped", "cursor": cursor })
            }
            Self::CoolingDown { retry_in_secs } => {
                json!({ "outcome": "cooling-down", "retry_in_secs": retry_in_secs })
            }
            Self::Clear { advanced_to } => {
                json!({ "outcome": "clear", "advanced_to": advanced_to })
            }
            Self::Sent {
                count,
                first_id,
                last_id,
                bytes,
                advanced_to,
            } => json!({
                "outcome": "sent",
                "count": count,
                "first_id": first_id,
                "last_id": last_id,
                "bytes": bytes,
                "advanced_to": advanced_to
            }),
            Self::Uncertain {
                first_id,
                last_id,
                error,
            } => json!({
                "outcome": "uncertain",
                "first_id": first_id,
                "last_id": last_id,
                "error": error
            }),
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RelayStateRow {
    last_ledger_id: i64,
    last_sent_at: i64,
    last_attempt_at: i64,
    last_error: String,
    sent_count: i64,
    consecutive_fails: i64,
    updated_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct RelayCursorStatusRow {
    coordinator_name: String,
    last_ledger_id: i64,
    last_sent_at: i64,
    last_attempt_at: i64,
    last_error: String,
    sent_count: i64,
    consecutive_fails: i64,
    updated_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct ScannedLedgerRow {
    id: i64,
    #[expect(
        dead_code,
        reason = "selected per relay scan contract for audit parity"
    )]
    ts: String,
    from_agent: String,
    to_agent: String,
    status: String,
    text: String,
    #[expect(
        dead_code,
        reason = "selected per relay scan contract for audit parity"
    )]
    pr: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TargetMatch {
    None,
    BroadcastAll,
    DirectToMain,
}

#[derive(Debug, Clone)]
struct DeliveryTarget {
    resolved: ResolvedCoordinatorTarget,
    is_primary: bool,
}

#[derive(Debug, Clone)]
struct PreparedBatch {
    count: usize,
    first_id: i64,
    last_id: i64,
    batch_end_id: i64,
    message: String,
    message_id: String,
}

enum ScanDecision {
    Done(LedgerRelayOutcome),
    Deliver(PreparedBatch),
}

/// Deliver pending actionable `ledger_entries` to all active coordinators via the local Paseo daemon.
///
/// Serializes concurrent in-process callers (watch cycle and background push loop) so the same
/// batch is not raced across two tasks.
///
/// # Errors
///
/// Returns an error message when `coord.sqlite` cannot be opened, migrated, or updated.
/// Transport failures are recorded in `ledger_relay_cursors` and returned as
/// [`LedgerRelayOutcome::Uncertain`].
pub async fn deliver_pending_ledger(
    db_path: &str,
    config: &LedgerRelayConfig,
    now_secs: i64,
) -> Result<LedgerRelayOutcome, String> {
    let _guard = relay_process_lock().lock().await;
    let transport = PaseoRoutedTransport::new(config.paseo_port);
    deliver_pending_ledger_with(db_path, config, now_secs, &transport).await
}

/// Deliver pending actionable `ledger_entries` to all active coordinators using an injected
/// [`RoutedMessageTransport`], returning the summary [`LedgerRelayOutcome`].
///
/// # Errors
///
/// Returns an error message when `coord.sqlite` cannot be opened, migrated, or updated.
pub async fn deliver_pending_ledger_with<T: RoutedMessageTransport>(
    db_path: &str,
    config: &LedgerRelayConfig,
    now_secs: i64,
    transport: &T,
) -> Result<LedgerRelayOutcome, String> {
    let outcomes = deliver_pending_ledger_all_with(db_path, config, now_secs, transport).await?;
    Ok(summarize_relay_outcomes(&outcomes))
}

/// Deliver pending actionable `ledger_entries` to every active coordinator and return each
/// coordinator's individual `(coordinator_name, LedgerRelayOutcome)`.
///
/// # Errors
///
/// Returns an error message when `coord.sqlite` cannot be opened, migrated, or updated.
pub async fn deliver_pending_ledger_all_with<T: RoutedMessageTransport>(
    db_path: &str,
    config: &LedgerRelayConfig,
    now_secs: i64,
    transport: &T,
) -> Result<Vec<(String, LedgerRelayOutcome)>, String> {
    deliver_all_inner(db_path, config, now_secs, transport)
        .await
        .map_err(|err| err.message())
}

fn summarize_relay_outcomes(outcomes: &[(String, LedgerRelayOutcome)]) -> LedgerRelayOutcome {
    if outcomes.is_empty() {
        return LedgerRelayOutcome::NoCoordinator;
    }
    if let Some((_, sent)) = outcomes
        .iter()
        .find(|(_, outcome)| matches!(outcome, LedgerRelayOutcome::Sent { .. }))
    {
        return sent.clone();
    }
    outcomes[0].1.clone()
}

async fn deliver_all_inner<T: RoutedMessageTransport>(
    db_path: &str,
    config: &LedgerRelayConfig,
    now_secs: i64,
    transport: &T,
) -> Result<Vec<(String, LedgerRelayOutcome)>, AppError> {
    let project = config.project.trim();
    if project.is_empty() {
        return Err(AppError::Invalid("project must not be empty".into()));
    }
    let targets = resolve_delivery_targets(db_path, project, config.sessions.as_ref()).await?;
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let now = now_secs.max(0);
    let mut conn = db::open_writer(db_path).await?;
    let mut outcomes = Vec::with_capacity(targets.len());
    for target in &targets {
        let outcome = deliver_for_target(&mut conn, project, target, now, transport).await?;
        outcomes.push((target.resolved.name.clone(), outcome));
    }
    Ok(outcomes)
}

async fn resolve_delivery_targets(
    db_path: &str,
    project: &str,
    sessions: Option<&PaseoSessionsConfig>,
) -> Result<Vec<DeliveryTarget>, AppError> {
    let mut targets = Vec::new();
    let mut seen_names = BTreeSet::new();

    if let Some(primary) =
        resolve_coordinator_target_for_project(db_path, Some(project), None, sessions)
            .await
            .map_err(AppError::Invalid)?
    {
        seen_names.insert(primary.name.clone());
        targets.push(DeliveryTarget {
            resolved: primary,
            is_primary: true,
        });
    }

    let registered =
        coordinator_registry::list_active_coordinators_for_project(db_path, project).await?;
    for record in registered {
        if seen_names.insert(record.name.clone()) {
            targets.push(DeliveryTarget {
                resolved: ResolvedCoordinatorTarget::from_record(record),
                is_primary: false,
            });
        }
    }

    Ok(targets)
}

async fn deliver_for_target<T: RoutedMessageTransport>(
    conn: &mut SqliteConnection,
    project: &str,
    target: &DeliveryTarget,
    now_secs: i64,
    transport: &T,
) -> Result<LedgerRelayOutcome, AppError> {
    let batch = match prepare_relay_batch(conn, project, target, now_secs).await? {
        ScanDecision::Done(outcome) => return Ok(outcome),
        ScanDecision::Deliver(batch) => batch,
    };

    let request = RoutedMessageRequest::queued(&target.resolved, &batch.message, &batch.message_id);
    let send_result = tokio::time::timeout(SEND_TIMEOUT, transport.send(request))
        .await
        .unwrap_or_else(|_| Err("send timed out".to_owned()))
        .map(|_| ());

    record_delivery_result(
        conn,
        project,
        &target.resolved.name,
        &batch,
        now_secs,
        send_result,
    )
    .await
}

async fn prepare_relay_batch(
    conn: &mut SqliteConnection,
    project: &str,
    target: &DeliveryTarget,
    now_secs: i64,
) -> Result<ScanDecision, AppError> {
    db::begin_immediate(conn).await?;
    let decision = scan_and_plan_tx(conn, project, target, now_secs).await;
    match decision {
        Ok(plan) => {
            db::commit(conn).await?;
            Ok(plan)
        }
        Err(err) => {
            let _ = db::rollback(conn).await;
            Err(err)
        }
    }
}

async fn scan_and_plan_tx(
    conn: &mut SqliteConnection,
    project: &str,
    target: &DeliveryTarget,
    now_secs: i64,
) -> Result<ScanDecision, AppError> {
    let coordinator_name = &target.resolved.name;
    let Some(state) = load_relay_cursor(conn, project, coordinator_name).await? else {
        let cursor: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM ledger_entries")
            .fetch_one(&mut *conn)
            .await?;
        sqlx::query(
            "INSERT INTO ledger_relay_cursors \
             (project, coordinator_name, last_ledger_id, last_sent_at, last_attempt_at, last_error, sent_count, consecutive_fails, updated_at) \
             VALUES (?1, ?2, ?3, 0, 0, '', 0, 0, ?4)",
        )
        .bind(project)
        .bind(coordinator_name)
        .bind(cursor)
        .bind(now_secs)
        .execute(&mut *conn)
        .await?;
        return Ok(ScanDecision::Done(LedgerRelayOutcome::Bootstrapped {
            cursor,
        }));
    };

    if let Some(retry_in_secs) = remaining_backoff_secs(&state, now_secs) {
        return Ok(ScanDecision::Done(LedgerRelayOutcome::CoolingDown {
            retry_in_secs,
        }));
    }

    let rows: Vec<ScannedLedgerRow> = sqlx::query_as(
        "SELECT id, ts, from_agent, to_agent, status, text, pr \
         FROM ledger_entries \
         WHERE id > ?1 \
         ORDER BY id ASC \
         LIMIT ?2",
    )
    .bind(state.last_ledger_id)
    .bind(SCAN_LIMIT)
    .fetch_all(&mut *conn)
    .await?;

    let Some(max_scanned_id) = rows.last().map(|row| row.id) else {
        return Ok(ScanDecision::Done(LedgerRelayOutcome::Clear {
            advanced_to: state.last_ledger_id,
        }));
    };

    let actionable: Vec<&ScannedLedgerRow> = rows
        .iter()
        .filter(|row| is_actionable_for_target(row, target))
        .collect();

    if actionable.is_empty() {
        sqlx::query(
            "UPDATE ledger_relay_cursors \
             SET last_ledger_id = ?1, updated_at = ?2 \
             WHERE project = ?3 AND coordinator_name = ?4",
        )
        .bind(max_scanned_id)
        .bind(now_secs)
        .bind(project)
        .bind(coordinator_name)
        .execute(&mut *conn)
        .await?;
        return Ok(ScanDecision::Done(LedgerRelayOutcome::Clear {
            advanced_to: max_scanned_id,
        }));
    }

    let batch = build_batch(project, coordinator_name, &actionable, max_scanned_id);
    Ok(ScanDecision::Deliver(batch))
}

fn is_actionable_for_target(row: &ScannedLedgerRow, target: &DeliveryTarget) -> bool {
    if target.is_primary {
        is_actionable_for_main(
            &row.from_agent,
            &row.to_agent,
            &row.status,
            &row.text,
            &target.resolved.session_id,
        ) || (target.resolved.name != "main"
            && is_actionable_for_coordinator(
                &row.from_agent,
                &row.to_agent,
                &row.status,
                &row.text,
                &target.resolved.name,
                &target.resolved.session_id,
            ))
    } else {
        is_actionable_for_coordinator(
            &row.from_agent,
            &row.to_agent,
            &row.status,
            &row.text,
            &target.resolved.name,
            &target.resolved.session_id,
        )
    }
}

async fn record_delivery_result(
    conn: &mut SqliteConnection,
    project: &str,
    coordinator_name: &str,
    batch: &PreparedBatch,
    now_secs: i64,
    send_result: Result<(), String>,
) -> Result<LedgerRelayOutcome, AppError> {
    db::begin_immediate(conn).await?;
    let outcome = match send_result {
        Ok(()) => {
            let count_i64 = i64::try_from(batch.count).unwrap_or(1);
            sqlx::query(
                "UPDATE ledger_relay_cursors \
                 SET last_ledger_id = CASE WHEN last_ledger_id < ?1 THEN ?1 ELSE last_ledger_id END, \
                     last_sent_at = ?2, \
                     last_attempt_at = ?2, \
                     last_error = '', \
                     sent_count = sent_count + ?3, \
                     consecutive_fails = 0, \
                     updated_at = ?2 \
                 WHERE project = ?4 AND coordinator_name = ?5",
            )
            .bind(batch.batch_end_id)
            .bind(now_secs)
            .bind(count_i64)
            .bind(project)
            .bind(coordinator_name)
            .execute(&mut *conn)
            .await?;
            LedgerRelayOutcome::Sent {
                count: batch.count,
                first_id: batch.first_id,
                last_id: batch.last_id,
                bytes: batch.message.len(),
                advanced_to: batch.batch_end_id,
            }
        }
        Err(error) => {
            let stored_error = truncate_chars(&error, MAX_ERROR_CHARS);
            sqlx::query(
                "UPDATE ledger_relay_cursors \
                 SET last_attempt_at = ?1, \
                     last_error = ?2, \
                     consecutive_fails = consecutive_fails + 1, \
                     updated_at = ?1 \
                 WHERE project = ?3 AND coordinator_name = ?4",
            )
            .bind(now_secs)
            .bind(&stored_error)
            .bind(project)
            .bind(coordinator_name)
            .execute(&mut *conn)
            .await?;
            LedgerRelayOutcome::Uncertain {
                first_id: batch.first_id,
                last_id: batch.last_id,
                error,
            }
        }
    };
    db::commit(conn).await?;
    Ok(outcome)
}

async fn load_relay_cursor(
    conn: &mut SqliteConnection,
    project: &str,
    coordinator_name: &str,
) -> Result<Option<RelayStateRow>, AppError> {
    let row: Option<RelayStateRow> = sqlx::query_as(
        "SELECT last_ledger_id, last_sent_at, last_attempt_at, last_error, \
                sent_count, consecutive_fails, updated_at \
         FROM ledger_relay_cursors \
         WHERE project = ?1 AND coordinator_name = ?2",
    )
    .bind(project)
    .bind(coordinator_name)
    .fetch_optional(conn)
    .await?;
    Ok(row)
}

async fn load_legacy_relay_state(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Option<RelayStateRow>, AppError> {
    let row: Option<RelayStateRow> = sqlx::query_as(
        "SELECT last_ledger_id, last_sent_at, last_attempt_at, last_error, \
                sent_count, consecutive_fails, updated_at \
         FROM ledger_relay_state \
         WHERE project = ?1",
    )
    .bind(project)
    .fetch_optional(conn)
    .await?;
    Ok(row)
}

/// Lightweight read-only check used by the 5-second background relay loop so zero Paseo
/// connections or write locks are taken when every active coordinator cursor is caught up.
pub(crate) async fn has_pending_or_needs_bootstrap(db_path: &str, project: &str) -> bool {
    if !Path::new(db_path).try_exists().unwrap_or(false) {
        return false;
    }
    let Ok(mut conn) = db::open_reader(db_path).await else {
        return false;
    };
    let Ok(version) = db::version(&mut conn).await else {
        return false;
    };
    if version < MIN_LEDGER_RELAY_SCHEMA_VERSION {
        return false;
    }
    let max_id: i64 = sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM ledger_entries")
        .fetch_one(&mut conn)
        .await
        .unwrap_or(0);

    if version < MIN_LEDGER_RELAY_CURSORS_SCHEMA_VERSION {
        let last_cursor: Option<i64> =
            sqlx::query_scalar("SELECT last_ledger_id FROM ledger_relay_state WHERE project = ?1")
                .bind(project)
                .fetch_optional(&mut conn)
                .await
                .ok()
                .flatten();
        return last_cursor.is_none_or(|cursor| max_id > cursor);
    }

    let mut expected_names = BTreeSet::new();
    expected_names.insert("main".to_owned());
    if let Ok(registered) =
        coordinator_registry::list_active_coordinators_for_project(db_path, project).await
    {
        for rec in registered {
            expected_names.insert(rec.name);
        }
    }

    let cursors: Vec<(String, i64)> = sqlx::query_as(
        "SELECT coordinator_name, last_ledger_id FROM ledger_relay_cursors WHERE project = ?1",
    )
    .bind(project)
    .fetch_all(&mut conn)
    .await
    .unwrap_or_default();

    let by_name: HashMap<String, i64> = cursors.into_iter().collect();
    for name in expected_names {
        let Some(&cursor) = by_name.get(&name) else {
            return true;
        };
        if max_id > cursor {
            return true;
        }
    }
    false
}

/// Read the current `ledger_relay_cursors` health, counters, and backlog for operator inspection
/// (`coord ledger-relay status`).
pub async fn read_ledger_relay_status(db_path: &str, project: Option<&str>) -> Reply {
    let project_key = resolve_project(project);
    read_status_inner(db_path, &project_key).await.into()
}

async fn read_status_inner(db_path: &str, project: &str) -> Result<CommandReply, AppError> {
    if !Path::new(db_path).try_exists()? {
        return CommandReply::ok(&empty_status_payload(project, 0));
    }
    let mut conn = db::open_reader(db_path).await?;
    let version = db::version(&mut conn).await?;
    let max_ledger_id: i64 = if version >= 18 {
        sqlx::query_scalar("SELECT COALESCE(MAX(id), 0) FROM ledger_entries")
            .fetch_one(&mut conn)
            .await?
    } else {
        0
    };

    if version >= MIN_LEDGER_RELAY_CURSORS_SCHEMA_VERSION {
        let rows: Vec<RelayCursorStatusRow> = sqlx::query_as(
            "SELECT coordinator_name, last_ledger_id, last_sent_at, last_attempt_at, \
                    last_error, sent_count, consecutive_fails, updated_at \
             FROM ledger_relay_cursors \
             WHERE project = ?1 \
             ORDER BY CASE WHEN coordinator_name = 'main' THEN 0 ELSE 1 END, coordinator_name ASC",
        )
        .bind(project)
        .fetch_all(&mut conn)
        .await?;
        let primary = rows.first();
        let coordinators: Vec<Value> = rows
            .iter()
            .map(|row| cursor_row_json(row, max_ledger_id))
            .collect();
        let mut payload = match primary {
            Some(row) => status_payload_from_row(project, row, max_ledger_id),
            None => empty_status_payload(project, max_ledger_id),
        };
        payload["coordinators"] = Value::Array(coordinators);
        return CommandReply::ok(&payload);
    }

    let state = if version >= MIN_LEDGER_RELAY_SCHEMA_VERSION {
        load_legacy_relay_state(&mut conn, project).await?
    } else {
        None
    };
    let payload = match state {
        Some(row) => {
            let synth = RelayCursorStatusRow {
                coordinator_name: "main".to_owned(),
                last_ledger_id: row.last_ledger_id,
                last_sent_at: row.last_sent_at,
                last_attempt_at: row.last_attempt_at,
                last_error: row.last_error,
                sent_count: row.sent_count,
                consecutive_fails: row.consecutive_fails,
                updated_at: row.updated_at,
            };
            let mut out = status_payload_from_row(project, &synth, max_ledger_id);
            out["coordinators"] = json!([cursor_row_json(&synth, max_ledger_id)]);
            out
        }
        None => empty_status_payload(project, max_ledger_id),
    };
    CommandReply::ok(&payload)
}

fn empty_status_payload(project: &str, max_ledger_id: i64) -> Value {
    json!({
        "project": project,
        "bootstrapped": false,
        "last_ledger_id": 0,
        "max_ledger_id": max_ledger_id,
        "pending_entries": 0,
        "last_sent_at": 0,
        "last_attempt_at": 0,
        "last_error": "",
        "sent_count": 0,
        "consecutive_fails": 0,
        "updated_at": 0,
        "coordinators": []
    })
}

fn status_payload_from_row(project: &str, row: &RelayCursorStatusRow, max_ledger_id: i64) -> Value {
    let pending = max_ledger_id.saturating_sub(row.last_ledger_id).max(0);
    json!({
        "project": project,
        "bootstrapped": true,
        "last_ledger_id": row.last_ledger_id,
        "max_ledger_id": max_ledger_id,
        "pending_entries": pending,
        "last_sent_at": row.last_sent_at,
        "last_attempt_at": row.last_attempt_at,
        "last_error": row.last_error,
        "sent_count": row.sent_count,
        "consecutive_fails": row.consecutive_fails,
        "updated_at": row.updated_at
    })
}

fn cursor_row_json(row: &RelayCursorStatusRow, max_ledger_id: i64) -> Value {
    let pending = max_ledger_id.saturating_sub(row.last_ledger_id).max(0);
    json!({
        "coordinator": row.coordinator_name,
        "bootstrapped": true,
        "last_ledger_id": row.last_ledger_id,
        "max_ledger_id": max_ledger_id,
        "pending_entries": pending,
        "last_sent_at": row.last_sent_at,
        "last_attempt_at": row.last_attempt_at,
        "last_error": row.last_error,
        "sent_count": row.sent_count,
        "consecutive_fails": row.consecutive_fails,
        "updated_at": row.updated_at
    })
}

/// Decide whether a `ledger_entries` row should be pushed to the Main coordinator.
///
/// Excludes self-writes from `main`/`coord`, filters target routing (`main`, `coord`, `all`, or
/// the active coordinator's full UUID or 7–8 char hex prefix), drops pure telemetry chatter and
/// clean `JOB-DONE` (`exit=0`) entries, and preserves direct or signal-bearing `FYI`/`NOTE`/`PASS`.
pub fn is_actionable_for_main(
    from_agent: &str,
    to_agent: &str,
    status: &str,
    text: &str,
    coordinator_agent_id: &str,
) -> bool {
    let from = from_agent.trim().to_ascii_lowercase();
    if from == "main" || from == "coord" {
        return false;
    }
    let target_match = classify_target(to_agent, coordinator_agent_id);
    if target_match == TargetMatch::None {
        return false;
    }
    let status_upper = status.trim().to_ascii_uppercase();
    if SKIPPED_STATUSES.contains(&status_upper.as_str()) {
        return false;
    }
    if status_upper == "JOB-DONE" {
        return !is_clean_job_exit(text);
    }
    if matches!(status_upper.as_str(), "FYI" | "NOTE" | "PASS") {
        return target_match == TargetMatch::DirectToMain || has_actionable_signal(text);
    }
    true
}

/// Decide whether a `ledger_entries` row should be pushed to a non-primary registered coordinator
/// (for example `pp` or `alpha`).
///
/// Delivers only rows explicitly addressed to `coordinator_name` or `coordinator_agent_id`
/// (full UUID or 7–8 char hex prefix), excludes self-writes, drops `SKIPPED_STATUSES` and clean
/// `JOB-DONE` (`exit=0`), and never floods unrelated `all`/`main` chatter.
pub fn is_actionable_for_coordinator(
    from_agent: &str,
    to_agent: &str,
    status: &str,
    text: &str,
    coordinator_name: &str,
    coordinator_agent_id: &str,
) -> bool {
    let name_lower = coordinator_name.trim().to_ascii_lowercase();
    if name_lower.is_empty() {
        return false;
    }
    let coord_lower = coordinator_agent_id.trim().to_ascii_lowercase();
    let from = from_agent.trim().to_ascii_lowercase();
    if from == name_lower || matches_coordinator_id(&from, &coord_lower) {
        return false;
    }
    let directly_addressed = to_agent.split(',').any(|raw_token| {
        let token = raw_token.trim().to_ascii_lowercase();
        !token.is_empty() && (token == name_lower || matches_coordinator_id(&token, &coord_lower))
    });
    if !directly_addressed {
        return false;
    }
    let status_upper = status.trim().to_ascii_uppercase();
    if SKIPPED_STATUSES.contains(&status_upper.as_str()) {
        return false;
    }
    if status_upper == "JOB-DONE" {
        return !is_clean_job_exit(text);
    }
    true
}

fn classify_target(to_agent: &str, coordinator_agent_id: &str) -> TargetMatch {
    let coord_lower = coordinator_agent_id.trim().to_ascii_lowercase();
    let mut matched = TargetMatch::None;
    for raw_token in to_agent.split(',') {
        let token = raw_token.trim().to_ascii_lowercase();
        if token.is_empty() {
            continue;
        }
        if token == "main" || token == "coord" || matches_coordinator_id(&token, &coord_lower) {
            return TargetMatch::DirectToMain;
        }
        if token == "all" {
            matched = TargetMatch::BroadcastAll;
        }
    }
    matched
}

fn matches_coordinator_id(token: &str, coord_lower: &str) -> bool {
    if coord_lower.is_empty() {
        return false;
    }
    if token == coord_lower {
        return true;
    }
    (7..=8).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_hexdigit())
        && coord_lower.starts_with(token)
}

fn is_clean_job_exit(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("exit=0 ") || lower.trim_end().ends_with("exit=0")
}

fn has_actionable_signal(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    if ACTIONABLE_SIGNAL_KEYWORDS
        .iter()
        .any(|kw| upper.contains(kw))
    {
        return true;
    }
    let bytes = upper.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'#' && bytes.get(idx + 1).is_some_and(u8::is_ascii_digit) {
            return true;
        }
        if b == b'W' {
            let prev_ok = idx == 0 || !bytes[idx - 1].is_ascii_alphanumeric();
            if prev_ok {
                let digit_run = bytes[idx + 1..]
                    .iter()
                    .take_while(|byte| byte.is_ascii_digit())
                    .count();
                if digit_run >= 3 {
                    return true;
                }
            }
        }
    }
    false
}

/// Compute retry backoff in seconds: `min(180, 15 * 2^(min(consecutive_fails - 1, 4)))`.
pub fn compute_backoff_secs(consecutive_fails: i64) -> i64 {
    if consecutive_fails <= 0 {
        return 0;
    }
    let exp = u32::try_from(consecutive_fails.saturating_sub(1))
        .unwrap_or(MAX_BACKOFF_EXPONENT)
        .min(MAX_BACKOFF_EXPONENT);
    let factor = 1_i64.checked_shl(exp).unwrap_or(16);
    BASE_BACKOFF_SECS
        .saturating_mul(factor)
        .min(MAX_BACKOFF_SECS)
}

fn remaining_backoff_secs(state: &RelayStateRow, now_secs: i64) -> Option<i64> {
    if state.consecutive_fails <= 0 {
        return None;
    }
    let backoff = compute_backoff_secs(state.consecutive_fails);
    let elapsed = now_secs.saturating_sub(state.last_attempt_at);
    if elapsed < backoff {
        Some(backoff.saturating_sub(elapsed).max(1))
    } else {
        None
    }
}

fn dedup_actionable<'a>(rows: &[&'a ScannedLedgerRow]) -> Vec<&'a ScannedLedgerRow> {
    let mut newest_by_key: HashMap<(String, String, String, String), i64> =
        HashMap::with_capacity(rows.len());
    for row in rows {
        let key = dedup_key(row);
        newest_by_key.insert(key, row.id);
    }
    rows.iter()
        .copied()
        .filter(|row| newest_by_key.get(&dedup_key(row)) == Some(&row.id))
        .collect()
}

fn dedup_key(row: &ScannedLedgerRow) -> (String, String, String, String) {
    (
        row.from_agent.trim().to_ascii_lowercase(),
        row.to_agent.trim().to_ascii_lowercase(),
        row.status.trim().to_ascii_uppercase(),
        row.text.trim().to_owned(),
    )
}

fn build_batch(
    project: &str,
    coordinator_name: &str,
    actionable: &[&ScannedLedgerRow],
    max_scanned_id: i64,
) -> PreparedBatch {
    let deduped = dedup_actionable(actionable);
    let mut included_rows: Vec<&ScannedLedgerRow> = Vec::new();
    let mut included_lines: Vec<String> = Vec::new();
    let mut lines_bytes: usize = 0;

    for row in &deduped {
        let line = format_entry_line(row);
        let next_count = included_rows.len() + 1;
        let first_id = included_rows.first().map_or(row.id, |r| r.id);
        let header = format!("[ledger {next_count} new · ids {first_id}..{}]", row.id);
        let candidate_bytes = header.len() + lines_bytes + 1 + line.len();
        if !included_rows.is_empty()
            && (included_rows.len() >= MAX_BATCH_LINES || candidate_bytes > MAX_BATCH_BYTES)
        {
            break;
        }
        lines_bytes += 1 + line.len();
        included_rows.push(row);
        included_lines.push(line);
    }

    let count = included_rows.len();
    let first_id = included_rows[0].id;
    let last_id = included_rows[count - 1].id;
    let batch_end_id = if count == deduped.len() {
        max_scanned_id
    } else {
        last_id
    };

    let mut message = format!("[ledger {count} new · ids {first_id}..{last_id}]");
    for line in &included_lines {
        let _ = write!(message, "\n{line}");
    }
    let message_id = relay_message_id_for_coordinator(project, coordinator_name, first_id, last_id);

    PreparedBatch {
        count,
        first_id,
        last_id,
        batch_end_id,
        message,
        message_id,
    }
}

fn format_entry_line(row: &ScannedLedgerRow) -> String {
    let text = compact_single_line(&row.text, MAX_LINE_TEXT_CHARS);
    format!(
        "- [#{}] {}->{} {}: {}",
        row.id,
        row.from_agent.trim(),
        row.to_agent.trim(),
        row.status.trim(),
        text
    )
}

fn compact_single_line(raw: &str, max_chars: usize) -> String {
    let replaced: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let single = replaced.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&single, max_chars)
}

fn truncate_chars(raw: &str, max_chars: usize) -> String {
    if raw.chars().count() <= max_chars {
        return raw.to_owned();
    }
    if max_chars == 0 {
        return String::new();
    }
    let mut out: String = raw.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

/// Compute the deterministic RFC 4122 `UUIDv5` `message_id` for a relayed ledger batch to `main`.
pub fn relay_message_id(project: &str, first_id: i64, last_id: i64) -> String {
    deterministic_message_id(
        "coord-ledger-relay-v1",
        &format!("{project}:{first_id}:{last_id}"),
    )
}

/// Compute the deterministic RFC 4122 `UUIDv5` `message_id` for a relayed ledger batch to a
/// specific coordinator (`main` preserves legacy seed compatibility).
pub fn relay_message_id_for_coordinator(
    project: &str,
    coordinator_name: &str,
    first_id: i64,
    last_id: i64,
) -> String {
    if coordinator_name.eq_ignore_ascii_case("main") {
        relay_message_id(project, first_id, last_id)
    } else {
        deterministic_message_id(
            "coord-ledger-relay-v1",
            &format!("{project}:{coordinator_name}:{first_id}:{last_id}"),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use uuid::Uuid;

    #[test]
    fn relay_message_id_is_deterministic_uuid_v5() {
        let a = relay_message_id("acme/repo", 10, 25);
        let b = relay_message_id("acme/repo", 10, 25);
        let c = relay_message_id("acme/repo", 10, 26);
        let d = relay_message_id_for_coordinator("acme/repo", "pp", 10, 25);
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_ne!(a, d);
        assert_eq!(
            relay_message_id_for_coordinator("acme/repo", "main", 10, 25),
            a
        );
        let parsed = Uuid::parse_str(&a).expect("valid uuid");
        assert_eq!(parsed.get_version_num(), 5);
    }

    #[test]
    fn secondary_coordinator_only_receives_explicitly_addressed_non_chatter() {
        let pp_uuid = "92b7428b-2222-4333-8444-555555555555";
        assert!(is_actionable_for_coordinator(
            "main",
            "pp",
            "READY",
            "Review #42",
            "pp",
            pp_uuid
        ));
        assert!(is_actionable_for_coordinator(
            "W1",
            "92b7428b",
            "BLOCKED",
            "Need help",
            "pp",
            pp_uuid
        ));
        assert!(!is_actionable_for_coordinator(
            "pp",
            "pp",
            "READY",
            "self write",
            "pp",
            pp_uuid
        ));
        assert!(!is_actionable_for_coordinator(
            "W1",
            "all",
            "BLOCKED",
            "broadcast should not flood pp",
            "pp",
            pp_uuid
        ));
        assert!(!is_actionable_for_coordinator(
            "W1",
            "main",
            "READY",
            "addressed to main only",
            "pp",
            pp_uuid
        ));
        assert!(!is_actionable_for_coordinator(
            "main",
            "pp",
            "PROGRESS",
            "chatter skipped",
            "pp",
            pp_uuid
        ));
    }

    #[test]
    fn backoff_schedule_caps_at_180_seconds() {
        assert_eq!(compute_backoff_secs(0), 0);
        assert_eq!(compute_backoff_secs(1), 15);
        assert_eq!(compute_backoff_secs(2), 30);
        assert_eq!(compute_backoff_secs(3), 60);
        assert_eq!(compute_backoff_secs(4), 120);
        assert_eq!(compute_backoff_secs(5), 180);
        assert_eq!(compute_backoff_secs(99), 180);
    }
}
