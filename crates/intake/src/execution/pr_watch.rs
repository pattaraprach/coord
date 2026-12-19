//! Single-writer native `SQLite` PR CI/merge-state watches (`pr_watches`).
//!
//! Replaces manual `gh pr view` polling loops and throwaway `sleep` enqueue scripts by
//! evaluating active watches against already-synced `tracker_prs` rows inside `coord.service`
//! (zero extra GitHub API calls) and notifying the active coordinator via Paseo `queue` mode.

use std::fmt;
use std::path::Path;
use std::str::FromStr;
use std::sync::OnceLock;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::error::{AppError, CommandReply};
use crate::paseo::PaseoSessionsConfig;
use crate::{Reply, db};

use super::digest_store::delivery::{DigestTransport, PaseoDigestTransport, resolve_coordinator};
use super::ledger_bus::{self, TrainInput};
use super::worker_roster::resolve_project;

/// Minimum `PRAGMA user_version` containing `pr_watches`.
pub const MIN_PR_WATCH_SCHEMA_VERSION: i64 = 27;
/// Maximum characters permitted in `pr_watches.note` (`CHECK (length(note) <= 240)`).
pub const MAX_PR_WATCH_NOTE_CHARS: usize = 240;
/// Maximum characters stored in `pr_watches.outcome_message` (`CHECK (length(outcome_message) <= 300)`).
pub const MAX_PR_WATCH_OUTCOME_CHARS: usize = 300;
/// Age threshold in seconds after which an active `'watching'` row auto-expires (24 hours).
pub const PR_WATCH_EXPIRY_SECS: i64 = 86_400;
/// Minimum hex prefix length accepted for `expected_head_sha`.
const MIN_SHA_PREFIX_LEN: usize = 7;
/// Maximum hex length accepted for `expected_head_sha`.
const MAX_SHA_LEN: usize = 40;
/// Maximum rows returned by `list_pr_watches`.
const LIST_LIMIT: i64 = 100;
/// Hard timeout wrapping one Paseo transport send.
const SEND_TIMEOUT: Duration = Duration::from_secs(30);
/// Outcome recorded when an active watch exceeds [`PR_WATCH_EXPIRY_SECS`].
const EXPIRED_OUTCOME_MESSAGE: &str = "Watch expired after 24h";

/// RFC 4122 OID namespace UUID (`6ba7b812-9dad-11d1-80b4-00c04fd430c8`) for deterministic `UUIDv5` IDs.
const UUID_NAMESPACE_OID: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x12, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];

/// In-process serialization lock so overlapping evaluation passes cannot race notifications or enqueues.
fn eval_process_lock() -> &'static Mutex<()> {
    static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| Mutex::new(()))
}

/// Action taken when a watched PR reaches green CI (and optional `CLEAN` merge state).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum PrWatchAction {
    /// Notify the active coordinator via Paseo `queue` mode.
    #[default]
    Notify,
    /// Enqueue the PR via `ledger_bus::train_enqueue` and notify the active coordinator.
    Enqueue,
}

impl PrWatchAction {
    /// Wire representation stored in `pr_watches.on_green`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Notify => "notify",
            Self::Enqueue => "enqueue",
        }
    }
}

impl fmt::Display for PrWatchAction {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Error returned when parsing a [`PrWatchAction`] from an unsupported string.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsePrWatchActionError {
    raw: String,
}

impl fmt::Display for ParsePrWatchActionError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "invalid on_green action '{}' (expected 'notify' or 'enqueue')",
            self.raw
        )
    }
}

impl std::error::Error for ParsePrWatchActionError {}

impl FromStr for PrWatchAction {
    type Err = ParsePrWatchActionError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.eq_ignore_ascii_case("notify") {
            Ok(Self::Notify)
        } else if trimmed.eq_ignore_ascii_case("enqueue") {
            Ok(Self::Enqueue)
        } else {
            Err(ParsePrWatchActionError {
                raw: trimmed.to_owned(),
            })
        }
    }
}

/// Scope filter for [`list_pr_watches`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrWatchListScope {
    /// Return only active `status = 'watching'` rows.
    #[default]
    ActiveOnly,
    /// Return active and recently completed/cancelled rows.
    IncludeDone,
}

/// Input parameters for creating or atomically re-arming a PR watch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AddPrWatchInput {
    /// Optional project key; defaults via [`resolve_project`].
    pub project: Option<String>,
    /// Positive GitHub PR number.
    pub pr: i64,
    /// Optional expected commit SHA (full 40-char or >=7-char hex prefix).
    /// When `None`, snapshots `tracker_prs.head_sha` when available, otherwise `""`.
    pub expected_head_sha: Option<String>,
    /// Action taken when CI turns green.
    pub on_green: PrWatchAction,
    /// When `true`, wait until `checks == "success"` AND `merge_state == "CLEAN"` AND `draft == 0`.
    pub require_clean: bool,
    /// Optional short note (`<= 240` characters).
    pub note: Option<String>,
}

