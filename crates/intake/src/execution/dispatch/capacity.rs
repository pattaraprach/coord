use super::{PICKUP, label};
use crate::error::AppError;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;

#[derive(Deserialize, Serialize, PartialEq, sqlx::FromRow)]
#[serde(deny_unknown_fields)]
pub(super) struct Observation {
    host: String,
    observed_at: i64,
    slots: i64,
    free_mb: i64,
    cpu_idle: i64,
}

impl Observation {
    pub(super) async fn observe(
        &self,
        db: &mut SqliteConnection,
        now: i64,
    ) -> Result<Value, AppError> {
        label(&self.host)?;
        if !(0..=now).contains(&self.observed_at)
            || !(0..=1024).contains(&self.slots)
            || self.free_mb < 0
            || !(0..=100).contains(&self.cpu_idle)
        {
            return Err(AppError::Invalid(
                "invalid host capacity or observation time".into(),
            ));
        }
        if let Some(old) = sqlx::query_as::<_, Self>("SELECT * FROM dispatch_hosts WHERE host=?")
            .bind(&self.host)
            .fetch_optional(&mut *db)
            .await?
        {
            if &old == self {
                return Ok(serde_json::to_value(self)?);
            }
            if old.observed_at >= self.observed_at {
                return Err(AppError::Conflict(
                    "stale or conflicting host observation".into(),
                ));
            }
        }
        sqlx::query(
            "INSERT INTO dispatch_hosts(host,observed_at,slots,free_mb,cpu_idle) VALUES(?,?,?,?,?)
           ON CONFLICT(host) DO UPDATE SET observed_at=excluded.observed_at,slots=excluded.slots,
           free_mb=excluded.free_mb,cpu_idle=excluded.cpu_idle",
        )
        .bind(&self.host)
        .bind(self.observed_at)
        .bind(self.slots)
        .bind(self.free_mb)
        .bind(self.cpu_idle)
        .execute(db)
        .await?;
        Ok(serde_json::to_value(self)?)
    }
}

#[derive(sqlx::FromRow, Serialize)]
pub(super) struct Capacity {
    #[sqlx(flatten)]
    #[serde(flatten)]
    observation: Observation,
    reserved: i64,
    reserved_mb: i64,
    reserved_cpu: i64,
}

impl Capacity {
    fn fresh(&self, now: i64) -> bool {
        (0..PICKUP).contains(&(now - self.observation.observed_at))
    }

    pub(super) fn fits(&self, now: i64, slots: i64, memory_mb: i64, cpu: i64) -> bool {
        self.fresh(now)
            && self.observation.slots - self.reserved >= slots
            && self.observation.free_mb - self.reserved_mb >= 512 + memory_mb
            && self.observation.cpu_idle - self.reserved_cpu >= 10 + cpu
    }

    pub(super) fn view(&self, now: i64) -> Result<Value, AppError> {
        let mut value = serde_json::to_value(self)?;
        value["fresh"] = json!(self.fresh(now));
        Ok(value)
    }
}

pub(super) async fn capacities(
    db: &mut SqliteConnection,
    host: Option<&str>,
) -> Result<Vec<Capacity>, AppError> {
    Ok(sqlx::query_as(
        "SELECT h.*,COUNT(a.attempt) AS reserved,COALESCE(SUM(q.memory_mb),0) AS reserved_mb,
        COALESCE(SUM(q.cpu),0) AS reserved_cpu FROM dispatch_hosts h
        LEFT JOIN dispatch_attempts a ON a.host=h.host AND a.state IN ('claimed','running','held')
        LEFT JOIN dispatch_queue q ON q.id=a.id
        WHERE ? IS NULL OR h.host=? GROUP BY h.host ORDER BY h.host",
    )
    .bind(host)
    .bind(host)
    .fetch_all(db)
    .await?)
}

pub(super) async fn verify(
    db: &mut SqliteConnection,
    now: i64,
    host: &str,
) -> Result<(), AppError> {
    if capacities(db, Some(host))
        .await?
        .first()
        .is_some_and(|h| h.fits(now, 0, 0, 0))
    {
        Ok(())
    } else {
        Err(AppError::Conflict(
            "stale or insufficient host capacity; reconcile before starting".into(),
        ))
    }
}

pub(super) async fn invalidate(db: &mut SqliteConnection, now: i64) -> Result<(), AppError> {
    sqlx::query("UPDATE dispatch_hosts SET slots=0,observed_at=?")
        .bind(now)
        .execute(db)
        .await?;
    Ok(())
}
