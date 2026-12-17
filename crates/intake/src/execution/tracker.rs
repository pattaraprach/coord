use super::{AppError, SqliteConnection, Value, json};
use coord_domain::{FreshnessPolicy, FreshnessReport, SyncRecord, SyncStatus, evaluate_sync_state};

#[derive(serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum SyncOutcome {
    Ok,
    Failed,
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SyncInput {
    pub(super) project: String,
    pub(super) outcome: SyncOutcome,
    pub(super) attempt_at: i64,
    pub(super) completed_at: Option<i64>,
    pub(super) open_pr_count: Option<i64>,
    pub(super) error: Option<String>,
}

#[derive(sqlx::FromRow)]
struct SyncRow {
    project: String,
    last_success_at: Option<i64>,
    last_attempt_at: i64,
    last_status: String,
    last_error: String,
}

pub(super) async fn record_sync(
    db: &mut SqliteConnection,
    input: SyncInput,
) -> Result<Value, AppError> {
    let project = input.project.trim();
    if project.is_empty() || project.len() > 128 || input.attempt_at < 1 {
        return Err(AppError::Invalid("invalid sync state input".into()));
    }
    let updated_at = input.completed_at.unwrap_or(input.attempt_at);
    if updated_at < 1 {
        return Err(AppError::Invalid("invalid sync timestamp".into()));
    }
    match input.outcome {
        SyncOutcome::Ok => {
            let count = input.open_pr_count.unwrap_or(0);
            if count < 0 {
                return Err(AppError::Invalid("open_pr_count cannot be negative".into()));
            }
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
            .bind(project)
            .bind(updated_at)
            .bind(input.attempt_at)
            .bind(count)
            .bind(updated_at)
            .execute(db)
            .await?;
        }
        SyncOutcome::Failed => {
            let error: String = input
                .error
                .as_deref()
                .map(str::trim)
                .filter(|text| !text.is_empty())
                .unwrap_or("sync failed")
                .chars()
                .take(200)
                .collect();
            sqlx::query(
                "INSERT INTO tracker_sync_state \
                 (project, last_success_at, last_attempt_at, last_status, last_error, open_pr_count, updated_at) \
                 VALUES (?, NULL, ?, 'failed', ?, 0, ?) \
                 ON CONFLICT(project) DO UPDATE SET \
                 last_attempt_at = excluded.last_attempt_at, \
                 last_status = 'failed', \
                 last_error = excluded.last_error, \
                 updated_at = excluded.updated_at",
            )
            .bind(project)
            .bind(input.attempt_at)
            .bind(error)
            .bind(updated_at)
            .execute(db)
            .await?;
        }
    }
    Ok(json!({"recorded": true, "project": project}))
}

pub(super) async fn freshness(
    db: &mut SqliteConnection,
    project: Option<&str>,
    now_ms: i64,
    max_age_seconds: Option<i64>,
) -> Result<Value, AppError> {
    if now_ms < 1 {
        return Err(AppError::Invalid("invalid freshness clock".into()));
    }
    let policy = match max_age_seconds {
        Some(secs) => FreshnessPolicy::from_max_age_seconds(secs)
            .ok_or_else(|| AppError::Invalid("invalid max_age_seconds".into()))?,
        None => FreshnessPolicy::default(),
    };
    let rows: Vec<SyncRow> = sqlx::query_as(
        "SELECT project, last_success_at, last_attempt_at, last_status, last_error \
         FROM tracker_sync_state ORDER BY project",
    )
    .fetch_all(db)
    .await?;
    let records: Vec<SyncRecord> = rows
        .into_iter()
        .map(|row| SyncRecord {
            project: row.project,
            last_success_at: row.last_success_at,
            last_attempt_at: Some(row.last_attempt_at),
            status: SyncStatus::parse_stored(&row.last_status).unwrap_or(SyncStatus::Failed),
            error: (!row.last_error.is_empty()).then_some(row.last_error),
        })
        .collect();
    let report = evaluate_sync_state(&records, project, now_ms, policy);
    Ok(freshness_json(&report))
}

fn freshness_json(report: &FreshnessReport) -> Value {
    json!({
        "source": report.source.as_str(),
        "project": report.project,
        "state": report.state.as_str(),
        "status": report.status.as_str(),
        "lastSuccessAt": report.last_success_at,
        "lastAttemptAt": report.last_attempt_at,
        "error": report.error,
        "modified": report.modified_ms
    })
}

