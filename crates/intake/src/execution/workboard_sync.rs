use std::collections::BTreeMap;

use coord_domain::{DraftStatus, StoredPrSnapshot, StoredTaskSnapshot};

use super::{AppError, SqliteConnection, Value, json};

const DEFAULT_OPEN_PR_LIMIT: i64 = 500;
const MAX_PROJECT_LEN: usize = 128;

const fn default_open_pr_limit() -> i64 {
    DEFAULT_OPEN_PR_LIMIT
}

/// Batch payload for syncing workboard PRs and tasks into `coord.sqlite`.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct WorkboardSyncBatch {
    pub(super) project: String,
    pub(super) attempt_at: i64,
    pub(super) completed_at: i64,
    #[serde(default = "default_open_pr_limit")]
    pub(super) open_pr_limit: i64,
    #[serde(default)]
    pub(super) prs: Vec<PrSyncRow>,
    #[serde(default)]
    pub(super) tasks: Vec<TaskSyncRow>,
}

/// One pull request row in a workboard sync batch.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct PrSyncRow {
    pub(super) n: i64,
    #[serde(default)]
    pub(super) task: String,
    #[serde(default)]
    pub(super) title: String,
    pub(super) state: String,
    #[serde(default)]
    pub(super) draft: bool,
    #[serde(default)]
    pub(super) merge_state: String,
    #[serde(default)]
    pub(super) checks: String,
    #[serde(default)]
    pub(super) branch: String,
    #[serde(default)]
    pub(super) base: String,
    #[serde(default)]
    pub(super) pushed: String,
    #[serde(default)]
    pub(super) head_sha: String,
    #[serde(default)]
    pub(super) merged_sha: String,
    #[serde(default)]
    pub(super) merged_at: String,
    #[serde(default)]
    pub(super) live: String,
}

/// One task row in a workboard sync batch.
#[derive(Debug, serde::Deserialize, serde::Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct TaskSyncRow {
    pub(super) id: String,
    pub(super) title: String,
    #[serde(default)]
    pub(super) lane: String,
    #[serde(default)]
    pub(super) who: String,
    #[serde(default)]
    pub(super) next: String,
    #[serde(default)]
    pub(super) waits: String,
    pub(super) state: String,
    #[serde(default)]
    pub(super) eta: String,
    #[serde(default)]
    pub(super) created: String,
    #[serde(default)]
    pub(super) touched: String,
}

/// Input for marking a set of merged PRs as deployed live at a commit SHA.
#[derive(Debug, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct DeployMarkInput {
    pub(super) project: String,
    pub(super) sha: String,
    pub(super) pr_numbers: Vec<i64>,
    #[serde(default)]
    pub(super) at_iso: String,
}

#[derive(serde::Serialize)]
struct PrBatchPayload<'a> {
    n: i64,
    task: &'a str,
    title: &'a str,
    state: &'a str,
    draft: i64,
    merge_state: &'a str,
    checks: &'a str,
    branch: &'a str,
    base: &'a str,
    pushed: &'a str,
    head_sha: &'a str,
    merged_sha: &'a str,
    merged_at: &'a str,
    live: &'a str,
}

#[derive(sqlx::FromRow)]
struct StoredTaskRow {
    id: String,
    title: String,
    lane: String,
    who: String,
    next: String,
    waits: String,
    state: String,
    eta: String,
    created: String,
    touched: String,
}

#[derive(sqlx::FromRow)]
struct StoredPrRow {
    n: i64,
    task: String,
    title: String,
    state: String,
    draft: i64,
    merge_state: String,
    checks: String,
    branch: String,
    base: String,
    pushed: String,
    head_sha: String,
    merged_sha: String,
    merged_at: String,
    live: String,
}

fn validate_project(raw: &str) -> Result<&str, AppError> {
    let project = raw.trim();
    if project.is_empty() || project.len() > MAX_PROJECT_LEN {
        return Err(AppError::Invalid("invalid project name".into()));
    }
    Ok(project)
}

fn normalize_project(raw: String) -> Result<String, AppError> {
    let trimmed = validate_project(&raw)?;
    if trimmed.len() == raw.len() {
        Ok(raw)
    } else {
        Ok(trimmed.to_owned())
    }
}

