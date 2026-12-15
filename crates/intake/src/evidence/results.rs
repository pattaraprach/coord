use crate::error::AppError;
use serde::{Deserialize, Serialize};
use sqlx::SqliteConnection;

#[derive(Debug, Deserialize, Serialize, sqlx::FromRow, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Proof {
    pub(crate) sha256: String,
    pub(crate) environment: String,
}

pub(crate) async fn result(
    db: &mut SqliteConnection,
    request: i64,
    revision: i64,
    name: &str,
) -> Result<Option<Proof>, AppError> {
    Ok(sqlx::query_as(
        "SELECT a.sha256,a.environment FROM accepted_results r JOIN artifacts a ON a.sha256=r.sha256 \
        WHERE r.request=? AND r.revision=? AND r.deliverable=?"
    ).bind(request).bind(revision).bind(name).fetch_optional(db).await?)
}

pub(crate) async fn accept(
    db: &mut SqliteConnection,
    request: i64,
    revision: i64,
    name: &str,
    criteria: &[String],
    proof: &Proof,
) -> Result<(), AppError> {
    if proof.environment.trim().is_empty()
        || proof.sha256.len() != 64
        || !proof
            .sha256
            .bytes()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    {
        return Err(AppError::Invalid(
            "expected an environment and lowercase SHA-256 digest".into(),
        ));
    }
    let criteria_json = serde_json::to_string(criteria)?;
    sqlx::query("INSERT INTO artifacts(sha256,environment,deliverable,criteria_json) VALUES(?,?,?,?) ON CONFLICT(sha256) DO NOTHING")
        .bind(&proof.sha256).bind(&proof.environment).bind(name).bind(&criteria_json).execute(&mut *db).await?;
    let matches:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM artifacts WHERE sha256=? AND environment=? AND deliverable=? AND criteria_json=?)"
    ).bind(&proof.sha256).bind(&proof.environment).bind(name).bind(&criteria_json).fetch_one(&mut *db).await?;
    if !matches {
        return Err(AppError::Conflict(
            "artifact was reviewed under different conditions".into(),
        ));
    }
    if let Some(existing) = result(db, request, revision, name).await? {
        return if &existing == proof {
            Ok(())
        } else {
            Err(AppError::Conflict(
                "another result was already accepted".into(),
            ))
        };
    }
    sqlx::query(
        "INSERT INTO accepted_results(request,revision,deliverable,sha256) VALUES(?,?,?,?)",
    )
    .bind(request)
    .bind(revision)
    .bind(name)
    .bind(&proof.sha256)
    .execute(db)
    .await?;
    Ok(())
}
