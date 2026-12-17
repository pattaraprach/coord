//! Strictly read-only `SQLite` store for the zero-jargon staff status page.
//!
//! Runs bounded, flat set-based SELECT queries (zero N+1 loops) and joins
//! task, pull request, and active playbook state in memory before delegating
//! all filtering and simplification to [`coord_domain::build_staff_status`].

use std::collections::BTreeMap;
use std::path::Path;

use coord_domain::{
    BugHint, LiveStatus, PrChecksState, PrPresence, RawStaffTaskInput, StaffStatusSnapshot,
    build_staff_status, parse_touched_secs,
};
use sqlx::SqliteConnection;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

const MIN_TRACKER_SCHEMA_VERSION: i64 = 10;
const MIN_PLAYBOOK_SCHEMA_VERSION: i64 = 13;

#[derive(sqlx::FromRow)]
struct StaffTaskRow {
    id: String,
    title: String,
    state: String,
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
    current_step: String,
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
}

/// Read a sanitized, jargon-free staff status snapshot from `coord.sqlite` (read-only).
pub async fn staff_status(db_path: &str, now_secs: i64) -> Reply {
    load_staff_status(db_path, now_secs).await.into()
}

async fn load_staff_status(db_path: &str, now_secs: i64) -> Result<CommandReply, AppError> {
    if now_secs < 0 {
        return Err(AppError::Invalid(
            "expected nonnegative Unix seconds".into(),
        ));
    }
    if !Path::new(db_path).try_exists()? {
        return serialize_snapshot(&build_staff_status(&[], now_secs));
    }

    let mut conn = db::open_reader(db_path).await?;
    let version = db::version(&mut conn).await?;
    if version < MIN_TRACKER_SCHEMA_VERSION {
        return serialize_snapshot(&build_staff_status(&[], now_secs));
    }

    let tasks = fetch_tasks(&mut conn).await?;
    let prs = fetch_prs(&mut conn).await?;
    let playbooks = if version >= MIN_PLAYBOOK_SCHEMA_VERSION {
        fetch_playbooks(&mut conn).await?
    } else {
        Vec::new()
    };

    let pr_map = summarize_prs(prs);
    let playbook_lookup = index_playbooks(playbooks);
    let inputs = join_inputs(tasks, &pr_map, &playbook_lookup);
    let snapshot = build_staff_status(&inputs, now_secs);
    serialize_snapshot(&snapshot)
}

async fn fetch_tasks(conn: &mut SqliteConnection) -> Result<Vec<StaffTaskRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffTaskRow>(
        "SELECT id, title, state, touched \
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
        "SELECT pr_number, task_id, current_step \
         FROM playbook_runs \
         WHERE status IN ('running', 'waiting')",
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
    for row in rows {
        let step = row.current_step.trim();
        if step.is_empty() {
            continue;
        }
        let task_id = row.task_id.trim();
        if !task_id.is_empty() {
            by_task
                .entry(task_id.to_owned())
                .or_insert_with(|| step.to_owned());
        }
        if let Some(pr_number) = row.pr_number {
            by_pr.entry(pr_number).or_insert_with(|| step.to_owned());
        }
    }
    PlaybookLookup { by_task, by_pr }
}

fn join_inputs(
    tasks: Vec<StaffTaskRow>,
    pr_map: &BTreeMap<String, TaskPrSummary>,
    playbooks: &PlaybookLookup,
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
            RawStaffTaskInput {
                title: task.title,
                state: task.state,
                bug_hint: BugHint::Normal,
                pr_presence,
                pr_checks,
                live_status,
                touched_secs: parse_touched_secs(&task.touched),
                playbook_step,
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