fn validate_hex_sha(raw: &str) -> Result<String, AppError> {
    let sha = raw.trim();
    if !(7..=64).contains(&sha.len()) || !sha.as_bytes().iter().all(u8::is_ascii_hexdigit) {
        return Err(AppError::Invalid("invalid deploy commit sha".into()));
    }
    Ok(sha.to_ascii_lowercase())
}

fn count_open_and_validate(batch: &WorkboardSyncBatch) -> Result<i64, AppError> {
    if batch.attempt_at < 1 || batch.completed_at < 1 {
        return Err(AppError::Invalid("invalid sync timestamps".into()));
    }
    if batch.open_pr_limit < 1 {
        return Err(AppError::Invalid("open_pr_limit must be positive".into()));
    }
    let mut open_count: i64 = 0;
    for pr in &batch.prs {
        if pr.n < 1 || pr.state.trim().is_empty() {
            return Err(AppError::Invalid("invalid PR row in sync batch".into()));
        }
        if pr.state.eq_ignore_ascii_case("open") {
            open_count = open_count.saturating_add(1);
        }
    }
    for task in &batch.tasks {
        if task.id.trim().is_empty() || task.state.trim().is_empty() {
            return Err(AppError::Invalid("invalid task row in sync batch".into()));
        }
    }
    if open_count >= batch.open_pr_limit {
        return Err(AppError::Invalid(
            "refusing partial sync at open PR limit".into(),
        ));
    }
    Ok(open_count)
}

async fn upsert_prs_batch(
    db: &mut SqliteConnection,
    project: &str,
    prs: &[PrSyncRow],
) -> Result<(), AppError> {
    if prs.is_empty() {
        return Ok(());
    }
    let payload: Vec<PrBatchPayload<'_>> = prs
        .iter()
        .map(|pr| PrBatchPayload {
            n: pr.n,
            task: &pr.task,
            title: &pr.title,
            state: &pr.state,
            draft: i64::from(pr.draft),
            merge_state: &pr.merge_state,
            checks: &pr.checks,
            branch: &pr.branch,
            base: &pr.base,
            pushed: &pr.pushed,
            head_sha: &pr.head_sha,
            merged_sha: &pr.merged_sha,
            merged_at: &pr.merged_at,
            live: &pr.live,
        })
        .collect();
    let encoded = serde_json::to_string(&payload)?;
    sqlx::query(
        "INSERT INTO tracker_prs \
         (project, n, task, title, state, draft, merge_state, checks, branch, base, pushed, head_sha, merged_sha, merged_at, live) \
         SELECT \
             ?, \
             CAST(json_extract(value, '$.n') AS INTEGER), \
             COALESCE(json_extract(value, '$.task'), ''), \
             COALESCE(json_extract(value, '$.title'), ''), \
             json_extract(value, '$.state'), \
             CAST(json_extract(value, '$.draft') AS INTEGER), \
             COALESCE(json_extract(value, '$.merge_state'), ''), \
             COALESCE(json_extract(value, '$.checks'), ''), \
             COALESCE(json_extract(value, '$.branch'), ''), \
             COALESCE(json_extract(value, '$.base'), ''), \
             COALESCE(json_extract(value, '$.pushed'), ''), \
             COALESCE(json_extract(value, '$.head_sha'), ''), \
             COALESCE(json_extract(value, '$.merged_sha'), ''), \
             COALESCE(json_extract(value, '$.merged_at'), ''), \
             COALESCE(json_extract(value, '$.live'), '') \
         FROM json_each(?) \
         WHERE true \
         ON CONFLICT(project, n) DO UPDATE SET \
             task = excluded.task, \
             title = excluded.title, \
             state = excluded.state, \
             draft = excluded.draft, \
             merge_state = excluded.merge_state, \
             checks = excluded.checks, \
             branch = excluded.branch, \
             base = excluded.base, \
             pushed = excluded.pushed, \
             head_sha = CASE WHEN excluded.head_sha != '' THEN excluded.head_sha ELSE tracker_prs.head_sha END, \
             merged_sha = excluded.merged_sha, \
             merged_at = excluded.merged_at, \
             live = CASE WHEN excluded.live != '' THEN excluded.live ELSE tracker_prs.live END",
    )
    .bind(project)
    .bind(encoded)
    .execute(db)
    .await?;
    Ok(())
}

