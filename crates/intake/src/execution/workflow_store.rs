//! Single-owner batch SQL store for `stack_slots`, `playbook_runs`, and `launch_retry_specs`.
//!
//! All multi-row reads/writes use O(1) set-based `json_each(?)` SQL (zero N+1 queries).

use std::collections::BTreeMap;

use coord_domain::{
    PlaybookRunSnapshot, StackPriority, StackSlotEntry, StackSlotState, is_terminal_task_state,
    is_valid_work_id, pick_next_stack_grant,
};
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection};

use super::host_observer::ObservedPlaybookRun;
use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

/// Maximum length of a `playbook_runs.run_id` accepted by [`dismiss_playbook_run`].
const MAX_PLAYBOOK_RUN_ID_LEN: usize = 128;

fn is_valid_playbook_run_id(raw: &str) -> bool {
    !raw.is_empty()
        && raw.len() <= MAX_PLAYBOOK_RUN_ID_LEN
        && !raw.contains("..")
        && raw
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// Mark a recorded playbook run as `dismissed` without bumping its `updated_at` timestamp.
///
/// Keeping `updated_at` untouched ensures subsequent host observations of the same unchanged
/// failed run JSON do not overwrite the `dismissed` status, while a strictly newer retry
/// timestamp re-activates the run automatically.
pub async fn dismiss_playbook_run(db_path: &str, run_id: &str, now_secs: i64) -> Reply {
    dismiss_playbook_run_inner(db_path, run_id, now_secs)
        .await
        .into()
}

async fn dismiss_playbook_run_inner(
    db_path: &str,
    run_id: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let trimmed = run_id.trim();
    if !is_valid_playbook_run_id(trimmed) {
        return Err(AppError::Invalid(format!(
            "invalid playbook run_id: must be 1..={MAX_PLAYBOOK_RUN_ID_LEN} safe ASCII characters"
        )));
    }
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let update = sqlx::query("UPDATE playbook_runs SET status = 'dismissed' WHERE run_id = ?1")
        .bind(trimmed)
        .execute(&mut conn)
        .await;
    match update {
        Ok(res) if res.rows_affected() == 0 => {
            db::rollback(&mut conn).await?;
            Err(AppError::NotFound(format!(
                "playbook run not found: {trimmed}"
            )))
        }
        Ok(_) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&json!({
                "run_id": trimmed,
                "status": "dismissed",
                "dismissed_at": now_secs
            }))
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(AppError::from(err))
        }
    }
}

/// Request a dev-stack slot for `worker` on `host`, granting immediately if free or queueing bug-first FIFO.
pub(super) async fn request_stack_slot(
    conn: &mut SqliteConnection,
    host: &str,
    worker: &str,
    task_id: &str,
    priority: StackPriority,
    now_secs: i64,
) -> Result<Value, AppError> {
    let h = host.trim();
    let w = worker.trim();
    if h.is_empty() || w.is_empty() {
        return Err(AppError::Invalid(
            "host and worker must not be empty".into(),
        ));
    }
    sqlx::query(
        "INSERT INTO stack_slots (host, worker, task_id, priority, status, requested_at, granted_at, updated_at) \
         VALUES (?, ?, ?, ?, 'queued', ?, NULL, ?) \
         ON CONFLICT(host, worker) DO UPDATE SET \
           task_id = CASE WHEN excluded.task_id != '' THEN excluded.task_id ELSE stack_slots.task_id END, \
           priority = excluded.priority, \
           status = CASE WHEN stack_slots.status = 'held' THEN 'held' ELSE 'queued' END, \
           requested_at = CASE WHEN stack_slots.status = 'held' THEN stack_slots.requested_at ELSE excluded.requested_at END, \
           updated_at = excluded.updated_at",
    )
    .bind(h)
    .bind(w)
    .bind(task_id.trim())
    .bind(priority.as_str())
    .bind(now_secs)
    .bind(now_secs)
    .execute(&mut *conn)
    .await?;

    let granted = try_grant_next_slot(conn, h, now_secs).await?;
    let queue = list_stack_slots_for_host(conn, Some(h)).await?;
    Ok(json!({
        "host": h,
        "worker": w,
        "priority": priority.as_str(),
        "granted": granted,
        "slots": queue
    }))
}

/// Release a worker's dev-stack slot on `host` and automatically grant the next bug-first FIFO waiter.
pub(super) async fn release_stack_slot(
    conn: &mut SqliteConnection,
    host: &str,
    worker: &str,
    now_secs: i64,
) -> Result<Value, AppError> {
    let h = host.trim();
    let w = worker.trim();
    if h.is_empty() || w.is_empty() {
        return Err(AppError::Invalid(
            "host and worker must not be empty".into(),
        ));
    }
    sqlx::query(
        "UPDATE stack_slots SET status = 'released', updated_at = ? \
         WHERE host = ? AND worker = ?",
    )
    .bind(now_secs)
    .bind(h)
    .bind(w)
    .execute(&mut *conn)
    .await?;

    let granted = try_grant_next_slot(conn, h, now_secs).await?;
    let queue = list_stack_slots_for_host(conn, Some(h)).await?;
    Ok(json!({
        "host": h,
        "released_worker": w,
        "next_granted": granted,
        "slots": queue
    }))
}

