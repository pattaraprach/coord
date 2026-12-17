//! Single-owner batch SQL storage for owner-work links, owner questions, task notes,
//! and structured pending worker launches inside `coord.sqlite`.
//!
//! All multi-row reads and writes use set-based `json_each(?)` queries (zero N+1 SQL).

use std::collections::{BTreeMap, BTreeSet};

use coord_domain::{
    CoordinatorFinding, DEFAULT_PENDING_LAUNCH_SLA_SECS, DROPPED_OWNER_WORK_STALE_SECS,
    LaunchQueueState, OwnerWorkWatchInput, PendingLaunchRecord, WorkerPresence,
    check_dropped_owner_work, check_pending_launches, evaluate_wait_target_status,
    has_external_sandbox_worker, is_terminal_task_state, is_valid_work_id, match_live_worker,
    match_open_owner_question, parse_iso_utc_millis,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection, sqlite::SqliteRow};

use crate::error::AppError;

/// One owner-message -> task link imported from legacy `followup.db` or recorded natively.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OwnerWorkLinkInput {
    pub(super) task_id: String,
    pub(super) source_ref: String,
    #[serde(default)]
    pub(super) summary: String,
    pub(super) linked_at: i64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OwnerQuestionInput {
    #[serde(rename = "ref")]
    pub(super) item_ref: String,
    #[serde(default)]
    pub(super) task_id: String,
    #[serde(default)]
    pub(super) prs: String,
    pub(super) title: String,
    pub(super) status: String,
    pub(super) created_at: i64,
    pub(super) updated_at: i64,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskNoteInput {
    pub(super) task_id: String,
    pub(super) at: String,
    pub(super) text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct OwnerWorkImportBatch {
    pub(super) project: String,
    #[serde(default)]
    pub(super) links: Vec<OwnerWorkLinkInput>,
    #[serde(default)]
    pub(super) questions: Vec<OwnerQuestionInput>,
    #[serde(default)]
    pub(super) notes: Vec<TaskNoteInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct QueueLaunchInput {
    pub(super) worker_label: String,
    pub(super) task_id: String,
    #[serde(default)]
    pub(super) brief_path: String,
    pub(super) queued_at: i64,
    #[serde(default)]
    pub(super) deadline_secs: Option<i64>,
}

pub(super) struct DroppedWorkReport {
    pub(super) evaluated_owner_tasks: usize,
    pub(super) queued_launches: usize,
    pub(super) findings: Vec<CoordinatorFinding>,
}

pub(super) async fn import_owner_work_snapshot(
    conn: &mut SqliteConnection,
    batch: OwnerWorkImportBatch,
) -> Result<Value, AppError> {
    let project = batch.project.trim();
    if project.is_empty() {
        return Err(AppError::Invalid("project must not be empty".into()));
    }
    let valid_links: Vec<&OwnerWorkLinkInput> = batch
        .links
        .iter()
        .filter(|row| is_valid_work_id(row.task_id.trim()) && !row.source_ref.trim().is_empty())
        .collect();
    if !valid_links.is_empty() {
        let links_json = serde_json::to_string(&valid_links)?;
        sqlx::query(
            "INSERT INTO owner_work_links(task_id, source_ref, summary, linked_at)
             SELECT trim(json_extract(j.value, '$.task_id')),
                    trim(json_extract(j.value, '$.source_ref')),
                    COALESCE(json_extract(j.value, '$.summary'), ''),
                    CAST(json_extract(j.value, '$.linked_at') AS INTEGER)
             FROM json_each(?) AS j
             WHERE true
             ON CONFLICT(task_id, source_ref) DO UPDATE SET
               summary = CASE WHEN excluded.summary != '' THEN excluded.summary ELSE owner_work_links.summary END,
               linked_at = MAX(owner_work_links.linked_at, excluded.linked_at)",
        )
        .bind(&links_json)
        .execute(&mut *conn)
        .await?;
    }

    let valid_questions: Vec<&OwnerQuestionInput> = batch
        .questions
        .iter()
        .filter(|row| {
            !row.item_ref.trim().is_empty()
                && matches!(row.status.as_str(), "open" | "answered" | "closed")
        })
        .collect();
    if !valid_questions.is_empty() {
        let questions_json = serde_json::to_string(&valid_questions)?;
        sqlx::query(
            "INSERT INTO owner_questions(ref, task_id, prs, title, status, created_at, updated_at)
             SELECT trim(json_extract(j.value, '$.ref')),
                    COALESCE(json_extract(j.value, '$.task_id'), ''),
                    COALESCE(json_extract(j.value, '$.prs'), ''),
                    COALESCE(json_extract(j.value, '$.title'), ''),
                    json_extract(j.value, '$.status'),
                    CAST(json_extract(j.value, '$.created_at') AS INTEGER),
                    CAST(json_extract(j.value, '$.updated_at') AS INTEGER)
             FROM json_each(?) AS j
             WHERE true
             ON CONFLICT(ref) DO UPDATE SET
               task_id = excluded.task_id,
               prs = excluded.prs,
               title = excluded.title,
               status = excluded.status,
               updated_at = MAX(owner_questions.updated_at, excluded.updated_at)",
        )
        .bind(&questions_json)
        .execute(&mut *conn)
        .await?;
    }

    let valid_notes: Vec<&TaskNoteInput> = batch
        .notes
        .iter()
        .filter(|row| !row.task_id.trim().is_empty() && !row.at.trim().is_empty())
        .collect();
    if !valid_notes.is_empty() {
        let notes_json = serde_json::to_string(&valid_notes)?;
        sqlx::query(
            "INSERT OR IGNORE INTO tracker_task_notes(project, task_id, at, text)
             SELECT ?,
                    trim(json_extract(j.value, '$.task_id')),
                    trim(json_extract(j.value, '$.at')),
                    COALESCE(json_extract(j.value, '$.text'), '')
             FROM json_each(?) AS j",
        )
        .bind(project)
        .bind(&notes_json)
        .execute(&mut *conn)
        .await?;
    }

    Ok(json!({
        "project": project,
        "links": valid_links.len(),
        "questions": valid_questions.len(),
        "notes": valid_notes.len()
    }))
}

pub(super) async fn link_owner_work(
    conn: &mut SqliteConnection,
    input: OwnerWorkLinkInput,
) -> Result<Value, AppError> {
    let task_id = input.task_id.trim();
    let source_ref = input.source_ref.trim();
    if !is_valid_work_id(task_id) {
        return Err(AppError::Invalid(format!(
            "invalid work id: {task_id} (expected W<digits>)"
        )));
    }
    if source_ref.is_empty() {
        return Err(AppError::Invalid("source_ref must not be empty".into()));
    }
    sqlx::query(
        "INSERT INTO owner_work_links(task_id, source_ref, summary, linked_at)
         VALUES(?, ?, ?, ?)
         ON CONFLICT(task_id, source_ref) DO UPDATE SET
           summary = CASE WHEN excluded.summary != '' THEN excluded.summary ELSE owner_work_links.summary END,
           linked_at = MAX(owner_work_links.linked_at, excluded.linked_at)",
    )
    .bind(task_id)
    .bind(source_ref)
    .bind(input.summary.trim())
    .bind(input.linked_at)
    .execute(&mut *conn)
    .await?;

    Ok(json!({
        "task_id": task_id,
        "source_ref": source_ref,
        "linked_at": input.linked_at
    }))
}

pub(super) async fn queue_pending_launch(
    conn: &mut SqliteConnection,
    input: QueueLaunchInput,
    now_secs: i64,
) -> Result<Value, AppError> {
    let worker = input.worker_label.trim();
    let task_id = input.task_id.trim();
    if worker.is_empty() {
        return Err(AppError::Invalid("worker_label must not be empty".into()));
    }
    if !is_valid_work_id(task_id) {
        return Err(AppError::Invalid(format!(
            "invalid work id: {task_id} (expected W<digits>)"
        )));
    }
    let deadline = input
        .deadline_secs
        .unwrap_or(DEFAULT_PENDING_LAUNCH_SLA_SECS);
    if deadline <= 0 {
        return Err(AppError::Invalid("deadline_secs must be positive".into()));
    }
    sqlx::query(
        "INSERT INTO pending_launches(
             worker_label, task_id, brief_path, queued_at, deadline_secs, started_at, host, status, updated_at
         ) VALUES(?, ?, ?, ?, ?, NULL, '', 'queued', ?)
         ON CONFLICT(worker_label) DO UPDATE SET
             task_id = excluded.task_id,
             brief_path = excluded.brief_path,
             queued_at = excluded.queued_at,
             deadline_secs = excluded.deadline_secs,
             started_at = NULL,
             host = '',
             status = 'queued',
             updated_at = excluded.updated_at",
    )
    .bind(worker)
    .bind(task_id)
    .bind(input.brief_path.trim())
    .bind(input.queued_at)
    .bind(deadline)
    .bind(now_secs)
    .execute(&mut *conn)
    .await?;

    Ok(json!({
        "worker_label": worker,
        "task_id": task_id,
        "brief_path": input.brief_path.trim(),
        "queued_at": input.queued_at,
        "deadline_secs": deadline,
        "status": "queued"
    }))
}

pub(super) async fn update_pending_launch_state(
    conn: &mut SqliteConnection,
    worker_label: &str,
    next_state: LaunchQueueState,
    host: &str,
    now_secs: i64,
) -> Result<Value, AppError> {
    let worker = worker_label.trim();
    if worker.is_empty() {
        return Err(AppError::Invalid("worker_label must not be empty".into()));
    }
    let started_at = match next_state {
        LaunchQueueState::Started => Some(now_secs),
        LaunchQueueState::Queued | LaunchQueueState::Cancelled | _ => None,
    };
    let result = sqlx::query(
        "UPDATE pending_launches
         SET status = ?, started_at = COALESCE(?, started_at), host = ?, updated_at = ?
         WHERE worker_label = ?",
    )
    .bind(next_state.as_str())
    .bind(started_at)
    .bind(host.trim())
    .bind(now_secs)
    .bind(worker)
    .execute(&mut *conn)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound(format!(
            "pending launch not found: {worker}"
        )));
    }
    Ok(json!({
        "worker_label": worker,
        "status": next_state.as_str(),
        "host": host.trim(),
        "updated_at": now_secs
    }))
}

