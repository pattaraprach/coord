//! `SQLite` store for the zero-jargon staff status page and curated `staff_copy` cache.
//!
//! Runs bounded, flat set-based SELECT queries (zero N+1 loops) and joins
//! task, pull request, playbook, cached staff copy, and fresh live fleet worker
//! state in memory before delegating projection to [`coord_domain::build_staff_status`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use coord_domain::{
    BugHint, LiveStatus, PrChecksState, PrPresence, RawStaffTaskInput, RawStaffWorkerInput,
    StaffStatusSnapshot, WorkerAssignment, build_staff_status, parse_touched_secs,
    sanitize_staff_cached_title, sanitize_staff_update,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::legacy_import::DEFAULT_PROJECT;

const MIN_TRACKER_SCHEMA_VERSION: i64 = 10;
const MIN_PLAYBOOK_SCHEMA_VERSION: i64 = 13;
const MIN_STAFF_COPY_SCHEMA_VERSION: i64 = 15;
const MONITOR_STALE_LIMIT_SECS: i64 = 300;
const MILLIS_CUTOFF: i64 = 10_000_000_000;
static SNAPSHOT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(sqlx::FromRow)]
struct StaffTaskRow {
    id: String,
    title: String,
    who: String,
    state: String,
    created: String,
    touched: String,
}

#[derive(sqlx::FromRow)]
struct StaffPrRow {
    n: i64,
    task: String,
    title: String,
    branch: String,
    state: String,
    draft: i64,
    checks: String,
    pushed: String,
    live: String,
}

#[derive(sqlx::FromRow)]
struct StaffPlaybookRow {
    pr_number: Option<i64>,
    task_id: String,
    worker: String,
    current_step: String,
    updated_at: i64,
}

#[derive(sqlx::FromRow, Serialize)]
struct StaffCopyRow {
    task_id: String,
    source_hash: String,
    staff_title: String,
    staff_update: String,
    updated_at: i64,
}

struct TaskPrSummary {
    pr_presence: PrPresence,
    has_draft_pr: bool,
    pr_checks: PrChecksState,
    live_status: LiveStatus,
    latest_pushed_secs: Option<i64>,
    pr_numbers: Vec<i64>,
    pr_text: Vec<String>,
}

impl Default for TaskPrSummary {
    fn default() -> Self {
        Self {
            pr_presence: PrPresence::None,
            has_draft_pr: false,
            pr_checks: PrChecksState::Other,
            live_status: LiveStatus::NotLive,
            latest_pushed_secs: None,
            pr_numbers: Vec::new(),
            pr_text: Vec::new(),
        }
    }
}

struct PrLookup {
    by_task: BTreeMap<String, TaskPrSummary>,
    pr_to_task: BTreeMap<i64, String>,
}

struct PlaybookLookup {
    by_task: BTreeMap<String, String>,
    by_pr: BTreeMap<i64, String>,
    updated_by_task: BTreeMap<String, i64>,
    updated_by_pr: BTreeMap<i64, i64>,
    worker_task: BTreeMap<String, (String, String)>,
    unmatched_runs: Vec<(String, String, String)>,
}

struct ObservedAgent {
    id_prefix: Option<String>,
    label_key: Option<String>,
    label_tokens: Vec<String>,
    status: String,
}

/// Read a sanitized, jargon-free staff status snapshot from `coord.sqlite` (read-only).
pub async fn staff_status(db_path: &str, now_secs: i64) -> Reply {
    load_staff_status(db_path, now_secs).await.into()
}

/// Build a sanitized staff status snapshot and atomically write it with `0640` permissions.
pub async fn publish_staff_snapshot(db_path: &str, snapshot_path: &str, now_secs: i64) -> Reply {
    write_staff_snapshot(db_path, snapshot_path, now_secs)
        .await
        .into()
}

/// Validate and store a curated plain-English title and latest update blurb in `staff_copy`.
pub async fn staff_copy_set(
    db_path: &str,
    task_id: &str,
    title: &str,
    update: &str,
    now_secs: i64,
) -> Reply {
    save_staff_copy(db_path, task_id, title, update, now_secs)
        .await
        .into()
}

/// List all stored plain-English `staff_copy` entries from `coord.sqlite` (read-only).
pub async fn staff_copy_list(db_path: &str) -> Reply {
    list_staff_copy(db_path).await.into()
}