/// Configuration for evaluating `pr_watches` and delivering notifications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrWatchConfig {
    /// Local Paseo daemon WebSocket port (`COORD_PASEO_PORT`).
    pub paseo_port: u16,
    /// Coordinator pointer configuration (`COORD_COORDINATOR_SERVER` + `COORD_COORDINATOR_FILE`).
    pub sessions: Option<PaseoSessionsConfig>,
    /// Project key owning the watched PRs in `pr_watches` and `tracker_prs`.
    pub project: String,
}

impl PrWatchConfig {
    /// Create a PR watch evaluation configuration for `project`.
    pub fn new(paseo_port: u16, sessions: Option<PaseoSessionsConfig>, project: &str) -> Self {
        Self {
            paseo_port,
            sessions,
            project: resolve_project(Some(project)),
        }
    }
}

/// Durable watch record returned by CLI, MCP, and inspection helpers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrWatchRecord {
    /// Surrogate row ID in `pr_watches`.
    pub id: i64,
    /// Project slug (for example `owner/repo`).
    pub project: String,
    /// GitHub PR number.
    pub pr: i64,
    /// Pinned commit SHA (or `""` if unpinned).
    pub expected_head_sha: String,
    /// Configured action on green (`notify` or `enqueue`).
    pub on_green: String,
    /// Whether `merge_state == "CLEAN"` is required in addition to green checks.
    pub require_clean: bool,
    /// Operator note.
    pub note: String,
    /// Current watch lifecycle status.
    pub status: String,
    /// Last observed `tracker_prs.checks`.
    pub last_checks: String,
    /// Last observed `tracker_prs.merge_state`.
    pub last_merge_state: String,
    /// Last observed `tracker_prs.head_sha`.
    pub last_head_sha: String,
    /// Human-readable transition outcome.
    pub outcome_message: String,
    /// Unix timestamp when notification was confirmed sent (`0` while pending).
    pub notified_at: i64,
    /// Unix timestamp when the watch was created.
    pub created_at: i64,
    /// Unix timestamp when the watch was last updated.
    pub updated_at: i64,
}

/// Summary of one `pr_watches` evaluation pass.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct PrWatchEvalSummary {
    /// Project evaluated.
    pub project: String,
    /// Active `'watching'` rows inspected.
    pub watching: usize,
    /// Watches transitioned out of `'watching'`.
    pub transitioned: usize,
    /// Watches auto-enqueued onto the merge train.
    pub enqueued: usize,
    /// Watches auto-expired after 24 hours.
    pub expired: usize,
    /// Notifications delivered successfully via Paseo `queue` mode.
    pub notified: usize,
    /// Notifications that failed transport delivery and remain queued for retry.
    pub notify_failed: usize,
    /// Whether an active coordinator target was resolved for notification delivery.
    pub coordinator_available: bool,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct PrWatchRow {
    id: i64,
    project: String,
    pr: i64,
    expected_head_sha: String,
    on_green: String,
    require_clean: i64,
    note: String,
    status: String,
    last_checks: String,
    last_merge_state: String,
    last_head_sha: String,
    outcome_message: String,
    notified_at: i64,
    created_at: i64,
    updated_at: i64,
}