pub(super) async fn mark_live_launches_started(
    conn: &mut SqliteConnection,
    live_worker_hosts: &BTreeMap<String, String>,
    now_secs: i64,
) -> Result<u64, AppError> {
    if live_worker_hosts.is_empty() {
        return Ok(0);
    }
    let rows_json = serde_json::to_string(
        &live_worker_hosts
            .iter()
            .map(|(worker, host)| json!({ "worker": worker, "host": host }))
            .collect::<Vec<_>>(),
    )?;
    let res = sqlx::query(
        "UPDATE pending_launches
         SET status = 'started',
             started_at = COALESCE(started_at, ?),
             host = COALESCE(
                 (SELECT json_extract(j.value, '$.host')
                  FROM json_each(?) AS j
                  WHERE json_extract(j.value, '$.worker') = pending_launches.worker_label
                  LIMIT 1),
                 host
             ),
             updated_at = ?
         WHERE status = 'queued'
           AND worker_label IN (SELECT json_extract(j.value, '$.worker') FROM json_each(?) AS j)",
    )
    .bind(now_secs)
    .bind(&rows_json)
    .bind(now_secs)
    .bind(&rows_json)
    .execute(&mut *conn)
    .await?;
    Ok(res.rows_affected())
}

pub(super) async fn evaluate_dropped_owner_work(
    conn: &mut SqliteConnection,
    project: &str,
    live_labels: &BTreeSet<String>,
    live_id_prefixes: &BTreeSet<String>,
    now_secs: i64,
) -> Result<DroppedWorkReport, AppError> {
    let linked_task_ids: BTreeSet<String> =
        sqlx::query_scalar("SELECT DISTINCT task_id FROM owner_work_links")
            .fetch_all(&mut *conn)
            .await?
            .into_iter()
            .collect();
    let (open_oq_refs, open_oq_task_ids, open_oq_texts) = load_open_owner_questions(conn).await?;
    let (launches, queued_by_task, external_started_tasks) = load_queued_launches(conn).await?;
    let evidence = load_task_evidence(conn, project).await?;

    let task_rows = sqlx::query(
        "SELECT id, title, who, waits, state, touched
         FROM tracker_tasks
         WHERE project = ?
           AND state NOT IN ('live', 'done', 'merged', 'dropped', 'parked')
         ORDER BY id ASC",
    )
    .bind(project)
    .fetch_all(&mut *conn)
    .await?;

    let open_task_ids: BTreeSet<String> = task_rows
        .iter()
        .filter_map(|row| {
            let state: String = row.get("state");
            if is_terminal_task_state(&state) {
                None
            } else {
                Some(row.get::<String, _>("id").trim().to_ascii_uppercase())
            }
        })
        .collect();

    let ctx = WatchContext {
        linked_task_ids: &linked_task_ids,
        open_task_ids: &open_task_ids,
        open_oq_refs: &open_oq_refs,
        open_oq_task_ids: &open_oq_task_ids,
        open_oq_texts: &open_oq_texts,
        queued_by_task: &queued_by_task,
        external_started_tasks: &external_started_tasks,
        evidence: &evidence,
        live_labels,
        live_id_prefixes,
        now_secs,
    };

    let watch_inputs: Vec<OwnerWorkWatchInput> = task_rows
        .iter()
        .filter_map(|row| build_watch_input(row, &ctx))
        .collect();

    let evaluated_owner_tasks = watch_inputs.len();
    let queued_launches = launches.len();
    let mut findings = check_dropped_owner_work(&watch_inputs, now_secs);
    findings.extend(check_pending_launches(&launches, live_labels, now_secs));
    Ok(DroppedWorkReport {
        evaluated_owner_tasks,
        queued_launches,
        findings,
    })
}

