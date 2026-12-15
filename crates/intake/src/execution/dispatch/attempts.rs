use super::{MILESTONE, capacity, label};
use crate::{
    error::AppError,
    work::{self, Status},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;

#[derive(Serialize, sqlx::Type, PartialEq, Eq, Clone, Copy)]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub(super) enum State {
    Claimed,
    Running,
    Held,
    Absent,
    Result,
}

#[derive(sqlx::FromRow, Serialize)]
pub(super) struct Reservation {
    pub(super) attempt: i64,
    pub(super) generation: i64,
    pub(super) id: String,
    pub(super) host: String,
    worker: String,
    action: String,
    pub(super) state: State,
    pub(super) deadline: i64,
    text: Option<String>,
    sha256: Option<String>,
    environment: Option<String>,
}

impl Reservation {
    async fn load(
        db: &mut SqliteConnection,
        attempt: i64,
        generation: i64,
    ) -> Result<Self, AppError> {
        sqlx::query_as(
            "SELECT * FROM dispatch_attempts WHERE attempt=? AND generation=?
            AND state IN ('claimed','running','held')",
        )
        .bind(attempt)
        .bind(generation)
        .fetch_optional(db)
        .await?
        .ok_or_else(|| AppError::Conflict("attempt is no longer current".into()))
    }

    async fn save(
        &self,
        db: &mut SqliteConnection,
        state: State,
        deadline: i64,
        report: &Report<'_>,
    ) -> Result<Value, AppError> {
        sqlx::query(
            "UPDATE dispatch_attempts SET state=?,deadline=?,text=?,sha256=?,environment=?
            WHERE attempt=? AND generation=?",
        )
        .bind(state)
        .bind(deadline)
        .bind(report.text)
        .bind(report.sha256)
        .bind(report.environment)
        .bind(self.attempt)
        .bind(self.generation)
        .execute(db)
        .await?;
        Ok(
            json!({"attempt":self.attempt,"generation":self.generation,"state":state,"deadline":deadline}),
        )
    }
}

struct Report<'a> {
    text: Option<&'a str>,
    sha256: Option<&'a str>,
    environment: Option<&'a str>,
}

impl Report<'_> {
    fn validate(&self, state: State) -> Result<(), AppError> {
        if let Some(text) = self.text
            && (text.trim().is_empty() || text.len() > 4096)
        {
            return Err(AppError::Invalid(
                "expected a nonblank report of at most 4096 bytes".into(),
            ));
        }
        match (state, self.sha256, self.environment) {
            (State::Result, Some(hash), Some(env))
                if hash.len() == 64
                    && hash
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()) =>
            {
                label(env)
            }
            (State::Result, _, _) => Err(AppError::Invalid(
                "result needs a lowercase SHA256 digest and environment".into(),
            )),
            (_, None, None) => Ok(()),
            _ => Err(AppError::Invalid(
                "only results may include evidence".into(),
            )),
        }
    }
}

pub(super) enum Event {
    Ack,
    Decline,
    Progress,
    Result,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Update {
    pub(super) action: String,
    worker: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<String>,
    attempt: i64,
    generation: i64,
    text: Option<String>,
    sha256: Option<String>,
    environment: Option<String>,
}

impl Update {
    fn bound_to(&self, reservation: &Reservation) -> bool {
        reservation.worker == self.worker
            && self
                .host
                .as_ref()
                .is_none_or(|host| host == &reservation.host)
    }

    pub(super) async fn check_pickup(
        &self,
        db: &mut SqliteConnection,
        now: i64,
    ) -> Result<(), AppError> {
        let active = Reservation::load(db, self.attempt, self.generation).await?;
        if active.state != State::Running
            || !self.bound_to(&active)
            || now >= active.deadline
            || work::target(db, &active.id).await?.status != Status::Eligible
        {
            return Err(AppError::Conflict("pickup no longer current".into()));
        }
        Ok(())
    }

    async fn milestone(&self, db: &mut SqliteConnection) -> Result<(), AppError> {
        let text = self.text.as_deref().unwrap_or_default();
        let normalized = text
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase();
        let prior: Vec<String> = sqlx::query_scalar(
            "SELECT json_extract(body,'$.text') FROM dispatch_actions
             WHERE json_extract(body,'$.kind')='progress' AND json_extract(body,'$.attempt')=?",
        )
        .bind(self.attempt)
        .fetch_all(db)
        .await?;
        if normalized.split_whitespace().count() < 2
            || prior.iter().any(|v| {
                v.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase()
                    == normalized
            })
        {
            return Err(AppError::Conflict(
                "report a new, specific milestone".into(),
            ));
        }
        Ok(())
    }

    pub(super) async fn apply(
        &self,
        db: &mut SqliteConnection,
        now: i64,
        event: Event,
    ) -> Result<Value, AppError> {
        let attempt = Reservation::load(db, self.attempt, self.generation).await?;
        if !self.bound_to(&attempt)
            || now >= attempt.deadline
            || work::target(db, &attempt.id).await?.status != Status::Eligible
        {
            return Err(AppError::Denied(
                "worker, deadline or work scope no longer valid".into(),
            ));
        }
        let state = match (event, attempt.state, &self.text) {
            (Event::Decline, State::Claimed, Some(_)) => State::Absent,
            (Event::Ack, State::Claimed, None) => {
                capacity::verify(db, now, &attempt.host).await?;
                State::Running
            }
            (Event::Progress, State::Running, Some(_)) => {
                self.milestone(db).await?;
                State::Running
            }
            (Event::Result, State::Running, Some(_)) => State::Result,
            _ => {
                return Err(AppError::Conflict(
                    "invalid transition or missing report".into(),
                ));
            }
        };
        let report = Report {
            text: self.text.as_deref(),
            sha256: self.sha256.as_deref(),
            environment: self.environment.as_deref(),
        };
        report.validate(state)?;
        let deadline = if state == State::Absent {
            now
        } else {
            now + MILESTONE
        };
        attempt.save(db, state, deadline, &report).await
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Absent,
    Finished,
    Unknown,
    Running,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Recovery {
    pub(super) action: String,
    attempt: i64,
    generation: i64,
    outcome: Outcome,
    text: String,
    sha256: Option<String>,
    environment: Option<String>,
}

impl Recovery {
    pub(super) async fn apply(
        &self,
        db: &mut SqliteConnection,
        now: i64,
    ) -> Result<Value, AppError> {
        let attempt = Reservation::load(db, self.attempt, self.generation).await?;
        let state = match self.outcome {
            Outcome::Absent => State::Absent,
            Outcome::Finished => State::Result,
            Outcome::Unknown | Outcome::Running => State::Held,
        };
        let report = Report {
            text: Some(&self.text),
            sha256: self.sha256.as_deref(),
            environment: self.environment.as_deref(),
        };
        report.validate(state)?;
        let deadline = if state == State::Result {
            now + MILESTONE
        } else {
            now
        };
        attempt.save(db, state, deadline, &report).await
    }
}

pub(super) async fn hold_all(db: &mut SqliteConnection, now: i64) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE dispatch_attempts SET state='held',deadline=? WHERE state IN ('claimed','running')",
    )
    .bind(now)
    .execute(db)
    .await?;
    Ok(())
}
