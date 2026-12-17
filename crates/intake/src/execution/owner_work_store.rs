//! Single-owner batch SQL storage for owner-work links, owner questions, task notes,
//! and structured pending worker launches inside `coord.sqlite`.
//!
//! All multi-row reads and writes use set-based `json_each(?)` queries (zero N+1 SQL).

use std::collections::{BTreeMap, BTreeSet};

use coord_domain::{
    CoordinatorFinding, DEFAULT_PENDING_LAUNCH_SLA_SECS, DROPPED_OWNER_WORK_STALE_SECS,
    FindingSeverity, LaunchQueueState, OwnerQuestionPresence, OwnerWorkWatchInput,
    PendingLaunchRecord, WaitTargetStatus, WorkerPresence, check_dropped_owner_work,
    check_pending_launches, evaluate_wait_target_status, has_external_sandbox_worker,
    is_terminal_task_state, is_valid_work_id, match_live_worker, match_open_owner_question,
    parse_iso_utc_millis,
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
    let playbooks = load_recent_playbook_runs(conn, now_secs).await?;

    let all_task_rows = sqlx::query(
        "SELECT id, title, who, waits, state, touched
         FROM tracker_tasks
         WHERE project = ?
         ORDER BY id ASC",
    )
    .bind(project)
    .fetch_all(&mut *conn)
    .await?;
    let mut terminal_task_ids: BTreeSet<String> = BTreeSet::new();
    let mut task_rows: Vec<&SqliteRow> = Vec::with_capacity(all_task_rows.len());
    for row in &all_task_rows {
        let state: String = row.get("state");
        if is_terminal_task_state(&state) {
            terminal_task_ids.insert(row.get::<String, _>("id").trim().to_ascii_uppercase());
        } else {
            task_rows.push(row);
        }
    }
    let open_task_ids: BTreeSet<String> = task_rows
        .iter()
        .map(|row| row.get::<String, _>("id").trim().to_ascii_uppercase())
        .collect();

    let ctx = WatchContext {
        linked_task_ids: &linked_task_ids,
        open_task_ids: &open_task_ids,
        terminal_task_ids: &terminal_task_ids,
        open_oq_refs: &open_oq_refs,
        open_oq_task_ids: &open_oq_task_ids,
        open_oq_texts: &open_oq_texts,
        queued_by_task: &queued_by_task,
        external_started_tasks: &external_started_tasks,
        evidence: &evidence,
        playbooks: &playbooks,
        live_labels,
        live_id_prefixes,
        now_secs,
    };

    let candidates: Vec<WatchCandidate> = task_rows
        .iter()
        .filter_map(|row| build_watch_input(row, &ctx))
        .collect();
    let watch_inputs: Vec<OwnerWorkWatchInput> =
        candidates.iter().map(|c| c.input.clone()).collect();

    let evaluated_owner_tasks = watch_inputs.len();
    let queued_launches = launches.len();
    let mut owner_findings = check_dropped_owner_work(&watch_inputs, now_secs);
    sharpen_owner_findings(&mut owner_findings, &candidates);

    let task_index: Vec<TaskBrief<'_>> = task_rows
        .iter()
        .map(|row| TaskBrief::from_row(row, &evidence))
        .collect();
    let mut findings = check_failed_playbooks(&playbooks, &task_index, &ctx);
    findings.extend(owner_findings);
    findings.extend(check_pending_launches(&launches, live_labels, now_secs));
    Ok(DroppedWorkReport {
        evaluated_owner_tasks,
        queued_launches,
        findings,
    })
}

/// Failed playbook runs older than this are not reported as `playbook-failed/*` (72 hours).
const PLAYBOOK_FAILED_WINDOW_SECS: i64 = 72 * 3_600;

/// A `running` playbook row not updated for this long is a zombie and no longer counts as live.
const PLAYBOOK_RUNNING_FRESH_SECS: i64 = DROPPED_OWNER_WORK_STALE_SECS;

/// A task parked "on staging" stops suppressing dropped-work alerts after 7 days of silence.
const STAGING_GATE_MAX_IDLE_SECS: i64 = 7 * 86_400;