async fn try_grant_next_slot(
    conn: &mut SqliteConnection,
    host: &str,
    now_secs: i64,
) -> Result<Option<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT host, worker, task_id, priority, status, requested_at \
         FROM stack_slots \
         WHERE status IN ('held', 'queued') \
           AND (host = ? OR ('|' || host || '|') LIKE ('%|' || ? || '|%'))",
    )
    .bind(host)
    .bind(host)
    .fetch_all(&mut *conn)
    .await?;
    let entries: Vec<StackSlotEntry> = rows
        .into_iter()
        .map(|row| StackSlotEntry {
            host: row.get("host"),
            worker: row.get("worker"),
            task_id: row.get("task_id"),
            priority: StackPriority::parse_wire(&row.get::<String, _>("priority"))
                .unwrap_or(StackPriority::Normal),
            status: match row.get::<String, _>("status").as_str() {
                "held" => StackSlotState::Held,
                "queued" => StackSlotState::Queued,
                _ => StackSlotState::Released,
            },
            requested_at: row.get("requested_at"),
        })
        .collect();
    let Some(winner) = pick_next_stack_grant(host, &entries) else {
        return Ok(None);
    };
    if winner.host == host {
        sqlx::query(
            "UPDATE stack_slots SET status = 'held', granted_at = ?, updated_at = ? \
             WHERE host = ? AND worker = ?",
        )
        .bind(now_secs)
        .bind(now_secs)
        .bind(host)
        .bind(&winner.worker)
        .execute(&mut *conn)
        .await?;
    } else {
        sqlx::query("DELETE FROM stack_slots WHERE host = ? AND worker = ?")
            .bind(&winner.host)
            .bind(&winner.worker)
            .execute(&mut *conn)
            .await?;
        sqlx::query(
            "INSERT INTO stack_slots \
             (host, worker, task_id, priority, status, requested_at, granted_at, updated_at) \
             VALUES (?, ?, ?, ?, 'held', ?, ?, ?) \
             ON CONFLICT(host, worker) DO UPDATE SET \
               task_id = excluded.task_id, priority = excluded.priority, status = 'held', \
               granted_at = excluded.granted_at, updated_at = excluded.updated_at",
        )
        .bind(host)
        .bind(&winner.worker)
        .bind(&winner.task_id)
        .bind(winner.priority.as_str())
        .bind(winner.requested_at)
        .bind(now_secs)
        .bind(now_secs)
        .execute(&mut *conn)
        .await?;
    }
    Ok(Some(json!({
        "host": host,
        "worker": winner.worker,
        "task_id": winner.task_id,
        "priority": winner.priority.as_str(),
        "granted_at": now_secs
    })))
}

/// List active (`held` and `queued`) stack slots for one host or all hosts in 1 query.
pub(super) async fn list_stack_slots_for_host(
    conn: &mut SqliteConnection,
    host: Option<&str>,
) -> Result<BTreeMap<String, Vec<Value>>, AppError> {
    let rows = match host {
        Some(h) => {
            sqlx::query(
                "SELECT host, worker, task_id, priority, status, requested_at, granted_at \
                 FROM stack_slots \
                 WHERE host = ? AND status IN ('held', 'queued') \
                 ORDER BY CASE status WHEN 'held' THEN 0 ELSE 1 END, \
                          CASE priority WHEN 'bug' THEN 0 ELSE 1 END, \
                          requested_at ASC",
            )
            .bind(h.trim())
            .fetch_all(conn)
            .await?
        }
        None => {
            sqlx::query(
                "SELECT host, worker, task_id, priority, status, requested_at, granted_at \
                 FROM stack_slots \
                 WHERE status IN ('held', 'queued') \
                 ORDER BY host ASC, \
                          CASE status WHEN 'held' THEN 0 ELSE 1 END, \
                          CASE priority WHEN 'bug' THEN 0 ELSE 1 END, \
                          requested_at ASC",
            )
            .fetch_all(conn)
            .await?
        }
    };
    let mut by_host: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for row in rows {
        let h: String = row.get("host");
        by_host.entry(h).or_default().push(json!({
            "worker": row.get::<String, _>("worker"),
            "task_id": row.get::<String, _>("task_id"),
            "priority": row.get::<String, _>("priority"),
            "status": row.get::<String, _>("status"),
            "requested_at": row.get::<i64, _>("requested_at"),
            "granted_at": row.get::<Option<i64>, _>("granted_at")
        }));
    }
    Ok(by_host)
}