async fn load_staff_status(db_path: &str, now_secs: i64) -> Result<CommandReply, AppError> {
    if now_secs < 0 {
        return Err(AppError::Invalid(
            "expected nonnegative Unix seconds".into(),
        ));
    }
    if !Path::new(db_path).try_exists()? {
        return serialize_snapshot(&build_staff_status(&[], &[], now_secs));
    }

    let mut conn = db::open_reader(db_path).await?;
    let version = db::version(&mut conn).await?;
    if version < MIN_TRACKER_SCHEMA_VERSION {
        return serialize_snapshot(&build_staff_status(&[], &[], now_secs));
    }

    let tasks = fetch_tasks(&mut conn).await?;
    let prs = fetch_prs(&mut conn).await?;
    let playbooks = if version >= MIN_PLAYBOOK_SCHEMA_VERSION {
        fetch_playbooks(&mut conn).await?
    } else {
        Vec::new()
    };
    let copies = if version >= MIN_STAFF_COPY_SCHEMA_VERSION {
        fetch_staff_copy(&mut conn).await?
    } else {
        Vec::new()
    };

    let pr_lookup = summarize_prs(prs);
    let playbook_lookup = index_playbooks(playbooks, &pr_lookup.pr_to_task);
    let copy_map = index_staff_copy(copies);
    let live_agents = load_fresh_live_agents(db_path, now_secs).await;
    let (worker_inputs, live_assigned_tasks) = join_workers(
        &live_agents,
        &tasks,
        &pr_lookup.by_task,
        &playbook_lookup,
        &copy_map,
    );
    let inputs = join_inputs(
        tasks,
        &pr_lookup.by_task,
        &playbook_lookup,
        &copy_map,
        &live_assigned_tasks,
    );
    let snapshot = build_staff_status(&inputs, &worker_inputs, now_secs);
    serialize_snapshot(&snapshot)
}

async fn write_staff_snapshot(
    db_path: &str,
    snapshot_path: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let clean_path = snapshot_path.trim();
    if clean_path.is_empty() {
        return Err(AppError::Invalid("snapshot_path must not be empty".into()));
    }
    let reply = load_staff_status(db_path, now_secs).await?;
    let bytes = reply.json.into_bytes();
    let byte_len = bytes.len();
    let target = PathBuf::from(clean_path);
    tokio::task::spawn_blocking(move || write_atomic_staff_snapshot(&target, &bytes))
        .await
        .map_err(|err| AppError::Io(io::Error::other(err.to_string())))??;
    CommandReply::ok(&json!({
        "ok": true,
        "path": clean_path,
        "bytes": byte_len,
        "generated_at": now_secs
    }))
}

fn write_atomic_staff_snapshot(target: &Path, content: &[u8]) -> io::Result<()> {
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid staff snapshot path")
        })?;
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let seq = SNAPSHOT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    let temp_name = format!(".{file_name}.{pid}.{nanos}.{seq}.tmp");
    let temp_path = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(temp_name),
        _ => PathBuf::from(temp_name),
    };

    let write_result = (|| -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o640);
        let mut file = opts.open(&temp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o640))?;
        fs::rename(&temp_path, target)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_result
}