async fn upsert_tasks_batch(
    db: &mut SqliteConnection,
    project: &str,
    tasks: &[TaskSyncRow],
) -> Result<(), AppError> {
    if tasks.is_empty() {
        return Ok(());
    }
    let encoded = serde_json::to_string(tasks)?;
    sqlx::query(
        "INSERT INTO tracker_tasks \
         (project, id, title, lane, who, \"next\", waits, state, eta, created, touched) \
         SELECT \
             ?, \
             json_extract(value, '$.id'), \
             COALESCE(json_extract(value, '$.title'), ''), \
             COALESCE(json_extract(value, '$.lane'), ''), \
             COALESCE(json_extract(value, '$.who'), ''), \
             COALESCE(json_extract(value, '$.next'), ''), \
             COALESCE(json_extract(value, '$.waits'), ''), \
             json_extract(value, '$.state'), \
             COALESCE(json_extract(value, '$.eta'), ''), \
             COALESCE(json_extract(value, '$.created'), ''), \
             COALESCE(json_extract(value, '$.touched'), '') \
         FROM json_each(?) \
         WHERE true \
         ON CONFLICT(project, id) DO UPDATE SET \
             title = excluded.title, \
             lane = excluded.lane, \
             who = excluded.who, \
             \"next\" = excluded.\"next\", \
             waits = excluded.waits, \
             state = excluded.state, \
             eta = excluded.eta, \
             created = CASE WHEN excluded.created != '' THEN excluded.created ELSE tracker_tasks.created END, \
             touched = excluded.touched",
    )
    .bind(project)
    .bind(encoded)
    .execute(db)
    .await?;
    Ok(())
}

/// Sync a full batch of PRs and tasks in O(1) SQL statements and advance `tracker_sync_state`.
pub(super) async fn sync_workboard(
    db: &mut SqliteConnection,
    batch: WorkboardSyncBatch,
) -> Result<Value, AppError> {
    let open_count = count_open_and_validate(&batch)?;
    let project = normalize_project(batch.project)?;
    upsert_prs_batch(&mut *db, &project, &batch.prs).await?;
    upsert_tasks_batch(&mut *db, &project, &batch.tasks).await?;
    sqlx::query(
        "INSERT INTO tracker_sync_state \
         (project, last_success_at, last_attempt_at, last_status, last_error, open_pr_count, updated_at) \
         VALUES (?, ?, ?, 'ok', '', ?, ?) \
         ON CONFLICT(project) DO UPDATE SET \
             last_success_at = excluded.last_success_at, \
             last_attempt_at = excluded.last_attempt_at, \
             last_status = 'ok', \
             last_error = '', \
             open_pr_count = excluded.open_pr_count, \
             updated_at = excluded.updated_at",
    )
    .bind(&project)
    .bind(batch.completed_at)
    .bind(batch.attempt_at)
    .bind(open_count)
    .bind(batch.completed_at)
    .execute(db)
    .await?;
    Ok(json!({
        "synced": true,
        "project": project,
        "prs": batch.prs.len(),
        "tasks": batch.tasks.len(),
        "open_pr_count": open_count,
        "completed_at": batch.completed_at,
    }))
}