impl From<PrWatchRow> for PrWatchRecord {
    fn from(row: PrWatchRow) -> Self {
        Self {
            id: row.id,
            project: row.project,
            pr: row.pr,
            expected_head_sha: row.expected_head_sha,
            on_green: row.on_green,
            require_clean: row.require_clean != 0,
            note: row.note,
            status: row.status,
            last_checks: row.last_checks,
            last_merge_state: row.last_merge_state,
            last_head_sha: row.last_head_sha,
            outcome_message: row.outcome_message,
            notified_at: row.notified_at,
            created_at: row.created_at,
            updated_at: row.updated_at,
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct TrackerPrSnapshot {
    checks: String,
    merge_state: String,
    head_sha: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct JoinedWatchRow {
    id: i64,
    pr: i64,
    expected_head_sha: String,
    on_green: String,
    require_clean: i64,
    note: String,
    last_checks: String,
    last_merge_state: String,
    last_head_sha: String,
    created_at: i64,
    pr_state: Option<String>,
    pr_draft: Option<i64>,
    pr_merge_state: Option<String>,
    pr_checks: Option<String>,
    pr_head_sha: Option<String>,
    #[expect(
        dead_code,
        reason = "selected from tracker_prs join per evaluator contract"
    )]
    pr_title: Option<String>,
}

enum EvalTransition {
    NoChange,
    RefreshObserved {
        checks: String,
        merge_state: String,
        head_sha: String,
    },
    Expire,
    Finish {
        status: &'static str,
        outcome_message: String,
        checks: String,
        merge_state: String,
        head_sha: String,
    },
    NeedsEnqueue {
        checks: String,
        merge_state: String,
        head_sha: String,
    },
}

/// Add a PR watch or atomically re-arm an existing active `'watching'` watch for `(project, pr)`.
pub async fn add_pr_watch(db_path: &str, input: &AddPrWatchInput, now_secs: i64) -> Reply {
    add_pr_watch_inner(db_path, input, now_secs).await.into()
}

async fn add_pr_watch_inner(
    db_path: &str,
    input: &AddPrWatchInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    if input.pr <= 0 {
        return Err(AppError::Invalid("pr must be a positive integer".into()));
    }
    let project = resolve_project(input.project.as_deref());
    let explicit_sha = match input.expected_head_sha.as_deref() {
        Some(raw) => Some(validate_sha(raw)?),
        None => None,
    };
    let note = validate_note(input.note.as_deref())?;
    let require_clean_int: i64 = i64::from(input.require_clean);
    let now = now_secs.max(0);

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let result = upsert_watch_tx(
        &mut conn,
        &project,
        input.pr,
        explicit_sha.as_deref(),
        input.on_green,
        require_clean_int,
        &note,
        now,
    )
    .await;
    match result {
        Ok((rearmed, record)) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&json!({ "rearmed": rearmed, "watch": record }))
        }
        Err(err) => {
            let _ = db::rollback(&mut conn).await;
            Err(err)
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "single transaction helper keeps validated watch columns explicit without a throwaway struct"
)]
async fn upsert_watch_tx(
    conn: &mut SqliteConnection,
    project: &str,
    pr: i64,
    explicit_sha: Option<&str>,
    on_green: PrWatchAction,
    require_clean: i64,
    note: &str,
    now: i64,
) -> Result<(bool, PrWatchRecord), AppError> {
    let snapshot: Option<TrackerPrSnapshot> = sqlx::query_as(
        "SELECT checks, merge_state, head_sha \
         FROM tracker_prs \
         WHERE project = ?1 AND n = ?2",
    )
    .bind(project)
    .bind(pr)
    .fetch_optional(&mut *conn)
    .await?;

    let expected_sha = explicit_sha.map_or_else(
        || {
            snapshot
                .as_ref()
                .map(|s| s.head_sha.trim().to_ascii_lowercase())
                .unwrap_or_default()
        },
        str::to_owned,
    );
    let last_checks = snapshot
        .as_ref()
        .map(|s| s.checks.trim().to_owned())
        .unwrap_or_default();
    let last_merge_state = snapshot
        .as_ref()
        .map(|s| s.merge_state.trim().to_owned())
        .unwrap_or_default();
    let last_head_sha = snapshot
        .as_ref()
        .map(|s| s.head_sha.trim().to_ascii_lowercase())
        .unwrap_or_default();

    let existing_id: Option<i64> = sqlx::query_scalar(
        "SELECT id FROM pr_watches WHERE project = ?1 AND pr = ?2 AND status = 'watching'",
    )
    .bind(project)
    .bind(pr)
    .fetch_optional(&mut *conn)
    .await?;

    let (rearmed, watch_id) = if let Some(id) = existing_id {
        sqlx::query(
            "UPDATE pr_watches \
             SET expected_head_sha = ?1, \
                 on_green = ?2, \
                 require_clean = ?3, \
                 note = ?4, \
                 updated_at = ?5 \
             WHERE id = ?6 AND status = 'watching'",
        )
        .bind(&expected_sha)
        .bind(on_green.as_str())
        .bind(require_clean)
        .bind(note)
        .bind(now)
        .bind(id)
        .execute(&mut *conn)
        .await?;
        (true, id)
    } else {
        let done = sqlx::query(
            "INSERT INTO pr_watches \
             (project, pr, expected_head_sha, on_green, require_clean, note, status, \
              last_checks, last_merge_state, last_head_sha, outcome_message, notified_at, \
              created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, 'watching', ?7, ?8, ?9, '', 0, ?10, ?10)",
        )
        .bind(project)
        .bind(pr)
        .bind(&expected_sha)
        .bind(on_green.as_str())
        .bind(require_clean)
        .bind(note)
        .bind(&last_checks)
        .bind(&last_merge_state)
        .bind(&last_head_sha)
        .bind(now)
        .execute(&mut *conn)
        .await?;
        (false, done.last_insert_rowid())
    };

    let row: PrWatchRow = sqlx::query_as(
        "SELECT id, project, pr, expected_head_sha, on_green, require_clean, note, \
                status, last_checks, last_merge_state, last_head_sha, \
                outcome_message, notified_at, created_at, updated_at \
         FROM pr_watches WHERE id = ?1",
    )
    .bind(watch_id)
    .fetch_one(&mut *conn)
    .await?;

    Ok((rearmed, PrWatchRecord::from(row)))
}

/// List active (or all recent) PR watches for `project`.
pub async fn list_pr_watches(
    db_path: &str,
    project: Option<&str>,
    scope: PrWatchListScope,
) -> Reply {
    list_pr_watches_inner(db_path, project, scope).await.into()
}

async fn list_pr_watches_inner(
    db_path: &str,
    project: Option<&str>,
    scope: PrWatchListScope,
) -> Result<CommandReply, AppError> {
    let project_key = resolve_project(project);
    let include_done = scope == PrWatchListScope::IncludeDone;
    if !Path::new(db_path).try_exists()? {
        return CommandReply::ok(&json!({
            "project": project_key,
            "include_done": include_done,
            "count": 0,
            "watches": []
        }));
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_PR_WATCH_SCHEMA_VERSION {
        return CommandReply::ok(&json!({
            "project": project_key,
            "include_done": include_done,
            "count": 0,
            "watches": []
        }));
    }
    let rows: Vec<PrWatchRow> = match scope {
        PrWatchListScope::ActiveOnly => {
            sqlx::query_as(
                "SELECT id, project, pr, expected_head_sha, on_green, require_clean, note, \
                        status, last_checks, last_merge_state, last_head_sha, \
                        outcome_message, notified_at, created_at, updated_at \
                 FROM pr_watches \
                 WHERE project = ?1 AND status = 'watching' \
                 ORDER BY id DESC \
                 LIMIT ?2",
            )
            .bind(&project_key)
            .bind(LIST_LIMIT)
            .fetch_all(&mut conn)
            .await?
        }
        PrWatchListScope::IncludeDone => {
            sqlx::query_as(
                "SELECT id, project, pr, expected_head_sha, on_green, require_clean, note, \
                        status, last_checks, last_merge_state, last_head_sha, \
                        outcome_message, notified_at, created_at, updated_at \
                 FROM pr_watches \
                 WHERE project = ?1 \
                 ORDER BY CASE WHEN status = 'watching' THEN 0 ELSE 1 END, id DESC \
                 LIMIT ?2",
            )
            .bind(&project_key)
            .bind(LIST_LIMIT)
            .fetch_all(&mut conn)
            .await?
        }
    };
    let watches: Vec<PrWatchRecord> = rows.into_iter().map(PrWatchRecord::from).collect();
    CommandReply::ok(&json!({
        "project": project_key,
        "include_done": include_done,
        "count": watches.len(),
        "watches": watches
    }))
}

/// Cancel the active `'watching'` row for `(project, pr)`.
pub async fn cancel_pr_watch(
    db_path: &str,
    project: Option<&str>,
    pr: i64,
    now_secs: i64,
) -> Reply {
    cancel_pr_watch_inner(db_path, project, pr, now_secs)
        .await
        .into()
}

async fn cancel_pr_watch_inner(
    db_path: &str,
    project: Option<&str>,
    pr: i64,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    if pr <= 0 {
        return Err(AppError::Invalid("pr must be a positive integer".into()));
    }
    let project_key = resolve_project(project);
    let now = now_secs.max(0);
    // Mark notified_at >= 1 so operator-cancelled rows are never queued for coordinator notice.
    let notified_sentinel = now.max(1);

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = sqlx::query(
        "UPDATE pr_watches \
         SET status = 'cancelled', notified_at = ?1, updated_at = ?2 \
         WHERE project = ?3 AND pr = ?4 AND status = 'watching'",
    )
    .bind(notified_sentinel)
    .bind(now)
    .bind(&project_key)
    .bind(pr)
    .execute(&mut conn)
    .await;

    match res {
        Ok(done) if done.rows_affected() > 0 => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&json!({
                "project": project_key,
                "pr": pr,
                "status": "cancelled",
                "cancelled": true
            }))
        }
        Ok(_) => {
            db::commit(&mut conn).await?;
            Err(AppError::NotFound(format!(
                "no active pr-watch for PR #{pr} in {project_key}"
            )))
        }
        Err(err) => {
            let _ = db::rollback(&mut conn).await;
            Err(AppError::from(err))
        }
    }
}