/// Unlinked tasks in these states claim active work, so they are watched without an owner link.
const ACTIVE_CLAIM_STATES: [&str; 3] = ["building", "review", "waiting-owner"];

/// Unlinked tasks in these states are watched only once every named wait target has closed.
const WAITING_STATES: [&str; 2] = ["waiting", "planned"];

/// Note phrases that introduce a dependency (`waits W1479`, `lands inside #2989`, `acct lane owns #2950`).
const NOTE_WAIT_CUES: [&str; 16] = [
    "waits",
    "waiting on",
    "waiting for",
    "wait for",
    "blocked by",
    "blocked on",
    "depends on",
    "after",
    "lands inside",
    "lands in",
    "land in",
    "owns",
    "behind",
    "stacked on",
    "until",
    "inside",
];

/// Bytes of note text after a wait cue scanned for `W<digits>` / `#<digits>` targets.
const NOTE_CUE_WINDOW_BYTES: usize = 96;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PlaybookStatus {
    /// `running` or `waiting` on a Main gate: the playbook still owns the work.
    Active,
    /// Finished successfully.
    Completed,
    /// Failed at `current_step`.
    Failed,
}

struct PlaybookRun {
    run_id: String,
    worker: String,
    task_id: String,
    pr_number: Option<u64>,
    status: PlaybookStatus,
    current_step: String,
    failure_class: String,
    updated_at: i64,
}

impl PlaybookRun {
    fn shares_key_with(&self, other: &Self) -> bool {
        (!self.worker.is_empty() && self.worker.eq_ignore_ascii_case(&other.worker))
            || (!self.task_id.is_empty() && self.task_id.eq_ignore_ascii_case(&other.task_id))
            || self.pr_number.is_some() && self.pr_number == other.pr_number
    }

    fn matches_task(&self, task_id: &str, open_prs: &[u64], who: &str) -> bool {
        (!self.task_id.is_empty() && self.task_id.eq_ignore_ascii_case(task_id))
            || self.pr_number.is_some_and(|n| open_prs.contains(&n))
            || (is_worker_label(&self.worker)
                && identifier_tokens(who).any(|tok| tok.eq_ignore_ascii_case(&self.worker)))
    }

    fn is_fresh_active(&self, now_secs: i64) -> bool {
        self.status == PlaybookStatus::Active
            && now_secs.saturating_sub(self.updated_at) < PLAYBOOK_RUNNING_FRESH_SECS
    }
}

/// Worker labels such as `WTRLANG1`, `WREQ1`, `WMF6`, `WARCH1c` (letters plus at least one digit).
fn is_worker_label(raw: &str) -> bool {
    raw.len() >= 3
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && raw.bytes().any(|b| b.is_ascii_digit())
        && raw.bytes().any(|b| b.is_ascii_alphabetic())
}

fn identifier_tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_' && c != '.')
        .filter(|tok| !tok.is_empty())
}

async fn load_recent_playbook_runs(
    conn: &mut SqliteConnection,
    now_secs: i64,
) -> Result<Vec<PlaybookRun>, AppError> {
    let rows = sqlx::query(
        "SELECT run_id, worker, task_id, pr_number, status, current_step, failure_class, updated_at
         FROM playbook_runs
         WHERE updated_at >= ?
         ORDER BY updated_at DESC, run_id ASC",
    )
    .bind(now_secs.saturating_sub(PLAYBOOK_FAILED_WINDOW_SECS))
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|row| {
            let status_raw: String = row.get("status");
            let status = match status_raw.trim().to_ascii_lowercase().as_str() {
                "running" | "waiting" => PlaybookStatus::Active,
                "completed" | "complete" | "done" | "succeeded" | "success" | "merged" => {
                    PlaybookStatus::Completed
                }
                "failed" => PlaybookStatus::Failed,
                _ => return None,
            };
            Some(PlaybookRun {
                run_id: row.get::<String, _>("run_id").trim().to_owned(),
                worker: row.get::<String, _>("worker").trim().to_owned(),
                task_id: row.get::<String, _>("task_id").trim().to_ascii_uppercase(),
                pr_number: row
                    .get::<Option<i64>, _>("pr_number")
                    .and_then(|n| u64::try_from(n).ok())
                    .filter(|n| *n > 0),
                status,
                current_step: row.get::<String, _>("current_step").trim().to_owned(),
                failure_class: row.get::<String, _>("failure_class").trim().to_owned(),
                updated_at: row.get("updated_at"),
            })
        })
        .collect())
}

