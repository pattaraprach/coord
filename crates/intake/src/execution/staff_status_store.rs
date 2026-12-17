//! `SQLite` store for the zero-jargon staff status page and curated `staff_copy` cache.
//!
//! Runs bounded, flat set-based SELECT queries (zero N+1 loops) and joins
//! task, pull request, playbook, cached staff copy, and fresh live fleet worker
//! state in memory before delegating projection to [`coord_domain::build_staff_status`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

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
    state: String,
    checks: String,
    live: String,
}

#[derive(sqlx::FromRow)]
struct StaffPlaybookRow {
    pr_number: Option<i64>,
    task_id: String,
    worker: String,
    current_step: String,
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
    pr_checks: PrChecksState,
    live_status: LiveStatus,
    pr_numbers: Vec<i64>,
}

impl Default for TaskPrSummary {
    fn default() -> Self {
        Self {
            pr_presence: PrPresence::None,
            pr_checks: PrChecksState::Other,
            live_status: LiveStatus::NotLive,
            pr_numbers: Vec::new(),
        }
    }
}

struct PlaybookLookup {
    by_task: BTreeMap<String, String>,
    by_pr: BTreeMap<i64, String>,
    worker_task: BTreeMap<String, (String, String)>,
}

struct ObservedAgent {
    id_prefix: Option<String>,
    label_key: Option<String>,
    status: String,
}

