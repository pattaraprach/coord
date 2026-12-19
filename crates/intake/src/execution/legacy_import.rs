//! Read-only DB-to-DB migration bridge from legacy `~/.rsh-coord/*.db` `SQLite` files
//! into the single `coord.sqlite` database. Never reads Markdown or TSV prose files.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
    time::Duration,
};

use coord_domain::{extract_work_ids_from_text, parse_iso_utc_millis};
use serde_json::{Value, json};
use sqlx::{
    Column as _, Connection as _, Row as _, SqliteConnection, TypeInfo as _, ValueRef as _,
    sqlite::{SqliteConnectOptions, SqliteRow},
};

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::{
    answer_store::{self, LegacyAnswersImport},
    digest_store::{self, LegacyBriefingsImport},
    owner_work_store::{
        self, OwnerQuestionInput, OwnerWorkImportBatch, OwnerWorkLinkInput, TaskNoteInput,
    },
    workboard_sync::{self, PrSyncRow, TaskSyncRow, WorkboardSyncBatch},
};

/// Default repository project key when migrating legacy `~/.rsh-coord/*.db` files.
pub(crate) const DEFAULT_PROJECT: &str = "royalsilkholidays/rsh-erp";

/// Environment flag that makes `coord.sqlite` the only store. When it is `1`, nothing reads
/// or imports the legacy `~/.rsh-coord/*.db` files or the `<db>.answers.sqlite` and
/// `<db>.briefings.sqlite` sidecars, so stale legacy rows cannot overwrite current edits.
pub const SQLITE_ONLY_ENV: &str = "COORD_SQLITE_ONLY";

/// Explicit opt-in flag (`1`) required for live runtime paths to read legacy `~/.rsh-coord/*.db`
/// or `<db>.briefings.sqlite` sidecar files.
pub const LEGACY_IMPORT_ENV: &str = "COORD_LEGACY_IMPORT";

/// Maximum age in seconds for a monitor scan or CI reading before it is considered stale.
pub const MONITOR_STALE_SECS: i64 = coord_domain::STALE_CI_LIMIT_SECS;

/// Maximum age in seconds for a host row inside `monitor.json` to count as fresh.
pub const WORKER_FRESH_SECS: i64 = 240;

/// Maximum age in seconds for a `monitor.json` document timestamp to count as fresh for worker roster resolution.
pub const MONITOR_STALE_LIMIT_SECS: i64 = 300;

const MILLIS_CUTOFF: i64 = 10_000_000_000;
const LEGACY_BRIEFING_FRESH_WINDOW_MS: u64 = 300_000;
const NATIVE_TABLES_SCHEMA_VERSION: i64 = 10;

/// Resolve the active repository project slug (`owner/repo`).
///
/// Precedence: non-empty `explicit` -> `COORD_TRACKER_REPO` -> `COORD_REPO` -> `DEFAULT_PROJECT`.
#[must_use]
pub fn resolve_project(explicit: Option<&str>) -> String {
    if let Some(val) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return val.to_owned();
    }
    for var in ["COORD_TRACKER_REPO", "COORD_REPO"] {
        if let Ok(raw) = std::env::var(var) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    DEFAULT_PROJECT.to_owned()
}

/// Result of loading a monitor JSON snapshot from the canonical candidate paths.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub enum MonitorSnapshotLoad {
    /// No monitor snapshot candidate file exists on disk.
    Absent,
    /// A candidate file exists, but could not be read or parsed as a JSON object.
    Corrupt,
    /// A valid monitor JSON object was loaded from disk.
    Loaded(Value),
}

/// Whether dropped-work evaluation refreshes legacy `~/.rsh-coord/*.db` snapshots first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LegacySyncMode {
    /// Import legacy `SQLite` DBs if present before evaluating `coord.sqlite`.
    RefreshIfPresent,
    /// Evaluate strictly what is already stored in `coord.sqlite`.
    CoordSqliteOnly,
}

impl LegacySyncMode {
    /// The requested mode, unless `COORD_SQLITE_ONLY=1` forbids any legacy refresh.
    pub(super) fn enforced(self) -> Self {
        if sqlite_only_mode() {
            Self::CoordSqliteOnly
        } else {
            self
        }
    }
}

/// Whether `COORD_SQLITE_ONLY=1` is set for this process.
#[must_use]
pub fn sqlite_only_mode() -> bool {
    std::env::var_os(SQLITE_ONLY_ENV).is_some_and(|value| value == "1")
}

/// Whether `COORD_LEGACY_IMPORT=1` explicitly opts this process into legacy imports.
pub(super) fn legacy_import_opt_in() -> bool {
    !sqlite_only_mode() && std::env::var_os(LEGACY_IMPORT_ENV).is_some_and(|value| value == "1")
}