pub(super) async fn observe(
    db: &mut SqliteConnection,
    observed: i64,
    tasks: Option<Vec<Value>>,
) -> Result<Value, AppError> {
    if observed < 1
        || tasks.as_ref().is_some_and(|rows| {
            rows.iter()
                .any(|row| !row["id"].is_string() || !row["state"].is_string())
        })
    {
        return Err(AppError::Invalid("invalid tracker snapshot".into()));
    }
    let body = tasks.map(|rows| serde_json::to_string(&rows)).transpose()?;
    let result = sqlx::query(
        "INSERT INTO tracker_view(singleton,observed,healthy,last_good,tasks) VALUES(1,?,?,?,?) \
         ON CONFLICT(singleton) DO UPDATE SET observed=excluded.observed, healthy=excluded.healthy, \
         last_good=COALESCE(excluded.last_good,tracker_view.last_good), \
         tasks=COALESCE(excluded.tasks,tracker_view.tasks) \
         WHERE excluded.observed>=tracker_view.observed",
    )
    .bind(observed)
    .bind(body.is_some())
    .bind(body.as_ref().map(|_| observed))
    .bind(body)
    .execute(db)
    .await?;
    Ok(json!({"updated":result.rows_affected()==1}))
}

#[derive(sqlx::FromRow, Default)]
pub(super) struct Tracker {
    healthy: bool,
    pub(super) last_good: Option<i64>,
    tasks: Option<String>,
}

impl Tracker {
    pub(super) fn available(&self, now: i64) -> bool {
        self.healthy
            && !crate::messaging::checkpoints::stale(self.last_good.map(|ms| ms / 1000), now)
    }

    pub(super) fn tasks(&self) -> Result<Vec<Value>, AppError> {
        Ok(serde_json::from_str(self.tasks.as_deref().unwrap_or("[]"))?)
    }
}

pub(super) async fn read(db: &mut SqliteConnection) -> Result<Tracker, AppError> {
    Ok(
        sqlx::query_as("SELECT healthy,last_good,tasks FROM tracker_view WHERE singleton=1")
            .fetch_optional(db)
            .await?
            .unwrap_or_default(),
    )
}

fn due(task: &Value, observed: i64) -> Option<i64> {
    if task["clock"]["check"]["actor"] == "owner" {
        return None;
    }
    task["clock"]["check"]["dueAt"]
        .as_i64()
        .filter(|at| (1..=observed).contains(at))
}

pub(super) fn age(task: &Value, observed: i64) -> Option<i64> {
    task["clock"]["since"]
        .as_i64()
        .filter(|ms| (1..=observed).contains(ms))
        .map(|ms| (observed - ms) / 60_000)
}

pub(super) fn add_elapsed(task: &mut Value, observed: i64) {
    if let Some(minutes) = age(task, observed) {
        task["minutes_in_status"] = json!(minutes);
    }
    if let Some(at) = due(task, observed) {
        task["minutes_late"] = json!((observed - at) / 60_000);
    }
}

pub(super) fn checks(tasks: &[Value], observed: i64) -> Value {
    let mut checks = tasks
        .iter()
        .enumerate()
        .filter_map(|(offset, task)| Some((due(task, observed)?, offset, task)))
        .collect::<Vec<_>>();
    checks.sort_unstable_by_key(|(at, offset, _)| (*at, *offset));
    let oldest = checks
        .iter()
        .take(5)
        .map(|(at, offset, task)| {
            let clock = &task["clock"];
            let mut row = json!({
                "tracker_offset":offset,
                "minutes_late":(observed-at)/60_000,
                "minutes_in_status":age(task,observed)
            });
            for (key, field) in [("id", &task["id"]), ("reason", &clock["check"]["reason"])] {
                if let Some(text) = field.as_str().filter(|text| text.len() <= 120) {
                    row[key] = json!(text);
                }
            }
            row
        })
        .collect::<Vec<_>>();
    json!({"total":checks.len(),"oldest":oldest})
}

pub(crate) async fn check_count(
    db: &mut SqliteConnection,
    now: i64,
) -> Result<Option<usize>, AppError> {
    let tracker = read(db).await?;
    let Some(at) = tracker.last_good.filter(|_| tracker.available(now)) else {
        return Ok(None);
    };
    let tasks = tracker.tasks()?;
    if tasks.iter().any(|row| row["clock"].is_null()) {
        return Ok(None);
    }
    Ok(Some(
        tasks.iter().filter(|task| due(task, at).is_some()).count(),
    ))
}