struct WatchContext<'a> {
    linked_task_ids: &'a BTreeSet<String>,
    open_task_ids: &'a BTreeSet<String>,
    open_oq_refs: &'a BTreeSet<String>,
    open_oq_task_ids: &'a BTreeSet<String>,
    open_oq_texts: &'a [String],
    queued_by_task: &'a BTreeMap<String, i64>,
    external_started_tasks: &'a BTreeSet<String>,
    evidence: &'a TaskEvidence,
    live_labels: &'a BTreeSet<String>,
    live_id_prefixes: &'a BTreeSet<String>,
    now_secs: i64,
}

fn build_watch_input(row: &SqliteRow, ctx: &WatchContext<'_>) -> Option<OwnerWorkWatchInput> {
    let task_id: String = row.get("id");
    let state: String = row.get("state");
    if is_terminal_task_state(&state) {
        return None;
    }
    if !ctx.linked_task_ids.contains(&task_id) && !state.eq_ignore_ascii_case("waiting-owner") {
        return None;
    }
    let title: String = row.get("title");
    let who: String = row.get("who");
    let waits: String = row.get("waits");
    let touched: String = row.get("touched");

    let open_prs = ctx
        .evidence
        .open_prs_by_task
        .get(&task_id)
        .map_or(&[][..], Vec::as_slice);
    let (note_secs, note_text) = ctx
        .evidence
        .latest_note_by_task
        .get(&task_id)
        .map_or((None, ""), |(ts, txt)| (*ts, txt.as_str()));
    let touched_secs = parse_iso_utc_millis(touched.trim()).map(|ms| ms / 1_000);
    let push_secs = ctx.evidence.latest_push_by_task.get(&task_id).copied();
    let last_activity_secs = [touched_secs, note_secs, push_secs]
        .into_iter()
        .flatten()
        .max();
    let last_line = pick_last_line(note_text, &waits, &title);

    let is_fresh_activity = last_activity_secs
        .is_some_and(|ts| ctx.now_secs.saturating_sub(ts) < DROPPED_OWNER_WORK_STALE_SECS);
    let worker = if ctx.external_started_tasks.contains(&task_id)
        || (is_fresh_activity && has_external_sandbox_worker(&who))
    {
        WorkerPresence::Live
    } else {
        match_live_worker(&who, open_prs, ctx.live_labels, ctx.live_id_prefixes)
    };
    let wait_target = evaluate_wait_target_status(
        &state,
        &waits,
        ctx.open_task_ids,
        &ctx.evidence.open_pr_numbers,
        &ctx.evidence.open_pr_branches,
        last_activity_secs,
        ctx.now_secs,
    );

    Some(OwnerWorkWatchInput {
        worker,
        owner_question: match_open_owner_question(
            &task_id,
            &waits,
            &title,
            open_prs,
            ctx.open_oq_refs,
            ctx.open_oq_task_ids,
            ctx.open_oq_texts,
        ),
        wait_target,
        queued_launch_at_secs: ctx.queued_by_task.get(&task_id).copied(),
        task_id,
        title,
        state,
        last_activity_secs,
        last_line,
    })
}