struct WatchContext<'a> {
    linked_task_ids: &'a BTreeSet<String>,
    open_task_ids: &'a BTreeSet<String>,
    terminal_task_ids: &'a BTreeSet<String>,
    open_oq_refs: &'a BTreeSet<String>,
    open_oq_task_ids: &'a BTreeSet<String>,
    open_oq_texts: &'a [String],
    queued_by_task: &'a BTreeMap<String, i64>,
    external_started_tasks: &'a BTreeSet<String>,
    evidence: &'a TaskEvidence,
    playbooks: &'a [PlaybookRun],
    live_labels: &'a BTreeSet<String>,
    live_id_prefixes: &'a BTreeSet<String>,
    now_secs: i64,
}

impl WatchContext<'_> {
    /// Whether a `W<digits>` / `#<digits>` reference names work that is still open.
    fn is_open_ref(&self, wait_ref: &WaitRef, self_id: &str) -> bool {
        match wait_ref {
            WaitRef::Task(id) => {
                id != self_id
                    && evaluate_wait_target_status(
                        "waiting",
                        id,
                        self.open_task_ids,
                        &self.evidence.open_pr_numbers,
                        &self.evidence.open_pr_branches,
                        Some(self.now_secs),
                        self.now_secs,
                    ) == WaitTargetStatus::OpenFresh
            }
            WaitRef::Pr(n) => self.evidence.open_pr_numbers.contains(n),
        }
    }

    /// Whether a reference is known to be finished (task in a terminal state, PR merged or closed).
    fn is_closed_ref(&self, wait_ref: &WaitRef) -> bool {
        match wait_ref {
            WaitRef::Task(id) => self.terminal_task_ids.contains(id),
            WaitRef::Pr(n) => {
                self.evidence.closed_pr_numbers.contains(n)
                    && !self.evidence.open_pr_numbers.contains(n)
            }
        }
    }
}

/// One watch input plus the extra signals used to sharpen its finding.
struct WatchCandidate {
    input: OwnerWorkWatchInput,
    /// High-priority prefix for the finding reason (unblocked wait, failed playbook).
    reason_prefix: Option<String>,
    /// Flag this task even when the domain rules stay quiet (waiting-owner after a failed playbook).
    force_flag: bool,
}

