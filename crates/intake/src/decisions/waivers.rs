use crate::error::AppError;
use serde::Serialize;
use sqlx::SqliteConnection;

#[derive(Debug, Serialize, sqlx::FromRow)]
pub(crate) struct Waiver {
    reason: String,
    pub(crate) withdrawn: bool,
}

pub(crate) async fn waiver(
    db: &mut SqliteConnection,
    request: i64,
    revision: i64,
    name: &str,
) -> Result<Option<Waiver>, AppError> {
    Ok(sqlx::query_as(
        "SELECT reason,withdrawn FROM waivers WHERE request=? AND revision=? AND deliverable=?",
    )
    .bind(request)
    .bind(revision)
    .bind(name)
    .fetch_optional(db)
    .await?)
}

pub(crate) async fn waive(
    db: &mut SqliteConnection,
    request: i64,
    revision: i64,
    name: &str,
    reason: &str,
) -> Result<(), AppError> {
    if reason.trim().is_empty() {
        return Err(AppError::Invalid("waiver requires a reason".into()));
    }
    if let Some(w) = waiver(db, request, revision, name).await? {
        return if !w.withdrawn && w.reason == reason {
            Ok(())
        } else {
            Err(AppError::Conflict("waiver changed or withdrawn".into()))
        };
    }
    sqlx::query("INSERT INTO waivers(request,revision,deliverable,reason) VALUES(?,?,?,?)")
        .bind(request)
        .bind(revision)
        .bind(name)
        .bind(reason)
        .execute(db)
        .await?;
    Ok(())
}

pub(crate) async fn withdraw(
    db: &mut SqliteConnection,
    request: i64,
    revision: i64,
    name: &str,
) -> Result<(), AppError> {
    let result = sqlx::query(
        "UPDATE waivers SET withdrawn=1 WHERE request=? AND revision=? AND deliverable=?",
    )
    .bind(request)
    .bind(revision)
    .bind(name)
    .execute(db)
    .await?;
    if result.rows_affected() == 0 {
        return Err(AppError::NotFound("no waiver".into()));
    }
    Ok(())
}