/// Default legacy mode for `db_path`.
///
/// Defaults to [`LegacySyncMode::CoordSqliteOnly`] so live runtime never resurrects stale
/// `~/.rsh-coord/*.db` or sidecar `.answers.sqlite`/`.briefings.sqlite` files unless
/// `COORD_LEGACY_IMPORT=1` is explicitly set (and `db_path` is not a temporary test database).
pub(super) fn legacy_sync_mode_for_db(db_path: &str) -> LegacySyncMode {
    if is_temp_db_path(db_path) || !legacy_import_opt_in() {
        LegacySyncMode::CoordSqliteOnly
    } else {
        LegacySyncMode::RefreshIfPresent
    }
}

/// Whether a caller requesting `requested` should run legacy DB/sidecar imports into `db_path`.
///
/// Always `false` when `requested` or `COORD_SQLITE_ONLY=1` selects `CoordSqliteOnly`, always
/// `true` when `COORD_LEGACY_IMPORT=1` is set with `RefreshIfPresent` (or in explicit temporary
/// test DBs where callers opt into `RefreshIfPresent`), and `false` for non-temp live runtime
/// databases that already have native `coord.sqlite` tables so stale sidecars cannot overwrite
/// native state.
pub(super) async fn should_import_legacy(db_path: &str, requested: LegacySyncMode) -> bool {
    if requested.enforced() == LegacySyncMode::CoordSqliteOnly {
        return false;
    }
    if legacy_import_opt_in() || is_temp_db_path(db_path) {
        return true;
    }
    !has_native_coord_tables(db_path).await
}

async fn has_native_coord_tables(db_path: &str) -> bool {
    if !Path::new(db_path).exists() {
        return false;
    }
    let Ok(mut conn) = db::open_reader(db_path).await else {
        return false;
    };
    db::version(&mut conn)
        .await
        .is_ok_and(|ver| ver >= NATIVE_TABLES_SCHEMA_VERSION)
}

/// Explicit paths for the three legacy `SQLite` databases being consolidated into `coord.sqlite`.
#[derive(Debug, Clone)]
pub struct LegacyDbPaths {
    /// Target project identifier stored in `tracker_tasks` / `tracker_prs`.
    pub project: String,
    /// Path to legacy `work.db`.
    pub work_db: PathBuf,
    /// Path to legacy `followup.db`.
    pub followup_db: PathBuf,
    /// Path to legacy `owner-questions.db`.
    pub owner_questions_db: PathBuf,
}

impl LegacyDbPaths {
    /// Resolve default legacy `SQLite` database paths under `$HOME/.rsh-coord/`.
    pub fn from_home(project: Option<&str>) -> Option<Self> {
        let home = std::env::var("HOME").ok()?;
        let base = PathBuf::from(home).join(".rsh-coord");
        Some(Self {
            project: resolve_project(project),
            work_db: base.join("work.db"),
            followup_db: base.join("followup.db"),
            owner_questions_db: base.join("owner-questions.db"),
        })
    }
}

#[derive(Debug, Default)]
pub(super) struct LiveFleetAgents {
    pub(super) labels: BTreeSet<String>,
    pub(super) id_prefixes: BTreeSet<String>,
    pub(super) worker_hosts: BTreeMap<String, String>,
}

/// Public entry point to import legacy `work.db`, `followup.db`, and `owner-questions.db`
/// into `coord.sqlite` in one fast O(1)-statement transaction.
pub async fn migrate_legacy_dbs(db_path: &str, project: Option<&str>, now_secs: i64) -> Reply {
    run_migrate_legacy(db_path, project, now_secs).await.into()
}

async fn run_migrate_legacy(
    db_path: &str,
    project: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let paths = LegacyDbPaths::from_home(project)
        .ok_or_else(|| AppError::Invalid("HOME environment variable not set".into()))?;
    let summary = import_legacy_from_paths(db_path, &paths, now_secs).await?;
    CommandReply::ok(&summary)
}