fn pick_last_line(note_text: &str, waits: &str, title: &str) -> String {
    if !note_text.is_empty() {
        return note_text.to_owned();
    }
    if waits.trim().is_empty() {
        title.to_owned()
    } else {
        format!("waits: {} — {}", waits.trim(), title.trim())
    }
}

type OpenQuestionMaps = (BTreeSet<String>, BTreeSet<String>, Vec<String>);

async fn load_open_owner_questions(
    conn: &mut SqliteConnection,
) -> Result<OpenQuestionMaps, AppError> {
    let rows =
        sqlx::query("SELECT ref, task_id, prs, title FROM owner_questions WHERE status = 'open'")
            .fetch_all(&mut *conn)
            .await?;
    let mut refs = BTreeSet::new();
    let mut task_ids = BTreeSet::new();
    let mut texts = Vec::with_capacity(rows.len());
    for row in rows {
        let item_ref: String = row.get("ref");
        let task_id: String = row.get("task_id");
        let prs: String = row.get("prs");
        let title: String = row.get("title");
        refs.insert(item_ref.clone());
        if !task_id.trim().is_empty() {
            task_ids.insert(task_id.trim().to_owned());
        }
        texts.push(format!("{item_ref} {task_id} {prs} {title}"));
    }
    Ok((refs, task_ids, texts))
}