/// Mark deployed PRs with a live commit SHA and promote fully deployed merged tasks to `live`.
pub(super) async fn mark_deployed(
    db: &mut SqliteConnection,
    input: DeployMarkInput,
) -> Result<Value, AppError> {
    let project = normalize_project(input.project)?;
    let sha = validate_hex_sha(&input.sha)?;
    if input.pr_numbers.iter().any(|n| *n < 1) {
        return Err(AppError::Invalid("pr_numbers must be positive".into()));
    }
    let pr_json = serde_json::to_string(&input.pr_numbers)?;
    let prs_result = sqlx::query(
        "UPDATE tracker_prs \
         SET live = ? \
         WHERE project = ? \
           AND n IN (SELECT CAST(value AS INTEGER) FROM json_each(?))",
    )
    .bind(&sha)
    .bind(&project)
    .bind(pr_json)
    .execute(&mut *db)
    .await?;
    let at_iso = input.at_iso.trim();
    let tasks_result = sqlx::query(
        "UPDATE tracker_tasks \
         SET state = 'live', \
             \"next\" = '', \
             touched = CASE WHEN ? != '' THEN ? ELSE touched END \
         WHERE project = ? \
           AND state = 'merged' \
           AND EXISTS ( \
               SELECT 1 FROM tracker_prs \
               WHERE tracker_prs.project = tracker_tasks.project \
                 AND tracker_prs.task = tracker_tasks.id \
           ) \
           AND NOT EXISTS ( \
               SELECT 1 FROM tracker_prs \
               WHERE tracker_prs.project = tracker_tasks.project \
                 AND tracker_prs.task = tracker_tasks.id \
                 AND (tracker_prs.state != 'merged' OR tracker_prs.live = '') \
           )",
    )
    .bind(at_iso)
    .bind(at_iso)
    .bind(&project)
    .execute(db)
    .await?;
    Ok(json!({
        "project": project,
        "sha": sha,
        "prs_updated": prs_result.rows_affected(),
        "tasks_marked_live": tasks_result.rows_affected(),
    }))
}

fn pr_row_json(pr: &StoredPrRow) -> Value {
    json!({
        "n": pr.n,
        "task": pr.task,
        "title": pr.title,
        "state": pr.state,
        "draft": pr.draft != 0,
        "merge_state": pr.merge_state,
        "checks": pr.checks,
        "branch": pr.branch,
        "base": pr.base,
        "pushed": pr.pushed,
        "merged_sha": pr.merged_sha,
        "merged_at": pr.merged_at,
        "live": pr.live,
    })
}

/// Load stored task and PR snapshots for a project in 2 queries for pure reconciliation.
pub(super) async fn load_workboard_snapshots(
    db: &mut SqliteConnection,
    project: &str,
) -> Result<(Vec<StoredTaskSnapshot>, Vec<StoredPrSnapshot>), AppError> {
    let project = validate_project(project)?;
    let tasks: Vec<StoredTaskRow> = sqlx::query_as(
        "SELECT id, title, lane, who, \"next\", waits, state, eta, created, touched \
         FROM tracker_tasks \
         WHERE project = ? \
         ORDER BY id",
    )
    .bind(project)
    .fetch_all(&mut *db)
    .await?;
    let prs: Vec<StoredPrRow> = sqlx::query_as(
        "SELECT n, task, title, state, draft, merge_state, checks, branch, base, pushed, head_sha, merged_sha, merged_at, live \
         FROM tracker_prs \
         WHERE project = ? \
         ORDER BY n",
    )
    .bind(project)
    .fetch_all(db)
    .await?;
    let task_snapshots = tasks
        .into_iter()
        .map(|row| StoredTaskSnapshot {
            id: row.id,
            title: row.title,
            lane: row.lane,
            who: row.who,
            next: row.next,
            waits: row.waits,
            state: row.state,
            eta: row.eta,
            created: row.created,
            touched: row.touched,
        })
        .collect();
    let pr_snapshots = prs
        .into_iter()
        .map(|row| StoredPrSnapshot {
            n: row.n,
            task: row.task,
            title: row.title,
            state: row.state,
            draft: DraftStatus::from_sqlite_int(row.draft),
            merge_state: row.merge_state,
            checks: row.checks,
            branch: row.branch,
            base: row.base,
            pushed: row.pushed,
            head_sha: row.head_sha,
            merged_sha: row.merged_sha,
            merged_at: row.merged_at,
            live: row.live,
        })
        .collect();
    Ok((task_snapshots, pr_snapshots))
}

#[derive(sqlx::FromRow)]
struct MergedCandidateRow {
    n: i64,
    merged_sha: String,
}

/// Load merged PRs not yet marked live for concurrent deploy comparison outside `SQLite`.
pub(super) async fn load_unpromoted_merged_prs(
    db: &mut SqliteConnection,
    project: &str,
) -> Result<Vec<(i64, String)>, AppError> {
    let project = validate_project(project)?;
    let rows: Vec<MergedCandidateRow> = sqlx::query_as(
        "SELECT n, merged_sha \
         FROM tracker_prs \
         WHERE project = ? AND state = 'merged' AND live = '' AND merged_sha != '' \
         ORDER BY n",
    )
    .bind(project)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| (row.n, row.merged_sha))
        .collect())
}