async fn save_staff_copy(
    db_path: &str,
    task_id: &str,
    title: &str,
    update: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    if now_secs < 0 {
        return Err(AppError::Invalid(
            "expected nonnegative Unix seconds".into(),
        ));
    }
    let clean_task_id = task_id.trim();
    if clean_task_id.is_empty() {
        return Err(AppError::Invalid("task_id must not be empty".into()));
    }
    let clean_title = sanitize_staff_cached_title(title).ok_or_else(|| {
        AppError::Invalid(
            "staff title rejected: must be plain English without IDs, paths, or jargon".into(),
        )
    })?;
    let clean_update = sanitize_staff_update(update).ok_or_else(|| {
        AppError::Invalid(
            "staff update rejected: must be plain English (10-240 chars) without IDs or jargon"
                .into(),
        )
    })?;

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let write_res = upsert_staff_copy(
        &mut conn,
        clean_task_id,
        &clean_title,
        &clean_update,
        now_secs,
    )
    .await;
    match write_res {
        Ok(source_hash) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&json!({
                "saved": true,
                "project": DEFAULT_PROJECT,
                "task_id": clean_task_id,
                "source_hash": source_hash,
                "staff_title": clean_title,
                "staff_update": clean_update,
                "updated_at": now_secs
            }))
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn upsert_staff_copy(
    conn: &mut SqliteConnection,
    task_id: &str,
    staff_title: &str,
    staff_update: &str,
    now_secs: i64,
) -> Result<String, AppError> {
    let raw_title: Option<String> =
        sqlx::query_scalar("SELECT title FROM tracker_tasks WHERE project = ? AND id = ?")
            .bind(DEFAULT_PROJECT)
            .bind(task_id)
            .fetch_optional(&mut *conn)
            .await?;
    let source_hash = raw_title
        .as_deref()
        .map_or_else(String::new, task_title_hash);

    sqlx::query(
        "INSERT INTO staff_copy (project, task_id, source_hash, staff_title, staff_update, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(project, task_id) DO UPDATE SET \
           source_hash = excluded.source_hash, \
           staff_title = excluded.staff_title, \
           staff_update = excluded.staff_update, \
           updated_at = excluded.updated_at",
    )
    .bind(DEFAULT_PROJECT)
    .bind(task_id)
    .bind(&source_hash)
    .bind(staff_title)
    .bind(staff_update)
    .bind(now_secs)
    .execute(&mut *conn)
    .await?;

    Ok(source_hash)
}

async fn list_staff_copy(db_path: &str) -> Result<CommandReply, AppError> {
    if !Path::new(db_path).try_exists()? {
        return CommandReply::ok(&json!({ "items": [] }));
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_STAFF_COPY_SCHEMA_VERSION {
        return CommandReply::ok(&json!({ "items": [] }));
    }
    let rows = fetch_staff_copy(&mut conn).await?;
    CommandReply::ok(&json!({ "items": rows }))
}

async fn fetch_tasks(conn: &mut SqliteConnection) -> Result<Vec<StaffTaskRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffTaskRow>(
        "SELECT id, title, who, state, created, touched \
         FROM tracker_tasks \
         WHERE project = 'royalsilkholidays/rsh-erp' \
           AND state NOT IN ('dropped', 'parked') \
         ORDER BY touched DESC \
         LIMIT 200",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn fetch_prs(conn: &mut SqliteConnection) -> Result<Vec<StaffPrRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffPrRow>(
        "SELECT n, task, title, branch, state, draft, checks, pushed, live \
         FROM tracker_prs \
         WHERE project = 'royalsilkholidays/rsh-erp' \
           AND task != '' \
         ORDER BY n DESC \
         LIMIT 500",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn fetch_playbooks(conn: &mut SqliteConnection) -> Result<Vec<StaffPlaybookRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffPlaybookRow>(
        "SELECT pr_number, task_id, worker, current_step, updated_at \
         FROM playbook_runs \
         WHERE status IN ('running', 'waiting')",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn fetch_staff_copy(conn: &mut SqliteConnection) -> Result<Vec<StaffCopyRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffCopyRow>(
        "SELECT task_id, source_hash, staff_title, staff_update, updated_at \
         FROM staff_copy \
         WHERE project = 'royalsilkholidays/rsh-erp' \
         ORDER BY updated_at DESC, task_id ASC",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

fn summarize_prs(rows: Vec<StaffPrRow>) -> PrLookup {
    let mut by_task: BTreeMap<String, TaskPrSummary> = BTreeMap::new();
    let mut pr_to_task: BTreeMap<i64, String> = BTreeMap::new();
    for row in rows {
        let task_id = row.task.trim();
        if task_id.is_empty() {
            continue;
        }
        pr_to_task
            .entry(row.n)
            .or_insert_with(|| task_id.to_owned());
        let entry = by_task.entry(task_id.to_owned()).or_default();
        entry.pr_numbers.push(row.n);
        entry.pr_text.extend(
            [row.title, row.branch]
                .into_iter()
                .filter(|text| !text.trim().is_empty()),
        );
        if let Some(pushed_secs) = parse_touched_secs(&row.pushed) {
            entry.latest_pushed_secs = Some(
                entry
                    .latest_pushed_secs
                    .map_or(pushed_secs, |prev| prev.max(pushed_secs)),
            );
        }
        if row.state.trim().eq_ignore_ascii_case("open") {
            if row.draft != 0 {
                entry.has_draft_pr = true;
            } else {
                entry.pr_presence = PrPresence::Open;
                if is_passing_check(row.checks.trim()) {
                    entry.pr_checks = PrChecksState::Passing;
                }
            }
        }
        if !row.live.trim().is_empty() {
            entry.live_status = LiveStatus::Live;
        }
    }
    PrLookup {
        by_task,
        pr_to_task,
    }
}

fn is_passing_check(raw: &str) -> bool {
    raw.eq_ignore_ascii_case("success")
        || raw.eq_ignore_ascii_case("passing")
        || raw.eq_ignore_ascii_case("passed")
}

fn index_playbooks(
    rows: Vec<StaffPlaybookRow>,
    pr_to_task: &BTreeMap<i64, String>,
) -> PlaybookLookup {
    let mut by_task = BTreeMap::new();
    let mut by_pr = BTreeMap::new();
    let mut updated_by_task = BTreeMap::new();
    let mut updated_by_pr = BTreeMap::new();
    let mut worker_task = BTreeMap::new();
    let mut unmatched_runs = Vec::new();
    for row in rows {
        let step = row.current_step.trim();
        let resolved_task = if row.task_id.trim().is_empty() {
            row.pr_number
                .and_then(|n| pr_to_task.get(&n))
                .map_or("", String::as_str)
        } else {
            row.task_id.trim()
        };
        let worker = row.worker.trim();
        let updated_secs = normalize_unix_secs(row.updated_at);
        if !resolved_task.is_empty() {
            if !step.is_empty() {
                by_task
                    .entry(resolved_task.to_owned())
                    .or_insert_with(|| step.to_owned());
            }
            if let Some(ts) = updated_secs {
                updated_by_task
                    .entry(resolved_task.to_owned())
                    .and_modify(|prev: &mut i64| *prev = (*prev).max(ts))
                    .or_insert(ts);
            }
        }
        if let Some(pr_number) = row.pr_number {
            if !step.is_empty() {
                by_pr.entry(pr_number).or_insert_with(|| step.to_owned());
            }
            if let Some(ts) = updated_secs {
                updated_by_pr
                    .entry(pr_number)
                    .and_modify(|prev: &mut i64| *prev = (*prev).max(ts))
                    .or_insert(ts);
            }
        }
        if !worker.is_empty() && !resolved_task.is_empty() {
            for key in collect_worker_index_keys(worker) {
                worker_task
                    .entry(key)
                    .or_insert_with(|| (resolved_task.to_owned(), step.to_owned()));
            }
        }
        if !worker.is_empty() {
            unmatched_runs.push((
                worker.to_ascii_lowercase(),
                resolved_task.to_owned(),
                step.to_owned(),
            ));
        }
    }
    PlaybookLookup {
        by_task,
        by_pr,
        updated_by_task,
        updated_by_pr,
        worker_task,
        unmatched_runs,
    }
}

fn normalize_unix_secs(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    Some(if raw >= MILLIS_CUTOFF {
        raw / 1_000
    } else {
        raw
    })
}

fn index_staff_copy(rows: Vec<StaffCopyRow>) -> BTreeMap<String, StaffCopyRow> {
    rows.into_iter()
        .map(|row| (row.task_id.clone(), row))
        .collect()
}

fn matching_copy<'a>(
    task: &StaffTaskRow,
    copy_map: &'a BTreeMap<String, StaffCopyRow>,
) -> Option<&'a StaffCopyRow> {
    let copy = copy_map.get(&task.id)?;
    if copy.source_hash.is_empty() || copy.source_hash == task_title_hash(&task.title) {
        Some(copy)
    } else {
        None
    }
}

fn task_title_hash(raw_title: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_title.as_bytes());
    hex::encode(hasher.finalize())
}

async fn load_fresh_live_agents(db_path: &str, now_secs: i64) -> Vec<ObservedAgent> {
    let primary = format!("{db_path}.monitor.json");
    let sibling = format!("{db_path}.rust-monitor.json");
    let mut dedup: BTreeMap<String, ObservedAgent> = BTreeMap::new();
    for path in [primary, sibling] {
        let raw = match tokio::fs::read_to_string(&path).await {
            Ok(raw) => raw,
            Err(err) => {
                if err.kind() == io::ErrorKind::PermissionDenied {
                    let _ = writeln!(
                        io::stderr().lock(),
                        "coord-intake: permission denied reading monitor snapshot {path}: {err}"
                    );
                }
                continue;
            }
        };
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if !is_fresh_monitor_doc(&doc, now_secs) {
            continue;
        }
        collect_agents_from_doc(&doc, &mut dedup);
    }
    dedup.into_values().collect()
}

fn is_fresh_monitor_doc(doc: &Value, now_secs: i64) -> bool {
    let Some(raw_at) = doc.get("at").and_then(Value::as_i64) else {
        return false;
    };
    let at_secs = if raw_at >= MILLIS_CUTOFF {
        raw_at / 1_000
    } else {
        raw_at
    };
    at_secs > 0 && now_secs.saturating_sub(at_secs) <= MONITOR_STALE_LIMIT_SECS
}

fn collect_agents_from_doc(doc: &Value, dedup: &mut BTreeMap<String, ObservedAgent>) {
    let Some(workers) = doc
        .get("observers")
        .and_then(|o| o.get("workers"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for host_entry in workers {
        let Some(agents) = host_entry.get("agents").and_then(Value::as_array) else {
            continue;
        };
        for agent in agents {
            let status = agent
                .get("status")
                .and_then(Value::as_str)
                .map_or("", str::trim);
            if status.is_empty() || status.eq_ignore_ascii_case("closed") {
                continue;
            }
            let id_prefix = agent
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(|s| s.chars().take(8).collect::<String>().to_ascii_lowercase());
            let raw_label = agent
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let label_key = raw_label.map(str::to_ascii_lowercase);
            let label_tokens = raw_label.map_or_else(Vec::new, extract_worker_tokens);
            let Some(dedup_key) = id_prefix.clone().or_else(|| label_key.clone()) else {
                continue;
            };
            let candidate = ObservedAgent {
                id_prefix,
                label_key,
                label_tokens,
                status: status.to_ascii_lowercase(),
            };
            match dedup.get(&dedup_key) {
                Some(existing) if is_working_agent_status(&existing.status) => {}
                _ => {
                    dedup.insert(dedup_key, candidate);
                }
            }
        }
    }
}

fn is_working_agent_status(status: &str) -> bool {
    matches!(status, "running" | "initializing" | "working" | "active")
}

fn join_workers(
    agents: &[ObservedAgent],
    tasks: &[StaffTaskRow],
    pr_map: &BTreeMap<String, TaskPrSummary>,
    playbooks: &PlaybookLookup,
    copy_map: &BTreeMap<String, StaffCopyRow>,
) -> (Vec<RawStaffWorkerInput>, BTreeSet<String>) {
    let tasks_by_id: BTreeMap<&str, &StaffTaskRow> =
        tasks.iter().map(|task| (task.id.as_str(), task)).collect();
    let tasks_by_worker = index_tasks_by_worker(tasks);
    let mut live_assigned_tasks = BTreeSet::new();
    let mut worker_inputs = Vec::with_capacity(agents.len());

    let mut used_playbook_workers = BTreeSet::new();
    for agent in agents {
        let mut matched = resolve_agent_task(agent, &tasks_by_worker, &tasks_by_id, playbooks);
        if matched.is_none()
            && is_working_agent_status(&agent.status)
            && agent.label_key.as_deref() == Some("rsh")
        {
            matched = claim_next_playbook_task(
                playbooks,
                &tasks_by_id,
                &tasks_by_worker,
                &mut used_playbook_workers,
            );
        }
        let (task_title, task_stage_hint) = match matched {
            Some((task, step_override)) => {
                live_assigned_tasks.insert(task.id.clone());
                let title = matching_copy(task, copy_map)
                    .map_or_else(|| task.title.clone(), |copy| copy.staff_title.clone());
                let pr_summary = pr_map.get(&task.id);
                let step = if step_override.is_empty() {
                    resolve_playbook_step(&task.id, pr_summary, playbooks)
                } else {
                    step_override
                };
                let stage_hint = if !step.is_empty() {
                    step
                } else if pr_summary.is_some_and(|pr| pr.pr_presence == PrPresence::Open) {
                    "checking".to_owned()
                } else {
                    task.state.clone()
                };
                (Some(title), stage_hint)
            }
            None => (None, String::new()),
        };

        worker_inputs.push(RawStaffWorkerInput {
            state: agent.status.clone(),
            task_title,
            task_bug_hint: BugHint::Normal,
            task_stage_hint,
        });
    }

    (worker_inputs, live_assigned_tasks)
}

fn claim_next_playbook_task<'a>(
    playbooks: &PlaybookLookup,
    tasks_by_id: &BTreeMap<&str, &'a StaffTaskRow>,
    tasks_by_worker: &BTreeMap<String, &'a StaffTaskRow>,
    used: &mut BTreeSet<String>,
) -> Option<(&'a StaffTaskRow, String)> {
    for (worker_key, task_id, step) in &playbooks.unmatched_runs {
        if used.contains(worker_key) {
            continue;
        }
        let task = (!task_id.is_empty())
            .then(|| tasks_by_id.get(task_id.as_str()).copied())
            .flatten()
            .or_else(|| tasks_by_worker.get(worker_key).copied());
        if let Some(found) = task {
            used.insert(worker_key.clone());
            return Some((found, step.clone()));
        }
    }
    None
}

fn index_tasks_by_worker(tasks: &[StaffTaskRow]) -> BTreeMap<String, &StaffTaskRow> {
    let mut by_worker: BTreeMap<String, &StaffTaskRow> = BTreeMap::new();
    for task in tasks {
        let who = task.who.trim();
        if who.is_empty() {
            continue;
        }
        for key in collect_worker_index_keys(who) {
            insert_preferred_task(&mut by_worker, key, task);
        }
    }
    by_worker
}

fn collect_worker_index_keys(raw: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return keys;
    }
    push_unique_key(&mut keys, lower.clone());
    if let Some(tail) = lower.rsplit('/').next()
        && tail != lower
        && !tail.is_empty()
        && !is_non_worker_token(tail)
    {
        push_unique_key(&mut keys, tail.to_owned());
    }
    for token in extract_worker_tokens(raw) {
        push_unique_key(&mut keys, token);
    }
    keys
}

fn extract_worker_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for part in raw.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')) {
        let trimmed = part.trim_matches(|ch: char| ch == '-' || ch == '_');
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if is_non_worker_token(&lower) {
            continue;
        }
        push_unique_key(&mut tokens, lower.clone());
        if let Some(hex_prefix) = extract_uuid_prefix(&lower) {
            push_unique_key(&mut tokens, hex_prefix);
        }
    }
    tokens
}

fn extract_uuid_prefix(token: &str) -> Option<String> {
    let bytes = token.as_bytes();
    if bytes.len() < 8 {
        return None;
    }
    let first_eight_hex = bytes[..8].iter().all(u8::is_ascii_hexdigit);
    if !first_eight_hex {
        return None;
    }
    let is_uuid_or_long_hex = (bytes.len() > 8 && bytes[8] == b'-')
        || (bytes.len() > 8 && bytes.iter().all(u8::is_ascii_hexdigit));
    is_uuid_or_long_hex.then(|| token[..8].to_owned())
}

fn is_non_worker_token(token: &str) -> bool {
    if token.len() < 3 || token.starts_with("pat-dev") || token.ends_with("-ts") {
        return true;
    }
    matches!(
        token,
        "backend"
            | "frontend"
            | "worker"
            | "workers"
            | "paseo"
            | "local"
            | "main"
            | "host"
            | "codex"
            | "claude"
            | "agent"
            | "ext"
            | "review"
            | "owner"
            | "fix"
            | "bug"
            | "dev"
            | "prod"
            | "staging"
            | "boat"
            | "boon"
    )
}

fn push_unique_key(keys: &mut Vec<String>, candidate: String) {
    if !keys.iter().any(|existing| existing == &candidate) {
        keys.push(candidate);
    }
}

fn insert_preferred_task<'a>(
    map: &mut BTreeMap<String, &'a StaffTaskRow>,
    key: String,
    candidate: &'a StaffTaskRow,
) {
    let replace = match map.get(&key) {
        None => true,
        Some(existing) => {
            task_activity_priority(&candidate.state) < task_activity_priority(&existing.state)
        }
    };
    if replace {
        map.insert(key, candidate);
    }
}