type LoadedLaunches = (
    Vec<PendingLaunchRecord>,
    BTreeMap<String, i64>,
    BTreeSet<String>,
);

async fn load_queued_launches(conn: &mut SqliteConnection) -> Result<LoadedLaunches, AppError> {
    let rows = sqlx::query(
        "SELECT worker_label, task_id, brief_path, queued_at, deadline_secs, started_at, host, status
         FROM pending_launches
         WHERE status IN ('queued', 'started')
         ORDER BY queued_at ASC",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut launches = Vec::new();
    let mut queued_by_task: BTreeMap<String, i64> = BTreeMap::new();
    let mut external_started_tasks: BTreeSet<String> = BTreeSet::new();
    for row in rows {
        let status_raw: String = row.get("status");
        let state = LaunchQueueState::parse_stored(&status_raw).unwrap_or(LaunchQueueState::Queued);
        let task_id: String = row.get("task_id");
        let queued_at: i64 = row.get("queued_at");
        let host: String = row.get("host");
        if state == LaunchQueueState::Started {
            let h = host.trim().to_ascii_lowercase();
            if !h.is_empty() && !h.starts_with("pat-dev") {
                external_started_tasks.insert(task_id);
            }
            continue;
        }
        if state == LaunchQueueState::Queued {
            queued_by_task
                .entry(task_id.clone())
                .and_modify(|prev| *prev = (*prev).max(queued_at))
                .or_insert(queued_at);
        }
        launches.push(PendingLaunchRecord {
            worker_label: row.get("worker_label"),
            task_id,
            brief_path: row.get("brief_path"),
            queued_at_secs: queued_at,
            deadline_secs: row.get("deadline_secs"),
            started_at_secs: row.get("started_at"),
            state,
        });
    }
    Ok((launches, queued_by_task, external_started_tasks))
}

struct TaskEvidence {
    latest_note_by_task: BTreeMap<String, (Option<i64>, String)>,
    open_prs_by_task: BTreeMap<String, Vec<u64>>,
    latest_push_by_task: BTreeMap<String, i64>,
    open_pr_numbers: BTreeSet<u64>,
    open_pr_branches: Vec<String>,
}

async fn load_task_evidence(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<TaskEvidence, AppError> {
    let note_rows = sqlx::query(
        "SELECT task_id, at, text
         FROM tracker_task_notes
         WHERE project = ?
         ORDER BY at ASC",
    )
    .bind(project)
    .fetch_all(&mut *conn)
    .await?;
    let mut latest_note_by_task: BTreeMap<String, (Option<i64>, String)> = BTreeMap::new();
    for row in note_rows {
        let task_id: String = row.get("task_id");
        let at: String = row.get("at");
        let text: String = row.get("text");
        let secs = parse_iso_utc_millis(at.trim()).map(|ms| ms / 1_000);
        latest_note_by_task.insert(task_id, (secs, text));
    }

    let pr_rows = sqlx::query(
        "SELECT n, task, state, pushed, branch
         FROM tracker_prs
         WHERE project = ?",
    )
    .bind(project)
    .fetch_all(&mut *conn)
    .await?;
    let mut open_prs_by_task: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    let mut latest_push_by_task: BTreeMap<String, i64> = BTreeMap::new();
    let mut open_pr_numbers: BTreeSet<u64> = BTreeSet::new();
    let mut open_pr_branches: Vec<String> = Vec::new();
    for row in pr_rows {
        let task_id: String = row.get("task");
        let pr_n: i64 = row.get("n");
        let state: String = row.get("state");
        let pushed: String = row.get("pushed");
        let branch: String = row.get("branch");
        if state.eq_ignore_ascii_case("open") {
            if let Ok(num) = u64::try_from(pr_n) {
                open_pr_numbers.insert(num);
                if !task_id.is_empty() {
                    open_prs_by_task
                        .entry(task_id.clone())
                        .or_default()
                        .push(num);
                }
            }
            let trimmed_branch = branch.trim();
            if !trimmed_branch.is_empty() {
                open_pr_branches.push(trimmed_branch.to_ascii_lowercase());
            }
        }
        if !task_id.is_empty()
            && let Some(ms) = parse_iso_utc_millis(pushed.trim())
        {
            let secs = ms / 1_000;
            latest_push_by_task
                .entry(task_id)
                .and_modify(|prev| *prev = (*prev).max(secs))
                .or_insert(secs);
        }
    }

    Ok(TaskEvidence {
        latest_note_by_task,
        open_prs_by_task,
        latest_push_by_task,
        open_pr_numbers,
        open_pr_branches,
    })
}

/// Append one task note in `tracker_task_notes` natively.
pub(super) async fn append_task_note(
    conn: &mut SqliteConnection,
    project: &str,
    task_id: &str,
    at_iso: &str,
    text: &str,
) -> Result<Value, AppError> {
    let tid = task_id.trim();
    let body = text.trim();
    if tid.is_empty() || body.is_empty() {
        return Err(AppError::Invalid(
            "task_id and note text must not be empty".into(),
        ));
    }
    sqlx::query(
        "INSERT OR IGNORE INTO tracker_task_notes (project, task_id, at, text) VALUES (?, ?, ?, ?)",
    )
    .bind(project)
    .bind(tid)
    .bind(at_iso)
    .bind(body)
    .execute(conn)
    .await?;
    Ok(json!({ "project": project, "task_id": tid, "at": at_iso, "text": body }))
}

/// Insert or update one structured owner question (`oq`) item natively.
pub(super) async fn upsert_owner_question(
    conn: &mut SqliteConnection,
    input: &OwnerQuestionInput,
) -> Result<Value, AppError> {
    let item_ref = input.item_ref.trim();
    if item_ref.is_empty() || input.title.trim().is_empty() {
        return Err(AppError::Invalid(
            "oq ref and title must not be empty".into(),
        ));
    }
    if !matches!(input.status.as_str(), "open" | "answered" | "closed") {
        return Err(AppError::Invalid(format!(
            "invalid oq status: {}",
            input.status
        )));
    }
    sqlx::query(
        "INSERT INTO owner_questions (ref, task_id, prs, title, status, created_at, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(ref) DO UPDATE SET \
           task_id = excluded.task_id, prs = excluded.prs, title = excluded.title, \
           status = excluded.status, updated_at = excluded.updated_at",
    )
    .bind(item_ref)
    .bind(input.task_id.trim())
    .bind(input.prs.trim())
    .bind(input.title.trim())
    .bind(&input.status)
    .bind(input.created_at)
    .bind(input.updated_at)
    .execute(conn)
    .await?;
    Ok(json!({
        "ref": item_ref,
        "task_id": input.task_id.trim(),
        "prs": input.prs.trim(),
        "title": input.title.trim(),
        "status": input.status,
        "updated_at": input.updated_at
    }))
}

/// Transition an owner question (`oq`) item to `answered` or `closed`.
pub(super) async fn update_owner_question_status(
    conn: &mut SqliteConnection,
    item_ref: &str,
    status: &str,
    now_secs: i64,
) -> Result<Value, AppError> {
    if !matches!(status, "open" | "answered" | "closed") {
        return Err(AppError::Invalid(format!("invalid oq status: {status}")));
    }
    let res = sqlx::query("UPDATE owner_questions SET status = ?, updated_at = ? WHERE ref = ?")
        .bind(status)
        .bind(now_secs)
        .bind(item_ref.trim())
        .execute(conn)
        .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!(
            "oq item not found: {}",
            item_ref.trim()
        )));
    }
    Ok(json!({ "ref": item_ref.trim(), "status": status, "updated_at": now_secs }))
}

