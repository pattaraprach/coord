use super::{AppError, SqliteConnection, Value, json};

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