fn task_activity_priority(state: &str) -> u8 {
    match state.trim().to_ascii_lowercase().as_str() {
        "building" | "review" | "waiting-owner" | "waiting" => 0,
        "planned" | "untriaged" => 1,
        "merged" => 2,
        "live" => 3,
        _ => 4,
    }
}

fn resolve_agent_task<'a>(
    agent: &ObservedAgent,
    tasks_by_worker: &BTreeMap<String, &'a StaffTaskRow>,
    tasks_by_id: &BTreeMap<&str, &'a StaffTaskRow>,
    playbooks: &PlaybookLookup,
) -> Option<(&'a StaffTaskRow, String)> {
    let lookup_keys = agent
        .id_prefix
        .iter()
        .chain(agent.label_key.iter())
        .chain(agent.label_tokens.iter());

    for key in lookup_keys {
        if let Some((task_id, step)) = playbooks.worker_task.get(key)
            && let Some(task) = tasks_by_id.get(task_id.as_str())
        {
            return Some((*task, step.clone()));
        }
    }

    if let Some(prefix) = &agent.id_prefix
        && let Some(task) = tasks_by_worker.get(prefix)
    {
        return Some((*task, String::new()));
    }

    for key in agent.label_key.iter().chain(agent.label_tokens.iter()) {
        if let Some(task) = tasks_by_worker.get(key) {
            return Some((*task, String::new()));
        }
    }

    None
}