/// Evaluate active `pr_watches` against `tracker_prs` and notify the active coordinator via Paseo.
///
/// # Errors
///
/// Returns an error message when `coord.sqlite` cannot be opened, migrated, or updated.
/// Transport failures leave `notified_at = 0` so the next cycle retries delivery without
/// re-running side effects such as merge-train enqueue.
pub async fn evaluate_pr_watches(
    db_path: &str,
    config: &PrWatchConfig,
    now_secs: i64,
) -> Result<PrWatchEvalSummary, String> {
    let _guard = eval_process_lock().lock().await;
    let transport = PaseoDigestTransport::new(config.paseo_port);
    evaluate_pr_watches_with(db_path, config, now_secs, &transport).await
}

/// Evaluate active `pr_watches` using an injected [`DigestTransport`].
///
/// # Errors
///
/// Returns an error message when `coord.sqlite` cannot be opened, migrated, or updated.
pub async fn evaluate_pr_watches_with<T: DigestTransport>(
    db_path: &str,
    config: &PrWatchConfig,
    now_secs: i64,
    transport: &T,
) -> Result<PrWatchEvalSummary, String> {
    evaluate_inner(db_path, config, now_secs, transport)
        .await
        .map_err(|err| err.message())
}

async fn evaluate_inner<T: DigestTransport>(
    db_path: &str,
    config: &PrWatchConfig,
    now_secs: i64,
    transport: &T,
) -> Result<PrWatchEvalSummary, AppError> {
    let project = config.project.trim();
    if project.is_empty() {
        return Err(AppError::Invalid("project must not be empty".into()));
    }
    let now = now_secs.max(0);
    let mut summary = PrWatchEvalSummary {
        project: project.to_owned(),
        ..PrWatchEvalSummary::default()
    };

    let mut conn = db::open_writer(db_path).await?;
    let active = load_active_watches(&mut conn, project).await?;
    summary.watching = active.len();

    for watch in &active {
        let transition = decide_transition(watch, now);
        apply_transition(db_path, &mut conn, watch, transition, now, &mut summary).await?;
    }

    deliver_unnotified(&mut conn, config, project, now, transport, &mut summary).await?;
    Ok(summary)
}