/// Batch-upsert observed Paseo `rsh-pr` playbook runs into `playbook_runs` in O(1) SQL statements.
///
/// Resolves missing `task_id` / `pr_number` from `tracker_tasks` and `tracker_prs` by worker code,
/// uses each run's real observed timestamp when available, and preserves the existing `updated_at`
/// when a run's `status`, `current_step`, `pr_number`, `task_id`, and `failure_class` are unchanged.
pub(super) async fn upsert_playbook_runs(
    conn: &mut SqliteConnection,
    runs: &[ObservedPlaybookRun],
    now_secs: i64,
) -> Result<usize, AppError> {
    if runs.is_empty() {
        return Ok(0);
    }
    let lookup = load_playbook_lookup(conn).await?;
    let mut with_real_ts = Vec::new();
    let mut without_real_ts = Vec::new();
    for observed in runs {
        let (task_id, pr_number) = lookup.resolve(&observed.snapshot);
        let entry = encode_playbook_row(
            &observed.snapshot,
            &task_id,
            pr_number,
            observed.updated_at.filter(|&ts| ts > 0).unwrap_or(now_secs),
        );
        if observed.updated_at.is_some_and(|ts| ts > 0) {
            with_real_ts.push(entry);
        } else {
            without_real_ts.push(entry);
        }
    }
    if !with_real_ts.is_empty() {
        upsert_playbook_batch_exact_ts(conn, &with_real_ts).await?;
    }
    if !without_real_ts.is_empty() {
        upsert_playbook_batch_preserve_unchanged_ts(conn, &without_real_ts).await?;
    }
    Ok(runs.len())
}

fn encode_playbook_row(
    r: &PlaybookRunSnapshot,
    task_id: &str,
    pr_number: Option<u64>,
    updated_at: i64,
) -> Value {
    json!({
        "run_id": r.run_id,
        "host": r.host,
        "playbook": r.playbook,
        "worker": r.worker,
        "task_id": task_id,
        "pr_number": pr_number,
        "status": r.status,
        "current_step": r.current_step,
        "head_sha": r.head_sha,
        "provider": r.provider,
        "model": r.model,
        "waiting_question": r.waiting_question,
        "failure_class": r.failure_class,
        "evidence_path": r.evidence_path,
        "updated_at": updated_at
    })
}

async fn upsert_playbook_batch_exact_ts(
    conn: &mut SqliteConnection,
    rows: &[Value],
) -> Result<(), AppError> {
    let encoded = serde_json::to_string(rows)?;
    sqlx::query(
        "INSERT INTO playbook_runs ( \
             run_id, host, playbook, worker, task_id, pr_number, status, current_step, \
             head_sha, provider, model, waiting_question, failure_class, evidence_path, updated_at \
         ) \
         SELECT json_extract(j.value, '$.run_id'), json_extract(j.value, '$.host'), \
                json_extract(j.value, '$.playbook'), COALESCE(json_extract(j.value, '$.worker'), ''), \
                COALESCE(json_extract(j.value, '$.task_id'), ''), json_extract(j.value, '$.pr_number'), \
                json_extract(j.value, '$.status'), COALESCE(json_extract(j.value, '$.current_step'), ''), \
                COALESCE(json_extract(j.value, '$.head_sha'), ''), COALESCE(json_extract(j.value, '$.provider'), ''), \
                COALESCE(json_extract(j.value, '$.model'), ''), COALESCE(json_extract(j.value, '$.waiting_question'), ''), \
                COALESCE(json_extract(j.value, '$.failure_class'), ''), COALESCE(json_extract(j.value, '$.evidence_path'), ''), \
                CAST(json_extract(j.value, '$.updated_at') AS INTEGER) \
         FROM json_each(?) AS j \
         WHERE true \
         ON CONFLICT(run_id) DO UPDATE SET \
           host = excluded.host, \
           worker = CASE WHEN excluded.worker != '' THEN excluded.worker ELSE playbook_runs.worker END, \
           task_id = CASE WHEN excluded.task_id != '' THEN excluded.task_id ELSE playbook_runs.task_id END, \
           pr_number = COALESCE(excluded.pr_number, playbook_runs.pr_number), \
           status = CASE \
             WHEN playbook_runs.status = 'dismissed' AND excluded.updated_at <= playbook_runs.updated_at \
             THEN 'dismissed' \
             ELSE excluded.status \
           END, \
           current_step = excluded.current_step, \
           head_sha = excluded.head_sha, provider = excluded.provider, model = excluded.model, \
           waiting_question = excluded.waiting_question, failure_class = excluded.failure_class, \
           evidence_path = excluded.evidence_path, \
           updated_at = CASE \
             WHEN playbook_runs.status = 'dismissed' AND excluded.updated_at <= playbook_runs.updated_at \
             THEN playbook_runs.updated_at \
             ELSE excluded.updated_at \
           END",
    )
    .bind(encoded)
    .execute(conn)
    .await?;
    Ok(())
}