fn join_inputs(
    tasks: Vec<StaffTaskRow>,
    pr_map: &BTreeMap<String, TaskPrSummary>,
    playbooks: &PlaybookLookup,
    copy_map: &BTreeMap<String, StaffCopyRow>,
    live_assigned_tasks: &BTreeSet<String>,
) -> Vec<RawStaffTaskInput> {
    tasks
        .into_iter()
        .map(|task| {
            let pr_summary = pr_map.get(&task.id);
            let playbook_step = resolve_playbook_step(&task.id, pr_summary, playbooks);
            let (pr_presence, has_draft_pr, pr_checks, live_status, pr_pushed_secs) = pr_summary
                .map_or(
                    (
                        PrPresence::None,
                        false,
                        PrChecksState::Other,
                        LiveStatus::NotLive,
                        None,
                    ),
                    |summary| {
                        (
                            summary.pr_presence,
                            summary.has_draft_pr,
                            summary.pr_checks,
                            summary.live_status,
                            summary.latest_pushed_secs,
                        )
                    },
                );
            let worker_assignment = if !task.who.trim().is_empty()
                || live_assigned_tasks.contains(&task.id)
                || has_draft_pr
                || !playbook_step.is_empty()
            {
                WorkerAssignment::Assigned
            } else {
                WorkerAssignment::Unassigned
            };
            let playbook_updated_secs =
                resolve_playbook_updated_secs(&task.id, pr_summary, playbooks);
            let touched_secs = [
                parse_touched_secs(&task.touched),
                pr_pushed_secs,
                playbook_updated_secs,
            ]
            .into_iter()
            .flatten()
            .max();
            let matched_copy = matching_copy(&task, copy_map);
            let cached_title = matched_copy.map(|copy| copy.staff_title.clone());
            let cached_update = matched_copy.map(|copy| copy.staff_update.clone());
            let (pr_numbers, linked_pr_text) = pr_summary.map_or_else(
                || (Vec::new(), Vec::new()),
                |summary| (summary.pr_numbers.clone(), summary.pr_text.clone()),
            );
            RawStaffTaskInput {
                title: task.title,
                state: task.state,
                bug_hint: BugHint::Normal,
                pr_presence,
                pr_checks,
                live_status,
                worker_assignment,
                created_secs: parse_touched_secs(&task.created),
                touched_secs,
                playbook_step,
                cached_title,
                cached_update,
                task_id: task.id,
                pr_numbers,
                linked_pr_text,
            }
        })
        .collect()
}