async fn load_active_watches(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Vec<JoinedWatchRow>, AppError> {
    let rows: Vec<JoinedWatchRow> = sqlx::query_as(
        "SELECT w.id, w.pr, w.expected_head_sha, w.on_green, w.require_clean, w.note, \
                w.last_checks, w.last_merge_state, w.last_head_sha, w.created_at, \
                p.state AS pr_state, \
                p.draft AS pr_draft, \
                p.merge_state AS pr_merge_state, \
                p.checks AS pr_checks, \
                p.head_sha AS pr_head_sha, \
                p.title AS pr_title \
         FROM pr_watches AS w \
         LEFT JOIN tracker_prs AS p \
           ON p.project = w.project AND p.n = w.pr \
         WHERE w.project = ?1 AND w.status = 'watching' \
         ORDER BY w.id ASC",
    )
    .bind(project)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

fn decide_transition(watch: &JoinedWatchRow, now: i64) -> EvalTransition {
    if now.saturating_sub(watch.created_at) >= PR_WATCH_EXPIRY_SECS {
        return EvalTransition::Expire;
    }
    let Some(raw_state) = watch.pr_state.as_deref() else {
        return EvalTransition::NoChange;
    };

    let state = raw_state.trim();
    let draft = watch.pr_draft.unwrap_or(0);
    let merge_state = watch.pr_merge_state.as_deref().map_or("", str::trim);
    let checks = watch.pr_checks.as_deref().map_or("", str::trim);
    let head_sha = watch
        .pr_head_sha
        .as_deref()
        .map_or("", str::trim)
        .to_ascii_lowercase();

    if !state.eq_ignore_ascii_case("open") {
        let display_state = if state.is_empty() { "closed" } else { state };
        return EvalTransition::Finish {
            status: "closed",
            outcome_message: truncate_chars(
                &format!("PR #{} is now {display_state}", watch.pr),
                MAX_PR_WATCH_OUTCOME_CHARS,
            ),
            checks: checks.to_owned(),
            merge_state: merge_state.to_owned(),
            head_sha,
        };
    }

    if !watch.expected_head_sha.is_empty()
        && !head_sha.is_empty()
        && !head_sha_matches(&watch.expected_head_sha, &head_sha)
    {
        let short_exp = short_sha(&watch.expected_head_sha);
        let short_actual = short_sha(&head_sha);
        return EvalTransition::Finish {
            status: "head_moved",
            outcome_message: truncate_chars(
                &format!(
                    "HEAD MOVED #{}: expected {short_exp}, now {short_actual}",
                    watch.pr
                ),
                MAX_PR_WATCH_OUTCOME_CHARS,
            ),
            checks: checks.to_owned(),
            merge_state: merge_state.to_owned(),
            head_sha,
        };
    }

    if coord_domain::is_ci_failed(checks) {
        let sha_short = short_sha_or(&head_sha, &watch.expected_head_sha);
        return EvalTransition::Finish {
            status: "failed",
            outcome_message: truncate_chars(
                &format!("CI {checks} #{} at {sha_short}", watch.pr),
                MAX_PR_WATCH_OUTCOME_CHARS,
            ),
            checks: checks.to_owned(),
            merge_state: merge_state.to_owned(),
            head_sha,
        };
    }

    let clean_ok = watch.require_clean == 0 || merge_state.eq_ignore_ascii_case("CLEAN");
    if checks.eq_ignore_ascii_case("success") && draft == 0 && clean_ok {
        return decide_green_transition(watch, checks, merge_state, head_sha);
    }

    if watch.last_checks != checks
        || watch.last_merge_state != merge_state
        || watch.last_head_sha != head_sha
    {
        EvalTransition::RefreshObserved {
            checks: checks.to_owned(),
            merge_state: merge_state.to_owned(),
            head_sha,
        }
    } else {
        EvalTransition::NoChange
    }
}

fn decide_green_transition(
    watch: &JoinedWatchRow,
    checks: &str,
    merge_state: &str,
    head_sha: String,
) -> EvalTransition {
    if watch.on_green.eq_ignore_ascii_case("enqueue") {
        return EvalTransition::NeedsEnqueue {
            checks: checks.to_owned(),
            merge_state: merge_state.to_owned(),
            head_sha,
        };
    }
    let sha_short = short_sha_or(&head_sha, &watch.expected_head_sha);
    let merge_display = if merge_state.is_empty() {
        "UNKNOWN"
    } else {
        merge_state
    };
    EvalTransition::Finish {
        status: "triggered",
        outcome_message: truncate_chars(
            &format!(
                "CI GREEN #{} at {sha_short} (merge={merge_display})",
                watch.pr
            ),
            MAX_PR_WATCH_OUTCOME_CHARS,
        ),
        checks: checks.to_owned(),
        merge_state: merge_state.to_owned(),
        head_sha,
    }
}

async fn apply_transition(
    db_path: &str,
    conn: &mut SqliteConnection,
    watch: &JoinedWatchRow,
    transition: EvalTransition,
    now: i64,
    summary: &mut PrWatchEvalSummary,
) -> Result<(), AppError> {
    match transition {
        EvalTransition::NoChange => Ok(()),
        EvalTransition::RefreshObserved {
            checks,
            merge_state,
            head_sha,
        } => {
            db::begin_immediate(conn).await?;
            let res = sqlx::query(
                "UPDATE pr_watches \
                 SET last_checks = ?1, last_merge_state = ?2, last_head_sha = ?3, updated_at = ?4 \
                 WHERE id = ?5 AND status = 'watching'",
            )
            .bind(&checks)
            .bind(&merge_state)
            .bind(&head_sha)
            .bind(now)
            .bind(watch.id)
            .execute(&mut *conn)
            .await;
            finish_tx(conn, res).await?;
            Ok(())
        }
        EvalTransition::Expire => {
            db::begin_immediate(conn).await?;
            let res = sqlx::query(
                "UPDATE pr_watches \
                 SET status = 'cancelled', outcome_message = ?1, notified_at = 0, updated_at = ?2 \
                 WHERE id = ?3 AND status = 'watching'",
            )
            .bind(EXPIRED_OUTCOME_MESSAGE)
            .bind(now)
            .bind(watch.id)
            .execute(&mut *conn)
            .await;
            let done = finish_tx(conn, res).await?;
            if done.rows_affected() > 0 {
                summary.transitioned += 1;
                summary.expired += 1;
            }
            Ok(())
        }
        EvalTransition::Finish {
            status,
            outcome_message,
            checks,
            merge_state,
            head_sha,
        } => {
            let updated = persist_terminal_status(
                conn,
                watch.id,
                status,
                &outcome_message,
                &checks,
                &merge_state,
                &head_sha,
                now,
            )
            .await?;
            if updated {
                summary.transitioned += 1;
            }
            Ok(())
        }
        EvalTransition::NeedsEnqueue {
            checks,
            merge_state,
            head_sha,
        } => {
            apply_auto_enqueue(
                db_path,
                conn,
                watch,
                &checks,
                &merge_state,
                &head_sha,
                now,
                summary,
            )
            .await
        }
    }
}

#[expect(
    clippy::too_many_arguments,
    reason = "single enqueue helper keeps PR watch fields, observed state, and summary explicit"
)]
async fn apply_auto_enqueue(
    db_path: &str,
    conn: &mut SqliteConnection,
    watch: &JoinedWatchRow,
    checks: &str,
    merge_state: &str,
    head_sha: &str,
    now: i64,
    summary: &mut PrWatchEvalSummary,
) -> Result<(), AppError> {
    // Execute train_enqueue outside any write transaction on `conn` because `ledger_bus`
    // opens its own SQLite writer and enforces `owner_holds` under single-writer rules.
    let sha_short = short_sha_or(head_sha, &watch.expected_head_sha);
    let enqueue_note = if watch.note.trim().is_empty() {
        format!("pr-watch auto-enqueue at {sha_short}")
    } else {
        format!(
            "pr-watch auto-enqueue at {sha_short}: {}",
            watch.note.trim()
        )
    };
    let input = TrainInput {
        pr: watch.pr,
        by: Some("pr-watch".to_owned()),
        note: Some(enqueue_note),
    };
    let reply = ledger_bus::train_enqueue(db_path, &input).await;
    let (status, outcome_message, did_enqueue) = if reply.succeeded() {
        (
            "enqueued",
            truncate_chars(
                &format!(
                    "CI GREEN #{} at {sha_short} — auto-enqueued on merge train",
                    watch.pr
                ),
                MAX_PR_WATCH_OUTCOME_CHARS,
            ),
            true,
        )
    } else {
        let reason = extract_reply_error(&reply);
        (
            "triggered",
            truncate_chars(
                &format!(
                    "CI GREEN #{} at {sha_short} — enqueue blocked ({reason})",
                    watch.pr
                ),
                MAX_PR_WATCH_OUTCOME_CHARS,
            ),
            false,
        )
    };
    let updated = persist_terminal_status(
        conn,
        watch.id,
        status,
        &outcome_message,
        checks,
        merge_state,
        head_sha,
        now,
    )
    .await?;
    if updated {
        summary.transitioned += 1;
        if did_enqueue {
            summary.enqueued += 1;
        }
    }
    Ok(())
}

