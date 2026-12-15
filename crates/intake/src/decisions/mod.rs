mod waivers;
use crate::error::AppError;
use serde::Serialize;
use sqlx::SqliteConnection;
pub(crate) use waivers::{Waiver, waive, waiver, withdraw};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum Approval {
    Pending,
    Approved,
    Revoked,
}

pub(crate) async fn approval(
    db: &mut SqliteConnection,
    id: &str,
    revision: i64,
    subject: &str,
) -> Result<Approval, AppError> {
    let revoked: Option<bool> = sqlx::query_scalar(
        "SELECT revoked FROM approvals WHERE item=? AND revision=? AND subject=?",
    )
    .bind(id)
    .bind(revision)
    .bind(subject)
    .fetch_optional(db)
    .await?;
    Ok(match revoked {
        None => Approval::Pending,
        Some(false) => Approval::Approved,
        Some(true) => Approval::Revoked,
    })
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Decision {
    Approve,
    Revoke,
}

pub(crate) async fn decide(
    db: &mut SqliteConnection,
    id: &str,
    revision: i64,
    subject: &str,
    decision: Decision,
) -> Result<(), AppError> {
    match (approval(db, id, revision, subject).await?, decision) {
        (Approval::Pending, Decision::Approve) => {
            sqlx::query("INSERT INTO approvals(item,revision,subject) VALUES(?,?,?)")
                .bind(id)
                .bind(revision)
                .bind(subject)
                .execute(db)
                .await?;
        }
        (Approval::Approved, Decision::Revoke) => {
            sqlx::query("UPDATE approvals SET revoked=1 WHERE item=? AND revision=? AND subject=?")
                .bind(id)
                .bind(revision)
                .bind(subject)
                .execute(db)
                .await?;
        }
        (Approval::Revoked, Decision::Approve) => {
            return Err(AppError::Conflict(
                "revoked approval cannot be replayed".into(),
            ));
        }
        (Approval::Pending, Decision::Revoke) => {
            return Err(AppError::Conflict("no approval to revoke".into()));
        }
        (Approval::Approved, Decision::Approve) | (Approval::Revoked, Decision::Revoke) => {}
    }
    Ok(())
}