fn build_watch_input(row: &SqliteRow, ctx: &WatchContext<'_>) -> Option<WatchCandidate> {
    let task_id: String = row.get("id");
    let state: String = row.get("state");
    if is_terminal_task_state(&state) {
        return None;
    }
    let state_lower = state.trim().to_ascii_lowercase();
    let self_id = task_id.trim().to_ascii_uppercase();
    let title: String = row.get("title");
    let who: String = row.get("who");
    let waits: String = row.get("waits");
    let touched: String = row.get("touched");
    let is_waiting_owner = state_lower == "waiting-owner";

    let waits_refs = extract_wait_refs(&waits);
    let unblocked = WAITING_STATES.contains(&state_lower.as_str())
        && !waits_refs.is_empty()
        && waits_refs.iter().all(|r| ctx.is_closed_ref(r));
    let watched = ctx.linked_task_ids.contains(&task_id)
        || ACTIVE_CLAIM_STATES.contains(&state_lower.as_str())
        || unblocked;
    if !watched {
        return None;
    }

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

    let (live_run_secs, failed_latest) = playbook_signals(ctx, &self_id, open_prs, &who);

    let touched_secs = parse_iso_utc_millis(touched.trim()).map(|ms| ms / 1_000);
    let push_secs = ctx.evidence.latest_push_by_task.get(&task_id).copied();
    let last_activity_secs = [touched_secs, note_secs, push_secs, live_run_secs]
        .into_iter()
        .flatten()
        .max();

    // A waiting-owner task without an oq item is never excused by what it waits on.
    if !is_waiting_owner
        && is_parked_on_open_work(ctx, &self_id, &waits, note_text, last_activity_secs)
    {
        return None;
    }

    let is_fresh_activity = last_activity_secs
        .is_some_and(|ts| ctx.now_secs.saturating_sub(ts) < DROPPED_OWNER_WORK_STALE_SECS);
    let worker = if live_run_secs.is_some()
        || ctx.external_started_tasks.contains(&task_id)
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
    let owner_question = match_open_owner_question(
        &task_id,
        &waits,
        &title,
        open_prs,
        ctx.open_oq_refs,
        ctx.open_oq_task_ids,
        ctx.open_oq_texts,
    );

    let force_flag = is_waiting_owner && failed_latest.is_some();
    let reason_prefix = reason_prefix(
        &state_lower,
        failed_latest,
        owner_question,
        unblocked.then_some(waits_refs.as_slice()),
    );
    let last_line = pick_last_line(note_text, &waits, &title);

    Some(WatchCandidate {
        input: OwnerWorkWatchInput {
            worker,
            owner_question,
            wait_target,
            queued_launch_at_secs: ctx.queued_by_task.get(&task_id).copied(),
            task_id,
            title,
            state,
            last_activity_secs,
            last_line,
        },
        reason_prefix,
        force_flag,
    })
}

/// Whether `waits` or the latest note names a still-open blocker, or parks the task on staging.
fn is_parked_on_open_work(
    ctx: &WatchContext<'_>,
    self_id: &str,
    waits: &str,
    note_text: &str,
    last_activity_secs: Option<i64>,
) -> bool {
    let blocked_on_open = extract_wait_refs(waits)
        .iter()
        .chain(note_wait_refs(note_text).iter())
        .any(|r| ctx.is_open_ref(r, self_id));
    let staged = (mentions_staging(waits) || mentions_staging(note_text))
        && last_activity_secs
            .is_some_and(|ts| ctx.now_secs.saturating_sub(ts) < STAGING_GATE_MAX_IDLE_SECS);
    blocked_on_open || staged
}

/// Freshest live playbook update and the latest run when that run failed.
fn playbook_signals<'a>(
    ctx: &WatchContext<'a>,
    self_id: &str,
    open_prs: &[u64],
    who: &str,
) -> (Option<i64>, Option<&'a PlaybookRun>) {
    let playbooks: &'a [PlaybookRun] = ctx.playbooks;
    let matched = || {
        playbooks
            .iter()
            .filter(move |run| run.matches_task(self_id, open_prs, who))
    };
    let live_run_secs = matched()
        .filter(|run| run.is_fresh_active(ctx.now_secs))
        .map(|run| run.updated_at)
        .max();
    let failed_latest = matched()
        .max_by_key(|run| run.updated_at)
        .filter(|run| run.status == PlaybookStatus::Failed);
    (live_run_secs, failed_latest)
}

/// High-priority reason prefix, most urgent signal first.
fn reason_prefix(
    state_lower: &str,
    failed_latest: Option<&PlaybookRun>,
    owner_question: OwnerQuestionPresence,
    unblocked_refs: Option<&[WaitRef]>,
) -> Option<String> {
    let waiting_owner = state_lower == "waiting-owner";
    let oq_missing = owner_question == OwnerQuestionPresence::Missing;
    match (failed_latest, unblocked_refs) {
        (Some(run), _) if waiting_owner => Some(format!(
            "WAITING-OWNER WITH FAILED PLAYBOOK {} at {} ({}) —",
            display_worker(run),
            display_step(run),
            if oq_missing { "no open oq" } else { "oq open" }
        )),
        _ if waiting_owner && oq_missing => Some("WAITING-OWNER WITHOUT OPEN OQ —".to_owned()),
        (Some(run), _) => Some(format!(
            "latest playbook {} FAILED at {} —",
            display_worker(run),
            display_step(run)
        )),
        (None, Some(refs)) => Some(format!(
            "UNBLOCKED: waits {} all closed, nobody started it —",
            refs.iter()
                .map(WaitRef::label)
                .collect::<Vec<_>>()
                .join(" ")
        )),
        (None, None) => None,
    }
}