async fn upsert_playbook_batch_preserve_unchanged_ts(
    conn: &mut SqliteConnection,
    rows: &[Value],
) -> Result<(), AppError> {
    let encoded = serde_json::to_string(rows)?;
    sqlx::query(
        "INSERT INTO playbook_runs ( \
             run_id, host, playbook, worker, task_id, pr_number, status, current_step, \
             head_sha, provider, model, waiting_question, failure_class, evidence_path, updated_at \
         ) \
         SELECT json_extract(j.value, '$.run_id'), json_extract(j.value, '$.host'), \
                json_extract(j.value, '$.playbook'), COALESCE(json_extract(j.value, '$.worker'), ''), \
                COALESCE(json_extract(j.value, '$.task_id'), ''), json_extract(j.value, '$.pr_number'), \
                json_extract(j.value, '$.status'), COALESCE(json_extract(j.value, '$.current_step'), ''), \
                COALESCE(json_extract(j.value, '$.head_sha'), ''), COALESCE(json_extract(j.value, '$.provider'), ''), \
                COALESCE(json_extract(j.value, '$.model'), ''), COALESCE(json_extract(j.value, '$.waiting_question'), ''), \
                COALESCE(json_extract(j.value, '$.failure_class'), ''), COALESCE(json_extract(j.value, '$.evidence_path'), ''), \
                CAST(json_extract(j.value, '$.updated_at') AS INTEGER) \
         FROM json_each(?) AS j \
         WHERE true \
         ON CONFLICT(run_id) DO UPDATE SET \
           host = excluded.host, \
           worker = CASE WHEN excluded.worker != '' THEN excluded.worker ELSE playbook_runs.worker END, \
           task_id = CASE WHEN excluded.task_id != '' THEN excluded.task_id ELSE playbook_runs.task_id END, \
           pr_number = COALESCE(excluded.pr_number, playbook_runs.pr_number), \
           status = CASE \
             WHEN playbook_runs.status = 'dismissed' \
              AND (excluded.updated_at <= playbook_runs.updated_at \
                OR (excluded.status = 'failed' \
                    AND playbook_runs.current_step = excluded.current_step \
                    AND (playbook_runs.pr_number IS excluded.pr_number OR playbook_runs.pr_number IS NULL) \
                    AND (playbook_runs.task_id = excluded.task_id OR playbook_runs.task_id = '') \
                    AND playbook_runs.failure_class = excluded.failure_class)) \
             THEN 'dismissed' \
             ELSE excluded.status \
           END, \
           current_step = excluded.current_step, \
           head_sha = excluded.head_sha, provider = excluded.provider, model = excluded.model, \
           waiting_question = excluded.waiting_question, failure_class = excluded.failure_class, \
           evidence_path = excluded.evidence_path, \
           updated_at = CASE \
             WHEN (playbook_runs.status = excluded.status \
                   OR (playbook_runs.status = 'dismissed' AND excluded.status = 'failed')) \
              AND playbook_runs.current_step = excluded.current_step \
              AND (playbook_runs.pr_number IS excluded.pr_number OR playbook_runs.pr_number IS NULL) \
              AND (playbook_runs.task_id = excluded.task_id OR playbook_runs.task_id = '') \
              AND playbook_runs.failure_class = excluded.failure_class \
             THEN playbook_runs.updated_at \
             WHEN playbook_runs.status = 'dismissed' AND excluded.updated_at <= playbook_runs.updated_at \
             THEN playbook_runs.updated_at \
             ELSE excluded.updated_at \
           END",
    )
    .bind(encoded)
    .execute(conn)
    .await?;
    Ok(())
}

#[derive(Default)]
struct PlaybookLookup {
    pr_to_task: BTreeMap<u64, String>,
    worker_open_task: BTreeMap<String, String>,
    worker_any_task: BTreeMap<String, String>,
    worker_open_pr: BTreeMap<String, u64>,
    worker_any_pr: BTreeMap<String, u64>,
}

impl PlaybookLookup {
    fn resolve(&self, run: &PlaybookRunSnapshot) -> (String, Option<u64>) {
        let mut task_id = run.task_id.trim().to_ascii_uppercase();
        let mut pr_number = run.pr_number.filter(|&n| n > 0);
        if task_id.is_empty()
            && let Some(pr) = pr_number
            && let Some(mapped) = self.pr_to_task.get(&pr)
        {
            task_id.clone_from(mapped);
        }
        if let Some(code) = primary_worker_code(&run.worker) {
            if task_id.is_empty()
                && let Some(mapped) = self
                    .worker_open_task
                    .get(&code)
                    .or_else(|| self.worker_any_task.get(&code))
            {
                task_id.clone_from(mapped);
            }
            if pr_number.is_none() {
                pr_number = self
                    .worker_open_pr
                    .get(&code)
                    .or_else(|| self.worker_any_pr.get(&code))
                    .copied();
                if task_id.is_empty()
                    && let Some(pr) = pr_number
                    && let Some(mapped) = self.pr_to_task.get(&pr)
                {
                    task_id.clone_from(mapped);
                }
            }
        }
        (task_id, pr_number)
    }
}