fn resolve_playbook_updated_secs(
    task_id: &str,
    pr_summary: Option<&TaskPrSummary>,
    playbooks: &PlaybookLookup,
) -> Option<i64> {
    let mut best = playbooks.updated_by_task.get(task_id).copied();
    if let Some(summary) = pr_summary {
        for pr_number in &summary.pr_numbers {
            if let Some(&ts) = playbooks.updated_by_pr.get(pr_number) {
                best = Some(best.map_or(ts, |prev| prev.max(ts)));
            }
        }
    }
    best
}

fn resolve_playbook_step(
    task_id: &str,
    pr_summary: Option<&TaskPrSummary>,
    playbooks: &PlaybookLookup,
) -> String {
    if let Some(step) = playbooks.by_task.get(task_id) {
        return step.clone();
    }
    if let Some(summary) = pr_summary {
        for pr_number in &summary.pr_numbers {
            if let Some(step) = playbooks.by_pr.get(pr_number) {
                return step.clone();
            }
        }
    }
    String::new()
}

fn serialize_snapshot(snapshot: &StaffStatusSnapshot) -> Result<CommandReply, AppError> {
    let value = serde_json::to_value(snapshot)?;
    CommandReply::ok(&value)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_task(id: &str, title: &str, who: &str, state: &str) -> StaffTaskRow {
        StaffTaskRow {
            id: id.to_owned(),
            title: title.to_owned(),
            who: who.to_owned(),
            state: state.to_owned(),
            created: "2026-12-16T03:00:00Z".to_owned(),
            touched: "2026-12-17T03:50:00Z".to_owned(),
        }
    }

    fn open_pr_row(n: i64, task: &str, pushed: &str) -> StaffPrRow {
        StaffPrRow {
            n,
            task: task.to_owned(),
            title: "Transfer menu fix".to_owned(),
            branch: "main-transfer-menu".to_owned(),
            state: "open".to_owned(),
            draft: 0,
            checks: "success".to_owned(),
            pushed: pushed.to_owned(),
            live: String::new(),
        }
    }

    fn sample_agent(id_prefix: &str, label: &str, status: &str) -> ObservedAgent {
        ObservedAgent {
            id_prefix: (!id_prefix.is_empty()).then(|| id_prefix.to_ascii_lowercase()),
            label_key: (!label.is_empty()).then(|| label.to_ascii_lowercase()),
            label_tokens: extract_worker_tokens(label),
            status: status.to_owned(),
        }
    }

    #[test]
    fn matches_workers_by_uuid_prefix_case_insensitive_tokens_and_playbooks() {
        let tasks = vec![
            sample_task(
                "W1533",
                "Airport rep assignment missing from the transfer line menu on booking 3f825274",
                "WREP1 49b32754 pat-dev",
                "building",
            ),
            sample_task(
                "W1534",
                "Transfer report shows 2x Van / Sedan+Van for one booked van (RSH26-0014)",
                "paseo/pat-dev2-ts/wtrr1",
                "building",
            ),
            sample_task(
                "W1535",
                "Group booking emails by verified party and show automatic replies",
                "RSH backend",
                "building",
            ),
            sample_task(
                "W1536",
                "Returning to a booking can load the entire screen twice and delay other screens",
                "",
                "review",
            ),
            sample_task("W1537", "Add itinerary day copy shortcut", "WSPD1", "live"),
            sample_task(
                "W1538",
                "Manual service: staff cannot write a description; service type list is empty",
                "WSPD1 pat-dev2-ts",
                "building",
            ),
        ];
        let pr_lookup = summarize_prs(vec![open_pr_row(2910, "W1536", "2026-12-17T03:55:00Z")]);
        let playbooks = index_playbooks(
            vec![StaffPlaybookRow {
                pr_number: Some(2910),
                task_id: String::new(),
                worker: "WITRD1".to_owned(),
                current_step: "verify".to_owned(),
                updated_at: 1_797_494_300,
            }],
            &pr_lookup.pr_to_task,
        );
        let agents = vec![
            sample_agent("49b32754", "OTHER", "running"),
            sample_agent("11111111", "WTRR1", "running"),
            sample_agent("22222222", "rsh", "running"),
            sample_agent("33333333", "witrd1", "running"),
            sample_agent("44444444", "WSPD1", "running"),
            sample_agent("55555555", "WARCH1", "running"),
        ];

        let (worker_inputs, assigned) = join_workers(
            &agents,
            &tasks,
            &pr_lookup.by_task,
            &playbooks,
            &BTreeMap::new(),
        );
        assert!(assigned.contains("W1533"));
        assert!(assigned.contains("W1534"));
        assert!(assigned.contains("W1535"));
        assert!(assigned.contains("W1536"));
        assert!(assigned.contains("W1538"));
        assert!(!assigned.contains("W1537"));

        let snapshot = build_staff_status(&[], &worker_inputs, 1_797_494_400);
        assert_eq!(snapshot.workers_active, 6);
        let activities: Vec<&str> = snapshot
            .workers
            .iter()
            .map(|w| w.activity.as_str())
            .collect();
        assert!(activities.contains(&"Airport rep missing from transfer menu"));
        assert!(activities.contains(&"Group booking emails by verified party"));
        assert!(activities.contains(&"Returning to a booking loads the screen twice"));
        assert!(activities.contains(&"Manual service: staff cannot write a description"));
        assert_eq!(
            activities
                .iter()
                .filter(|&&a| a == "Improving the app")
                .count(),
            1
        );
        let json = serde_json::to_string(&snapshot).unwrap();
        for forbidden in [
            "WREP1", "WTRR1", "WITRD1", "WSPD1", "WARCH1", "49b32754", "pat-dev",
        ] {
            assert!(
                !json.contains(forbidden),
                "leaked token {forbidden}: {json}"
            );
        }
    }

    #[test]
    fn shared_host_tokens_never_cross_match_unrelated_workers() {
        let tasks = vec![sample_task(
            "W1540",
            "Booking voucher PDF missing guest name",
            "WDBL1 pat-dev2-ts backend",
            "building",
        )];
        let pr_lookup = summarize_prs(Vec::new());
        let playbooks = index_playbooks(Vec::new(), &pr_lookup.pr_to_task);
        let agents = vec![sample_agent("99999999", "WDBG2 pat-dev2-ts", "running")];

        let (worker_inputs, assigned) = join_workers(
            &agents,
            &tasks,
            &pr_lookup.by_task,
            &playbooks,
            &BTreeMap::new(),
        );
        assert!(assigned.is_empty());
        assert_eq!(worker_inputs.len(), 1);
        assert!(worker_inputs[0].task_title.is_none());
    }
}