/// Prefix sharper reasons onto domain findings and add forced waiting-owner findings.
fn sharpen_owner_findings(findings: &mut Vec<CoordinatorFinding>, candidates: &[WatchCandidate]) {
    for candidate in candidates {
        let id = format!("dropped-owner-work/{}", candidate.input.task_id);
        let existing = findings.iter_mut().find(|f| f.id == id);
        match (existing, candidate.reason_prefix.as_deref()) {
            (Some(finding), Some(prefix)) => {
                finding.reason = format!("{prefix} {}", finding.reason);
            }
            (None, Some(prefix)) if candidate.force_flag => {
                findings.insert(
                    0,
                    CoordinatorFinding {
                        id,
                        category: "dropped-owner-work".to_owned(),
                        severity: FindingSeverity::High,
                        reason: format!(
                            "{prefix} Dropped owner work {} \"{}\" — state {}",
                            candidate.input.task_id,
                            candidate.input.title.trim(),
                            candidate.input.state
                        ),
                        action: format!(
                            "Retry or restaff {} (coord-feedback queue-launch); keep waiting-owner only with an open oq item for a real owner decision.",
                            candidate.input.task_id
                        ),
                    },
                );
            }
            _ => {}
        }
    }
}

/// Open task fields needed to attribute a failed playbook run to its task.
struct TaskBrief<'a> {
    id: String,
    who: String,
    open_prs: &'a [u64],
}

impl<'a> TaskBrief<'a> {
    fn from_row(row: &SqliteRow, evidence: &'a TaskEvidence) -> Self {
        let id: String = row.get("id");
        let open_prs = evidence
            .open_prs_by_task
            .get(&id)
            .map_or(&[][..], Vec::as_slice);
        Self {
            id: id.trim().to_ascii_uppercase(),
            who: row.get("who"),
            open_prs,
        }
    }
}