async fn load_playbook_lookup(conn: &mut SqliteConnection) -> Result<PlaybookLookup, AppError> {
    let mut lookup = PlaybookLookup::default();
    let task_rows = sqlx::query("SELECT id, title, who, state FROM tracker_tasks ORDER BY id ASC")
        .fetch_all(&mut *conn)
        .await?;
    for row in task_rows {
        let id = row.get::<String, _>("id").trim().to_ascii_uppercase();
        if id.is_empty() {
            continue;
        }
        let title: String = row.get("title");
        let who: String = row.get("who");
        let state: String = row.get("state");
        let open = !is_terminal_task_state(&state);
        for tok in worker_code_tokens(&who)
            .into_iter()
            .chain(worker_code_tokens(&title))
        {
            if open {
                lookup
                    .worker_open_task
                    .entry(tok.clone())
                    .or_insert_with(|| id.clone());
            }
            lookup
                .worker_any_task
                .entry(tok)
                .or_insert_with(|| id.clone());
        }
    }
    let pr_rows =
        sqlx::query("SELECT n, task, title, state, branch FROM tracker_prs ORDER BY n DESC")
            .fetch_all(&mut *conn)
            .await?;
    for row in pr_rows {
        let Ok(pr_num) = u64::try_from(row.get::<i64, _>("n")) else {
            continue;
        };
        if pr_num == 0 {
            continue;
        }
        let task = row.get::<String, _>("task").trim().to_ascii_uppercase();
        let title: String = row.get("title");
        let state: String = row.get("state");
        let branch: String = row.get("branch");
        if !task.is_empty() {
            lookup.pr_to_task.entry(pr_num).or_insert(task);
        }
        let open = state.eq_ignore_ascii_case("open");
        for tok in worker_code_tokens(&branch)
            .into_iter()
            .chain(worker_code_tokens(&title))
        {
            if open {
                lookup.worker_open_pr.entry(tok.clone()).or_insert(pr_num);
            }
            lookup.worker_any_pr.entry(tok).or_insert(pr_num);
        }
    }
    Ok(lookup)
}

fn is_worker_code(tok: &str) -> bool {
    tok.len() >= 3
        && tok.as_bytes()[0].is_ascii_alphabetic()
        && tok.bytes().any(|b| b.is_ascii_digit())
        && tok
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
        && !is_valid_work_id(tok)
}

fn primary_worker_code(worker: &str) -> Option<String> {
    worker
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_')
        .find(|tok| is_worker_code(tok))
        .map(str::to_ascii_uppercase)
}

fn worker_code_tokens(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for raw in text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_') {
        if is_worker_code(raw) {
            out.push(raw.to_ascii_uppercase());
        }
        if raw.contains(['-', '_']) {
            for part in raw.split(['-', '_']) {
                if is_worker_code(part) {
                    out.push(part.to_ascii_uppercase());
                }
            }
        }
    }
    out
}

/// Replace active `held`/`queued` stack slots with a replayed snapshot in O(1) SQL statements,
/// resolving missing `task_id` values from open `tracker_tasks` / `tracker_prs`.
pub(super) async fn seed_stack_slots(
    conn: &mut SqliteConnection,
    entries: &[StackSlotEntry],
    now_secs: i64,
) -> Result<Value, AppError> {
    let worker_to_task = load_worker_task_map(conn).await?;
    sqlx::query("DELETE FROM stack_slots WHERE status IN ('held', 'queued')")
        .execute(&mut *conn)
        .await?;
    if !entries.is_empty() {
        let encoded = serde_json::to_string(
            &entries
                .iter()
                .map(|e| {
                    let status = match e.status {
                        StackSlotState::Held => "held",
                        StackSlotState::Queued => "queued",
                        _ => "released",
                    };
                    // Prefer authoritative DB task ownership (`tracker_tasks.who`) over prose parsing.
                    let resolved_task = worker_to_task
                        .get(&e.worker.to_ascii_uppercase())
                        .cloned()
                        .unwrap_or_else(|| e.task_id.clone());
                    json!({
                        "host": e.host,
                        "worker": e.worker,
                        "task_id": resolved_task,
                        "priority": e.priority.as_str(),
                        "status": status,
                        "requested_at": e.requested_at,
                        "granted_at": if status == "held" { Some(e.requested_at) } else { None }
                    })
                })
                .collect::<Vec<_>>(),
        )?;
        sqlx::query(
            "INSERT INTO stack_slots \
             (host, worker, task_id, priority, status, requested_at, granted_at, updated_at) \
             SELECT json_extract(j.value, '$.host'), json_extract(j.value, '$.worker'), \
                    COALESCE(json_extract(j.value, '$.task_id'), ''), \
                    json_extract(j.value, '$.priority'), json_extract(j.value, '$.status'), \
                    CAST(json_extract(j.value, '$.requested_at') AS INTEGER), \
                    json_extract(j.value, '$.granted_at'), ? \
             FROM json_each(?) AS j \
             WHERE true \
             ON CONFLICT(host, worker) DO UPDATE SET \
               task_id = excluded.task_id, priority = excluded.priority, status = excluded.status, \
               requested_at = excluded.requested_at, granted_at = excluded.granted_at, \
               updated_at = excluded.updated_at",
        )
        .bind(now_secs)
        .bind(encoded)
        .execute(&mut *conn)
        .await?;
    }
    let slots = list_stack_slots_for_host(conn, None).await?;
    Ok(json!({ "seeded": entries.len(), "slots": slots }))
}

