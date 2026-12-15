mod results;
use crate::error::AppError;
pub(crate) use results::{Proof, accept, result};
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize, sqlx::Type)]
#[serde(rename_all = "snake_case")]
#[sqlx(type_name = "TEXT", rename_all = "snake_case")]
pub(crate) enum State {
    Open,
    Closed,
    Merged,
}

pub(crate) async fn latest(
    db: &mut SqliteConnection,
    repo: &str,
    pr: i64,
) -> Result<Option<(i64, State)>, AppError> {
    Ok(sqlx::query_as(
        "SELECT seq,state FROM pr_observations WHERE repo=? AND pr=? ORDER BY seq DESC LIMIT 1",
    )
    .bind(repo)
    .bind(pr)
    .fetch_optional(db)
    .await?)
}

pub(crate) async fn observe(
    db: &mut SqliteConnection,
    repo: &str,
    pr: i64,
    seq: i64,
    state: State,
) -> Result<(), AppError> {
    if pr <= 0 || seq <= 0 {
        return Err(AppError::Invalid(
            "positive PR and source sequence required".into(),
        ));
    }
    if let Some((version, prior)) = latest(db, repo, pr).await? {
        if (version, prior) == (seq, state) {
            return Ok(());
        }
        if seq <= version || (prior == State::Merged && state != State::Merged) {
            return Err(AppError::Conflict(
                "stale or contradictory PR observation".into(),
            ));
        }
    }
    sqlx::query("INSERT INTO pr_observations(repo,pr,seq,state) VALUES(?,?,?,?)")
        .bind(repo)
        .bind(pr)
        .bind(seq)
        .bind(state)
        .execute(db)
        .await?;
    Ok(())
}
