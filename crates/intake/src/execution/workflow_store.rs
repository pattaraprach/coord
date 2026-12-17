//! Single-owner batch SQL store for `stack_slots`, `playbook_runs`, and `launch_retry_specs`.
//!
//! All multi-row reads/writes use O(1) set-based `json_each(?)` SQL (zero N+1 queries).

use std::collections::BTreeMap;

use coord_domain::{
    PlaybookRunSnapshot, StackPriority, StackSlotEntry, StackSlotState, pick_next_stack_grant,
};
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection};

use crate::error::AppError;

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

/// Batch-upsert observed Paseo `rsh-pr` playbook runs into `playbook_runs` in 1 SQL statement.
pub(super) async fn upsert_playbook_runs(
    conn: &mut SqliteConnection,
    runs: &[PlaybookRunSnapshot],
    now_secs: i64,
) -> Result<usize, AppError> {
    if runs.is_empty() {
        return Ok(0);
    }
    let encoded = serde_json::to_string(
        &runs
            .iter()
            .map(|r| {
                json!({
                    "run_id": r.run_id,
                    "host": r.host,
                    "playbook": r.playbook,
                    "worker": r.worker,
                    "task_id": r.task_id,
                    "pr_number": r.pr_number,
                    "status": r.status,
                    "current_step": r.current_step,
                    "head_sha": r.head_sha,
                    "provider": r.provider,
                    "model": r.model,
                    "waiting_question": r.waiting_question,
                    "failure_class": r.failure_class,
                    "evidence_path": r.evidence_path
                })
            })
            .collect::<Vec<_>>(),
    )?;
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
                COALESCE(json_extract(j.value, '$.failure_class'), ''), COALESCE(json_extract(j.value, '$.evidence_path'), ''), ? \
         FROM json_each(?) AS j \
         WHERE true \
         ON CONFLICT(run_id) DO UPDATE SET \
           host = excluded.host, status = excluded.status, current_step = excluded.current_step, \
           head_sha = excluded.head_sha, provider = excluded.provider, model = excluded.model, \
           waiting_question = excluded.waiting_question, failure_class = excluded.failure_class, \
           evidence_path = excluded.evidence_path, updated_at = excluded.updated_at",
    )
    .bind(now_secs)
    .bind(encoded)
    .execute(conn)
    .await?;
    Ok(runs.len())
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