#[expect(
    clippy::too_many_arguments,
    reason = "single transaction helper keeps terminal watch columns explicit"
)]
async fn persist_terminal_status(
    conn: &mut SqliteConnection,
    watch_id: i64,
    status: &str,
    outcome_message: &str,
    checks: &str,
    merge_state: &str,
    head_sha: &str,
    now: i64,
) -> Result<bool, AppError> {
    db::begin_immediate(conn).await?;
    let res = sqlx::query(
        "UPDATE pr_watches \
         SET status = ?1, \
             outcome_message = ?2, \
             last_checks = ?3, \
             last_merge_state = ?4, \
             last_head_sha = ?5, \
             notified_at = 0, \
             updated_at = ?6 \
         WHERE id = ?7 AND status = 'watching'",
    )
    .bind(status)
    .bind(outcome_message)
    .bind(checks)
    .bind(merge_state)
    .bind(head_sha)
    .bind(now)
    .bind(watch_id)
    .execute(&mut *conn)
    .await;
    let done = finish_tx(conn, res).await?;
    Ok(done.rows_affected() > 0)
}

async fn deliver_unnotified<T: DigestTransport>(
    conn: &mut SqliteConnection,
    config: &PrWatchConfig,
    project: &str,
    now: i64,
    transport: &T,
    summary: &mut PrWatchEvalSummary,
) -> Result<(), AppError> {
    let pending: Vec<PrWatchRow> = sqlx::query_as(
        "SELECT id, project, pr, expected_head_sha, on_green, require_clean, note, \
                status, last_checks, last_merge_state, last_head_sha, \
                outcome_message, notified_at, created_at, updated_at \
         FROM pr_watches \
         WHERE project = ?1 \
           AND notified_at = 0 \
           AND status != 'watching' \
           AND (status != 'cancelled' OR outcome_message != '') \
         ORDER BY id ASC",
    )
    .bind(project)
    .fetch_all(&mut *conn)
    .await?;

    if pending.is_empty() {
        summary.coordinator_available = resolve_coordinator(config.sessions.as_ref()).is_some();
        return Ok(());
    }

    let Some(target) = resolve_coordinator(config.sessions.as_ref()) else {
        summary.coordinator_available = false;
        return Ok(());
    };
    summary.coordinator_available = true;

    let notified_ts = now.max(1);
    for row in &pending {
        let message_id = pr_watch_message_id(&row.project, row.id, &row.status, &row.last_head_sha);
        let text = format_watch_notice(row);
        let sent = tokio::time::timeout(SEND_TIMEOUT, transport.send(&target, &text, &message_id))
            .await
            .unwrap_or_else(|_| Err("send timed out".to_owned()));
        match sent {
            Ok(()) => {
                db::begin_immediate(conn).await?;
                let res = sqlx::query(
                    "UPDATE pr_watches \
                     SET notified_at = ?1, updated_at = ?2 \
                     WHERE id = ?3 AND notified_at = 0",
                )
                .bind(notified_ts)
                .bind(now)
                .bind(row.id)
                .execute(&mut *conn)
                .await;
                finish_tx(conn, res).await?;
                summary.notified += 1;
            }
            Err(_) => {
                summary.notify_failed += 1;
            }
        }
    }
    Ok(())
}

