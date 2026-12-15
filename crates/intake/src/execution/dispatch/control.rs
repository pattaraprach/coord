use crate::error::AppError;
use serde_json::{Value, json};
use sqlx::SqliteConnection;

pub(super) async fn paused(db: &mut SqliteConnection) -> Result<bool, AppError> {
    Ok(
        sqlx::query_scalar("SELECT paused FROM dispatch_control WHERE singleton=1")
            .fetch_one(db)
            .await?,
    )
}

pub(super) async fn advance(db: &mut SqliteConnection, now: i64) -> Result<(), AppError> {
    let updated = sqlx::query("UPDATE dispatch_control SET clock=? WHERE singleton=1 AND clock<=?")
        .bind(now)
        .bind(now)
        .execute(db)
        .await?;
    if updated.rows_affected() != 1 {
        return Err(AppError::Conflict("dispatch clock regressed".into()));
    }
    Ok(())
}

pub(super) async fn freeze(db: &mut SqliteConnection, now: i64) -> Result<Value, AppError> {
    sqlx::query("UPDATE dispatch_control SET paused=1 WHERE singleton=1")
        .execute(&mut *db)
        .await?;
    super::super::handoffs::retire_all(db).await?;
    super::attempts::hold_all(db, now).await?;
    super::capacity::invalidate(db, now).await?;
    Ok(json!({"paused":true}))
}

pub(super) async fn resume(db: &mut SqliteConnection) -> Result<Value, AppError> {
    let uncertain: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM dispatch_attempts WHERE state='held'")
            .fetch_one(&mut *db)
            .await?;
    if uncertain != 0 {
        return Err(AppError::Conflict(
            "reconcile all held attempts before resuming".into(),
        ));
    }
    sqlx::query("UPDATE dispatch_control SET paused=0 WHERE singleton=1")
        .execute(db)
        .await?;
    Ok(json!({"paused":false}))
}
