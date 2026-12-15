use crate::error::AppError;
use serde::Serialize;
use sqlx::SqliteConnection;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub(crate) struct Checkpoint {
    pub(crate) source: String,
    pub(crate) epoch: Option<String>,
    pub(crate) through: i64,
    pub(crate) position: i64,
    pub(crate) observed_at: i64,
    pub(crate) activity_at: Option<i64>,
    pub(crate) state: String,
    pub(crate) backlog: bool,
}

pub(crate) fn stale(at: Option<i64>, now: i64) -> bool {
    at.is_none_or(|t| t > now || now.saturating_sub(t) > 180)
}

impl Checkpoint {
    fn signal(&self, now: i64) -> &str {
        if stale(Some(self.observed_at), now) {
            "stale"
        } else if !matches!(self.state.as_str(), "running" | "idle") {
            &self.state
        } else if self.backlog {
            "catching_up"
        } else if self.state == "running"
            && self
                .activity_at
                .is_some_and(|t| now.saturating_sub(t) >= 1800)
        {
            "quiet"
        } else {
            &self.state
        }
    }
}

pub(crate) async fn read(
    db: &mut SqliteConnection,
    source: &str,
) -> Result<Option<Checkpoint>, AppError> {
    Ok(
        sqlx::query_as("SELECT * FROM feed_checkpoints WHERE source=?")
            .bind(source)
            .fetch_optional(db)
            .await?,
    )
}

pub(crate) async fn list(
    db: &mut SqliteConnection,
    now: i64,
) -> Result<Vec<serde_json::Value>, AppError> {
    let rows: Vec<Checkpoint> = sqlx::query_as("SELECT * FROM feed_checkpoints ORDER BY source")
        .fetch_all(db)
        .await?;
    rows.iter()
        .map(|row| {
            let mut feed = serde_json::to_value(row)?;
            feed["signal"] = row.signal(now).into();
            Ok(feed)
        })
        .collect()
}

pub(crate) async fn save(db: &mut SqliteConnection, c: &Checkpoint) -> Result<(), AppError> {
    sqlx::query("INSERT INTO feed_checkpoints(source,epoch,through,position,observed_at,activity_at,state,backlog) \
        VALUES(?,?,?,?,?,?,?,?) ON CONFLICT(source) DO UPDATE SET epoch=excluded.epoch,through=excluded.through,\
        position=excluded.position,observed_at=excluded.observed_at,activity_at=excluded.activity_at,\
        state=excluded.state,backlog=excluded.backlog")
        .bind(&c.source).bind(&c.epoch).bind(c.through).bind(c.position)
        .bind(c.observed_at).bind(c.activity_at).bind(&c.state).bind(c.backlog).execute(db).await?;
    Ok(())
}