async fn finish_tx<T>(
    conn: &mut SqliteConnection,
    res: Result<T, sqlx::Error>,
) -> Result<T, AppError> {
    match res {
        Ok(val) => {
            db::commit(conn).await?;
            Ok(val)
        }
        Err(err) => {
            let _ = db::rollback(conn).await;
            Err(AppError::from(err))
        }
    }
}

fn validate_sha(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if !(MIN_SHA_PREFIX_LEN..=MAX_SHA_LEN).contains(&trimmed.len())
        || !trimmed.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(AppError::Invalid(format!(
            "expected_head_sha must be {MIN_SHA_PREFIX_LEN}..={MAX_SHA_LEN} hex characters"
        )));
    }
    Ok(trimmed.to_ascii_lowercase())
}

fn validate_note(raw: Option<&str>) -> Result<String, AppError> {
    let trimmed = raw.map_or("", str::trim);
    if trimmed.chars().count() > MAX_PR_WATCH_NOTE_CHARS {
        return Err(AppError::Invalid(format!(
            "note must be at most {MAX_PR_WATCH_NOTE_CHARS} characters"
        )));
    }
    Ok(trimmed.to_owned())
}

fn head_sha_matches(expected: &str, actual: &str) -> bool {
    let exp = expected.trim();
    let act = actual.trim();
    if act.eq_ignore_ascii_case(exp) {
        return true;
    }
    exp.len() >= MIN_SHA_PREFIX_LEN
        && act.len() >= exp.len()
        && act
            .get(..exp.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(exp))
}

fn short_sha(sha: &str) -> &str {
    let trimmed = sha.trim();
    if trimmed.is_empty() {
        return "unknown";
    }
    trimmed.get(..MIN_SHA_PREFIX_LEN).unwrap_or(trimmed)
}