async fn load_worker_task_map(
    conn: &mut SqliteConnection,
) -> Result<BTreeMap<String, String>, AppError> {
    let rows = sqlx::query(
        "SELECT id, who FROM tracker_tasks \
         WHERE state NOT IN ('live', 'done', 'merged', 'dropped', 'parked')",
    )
    .fetch_all(&mut *conn)
    .await?;
    let mut map = BTreeMap::new();
    for row in rows {
        let id: String = row.get("id");
        let who: String = row.get("who");
        for tok in who.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '-')) {
            if tok.len() >= 4
                && tok.as_bytes()[0].is_ascii_uppercase()
                && tok.bytes().any(|b| b.is_ascii_digit())
            {
                map.entry(tok.to_ascii_uppercase())
                    .or_insert_with(|| id.clone());
            }
        }
    }
    Ok(map)
}

/// Load active or recently failed playbook runs from `playbook_runs` in 1 query,
/// preferring the authoritative GitHub `headRefOid` from `tracker_prs.head_sha`.
pub(super) async fn load_active_playbook_runs(
    conn: &mut SqliteConnection,
) -> Result<Vec<PlaybookRunSnapshot>, AppError> {
    let rows = sqlx::query(
        "SELECT r.run_id, r.host, r.playbook, r.worker, r.task_id, r.pr_number, r.status, \
                r.current_step, \
                CASE WHEN COALESCE(p.head_sha, '') != '' THEN p.head_sha ELSE r.head_sha END AS head_sha, \
                r.provider, r.model, r.waiting_question, r.failure_class, r.evidence_path \
         FROM playbook_runs r \
         LEFT JOIN tracker_prs p ON p.n = r.pr_number AND p.state = 'open' \
         WHERE r.status IN ('running', 'waiting', 'failed') \
         ORDER BY r.updated_at DESC",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| PlaybookRunSnapshot {
            run_id: row.get("run_id"),
            host: row.get("host"),
            playbook: row.get("playbook"),
            worker: row.get("worker"),
            task_id: row.get("task_id"),
            pr_number: row
                .get::<Option<i64>, _>("pr_number")
                .and_then(|n| u64::try_from(n).ok()),
            status: row.get("status"),
            current_step: row.get("current_step"),
            head_sha: row.get("head_sha"),
            provider: row.get("provider"),
            model: row.get("model"),
            waiting_question: row.get("waiting_question"),
            failure_class: row.get("failure_class"),
            evidence_path: row.get("evidence_path"),
        })
        .collect())
}

/// Launch retry parameters saved alongside `pending_launches` so Coord retries `launch-worker` itself.
pub(super) struct LaunchRetrySpec {
    pub(super) worker_label: String,
    pub(super) title: String,
    pub(super) class_name: String,
    pub(super) account: String,
    pub(super) thinking: String,
    pub(super) preferred_host: String,
}

/// Save or update retry metadata for a queued launch.
pub(super) async fn save_launch_retry_spec(
    conn: &mut SqliteConnection,
    spec: &LaunchRetrySpec,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO launch_retry_specs \
         (worker_label, title, class_name, account, thinking, preferred_host, attempts, last_attempt_at, last_error) \
         VALUES (?, ?, ?, ?, ?, ?, 0, NULL, '') \
         ON CONFLICT(worker_label) DO UPDATE SET \
           title = excluded.title, class_name = excluded.class_name, \
           account = excluded.account, thinking = excluded.thinking, \
           preferred_host = excluded.preferred_host",
    )
    .bind(spec.worker_label.trim())
    .bind(spec.title.trim())
    .bind(spec.class_name.trim())
    .bind(spec.account.trim())
    .bind(spec.thinking.trim())
    .bind(spec.preferred_host.trim())
    .execute(conn)
    .await?;
    Ok(())
}