/// Filter mode for `coord <db> oq ls`.
#[derive(Clone, Copy)]
pub(super) enum OqListFilter {
    OpenOnly,
    All,
}

/// List owner questions from `coord.sqlite` in 1 query.
pub(super) async fn list_owner_questions(
    conn: &mut SqliteConnection,
    filter: OqListFilter,
) -> Result<Value, AppError> {
    let rows = match filter {
        OqListFilter::OpenOnly => {
            sqlx::query(
                "SELECT ref, task_id, prs, title, status, created_at, updated_at \
                 FROM owner_questions WHERE status = 'open' ORDER BY ref",
            )
            .fetch_all(conn)
            .await?
        }
        OqListFilter::All => {
            sqlx::query(
                "SELECT ref, task_id, prs, title, status, created_at, updated_at \
                 FROM owner_questions ORDER BY updated_at DESC, ref",
            )
            .fetch_all(conn)
            .await?
        }
    };
    let items: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "ref": row.get::<String, _>("ref"),
                "task_id": row.get::<String, _>("task_id"),
                "prs": row.get::<String, _>("prs"),
                "title": row.get::<String, _>("title"),
                "status": row.get::<String, _>("status"),
                "created_at": row.get::<i64, _>("created_at"),
                "updated_at": row.get::<i64, _>("updated_at")
            })
        })
        .collect();
    Ok(json!({ "count": items.len(), "items": items }))
}

/// List structured owner-work links from `owner_work_links` in 1 query.
pub(super) async fn list_owner_work_links(
    conn: &mut SqliteConnection,
    task_filter: Option<&str>,
) -> Result<Value, AppError> {
    let rows = match task_filter {
        Some(tid) => {
            sqlx::query(
                "SELECT task_id, source_ref, summary, linked_at \
                 FROM owner_work_links WHERE task_id = ? ORDER BY linked_at DESC",
            )
            .bind(tid.trim())
            .fetch_all(conn)
            .await?
        }
        None => {
            sqlx::query(
                "SELECT task_id, source_ref, summary, linked_at \
                 FROM owner_work_links ORDER BY linked_at DESC LIMIT 200",
            )
            .fetch_all(conn)
            .await?
        }
    };
    let links: Vec<Value> = rows
        .into_iter()
        .map(|row| {
            json!({
                "task_id": row.get::<String, _>("task_id"),
                "source_ref": row.get::<String, _>("source_ref"),
                "summary": row.get::<String, _>("summary"),
                "linked_at": row.get::<i64, _>("linked_at")
            })
        })
        .collect();
    Ok(json!({ "count": links.len(), "links": links }))
}