fn short_sha_or<'a>(primary: &'a str, fallback: &'a str) -> &'a str {
    if primary.trim().is_empty() {
        short_sha(fallback)
    } else {
        short_sha(primary)
    }
}

fn extract_reply_error(reply: &Reply) -> String {
    serde_json::from_str::<Value>(reply.json())
        .ok()
        .and_then(|v| v.get("message").and_then(Value::as_str).map(str::to_owned))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "enqueue rejected".to_owned())
}

fn format_watch_notice(row: &PrWatchRow) -> String {
    let base = format!(
        "[pr-watch #{} · {}] {}",
        row.pr, row.status, row.outcome_message
    );
    let note = row.note.trim();
    if note.is_empty() {
        base
    } else {
        format!("{base} (note: {note})")
    }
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

/// Compute the deterministic RFC 4122 `UUIDv5` `message_id` for a `pr_watches` notification.
pub fn pr_watch_message_id(project: &str, watch_id: i64, status: &str, head_sha: &str) -> String {
    let seed = format!("coord-pr-watch-v1:{project}:{watch_id}:{status}:{head_sha}");
    uuid_v5(&UUID_NAMESPACE_OID, seed.as_bytes()).to_string()
}

/// RFC 4122 `UUIDv5` (SHA-1) without adding extra Cargo features or crates.
fn uuid_v5(namespace: &[u8; 16], name: &[u8]) -> Uuid {
    let mut input = Vec::with_capacity(namespace.len() + name.len());
    input.extend_from_slice(namespace);
    input.extend_from_slice(name);
    let digest = sha1_digest(&input);
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = u64::try_from(data.len()).unwrap_or(0).saturating_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (blocks, _) = padded.as_chunks::<64>();
    for block in blocks {
        sha1_compress(&mut state, block);
    }
    let mut out = [0_u8; 20];
    for (idx, word) in state.iter().enumerate() {
        out[idx * 4..idx * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha1_compress(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut schedule = [0_u32; 80];
    let (words, _) = block.as_chunks::<4>();
    for (idx, word_bytes) in words.iter().enumerate() {
        schedule[idx] = u32::from_be_bytes(*word_bytes);
    }
    for idx in 16..80 {
        schedule[idx] =
            (schedule[idx - 3] ^ schedule[idx - 8] ^ schedule[idx - 14] ^ schedule[idx - 16])
                .rotate_left(1);
    }
    let [mut reg_a, mut reg_b, mut reg_c, mut reg_d, mut reg_e] = *state;
    for (round, &word) in schedule.iter().enumerate() {
        let (mixed, round_k) = match round {
            0..=19 => ((reg_b & reg_c) | ((!reg_b) & reg_d), 0x5A82_7999_u32),
            20..=39 => (reg_b ^ reg_c ^ reg_d, 0x6ED9_EBA1_u32),
            40..=59 => (
                (reg_b & reg_c) | (reg_b & reg_d) | (reg_c & reg_d),
                0x8F1B_BCDC_u32,
            ),
            _ => (reg_b ^ reg_c ^ reg_d, 0xCA62_C1D6_u32),
        };
        let next_a = reg_a
            .rotate_left(5)
            .wrapping_add(mixed)
            .wrapping_add(reg_e)
            .wrapping_add(round_k)
            .wrapping_add(word);
        reg_e = reg_d;
        reg_d = reg_c;
        reg_c = reg_b.rotate_left(30);
        reg_b = reg_a;
        reg_a = next_a;
    }
    state[0] = state[0].wrapping_add(reg_a);
    state[1] = state[1].wrapping_add(reg_b);
    state[2] = state[2].wrapping_add(reg_c);
    state[3] = state[3].wrapping_add(reg_d);
    state[4] = state[4].wrapping_add(reg_e);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn head_sha_matching_accepts_exact_and_seven_char_prefix() {
        let full = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
        assert!(head_sha_matches(full, full));
        assert!(head_sha_matches("a1b2c3d", full));
        assert!(head_sha_matches("A1B2C3D4", full));
        assert!(!head_sha_matches("a1b2c3", full));
        assert!(!head_sha_matches("deadbee", full));
    }

    #[test]
    fn pr_watch_message_id_is_deterministic_uuid_v5() {
        let a = pr_watch_message_id("acme/repo", 7, "enqueued", "abc1234");
        let b = pr_watch_message_id("acme/repo", 7, "enqueued", "abc1234");
        let c = pr_watch_message_id("acme/repo", 7, "triggered", "abc1234");
        assert_eq!(a, b);
        assert_ne!(a, c);
        let parsed = Uuid::parse_str(&a).expect("valid uuid");
        assert_eq!(parsed.get_version_num(), 5);
    }

    #[test]
    fn parse_pr_watch_action_accepts_notify_and_enqueue() {
        assert_eq!("notify".parse::<PrWatchAction>(), Ok(PrWatchAction::Notify));
        assert_eq!(
            "ENQUEUE".parse::<PrWatchAction>(),
            Ok(PrWatchAction::Enqueue)
        );
        assert!("merge".parse::<PrWatchAction>().is_err());
    }
}
