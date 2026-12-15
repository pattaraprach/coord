use crate::{error::AppError, evidence, work};
use serde::Deserialize;
use sqlx::SqliteConnection;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Submission {
    attempt: i64,
    generation: i64,
}

impl Submission {
    pub(crate) async fn verify(
        &self,
        db: &mut SqliteConnection,
        request: i64,
        revision: i64,
        name: &str,
        proof: &evidence::Proof,
    ) -> Result<(), AppError> {
        let id: String = sqlx::query_scalar(
            "SELECT id FROM dispatch_attempts WHERE attempt=? AND generation=? AND state='result' \
             AND sha256=? AND environment=?",
        )
        .bind(self.attempt)
        .bind(self.generation)
        .bind(&proof.sha256)
        .bind(&proof.environment)
        .fetch_optional(&mut *db)
        .await?
        .ok_or_else(|| AppError::Conflict("no matching submitted evidence".into()))?;
        let target = work::target(db, &id).await?;
        let same = target.assignment["request"] == request
            && target.assignment["revision"] == revision
            && target.assignment["deliverable"] == name;
        if same
            && (target.status == work::Status::Eligible
                || evidence::result(db, request, revision, name)
                    .await?
                    .as_ref()
                    == Some(proof))
        {
            return Ok(());
        }
        Err(AppError::Conflict(
            "submission no longer matches authorized work".into(),
        ))
    }
}
