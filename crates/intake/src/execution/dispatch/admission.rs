use super::{PICKUP, capacity, label};
use crate::{
    error::AppError,
    work::{self, Status},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;

#[derive(Deserialize, Serialize, sqlx::FromRow, PartialEq)]
#[serde(deny_unknown_fields)]
pub(super) struct Requirements {
    pub(super) id: String,
    #[sqlx(rename = "allowed_host")]
    pub(super) host: Option<String>,
    pub(super) memory_mb: i64,
    pub(super) cpu: i64,
}

impl Requirements {
    pub(super) async fn enqueue(
        &self,
        db: &mut SqliteConnection,
        now: i64,
    ) -> Result<Value, AppError> {
        if let Some(host) = &self.host {
            label(host)?;
        }
        if !(1..=1_073_741_824).contains(&self.memory_mb) || !(1..=90).contains(&self.cpu) {
            return Err(AppError::Invalid(
                "invalid CPU percentage or memory budget".into(),
            ));
        }
        let prior = sqlx::query_as::<_, Self>("SELECT * FROM dispatch_queue WHERE id=?")
            .bind(&self.id)
            .fetch_optional(&mut *db)
            .await?;
        if let Some(old) = prior {
            if &old != self {
                return Err(AppError::Conflict(
                    "dispatch requirements already fixed".into(),
                ));
            }
        } else {
            let target = work::target(db, &self.id).await?;
            if matches!(
                target.status,
                Status::ScopeChanged | Status::Cancelled | Status::Satisfied | Status::Revoked
            ) {
                return Err(AppError::Conflict("cannot queue inactive work".into()));
            }
            sqlx::query("INSERT INTO dispatch_queue(id,queued_at,allowed_host,memory_mb,cpu) VALUES(?,?,?,?,?)")
                .bind(&self.id).bind(now).bind(&self.host).bind(self.memory_mb).bind(self.cpu).execute(db).await?;
        }
        Ok(json!({"id":self.id}))
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Claim {
    pub(super) action: String,
    worker: String,
    host: String,
    id: Option<String>,
    supported: Option<Vec<String>>,
}

impl Claim {
    pub(super) async fn check_replay(
        &self,
        db: &mut SqliteConnection,
        now: i64,
    ) -> Result<(), AppError> {
        let id: Option<String> = sqlx::query_scalar(
            "SELECT id FROM dispatch_attempts WHERE action=? AND state='claimed' AND deadline>?",
        )
        .bind(&self.action)
        .bind(now)
        .fetch_optional(&mut *db)
        .await?;
        let Some(id) = id else {
            return Err(AppError::Conflict("claim no longer current".into()));
        };
        if work::target(db, &id).await?.status != Status::Eligible {
            return Err(AppError::Conflict("work no longer eligible".into()));
        }
        capacity::verify(db, now, &self.host).await
    }

    pub(super) async fn claim(
        &self,
        db: &mut SqliteConnection,
        now: i64,
    ) -> Result<Value, AppError> {
        label(&self.worker)?;
        if let Some(ids) = &self.supported {
            if self.id.is_some() || !(1..=64).contains(&ids.len()) {
                return Err(AppError::Invalid(
                    "expected one to 64 supported jobs".into(),
                ));
            }
            for id in ids {
                label(id)?;
            }
        }
        label(&self.host)?;
        let Some(capacity) = capacity::capacities(db, Some(&self.host)).await?.pop() else {
            return Ok(json!({"assignment":null}));
        };
        let reserved: Option<i64> = sqlx::query_scalar(
            "SELECT attempt FROM dispatch_attempts
              WHERE worker=? AND state IN ('claimed','running','held')",
        )
        .bind(&self.worker)
        .fetch_optional(&mut *db)
        .await?;
        if reserved.is_some() || !capacity.fits(now, 1, 1, 1) {
            return Ok(json!({"assignment":null}));
        }
        let queue: Vec<Requirements> = sqlx::query_as(
            "SELECT q.* FROM dispatch_queue q
            WHERE (allowed_host IS NULL OR allowed_host=?) AND NOT EXISTS
            (SELECT 1 FROM dispatch_attempts a WHERE a.id=q.id AND a.state!='absent')
            ORDER BY q.queued_at,q.rowid",
        )
        .bind(&self.host)
        .fetch_all(&mut *db)
        .await?;
        for item in queue {
            if self
                .supported
                .as_ref()
                .is_some_and(|ids| !ids.contains(&item.id))
                || !capacity.fits(now, 1, item.memory_mb, item.cpu)
            {
                continue;
            }
            let target = work::target(db, &item.id).await?;
            if target.status != Status::Eligible {
                continue;
            }
            if self.id.as_ref().is_some_and(|id| id != &item.id) {
                break;
            }
            let (attempt,generation):(i64,i64)=sqlx::query_as(
                "INSERT INTO dispatch_attempts(id,generation,host,worker,action,state,deadline)
                VALUES(?,(SELECT COALESCE(MAX(generation),0)+1 FROM dispatch_attempts WHERE id=?),?,?,?,'claimed',?)
                RETURNING attempt,generation")
                .bind(&item.id).bind(&item.id).bind(&self.host).bind(&self.worker).bind(&self.action)
                .bind(now+PICKUP).fetch_one(db).await?;
            let mut assigned = target.assignment;
            assigned["attempt"] = json!(attempt);
            assigned["generation"] = json!(generation);
            assigned["host"] = json!(self.host);
            assigned["worker"] = json!(self.worker);
            assigned["action"] = json!(self.action);
            assigned["memory_mb"] = json!(item.memory_mb);
            assigned["cpu"] = json!(item.cpu);
            assigned["deadline"] = json!(now + PICKUP);
            return Ok(json!({"assignment":assigned,"replayed":false}));
        }
        Ok(json!({"assignment":null}))
    }
}
