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
