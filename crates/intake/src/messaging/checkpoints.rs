use crate::error::AppError;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Replay {
    epoch: String,
    through: i64,
    position: i64,
    sha256: String,
}

impl Checkpoint {
    pub(crate) async fn verify_replay(
        &self,
        db: &mut SqliteConnection,
        prior: &Replay,
        epoch: &str,
        after: Option<i64>,
    ) -> Result<i64, AppError> {
        let mismatch = || AppError::Conflict("history does not match saved receipts".into());
        if self.epoch.as_deref() != Some(&prior.epoch)
            || prior.epoch == epoch
            || self.through != prior.through
            || self.position != prior.position
            || self.position < 1
        {
            return Err(mismatch());
        }
        let boundary = after
            .filter(|seq| *seq >= self.position)
            .ok_or_else(mismatch)?;
        let mut digest = Sha256::new();
        let mut count = 0;
        loop {
            let rows = sqlx::query_as::<_, (i64, String)>(
                "SELECT position,text FROM receipts WHERE source=? AND position>? ORDER BY position LIMIT 128",
            )
            .bind(&self.source)
            .bind(count)
            .fetch_all(&mut *db)
            .await?;
            if rows.is_empty() {
                break;
            }
            for (position, text) in rows {
                if position != count + 1 || position > self.position {
                    return Err(mismatch());
                }
                count = position;
                digest.update(
                    u64::try_from(text.len())
                        .map_err(|_| mismatch())?
                        .to_be_bytes(),
                );
                digest.update(text.as_bytes());
            }
        }
        if count != self.position || format!("{:x}", digest.finalize()) != prior.sha256 {
            return Err(mismatch());
        }
        Ok(boundary)
    }
}