/// Read a sanitized, jargon-free staff status snapshot from `coord.sqlite` (read-only).
pub async fn staff_status(db_path: &str, now_secs: i64) -> Reply {
    load_staff_status(db_path, now_secs).await.into()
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

    let pr_map = summarize_prs(prs);
    let playbook_lookup = index_playbooks(playbooks);
    let copy_map = index_staff_copy(copies);
    let live_agents = load_fresh_live_agents(db_path, now_secs);
    let (worker_inputs, live_assigned_tasks) =
        join_workers(&live_agents, &tasks, &pr_map, &playbook_lookup, &copy_map);
    let inputs = join_inputs(
        tasks,
        &pr_map,
        &playbook_lookup,
        &copy_map,
        &live_assigned_tasks,
    );
    let snapshot = build_staff_status(&inputs, &worker_inputs, now_secs);
    serialize_snapshot(&snapshot)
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
        "SELECT n, task, state, checks, live \
         FROM tracker_prs \
         WHERE project = 'royalsilkholidays/rsh-erp' \
           AND task != ''",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn fetch_playbooks(conn: &mut SqliteConnection) -> Result<Vec<StaffPlaybookRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffPlaybookRow>(
        "SELECT pr_number, task_id, worker, current_step \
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

fn summarize_prs(rows: Vec<StaffPrRow>) -> BTreeMap<String, TaskPrSummary> {
    let mut by_task: BTreeMap<String, TaskPrSummary> = BTreeMap::new();
    for row in rows {
        let task_id = row.task.trim();
        if task_id.is_empty() {
            continue;
        }
        let entry = by_task.entry(task_id.to_owned()).or_default();
        entry.pr_numbers.push(row.n);
        if row.state.trim().eq_ignore_ascii_case("open") {
            entry.pr_presence = PrPresence::Open;
            if is_passing_check(row.checks.trim()) {
                entry.pr_checks = PrChecksState::Passing;
            }
        }
        if !row.live.trim().is_empty() {
            entry.live_status = LiveStatus::Live;
        }
    }
    by_task
}

fn is_passing_check(raw: &str) -> bool {
    raw.eq_ignore_ascii_case("success")
        || raw.eq_ignore_ascii_case("passing")
        || raw.eq_ignore_ascii_case("passed")
}

fn index_playbooks(rows: Vec<StaffPlaybookRow>) -> PlaybookLookup {
    let mut by_task = BTreeMap::new();
    let mut by_pr = BTreeMap::new();
    let mut worker_task = BTreeMap::new();
    for row in rows {
        let step = row.current_step.trim();
        let task_id = row.task_id.trim();
        let worker = row.worker.trim();
        if !step.is_empty() {
            if !task_id.is_empty() {
                by_task
                    .entry(task_id.to_owned())
                    .or_insert_with(|| step.to_owned());
            }
            if let Some(pr_number) = row.pr_number {
                by_pr.entry(pr_number).or_insert_with(|| step.to_owned());
            }
        }
        if !worker.is_empty() && !task_id.is_empty() {
            worker_task
                .entry(worker.to_ascii_lowercase())
                .or_insert_with(|| (task_id.to_owned(), step.to_owned()));
        }
    }
    PlaybookLookup {
        by_task,
        by_pr,
        worker_task,
    }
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

fn load_fresh_live_agents(db_path: &str, now_secs: i64) -> Vec<ObservedAgent> {
    let primary = format!("{db_path}.monitor.json");
    let sibling = format!("{db_path}.rust-monitor.json");
    let mut dedup: BTreeMap<String, ObservedAgent> = BTreeMap::new();
    for path in [primary, sibling] {
        let Ok(raw) = fs::read_to_string(&path) else {
            continue;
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
            let label_key = agent
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase);
            let Some(dedup_key) = id_prefix.clone().or_else(|| label_key.clone()) else {
                continue;
            };
            let candidate = ObservedAgent {
                id_prefix,
                label_key,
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

    for agent in agents {
        let matched = resolve_agent_task(agent, &tasks_by_worker, &tasks_by_id, playbooks);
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

fn index_tasks_by_worker(tasks: &[StaffTaskRow]) -> BTreeMap<String, &StaffTaskRow> {
    let mut by_worker: BTreeMap<String, &StaffTaskRow> = BTreeMap::new();
    for task in tasks {
        let who = task.who.trim();
        if who.is_empty() {
            continue;
        }
        let lower = who.to_ascii_lowercase();
        insert_preferred_task(&mut by_worker, lower.clone(), task);
        if let Some(tail) = lower.rsplit('/').next()
            && tail != lower
            && !tail.is_empty()
        {
            insert_preferred_task(&mut by_worker, tail.to_owned(), task);
        }
    }
    by_worker
}

fn insert_preferred_task<'a>(
    map: &mut BTreeMap<String, &'a StaffTaskRow>,
    key: String,
    candidate: &'a StaffTaskRow,
) {
    let replace = match map.get(&key) {
        None => true,
        Some(existing) => is_live_state(&existing.state) && !is_live_state(&candidate.state),
    };
    if replace {
        map.insert(key, candidate);
    }
}

fn is_live_state(state: &str) -> bool {
    state.trim().eq_ignore_ascii_case("live")
}

fn resolve_agent_task<'a>(
    agent: &ObservedAgent,
    tasks_by_worker: &BTreeMap<String, &'a StaffTaskRow>,
    tasks_by_id: &BTreeMap<&str, &'a StaffTaskRow>,
    playbooks: &PlaybookLookup,
) -> Option<(&'a StaffTaskRow, String)> {
    for key in agent.label_key.iter().chain(agent.id_prefix.iter()) {
        if let Some((task_id, step)) = playbooks.worker_task.get(key)
            && let Some(task) = tasks_by_id.get(task_id.as_str())
        {
            return Some((*task, step.clone()));
        }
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
            let (pr_presence, pr_checks, live_status) = pr_summary.map_or(
                (PrPresence::None, PrChecksState::Other, LiveStatus::NotLive),
                |summary| (summary.pr_presence, summary.pr_checks, summary.live_status),
            );
            let worker_assignment =
                if !task.who.trim().is_empty() || live_assigned_tasks.contains(&task.id) {
                    WorkerAssignment::Assigned
                } else {
                    WorkerAssignment::Unassigned
                };
            let matched_copy = matching_copy(&task, copy_map);
            let cached_title = matched_copy.map(|copy| copy.staff_title.clone());
            let cached_update = matched_copy.map(|copy| copy.staff_update.clone());
            RawStaffTaskInput {
                title: task.title,
                state: task.state,
                bug_hint: BugHint::Normal,
                pr_presence,
                pr_checks,
                live_status,
                worker_assignment,
                created_secs: parse_touched_secs(&task.created),
                touched_secs: parse_touched_secs(&task.touched),
                playbook_step,
                cached_title,
                cached_update,
            }
        })
        .collect()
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