/// One queued launch joined with its retry parameters.
pub(super) struct RetryableLaunch {
    pub(super) worker_label: String,
    pub(super) task_id: String,
    pub(super) brief_path: String,
    pub(super) title: String,
    pub(super) class_name: String,
    pub(super) account: String,
    pub(super) thinking: String,
    pub(super) preferred_host: String,
}

/// Load all currently `queued` launches that have retry metadata in 1 SQL join.
pub(super) async fn load_retryable_launches(
    conn: &mut SqliteConnection,
) -> Result<Vec<RetryableLaunch>, AppError> {
    let rows = sqlx::query(
        "SELECT p.worker_label, p.task_id, p.brief_path, \
                s.title, s.class_name, s.account, s.thinking, s.preferred_host \
         FROM pending_launches p \
         JOIN launch_retry_specs s ON s.worker_label = p.worker_label \
         WHERE p.status = 'queued' \
         ORDER BY p.queued_at ASC",
    )
    .fetch_all(conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| RetryableLaunch {
            worker_label: row.get("worker_label"),
            task_id: row.get("task_id"),
            brief_path: row.get("brief_path"),
            title: row.get("title"),
            class_name: row.get("class_name"),
            account: row.get("account"),
            thinking: row.get("thinking"),
            preferred_host: row.get("preferred_host"),
        })
        .collect())
}