pub(super) async fn import_legacy_from_paths(
    db_path: &str,
    paths: &LegacyDbPaths,
    now_secs: i64,
) -> Result<Value, AppError> {
    if sqlite_only_mode() {
        return Err(AppError::Invalid(format!(
            "{SQLITE_ONLY_ENV}=1: legacy import is disabled; coord.sqlite is the only store"
        )));
    }
    let now_ms = now_secs
        .checked_mul(1_000)
        .ok_or_else(|| AppError::Invalid("clock overflow".into()))?;
    let (tasks, prs, notes) = read_legacy_work_db(&paths.work_db).await?;
    let links = read_legacy_followup_db(&paths.followup_db, now_secs).await?;
    let questions = read_legacy_owner_questions_db(&paths.owner_questions_db, now_secs).await?;
    let sidecar_answers =
        read_legacy_answers_db(Path::new(&format!("{db_path}.answers.sqlite"))).await?;
    let sidecar_briefings =
        read_legacy_briefings_db(Path::new(&format!("{db_path}.briefings.sqlite"))).await?;

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let write_res = async {
        let sync_res = if !tasks.is_empty() || !prs.is_empty() {
            let batch = WorkboardSyncBatch {
                project: paths.project.clone(),
                attempt_at: now_ms,
                completed_at: now_ms,
                open_pr_limit: 500,
                prs,
                tasks,
            };
            Some(workboard_sync::sync_workboard(&mut conn, batch).await?)
        } else {
            None
        };
        let meta_res = owner_work_store::import_owner_work_snapshot(
            &mut conn,
            OwnerWorkImportBatch {
                project: paths.project.clone(),
                links,
                questions,
                notes,
            },
        )
        .await?;
        let answers_res = match &sidecar_answers {
            Some(import) => Some(answer_store::import_legacy_answers(&mut conn, import).await?),
            None => None,
        };
        let briefings_res = match &sidecar_briefings {
            Some(import) => Some(digest_store::import_legacy_briefings(&mut conn, import).await?),
            None => None,
        };
        Ok::<Value, AppError>(json!({
            "project": paths.project,
            "workboard": sync_res,
            "owner_work": meta_res,
            "answers": answers_res,
            "briefings": briefings_res
        }))
    }
    .await;

    match write_res {
        Ok(summary) => {
            db::commit(&mut conn).await?;
            Ok(summary)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

pub(super) fn is_temp_db_path(db_path: &str) -> bool {
    let path = Path::new(db_path);
    path.starts_with(std::env::temp_dir())
        || path.starts_with("/tmp")
        || path.starts_with("/private/tmp")
        || path.starts_with("/var/folders")
        || path.starts_with("/private/var/folders")
}

pub(super) fn sibling_rust_monitor_path(monitor_json_path: &str) -> Option<String> {
    monitor_json_path
        .strip_suffix(".monitor.json")
        .map(|stem| format!("{stem}.rust-monitor.json"))
}

/// Build the ordered monitor snapshot candidate paths for `db_path` and optional `explicit_path`.
///
/// Prefers `explicit_path`, then its sibling `.rust-monitor.json` (when ending in `.monitor.json`),
/// then `<db_path>.rust-monitor.json`. When `explicit_path` is absent, checks `<db_path>.monitor.json`
/// followed by `<db_path>.rust-monitor.json`.
#[must_use]
pub fn monitor_candidate_paths(db_path: Option<&str>, explicit_path: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let db_clean = db_path.map(str::trim).filter(|s| !s.is_empty());
    let rust_fallback = db_clean.map(|db| format!("{db}.rust-monitor.json"));
    if let Some(path) = explicit_path.map(str::trim).filter(|s| !s.is_empty()) {
        out.push(path.to_owned());
        if let Some(sibling) = sibling_rust_monitor_path(path)
            && sibling != path
        {
            out.push(sibling);
        }
        if let Some(fallback) = rust_fallback
            && !out.iter().any(|p| p == &fallback)
        {
            out.push(fallback);
        }
        return out;
    }
    if let Some(db) = db_clean {
        out.push(format!("{db}.monitor.json"));
    }
    if let Some(fallback) = rust_fallback {
        out.push(fallback);
    }
    out
}

/// Load the first existing monitor JSON object across [`monitor_candidate_paths`].
#[must_use]
pub fn load_monitor_snapshot(
    db_path: Option<&str>,
    explicit_path: Option<&str>,
) -> MonitorSnapshotLoad {
    for path in monitor_candidate_paths(db_path, explicit_path) {
        match fs::read_to_string(&path) {
            Ok(raw) => {
                return match serde_json::from_str::<Value>(&raw) {
                    Ok(val) if val.is_object() => MonitorSnapshotLoad::Loaded(val),
                    _ => MonitorSnapshotLoad::Corrupt,
                };
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => return MonitorSnapshotLoad::Corrupt,
        }
    }
    MonitorSnapshotLoad::Absent
}

pub(super) fn normalize_unix_secs(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    Some(if raw >= MILLIS_CUTOFF {
        raw / 1_000
    } else {
        raw
    })
}

/// Return whether a monitor JSON document's `at` timestamp is within `max_age_secs` of `now_secs`.
#[must_use]
pub fn is_monitor_doc_fresh(doc: &Value, now_secs: i64, max_age_secs: i64) -> bool {
    let Some(at_secs) = doc
        .get("at")
        .and_then(Value::as_i64)
        .and_then(normalize_unix_secs)
    else {
        return false;
    };
    now_secs.saturating_sub(at_secs).abs() <= max_age_secs
}

/// Return whether a monitor snapshot scan timestamp is missing or older than [`MONITOR_STALE_SECS`].
#[must_use]
pub fn is_monitor_scan_stale(doc: &Value, now_secs: i64) -> bool {
    !is_monitor_doc_fresh(doc, now_secs, MONITOR_STALE_SECS)
}

/// Return whether a per-host worker timestamp is current (non-future and under [`WORKER_FRESH_SECS`]).
#[must_use]
pub fn is_worker_host_fresh(raw_at: i64, now_secs: i64) -> bool {
    let Some(at_secs) = normalize_unix_secs(raw_at) else {
        return false;
    };
    now_secs >= at_secs && now_secs.saturating_sub(at_secs) < WORKER_FRESH_SECS
}

pub(super) fn load_live_fleet_agents(
    db_path: Option<&str>,
    monitor_json_path: Option<&str>,
) -> LiveFleetAgents {
    let candidates = monitor_candidate_paths(db_path, monitor_json_path);
    if candidates.is_empty() {
        return LiveFleetAgents::default();
    }
    let mut out = LiveFleetAgents::default();
    let mut primary_at: Option<i64> = None;
    let mut primary_found = false;
    let max_sibling_age = MONITOR_STALE_SECS.unsigned_abs();
    for path in candidates {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if !doc.is_object() {
            continue;
        }
        let doc_at = doc.get("at").and_then(Value::as_i64);
        if !primary_found {
            primary_found = true;
            primary_at = doc_at;
            merge_live_fleet_agents(&mut out, &doc);
            continue;
        }
        let allow_sibling = matches!(
            (primary_at, doc_at),
            (Some(p_at), Some(s_at)) if p_at > 0 && s_at > 0 && p_at.abs_diff(s_at) <= max_sibling_age
        );
        if allow_sibling {
            merge_live_fleet_agents(&mut out, &doc);
        }
    }
    out
}

fn merge_live_fleet_agents(out: &mut LiveFleetAgents, parsed: &Value) {
    let Some(workers) = parsed
        .get("observers")
        .and_then(|o| o.get("workers"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for host_entry in workers {
        let host = host_entry.get("host").and_then(Value::as_str).unwrap_or("");
        let Some(agents) = host_entry.get("agents").and_then(Value::as_array) else {
            continue;
        };
        for agent in agents {
            let status = agent.get("status").and_then(Value::as_str).unwrap_or("");
            if status == "closed" || status.is_empty() {
                continue;
            }
            let is_running = status == "running" || status == "initializing";
            if let Some(label) = agent.get("label").and_then(Value::as_str)
                && !label.trim().is_empty()
            {
                let trimmed = label.trim().to_owned();
                if is_running {
                    out.worker_hosts.insert(trimmed.clone(), host.to_owned());
                }
                out.labels.insert(trimmed);
            }
            if let Some(id) = agent.get("id").and_then(Value::as_str)
                && let Some(prefix) = id.get(..8)
            {
                out.id_prefixes.insert(prefix.to_owned());
            }
        }
    }
}

/// Read fresh (`< 300s` old) `check_digest` items from sibling `<db_path>.briefings.sqlite`
/// in one read-only `SQLite` query, preserving all item fields (`results`, `topics`, `action`, etc.).
/// Returns nothing when `COORD_SQLITE_ONLY=1`.
pub(super) async fn read_fresh_legacy_briefing_items(db_path: &str, now_ms: i64) -> Vec<Value> {
    if now_ms <= 0 || sqlite_only_mode() {
        return Vec::new();
    }
    let path = PathBuf::from(format!("{db_path}.briefings.sqlite"));
    if !path.exists() {
        return Vec::new();
    }
    let Ok(mut conn) = open_legacy_readonly(&path).await else {
        return Vec::new();
    };
    let Ok(Some(row)) = sqlx::query("SELECT observed, body FROM check_digest WHERE id = 1")
        .fetch_optional(&mut conn)
        .await
    else {
        return Vec::new();
    };
    let Ok(observed) = row.try_get::<i64, _>("observed") else {
        return Vec::new();
    };
    if observed <= 0 || now_ms.abs_diff(observed) >= LEGACY_BRIEFING_FRESH_WINDOW_MS {
        return Vec::new();
    }
    let Ok(body) = row.try_get::<String, _>("body") else {
        return Vec::new();
    };
    let Ok(items) = serde_json::from_str::<Vec<Value>>(&body) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter(|item| {
            item.is_object()
                && item
                    .get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| !id.trim().is_empty())
        })
        .collect()
}

#[derive(sqlx::FromRow)]
struct LegacyWorkTask {
    id: String,
    title: Option<String>,
    lane: Option<String>,
    who: Option<String>,
    next: Option<String>,
    waits: Option<String>,
    state: Option<String>,
    eta: Option<String>,
    created: Option<String>,
    touched: Option<String>,
}

#[derive(sqlx::FromRow)]
struct LegacyWorkPr {
    n: i64,
    task: Option<String>,
    title: Option<String>,
    state: Option<String>,
    draft: Option<i64>,
    merge: Option<String>,
    checks: Option<String>,
    branch: Option<String>,
    base: Option<String>,
    pushed: Option<String>,
    merged_sha: Option<String>,
    merged_at: Option<String>,
    live: Option<String>,
}

#[derive(sqlx::FromRow)]
struct LegacyWorkNote {
    task: String,
    at: Option<String>,
    text: Option<String>,
}

#[derive(sqlx::FromRow)]
struct LegacyFollowupReceipt {
    id: String,
    evidence: Option<String>,
    at: Option<String>,
}

#[derive(sqlx::FromRow)]
struct LegacyOqItem {
    #[sqlx(rename = "ref")]
    item_ref: String,
    prs: Option<String>,
    title: Option<String>,
    status: Option<String>,
    created: Option<String>,
    updated: Option<String>,
}

type LegacyWorkData = (Vec<TaskSyncRow>, Vec<PrSyncRow>, Vec<TaskNoteInput>);

async fn open_legacy_readonly(path: &Path) -> Result<SqliteConnection, AppError> {
    let options = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .busy_timeout(Duration::from_secs(5));
    SqliteConnection::connect_with(&options)
        .await
        .map_err(|err| legacy_read_err(path, &err))
}

fn legacy_read_err(path: &Path, err: &sqlx::Error) -> AppError {
    AppError::Invalid(format!(
        "legacy sqlite read failed for {}: {err}",
        path.display()
    ))
}

fn sqlite_rows_to_json(rows: &[SqliteRow]) -> Result<Vec<Value>, AppError> {
    rows.iter().map(sqlite_row_to_json).collect()
}

fn sqlite_row_to_json(row: &SqliteRow) -> Result<Value, AppError> {
    let mut map = serde_json::Map::with_capacity(row.len());
    for (idx, col) in row.columns().iter().enumerate() {
        let raw = row.try_get_raw(idx)?;
        let val = if raw.is_null() {
            Value::Null
        } else {
            match raw.type_info().name() {
                "INTEGER" => json!(row.try_get::<i64, _>(idx)?),
                "REAL" => json!(row.try_get::<f64, _>(idx)?),
                "TEXT" => Value::String(row.try_get::<String, _>(idx)?),
                "BLOB" => Value::String(hex::encode(row.try_get::<Vec<u8>, _>(idx)?)),
                _ => row
                    .try_get::<String, _>(idx)
                    .map_or(Value::Null, Value::String),
            }
        };
        map.insert(col.name().to_owned(), val);
    }
    Ok(Value::Object(map))
}

async fn read_legacy_work_db(path: &Path) -> Result<LegacyWorkData, AppError> {
    if !path.exists() {
        return Ok((Vec::new(), Vec::new(), Vec::new()));
    }
    let mut conn = open_legacy_readonly(path).await?;
    let raw_tasks: Vec<LegacyWorkTask> = sqlx::query_as(
        "SELECT id, title, lane, who, next, waits, state, eta, created, touched FROM tasks",
    )
    .fetch_all(&mut conn)
    .await
    .map_err(|err| legacy_read_err(path, &err))?;
    let tasks = raw_tasks
        .into_iter()
        .filter(|row| !row.id.trim().is_empty())
        .map(|row| TaskSyncRow {
            id: row.id,
            title: row.title.unwrap_or_default(),
            lane: row.lane.unwrap_or_default(),
            who: row.who.unwrap_or_default(),
            next: row.next.unwrap_or_default(),
            waits: row.waits.unwrap_or_default(),
            state: row.state.unwrap_or_else(|| "waiting".to_owned()),
            eta: row.eta.unwrap_or_default(),
            created: row.created.unwrap_or_default(),
            touched: row.touched.unwrap_or_default(),
        })
        .collect();

    let raw_prs: Vec<LegacyWorkPr> = sqlx::query_as(
        "SELECT n, task, title, state, draft, merge, checks, branch, base, pushed, merged_sha, merged_at, live FROM prs",
    )
    .fetch_all(&mut conn)
    .await
    .map_err(|err| legacy_read_err(path, &err))?;
    let prs = raw_prs
        .into_iter()
        .filter(|row| row.n > 0)
        .map(|row| PrSyncRow {
            n: row.n,
            task: row.task.unwrap_or_default(),
            title: row.title.unwrap_or_default(),
            state: row.state.unwrap_or_else(|| "open".to_owned()),
            draft: row.draft.unwrap_or(0) != 0,
            merge_state: row.merge.unwrap_or_default(),
            checks: row.checks.unwrap_or_default(),
            branch: row.branch.unwrap_or_default(),
            base: row.base.unwrap_or_default(),
            pushed: row.pushed.unwrap_or_default(),
            head_sha: String::new(),
            merged_sha: row.merged_sha.unwrap_or_default(),
            merged_at: row.merged_at.unwrap_or_default(),
            live: row.live.unwrap_or_default(),
        })
        .collect();

    let raw_notes: Vec<LegacyWorkNote> = sqlx::query_as("SELECT task, at, text FROM notes")
        .fetch_all(&mut conn)
        .await
        .map_err(|err| legacy_read_err(path, &err))?;
    let notes = raw_notes
        .into_iter()
        .filter_map(|row| {
            let at = row.at.unwrap_or_default();
            if row.task.trim().is_empty() || at.trim().is_empty() {
                return None;
            }
            Some(TaskNoteInput {
                task_id: row.task,
                at,
                text: row.text.unwrap_or_default(),
            })
        })
        .collect();

    Ok((tasks, prs, notes))
}

async fn read_legacy_followup_db(
    path: &Path,
    fallback_secs: i64,
) -> Result<Vec<OwnerWorkLinkInput>, AppError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut conn = open_legacy_readonly(path).await?;
    let rows: Vec<LegacyFollowupReceipt> =
        sqlx::query_as("SELECT id, evidence, at FROM receipt WHERE stage = 'linked'")
            .fetch_all(&mut conn)
            .await
            .map_err(|err| legacy_read_err(path, &err))?;
    let mut links = Vec::new();
    for row in rows {
        let evidence = row.evidence.unwrap_or_default();
        let linked_at = row
            .at
            .as_deref()
            .and_then(parse_iso_utc_millis)
            .map_or(fallback_secs, |ms| ms / 1_000);
        let summary: String = evidence.chars().take(240).collect();
        for work_id in extract_work_ids_from_text(&evidence) {
            links.push(OwnerWorkLinkInput {
                task_id: work_id,
                source_ref: format!("followup/{}", row.id),
                summary: summary.clone(),
                linked_at,
            });
        }
    }
    Ok(links)
}

async fn read_legacy_owner_questions_db(
    path: &Path,
    fallback_secs: i64,
) -> Result<Vec<OwnerQuestionInput>, AppError> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let mut conn = open_legacy_readonly(path).await?;
    let rows: Vec<LegacyOqItem> =
        sqlx::query_as("SELECT ref, prs, title, status, created, updated FROM items")
            .fetch_all(&mut conn)
            .await
            .map_err(|err| legacy_read_err(path, &err))?;
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let status = row.status.unwrap_or_else(|| "open".to_owned());
        if !matches!(status.as_str(), "open" | "answered" | "closed") {
            continue;
        }
        let title = row.title.unwrap_or_default();
        let prs = row.prs.unwrap_or_default();
        let task_id = extract_work_ids_from_text(&title)
            .into_iter()
            .next()
            .unwrap_or_default();
        let created_at = row
            .created
            .as_deref()
            .and_then(parse_iso_utc_millis)
            .map_or(fallback_secs, |ms| ms / 1_000);
        let updated_at = row
            .updated
            .as_deref()
            .and_then(parse_iso_utc_millis)
            .map_or(created_at, |ms| ms / 1_000);
        out.push(OwnerQuestionInput {
            item_ref: row.item_ref,
            task_id,
            prs,
            title,
            status,
            created_at,
            updated_at,
        });
    }
    Ok(out)
}

async fn read_legacy_answers_db(path: &Path) -> Result<Option<LegacyAnswersImport>, AppError> {
    if !path.exists() {
        return Ok(None);
    }
    let mut conn = open_legacy_readonly(path).await?;
    let batches = sqlx::query("SELECT id, digest, target, state, created FROM batches")
        .fetch_all(&mut conn)
        .await
        .map_err(|err| legacy_read_err(path, &err))?;
    let answers =
        sqlx::query("SELECT batch, ref, revision, question, choice, note, stage, at FROM answers")
            .fetch_all(&mut conn)
            .await
            .map_err(|err| legacy_read_err(path, &err))?;
    let events = sqlx::query("SELECT id, batch, ref, stage, at, detail FROM events")
        .fetch_all(&mut conn)
        .await
        .map_err(|err| legacy_read_err(path, &err))?;
    let review_outcomes = sqlx::query("SELECT batch, ref, revision, evidence FROM review_outcomes")
        .fetch_all(&mut conn)
        .await
        .map_err(|err| legacy_read_err(path, &err))?;
    let source_decisions = sqlx::query("SELECT ref, observed FROM source_decisions")
        .fetch_all(&mut conn)
        .await
        .map_err(|err| legacy_read_err(path, &err))?;
    let source_reopened = sqlx::query("SELECT ref, observed FROM source_reopened")
        .fetch_all(&mut conn)
        .await
        .map_err(|err| legacy_read_err(path, &err))?;
    Ok(Some(LegacyAnswersImport {
        batches: sqlite_rows_to_json(&batches)?,
        answers: sqlite_rows_to_json(&answers)?,
        events: sqlite_rows_to_json(&events)?,
        review_outcomes: sqlite_rows_to_json(&review_outcomes)?,
        source_decisions: sqlite_rows_to_json(&source_decisions)?,
        source_reopened: sqlite_rows_to_json(&source_reopened)?,
    }))
}

async fn read_legacy_briefings_db(path: &Path) -> Result<Option<LegacyBriefingsImport>, AppError> {
    if !path.exists() {
        return Ok(None);
    }
    let mut conn = open_legacy_readonly(path).await?;
    let status_clocks = sqlx::query("SELECT observed, body FROM status_clocks")
        .fetch_all(&mut conn)
        .await
        .map_err(|err| legacy_read_err(path, &err))?;
    let check_digest = sqlx::query(
        "SELECT version, target, observed, body, seen, attempted, delivery FROM check_digest",
    )
    .fetch_all(&mut conn)
    .await
    .map_err(|err| legacy_read_err(path, &err))?;
    let check_receipt = sqlx::query("SELECT target, body FROM check_receipt")
        .fetch_all(&mut conn)
        .await
        .map_err(|err| legacy_read_err(path, &err))?;
    let check_followup =
        sqlx::query("SELECT id, original, acknowledged, first_seen FROM check_followup")
            .fetch_all(&mut conn)
            .await
            .map_err(|err| legacy_read_err(path, &err))?;
    let topic_reports = sqlx::query(
        "SELECT digest, source, topic, revision, actor, reference, summary, at FROM topic_reports",
    )
    .fetch_all(&mut conn)
    .await
    .map_err(|err| legacy_read_err(path, &err))?;
    Ok(Some(LegacyBriefingsImport {
        status_clocks: sqlite_rows_to_json(&status_clocks)?,
        check_digest: sqlite_rows_to_json(&check_digest)?,
        check_receipt: sqlite_rows_to_json(&check_receipt)?,
        check_followup: sqlite_rows_to_json(&check_followup)?,
        topic_reports: sqlite_rows_to_json(&topic_reports)?,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::digest_store::PublishDigestInput;
    use tempfile::tempdir;

    #[test]
    fn load_live_fleet_agents_unions_fresh_sibling_rust_monitor_and_ignores_stale() {
        let dir = tempdir().expect("tempdir");
        let primary = dir.path().join("coord.sqlite.monitor.json");
        let sibling = dir.path().join("coord.sqlite.rust-monitor.json");
        let base_at = 1_797_484_000_i64;

        fs::write(
            &primary,
            json!({
                "at": base_at,
                "observers": {
                    "workers": [
                        {
                            "host": "pat-dev2-ts",
                            "status": "ok",
                            "agents": [
                                {"id": "8a2931f9-0000-0000-0000-000000000000", "label": "WSPD1", "status": "running"},
                                {"id": "11111111-0000-0000-0000-000000000000", "label": "WOLD1", "status": "closed"}
                            ]
                        },
                        {"host": "pat-dev3-ts", "status": "unknown", "agents": []}
                    ]
                }
            })
            .to_string(),
        )
        .expect("write primary");

        fs::write(
            &sibling,
            json!({
                "at": base_at - 60,
                "observers": {
                    "workers": [
                        {
                            "host": "pat-dev3-ts",
                            "status": "ok",
                            "agents": [
                                {"id": "22222222-0000-0000-0000-000000000000", "label": "WTRR1", "status": "running"},
                                {"id": "33333333-0000-0000-0000-000000000000", "label": "WDBL1", "status": "initializing"},
                                {"id": "44444444-0000-0000-0000-000000000000", "label": "WGRP5", "status": "idle"},
                                {"id": "55555555-0000-0000-0000-000000000000", "label": "WDEAD", "status": "closed"}
                            ]
                        }
                    ]
                }
            })
            .to_string(),
        )
        .expect("write sibling");

        let live = load_live_fleet_agents(None, primary.to_str());
        assert!(live.labels.contains("WSPD1"));
        assert!(live.labels.contains("WTRR1"));
        assert!(live.labels.contains("WDBL1"));
        assert!(live.labels.contains("WGRP5"));
        assert!(!live.labels.contains("WOLD1"));
        assert!(!live.labels.contains("WDEAD"));
        assert!(live.id_prefixes.contains("8a2931f9"));
        assert!(live.id_prefixes.contains("22222222"));
        assert_eq!(
            live.worker_hosts.get("WTRR1").map(String::as_str),
            Some("pat-dev3-ts")
        );
        assert_eq!(
            live.worker_hosts.get("WDBL1").map(String::as_str),
            Some("pat-dev3-ts")
        );
        assert!(!live.worker_hosts.contains_key("WGRP5"));

        // Stale sibling (> 180s away) must be ignored.
        fs::write(
            &sibling,
            json!({
                "at": base_at - 181,
                "observers": {
                    "workers": [{
                        "host": "pat-dev3-ts",
                        "status": "ok",
                        "agents": [
                            {"id": "22222222-0000-0000-0000-000000000000", "label": "WTRR1", "status": "running"}
                        ]
                    }]
                }
            })
            .to_string(),
        )
        .expect("write stale sibling");

        let stale_live = load_live_fleet_agents(None, primary.to_str());
        assert!(stale_live.labels.contains("WSPD1"));
        assert!(!stale_live.labels.contains("WTRR1"));
    }

    #[tokio::test]
    async fn read_fresh_legacy_briefing_items_returns_full_detail_and_rejects_stale() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("coord.sqlite");
        let db_str = db_path.to_str().expect("db str");
        let briefings_path = format!("{db_str}.briefings.sqlite");
        let observed = 1_797_484_000_000_i64;

        let mut conn = db::open_writer(&briefings_path)
            .await
            .expect("open briefings");
        digest_store::publish_digest(
            &mut conn,
            PublishDigestInput {
                target: "main".to_owned(),
                observed,
                version: None,
                items: Some(vec![json!({
                    "id": "message/2681",
                    "reason": "Check result",
                    "action": "Compare outcomes to evidence.",
                    "results": [{"digest": "abcd", "reference": "W1526 #3010"}],
                    "topics": ["bookings"]
                })]),
                tracked_ids: None,
                eligible_ids: vec![],
            },
        )
        .await
        .expect("publish legacy briefing");

        let fresh = read_fresh_legacy_briefing_items(db_str, observed + 120_000).await;
        assert_eq!(fresh.len(), 1);
        assert_eq!(fresh[0]["id"], "message/2681");
        assert_eq!(fresh[0]["topics"], json!(["bookings"]));
        assert_eq!(fresh[0]["results"][0]["reference"], "W1526 #3010");

        let stale = read_fresh_legacy_briefing_items(db_str, observed + 300_000).await;
        assert_eq!(stale.len(), 0);
    }

    #[test]
    fn legacy_sync_mode_defaults_to_sqlite_only_until_explicit_opt_in() {
        fn restore_env(key: &str, prior: Option<String>) {
            match prior {
                Some(val) => {
                    // SAFETY: tests run with --test-threads=1; restoring saved env value.
                    unsafe { std::env::set_var(key, val) };
                }
                None => {
                    // SAFETY: tests run with --test-threads=1; removing test-only env value.
                    unsafe { std::env::remove_var(key) };
                }
            }
        }

        let non_temp = "/var/lib/coord/coord.sqlite";
        let prior_import = std::env::var(LEGACY_IMPORT_ENV).ok();
        let prior_only = std::env::var(SQLITE_ONLY_ENV).ok();
        // SAFETY: tests run with --test-threads=1; restored before exit.
        unsafe { std::env::remove_var(LEGACY_IMPORT_ENV) };
        // SAFETY: tests run with --test-threads=1; restored before exit.
        unsafe { std::env::remove_var(SQLITE_ONLY_ENV) };
        assert_eq!(
            legacy_sync_mode_for_db(non_temp),
            LegacySyncMode::CoordSqliteOnly
        );
        // SAFETY: tests run with --test-threads=1; restored before exit.
        unsafe { std::env::set_var(LEGACY_IMPORT_ENV, "1") };
        assert_eq!(
            legacy_sync_mode_for_db(non_temp),
            LegacySyncMode::RefreshIfPresent
        );
        // SAFETY: tests run with --test-threads=1; restored before exit.
        unsafe { std::env::set_var(SQLITE_ONLY_ENV, "1") };
        assert_eq!(
            legacy_sync_mode_for_db(non_temp),
            LegacySyncMode::CoordSqliteOnly
        );
        restore_env(LEGACY_IMPORT_ENV, prior_import);
        restore_env(SQLITE_ONLY_ENV, prior_only);
    }
}