/// Load all tasks and PRs for a project in 2 queries and join PRs onto tasks in memory.
pub(super) async fn load_workboard(
    db: &mut SqliteConnection,
    project: &str,
) -> Result<Value, AppError> {
    let project = validate_project(project)?;
    let tasks: Vec<StoredTaskRow> = sqlx::query_as(
        "SELECT id, title, lane, who, \"next\", waits, state, eta, created, touched \
         FROM tracker_tasks \
         WHERE project = ? \
         ORDER BY touched DESC, id",
    )
    .bind(project)
    .fetch_all(&mut *db)
    .await?;
    let prs: Vec<StoredPrRow> = sqlx::query_as(
        "SELECT n, task, title, state, draft, merge_state, checks, branch, base, pushed, head_sha, merged_sha, merged_at, live \
         FROM tracker_prs \
         WHERE project = ? \
         ORDER BY n",
    )
    .bind(project)
    .fetch_all(db)
    .await?;
    let mut prs_by_task: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for pr in prs {
        if pr.task.is_empty() {
            continue;
        }
        let row = pr_row_json(&pr);
        prs_by_task.entry(pr.task).or_default().push(row);
    }
    let joined: Vec<Value> = tasks
        .into_iter()
        .map(|task| {
            let task_prs = prs_by_task.remove(&task.id).unwrap_or_default();
            json!({
                "id": task.id,
                "title": task.title,
                "lane": task.lane,
                "who": task.who,
                "next": task.next,
                "waits": task.waits,
                "state": task.state,
                "eta": task.eta,
                "created": task.created,
                "touched": task.touched,
                "prs": task_prs,
            })
        })
        .collect();
    Ok(json!({
        "project": project,
        "tasks": joined,
    }))
}

/// Optional field updates for a single tracker task (`coord <db> work set`).
#[derive(Debug, Default)]
pub(super) struct TaskPatch {
    pub(super) title: Option<String>,
    pub(super) lane: Option<String>,
    pub(super) who: Option<String>,
    pub(super) next: Option<String>,
    pub(super) waits: Option<String>,
    pub(super) state: Option<String>,
    pub(super) eta: Option<String>,
}

/// Insert or replace one tracker task natively in `coord.sqlite`.
pub(super) async fn create_single_task(
    db: &mut SqliteConnection,
    project: &str,
    row: &TaskSyncRow,
) -> Result<Value, AppError> {
    if row.id.trim().is_empty() || row.title.trim().is_empty() {
        return Err(AppError::Invalid(
            "task id and title must not be empty".into(),
        ));
    }
    sqlx::query(
        "INSERT INTO tracker_tasks (project, id, title, lane, who, next, waits, state, eta, created, touched) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
         ON CONFLICT(project, id) DO UPDATE SET \
           title = excluded.title, lane = excluded.lane, who = excluded.who, \
           next = excluded.next, waits = excluded.waits, state = excluded.state, \
           eta = excluded.eta, touched = excluded.touched",
    )
    .bind(project)
    .bind(row.id.trim())
    .bind(row.title.trim())
    .bind(row.lane.trim())
    .bind(row.who.trim())
    .bind(row.next.trim())
    .bind(row.waits.trim())
    .bind(row.state.trim())
    .bind(row.eta.trim())
    .bind(row.created.trim())
    .bind(row.touched.trim())
    .execute(db)
    .await?;
    Ok(
        json!({ "project": project, "id": row.id.trim(), "state": row.state.trim(), "touched": row.touched.trim() }),
    )
}