/// Record the outcome of one `launch-worker` retry attempt.
pub(super) async fn record_launch_attempt(
    conn: &mut SqliteConnection,
    worker_label: &str,
    now_secs: i64,
    last_error: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE launch_retry_specs \
         SET attempts = attempts + 1, last_attempt_at = ?, last_error = ? \
         WHERE worker_label = ?",
    )
    .bind(now_secs)
    .bind(last_error)
    .bind(worker_label.trim())
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db;
    use tempfile::tempdir;

    fn sample_run(run_id: &str, worker: &str, status: &str, step: &str) -> PlaybookRunSnapshot {
        PlaybookRunSnapshot {
            run_id: run_id.to_owned(),
            host: "pat-dev-ts".to_owned(),
            playbook: "rsh-pr".to_owned(),
            worker: worker.to_owned(),
            task_id: String::new(),
            pr_number: None,
            status: status.to_owned(),
            current_step: step.to_owned(),
            head_sha: String::new(),
            provider: "codex-m".to_owned(),
            model: "gpt-5".to_owned(),
            waiting_question: String::new(),
            failure_class: "ci_failed".to_owned(),
            evidence_path: "/tmp/run.json".to_owned(),
        }
    }

    #[tokio::test]
    async fn upsert_playbook_runs_preserves_updated_at_and_resolves_worker_targets() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("coord.sqlite");
        let db_str = db_path.to_str().expect("db utf8");
        let sync = crate::administer(
            db_str,
            &json!({
                "kind": "sync_workboard",
                "project": "royalsilkholidays/rsh-erp",
                "attempt_at": 1_797_400_000_000_i64,
                "completed_at": 1_797_400_000_000_i64,
                "tasks": [{
                    "id": "W1501",
                    "title": "Translate languages",
                    "who": "WTRLANG1 backend",
                    "state": "live",
                    "touched": "2026-12-17T08:00:00Z"
                }],
                "prs": [{
                    "n": 3025,
                    "task": "W1501",
                    "title": "Translate languages",
                    "branch": "feat/wtrlang1-i18n",
                    "state": "merged",
                    "live": "0.26.4"
                }]
            })
            .to_string(),
        )
        .await;
        assert!(sync.succeeded(), "{}", sync.json());

        let mut conn = db::open_writer(db_str).await.expect("open writer");
        let base_ts = 1_797_400_000_i64;
        let unchanged = vec![ObservedPlaybookRun {
            snapshot: sample_run("run_trlang1", "WTRLANG1", "failed", "ci"),
            updated_at: None,
        }];
        upsert_playbook_runs(&mut conn, &unchanged, base_ts)
            .await
            .expect("first upsert");
        // Repeated upserts 60s and 1h later must NOT overwrite `updated_at` with `now_secs`.
        upsert_playbook_runs(&mut conn, &unchanged, base_ts + 60)
            .await
            .expect("second upsert");
        upsert_playbook_runs(&mut conn, &unchanged, base_ts + 3_600)
            .await
            .expect("third upsert");

        let row = sqlx::query(
            "SELECT task_id, pr_number, updated_at FROM playbook_runs WHERE run_id = 'run_trlang1'",
        )
        .fetch_one(&mut conn)
        .await
        .expect("select row");
        assert_eq!(row.get::<String, _>("task_id"), "W1501");
        assert_eq!(row.get::<Option<i64>, _>("pr_number"), Some(3025));
        assert_eq!(row.get::<i64, _>("updated_at"), base_ts);

        // Passing a real source timestamp heals even an older/newer stored timestamp.
        let real_ts = base_ts - 7_200;
        let with_real = vec![ObservedPlaybookRun {
            snapshot: sample_run("run_trlang1", "WTRLANG1", "failed", "ci"),
            updated_at: Some(real_ts),
        }];
        upsert_playbook_runs(&mut conn, &with_real, base_ts + 7_200)
            .await
            .expect("upsert with real ts");
        let healed_ts: i64 =
            sqlx::query_scalar("SELECT updated_at FROM playbook_runs WHERE run_id = 'run_trlang1'")
                .fetch_one(&mut conn)
                .await
                .expect("select healed ts");
        assert_eq!(healed_ts, real_ts);

        // An actual state change on a run without source timestamp advances `updated_at`.
        let transitioned = vec![ObservedPlaybookRun {
            snapshot: sample_run("run_trlang1", "WTRLANG1", "running", "implement"),
            updated_at: None,
        }];
        upsert_playbook_runs(&mut conn, &transitioned, base_ts + 9_000)
            .await
            .expect("upsert state transition");
        let next_ts: i64 =
            sqlx::query_scalar("SELECT updated_at FROM playbook_runs WHERE run_id = 'run_trlang1'")
                .fetch_one(&mut conn)
                .await
                .expect("select transitioned ts");
        assert_eq!(next_ts, base_ts + 9_000);
    }

    #[tokio::test]
    async fn dismiss_playbook_run_survives_same_timestamp_upsert_and_reactivates_on_newer_ts() {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("coord.sqlite");
        let db_str = db_path.to_str().expect("db utf8");

        let mut conn = db::open_writer(db_str).await.expect("open writer");
        let failed_at = 1_797_400_000_i64;
        let run = vec![ObservedPlaybookRun {
            snapshot: sample_run("run_f32520", "WARCH1d", "failed", "ci"),
            updated_at: Some(failed_at),
        }];
        upsert_playbook_runs(&mut conn, &run, failed_at + 60)
            .await
            .expect("initial upsert");
        drop(conn);

        let reply = dismiss_playbook_run(db_str, "run_f32520", failed_at + 3_600).await;
        assert!(reply.succeeded(), "{}", reply.json());
        let parsed: Value = serde_json::from_str(reply.json()).expect("valid json");
        assert_eq!(parsed["run_id"], "run_f32520");
        assert_eq!(parsed["status"], "dismissed");
        assert_eq!(parsed["dismissed_at"], failed_at + 3_600);

        // Re-observing the same unchanged failed JSON (same or older timestamp) keeps 'dismissed'.
        let mut conn = db::open_writer(db_str).await.expect("open writer");
        upsert_playbook_runs(&mut conn, &run, failed_at + 7_200)
            .await
            .expect("same-ts upsert");
        let row = sqlx::query("SELECT status, updated_at FROM playbook_runs WHERE run_id = ?")
            .bind("run_f32520")
            .fetch_one(&mut conn)
            .await
            .expect("select dismissed row");
        assert_eq!(row.get::<String, _>("status"), "dismissed");
        assert_eq!(row.get::<i64, _>("updated_at"), failed_at);

        // Re-observing without a real timestamp also preserves 'dismissed' when unchanged.
        let no_ts_run = vec![ObservedPlaybookRun {
            snapshot: sample_run("run_f32520", "WARCH1d", "failed", "ci"),
            updated_at: None,
        }];
        upsert_playbook_runs(&mut conn, &no_ts_run, failed_at + 9_000)
            .await
            .expect("no-ts unchanged upsert");
        let row = sqlx::query("SELECT status, updated_at FROM playbook_runs WHERE run_id = ?")
            .bind("run_f32520")
            .fetch_one(&mut conn)
            .await
            .expect("select dismissed row after no-ts poll");
        assert_eq!(row.get::<String, _>("status"), "dismissed");
        assert_eq!(row.get::<i64, _>("updated_at"), failed_at);

        // A strictly newer timestamp from a real retry re-activates the run.
        let retried_at = failed_at + 10_000;
        let retried = vec![ObservedPlaybookRun {
            snapshot: sample_run("run_f32520", "WARCH1d", "failed", "verify"),
            updated_at: Some(retried_at),
        }];
        upsert_playbook_runs(&mut conn, &retried, retried_at + 60)
            .await
            .expect("newer-ts upsert");
        let row = sqlx::query(
            "SELECT status, current_step, updated_at FROM playbook_runs WHERE run_id = ?",
        )
        .bind("run_f32520")
        .fetch_one(&mut conn)
        .await
        .expect("select reactivated row");
        assert_eq!(row.get::<String, _>("status"), "failed");
        assert_eq!(row.get::<String, _>("current_step"), "verify");
        assert_eq!(row.get::<i64, _>("updated_at"), retried_at);
    }
}