/// Emit `playbook-failed/<run_id>/<step>` for recent failed runs that nothing has picked up again.
///
/// The ID matches the generic playbook check so the digest keeps this richer copy only once.
fn check_failed_playbooks(
    runs: &[PlaybookRun],
    tasks: &[TaskBrief<'_>],
    ctx: &WatchContext<'_>,
) -> Vec<CoordinatorFinding> {
    let mut findings = Vec::new();
    for run in runs.iter().filter(|r| r.status == PlaybookStatus::Failed) {
        let superseded = runs.iter().any(|other| {
            other.run_id != run.run_id
                && other.updated_at >= run.updated_at
                && other.shares_key_with(run)
                && (other.updated_at > run.updated_at || other.status != PlaybookStatus::Failed)
        });
        if superseded {
            continue;
        }
        let task = tasks
            .iter()
            .find(|t| run.matches_task(&t.id, t.open_prs, &t.who));
        let task_closed = !run.task_id.is_empty() && ctx.terminal_task_ids.contains(&run.task_id);
        let pr_closed = run
            .pr_number
            .is_some_and(|n| ctx.is_closed_ref(&WaitRef::Pr(n)));
        if task_closed || pr_closed {
            continue;
        }
        let worker_live = (!run.worker.is_empty()
            && (ctx.live_labels.contains(&run.worker)
                || ctx.live_id_prefixes.contains(&run.worker)))
            || run.pr_number.is_some_and(|n| {
                match_live_worker("", &[n], ctx.live_labels, ctx.live_id_prefixes)
                    == WorkerPresence::Live
            })
            || task.is_some_and(|t| {
                match_live_worker(&t.who, t.open_prs, ctx.live_labels, ctx.live_id_prefixes)
                    == WorkerPresence::Live
            });
        if worker_live {
            continue;
        }
        let task_label = if run.task_id.is_empty() {
            task.map_or_else(|| "no linked task".to_owned(), |t| t.id.clone())
        } else {
            run.task_id.clone()
        };
        let pr_label = run.pr_number.map_or_else(String::new, |n| format!(" #{n}"));
        let class = if run.failure_class.is_empty() {
            "unknown"
        } else {
            run.failure_class.as_str()
        };
        let age_min = ctx.now_secs.saturating_sub(run.updated_at).max(0) / 60;
        findings.push(CoordinatorFinding {
            id: format!("playbook-failed/{}/{}", run.run_id, display_step(run)),
            category: "playbook-failed".to_owned(),
            severity: FindingSeverity::High,
            reason: format!(
                "Playbook {} FAILED at {} ({class}) for {task_label}{pr_label} {age_min} min ago; no live worker and no newer run [run {}]",
                display_worker(run),
                display_step(run),
                run.run_id
            ),
            action: format!(
                "Inspect run {} evidence, then retry the step or restaff {task_label} (coord-feedback queue-launch). Do not mark it waiting-owner without an open oq item.",
                run.run_id
            ),
        });
    }
    findings
}

fn display_worker(run: &PlaybookRun) -> &str {
    if run.worker.is_empty() {
        &run.run_id
    } else {
        &run.worker
    }
}

fn display_step(run: &PlaybookRun) -> &str {
    if run.current_step.is_empty() {
        "unknown-step"
    } else {
        &run.current_step
    }
}

/// One explicit wait target named in `waits` or a note.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
enum WaitRef {
    /// Tracker task such as `W1479` (uppercase).
    Task(String),
    /// Pull request number such as `#2989`.
    Pr(u64),
}

impl WaitRef {
    fn label(&self) -> String {
        match self {
            Self::Task(id) => id.clone(),
            Self::Pr(n) => format!("#{n}"),
        }
    }
}

/// Extract `W<digits>` and `#<digits>` references (word-bounded, deduplicated, sorted).
fn extract_wait_refs(text: &str) -> Vec<WaitRef> {
    let bytes = text.as_bytes();
    let mut refs = BTreeSet::new();
    let mut i = 0;
    while i < bytes.len() {
        let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        let is_task = matches!(bytes[i], b'W' | b'w');
        if left_ok && (is_task || bytes[i] == b'#') {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if end > start && right_ok {
                let digits = &text[start..end];
                if is_task {
                    refs.insert(WaitRef::Task(format!("W{digits}")));
                } else if let Ok(num) = digits.parse::<u64>()
                    && num > 0
                {
                    refs.insert(WaitRef::Pr(num));
                }
            }
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
    refs.into_iter().collect()
}

/// Extract wait targets a note names right after a dependency cue (`waits`, `after`, `owns`, ...).
fn note_wait_refs(note: &str) -> Vec<WaitRef> {
    if note.trim().is_empty() {
        return Vec::new();
    }
    let lower = note.to_ascii_lowercase();
    let bytes = lower.as_bytes();
    let mut refs = BTreeSet::new();
    for cue in NOTE_WAIT_CUES {
        let mut from = 0;
        while let Some(pos) = lower[from..].find(cue) {
            let start = from + pos;
            let end = start + cue.len();
            from = end;
            let left_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if !left_ok || !right_ok {
                continue;
            }
            let rest = &lower[end..];
            let mut stop = rest
                .find(['.', ';', '\n', '|'])
                .unwrap_or(rest.len())
                .min(NOTE_CUE_WINDOW_BYTES);
            while !rest.is_char_boundary(stop) {
                stop -= 1;
            }
            refs.extend(extract_wait_refs(&rest[..stop]));
        }
    }
    refs.into_iter().collect()
}

fn mentions_staging(text: &str) -> bool {
    text.to_ascii_lowercase().contains("on staging")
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
    closed_pr_numbers: BTreeSet<u64>,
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
    let mut closed_pr_numbers: BTreeSet<u64> = BTreeSet::new();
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
        } else if let Ok(num) = u64::try_from(pr_n) {
            closed_pr_numbers.insert(num);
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
        closed_pr_numbers,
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