/// Patch selected fields on an existing tracker task and advance `touched` in 1 SQL statement.
pub(super) async fn patch_single_task(
    db: &mut SqliteConnection,
    project: &str,
    task_id: &str,
    patch: &TaskPatch,
    touched_iso: &str,
) -> Result<Value, AppError> {
    let res = sqlx::query(
        "UPDATE tracker_tasks \
         SET title = COALESCE(?, title), \
             lane = COALESCE(?, lane), \
             who = COALESCE(?, who), \
             next = COALESCE(?, next), \
             waits = COALESCE(?, waits), \
             state = COALESCE(?, state), \
             eta = COALESCE(?, eta), \
             touched = ? \
         WHERE project = ? AND id = ?",
    )
    .bind(patch.title.as_deref())
    .bind(patch.lane.as_deref())
    .bind(patch.who.as_deref())
    .bind(patch.next.as_deref())
    .bind(patch.waits.as_deref())
    .bind(patch.state.as_deref())
    .bind(patch.eta.as_deref())
    .bind(touched_iso)
    .bind(project)
    .bind(task_id.trim())
    .execute(db)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!(
            "task not found: {}",
            task_id.trim()
        )));
    }
    Ok(json!({ "project": project, "id": task_id.trim(), "touched": touched_iso }))
}

/// Update `tracker_tasks.touched` when a note is appended to a task.
pub(super) async fn touch_task(
    db: &mut SqliteConnection,
    project: &str,
    task_id: &str,
    touched_iso: &str,
) -> Result<u64, AppError> {
    let res = sqlx::query("UPDATE tracker_tasks SET touched = ? WHERE project = ? AND id = ?")
        .bind(touched_iso)
        .bind(project)
        .bind(task_id.trim())
        .execute(db)
        .await?;
    Ok(res.rows_affected())
}

/// Filter mode when listing tasks via `coord <db> work ls`.
#[derive(Clone, Copy)]
pub(super) enum TaskListFilter<'a> {
    Open,
    All,
    State(&'a str),
}

/// List tasks from `tracker_tasks` in 1 query.
pub(super) async fn list_tasks(
    db: &mut SqliteConnection,
    project: &str,
    filter: TaskListFilter<'_>,
) -> Result<Value, AppError> {
    let rows: Vec<StoredTaskRow> = match filter {
        TaskListFilter::Open => {
            sqlx::query_as(
                "SELECT id, title, lane, who, next, waits, state, eta, created, touched \
                 FROM tracker_tasks \
                 WHERE project = ? AND state NOT IN ('live', 'done', 'merged', 'dropped', 'parked') \
                 ORDER BY touched DESC, id",
            )
            .bind(project)
            .fetch_all(db)
            .await?
        }
        TaskListFilter::All => {
            sqlx::query_as(
                "SELECT id, title, lane, who, next, waits, state, eta, created, touched \
                 FROM tracker_tasks WHERE project = ? ORDER BY touched DESC, id",
            )
            .bind(project)
            .fetch_all(db)
            .await?
        }
        TaskListFilter::State(state) => {
            sqlx::query_as(
                "SELECT id, title, lane, who, next, waits, state, eta, created, touched \
                 FROM tracker_tasks WHERE project = ? AND state = ? ORDER BY touched DESC, id",
            )
            .bind(project)
            .bind(state)
            .fetch_all(db)
            .await?
        }
    };
    let tasks: Vec<Value> = rows
        .into_iter()
        .map(|t| {
            json!({
                "id": t.id, "title": t.title, "lane": t.lane, "who": t.who,
                "next": t.next, "waits": t.waits, "state": t.state,
                "eta": t.eta, "touched": t.touched
            })
        })
        .collect();
    Ok(json!({ "project": project, "count": tasks.len(), "tasks": tasks }))
}

/// Point tracked PR `n` at `task_id` and return the task it was on before; `None` when the
/// PR is not tracked. Sync keeps a PR's task once set, so this re-parents it for good.
pub(super) async fn reassign_pr(
    db: &mut SqliteConnection,
    project: &str,
    n: i64,
    task_id: &str,
) -> Result<Option<String>, AppError> {
    let previous: Option<String> =
        sqlx::query_scalar("SELECT task FROM tracker_prs WHERE project = ? AND n = ?")
            .bind(project)
            .bind(n)
            .fetch_optional(&mut *db)
            .await?;
    if previous.is_some() {
        sqlx::query("UPDATE tracker_prs SET task = ? WHERE project = ? AND n = ?")
            .bind(task_id.trim())
            .bind(project)
            .bind(n)
            .execute(db)
            .await?;
    }
    Ok(previous)
}
