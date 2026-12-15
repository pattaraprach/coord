use super::{
    admission::Requirements,
    attempts::{Reservation, State},
    capacity,
};
use crate::{
    db,
    error::AppError,
    work::{self, Status, Target},
};
use serde_json::{Value, json};
use sqlx::SqliteConnection;

fn next(state: State, deadline: i64, now: i64) -> Option<(&'static str, work::Check)> {
    let (name, actor, action) = match state {
        State::Absent => return None,
        State::Result => (
            "result",
            "owner",
            "verify evidence against the current deliverable",
        ),
        State::Claimed if now < deadline => ("claimed", "worker", "acknowledge pickup"),
        State::Running if now < deadline => ("running", "worker", "submit milestone or result"),
        _ => ("held", "owner", "confirm worker outcome before retry"),
    };
    Some((
        name,
        work::Check {
            actor,
            action,
            deadline,
        },
    ))
}

fn status(
    target: &Target,
    attempt: Option<&Reservation>,
    now: i64,
) -> (&'static str, i64, bool, &'static str) {
    let eligibility = &target.status;
    if let Some(a) = attempt {
        let state = match a.state {
            State::Claimed | State::Running if *eligibility != Status::Eligible => State::Held,
            State::Result if *eligibility != Status::Eligible => State::Absent,
            other => other,
        };
        if let Some((name, check)) = next(state, a.deadline, now) {
            return (
                name,
                check.deadline,
                state == State::Held || now >= a.deadline,
                check.action,
            );
        }
    }
    let check = target.check_at;
    match eligibility {
        Status::Satisfied => ("satisfied", check, false, "none"),
        Status::Cancelled => ("cancelled", check, false, "none"),
        Status::Eligible => (
            "queued",
            check,
            now >= check,
            "claim on a host with available capacity",
        ),
        _ => ("blocked", check, now >= check, "review work eligibility"),
    }
}

fn row(
    item: &Requirements,
    queued: i64,
    target: &Target,
    attempt: Option<&Reservation>,
    now: i64,
) -> Result<Value, AppError> {
    let (state, deadline, due, next_action) = status(target, attempt, now);
    let mut value = match attempt {
        Some(a) => serde_json::to_value(a)?,
        None => json!({"attempt":null,"generation":0,"host":null,"worker":null,"action":null,
              "text":null,"sha256":null,"environment":null}),
    };
    for key in [
        "id",
        "request",
        "revision",
        "deliverable",
        "repo",
        "subject",
        "note",
    ] {
        value[key] = target.assignment[key].clone();
    }
    value["queued_at"] = json!(queued);
    value["memory_mb"] = json!(item.memory_mb);
    value["cpu"] = json!(item.cpu);
    value["allowed_host"] = json!(item.host);
    value["state"] = json!(state);
    value["deadline"] = json!(deadline);
    value["due"] = json!(due);
    value["next_action"] = json!(next_action);
    value["eligibility"] = json!(target.status);
    Ok(value)
}

#[derive(sqlx::FromRow)]
struct Queued {
    #[sqlx(flatten)]
    item: Requirements,
    queued_at: i64,
}

pub(crate) async fn overview(db: &mut SqliteConnection, now: i64) -> Result<Value, AppError> {
    if db::version(db).await? < 7 {
        return Ok(json!({"hosts":[],"queue":[],"paused":false}));
    }
    let project = crate::project::identity(db).await?;
    let (readings, unavailable) = match capacity::fleet(db, None, None).await {
        Ok((readings, _)) => (readings, false),
        Err(_) if project.is_some() => (Vec::new(), true),
        Err(error) => return Err(error),
    };
    let hosts = readings
        .iter()
        .map(|h| h.view(now))
        .collect::<Result<Vec<_>, _>>()?;
    let items: Vec<Queued> =
        sqlx::query_as("SELECT * FROM dispatch_queue ORDER BY queued_at,rowid")
            .fetch_all(&mut *db)
            .await?;
    let mut queue = Vec::with_capacity(items.len());
    for Queued { item, queued_at } in items {
        let attempt = sqlx::query_as(
            "SELECT * FROM dispatch_attempts WHERE id=? ORDER BY generation DESC LIMIT 1",
        )
        .bind(&item.id)
        .fetch_optional(&mut *db)
        .await?;
        let target = work::target(db, &item.id).await?;
        let mut entry = row(&item, queued_at, &target, attempt.as_ref(), now)?;
        if let Some(id) = &project {
            entry["project"] = json!(id);
        }
        queue.push(entry);
    }
    let mut result =
        json!({"hosts":hosts,"queue":queue,"paused":super::control::paused(db).await?});
    if let Some(id) = project {
        result["project"] = json!(id);
        result["fleet_unavailable"] = json!(unavailable);
    }
    Ok(result)
}

pub(crate) async fn schedule(
    db: &mut SqliteConnection,
    now: i64,
) -> Result<work::Schedule, AppError> {
    let mut checks = std::collections::BTreeMap::new();
    if crate::db::version(db).await? >= 7 {
        let rows: Vec<(String, State, i64)> =
            sqlx::query_as("SELECT id,state,deadline FROM dispatch_attempts WHERE state!='absent'")
                .fetch_all(db)
                .await?;
        for (id, state, deadline) in rows {
            if let Some((_, check)) = next(state, deadline, now) {
                checks.insert(id, check);
            }
        }
    }
    Ok(work::Schedule { now, checks })
}
