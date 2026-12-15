use crate::{db, decisions, error::AppError, evidence};
use sqlx::SqliteConnection;

#[derive(Debug, Default)]
pub(super) struct Coverage {
    pub(super) proof: Option<evidence::Proof>,
    pub(super) waiver: Option<decisions::Waiver>,
}

impl Coverage {
    pub(super) fn status(&self) -> &'static str {
        if self.proof.is_some() {
            "verified"
        } else if self.waiver.as_ref().is_some_and(|w| !w.withdrawn) {
            "waived"
        } else {
            "open"
        }
    }
}

pub(super) async fn coverage(
    db: &mut SqliteConnection,
    request: i64,
    revision: i64,
    name: &str,
) -> Result<Coverage, AppError> {
    if db::version(db).await? < 3 {
        return Ok(Coverage::default());
    }
    Ok(Coverage {
        proof: evidence::result(db, request, revision, name).await?,
        waiver: decisions::waiver(db, request, revision, name).await?,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Scope {
    Open,
    Changed,
    Pending,
    Cancelled,
    Satisfied,
}

pub(crate) async fn scope(
    db: &mut SqliteConnection,
    request: i64,
    revision: i64,
    deliverable: &str,
) -> Result<Scope, AppError> {
    let exists: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM requests r JOIN deliverables d ON d.request_id=r.id \
         AND d.revision=r.current_revision WHERE r.id=? AND r.current_revision=? AND d.name=?)",
    )
    .bind(request)
    .bind(revision)
    .bind(deliverable)
    .fetch_one(&mut *db)
    .await?;
    if !exists {
        return Ok(Scope::Changed);
    }
    if super::review::cancellation(db, request).await?.is_some() {
        return Ok(Scope::Cancelled);
    }
    if !pending_receipts(db, request).await?.is_empty() {
        return Ok(Scope::Pending);
    }
    if coverage(db, request, revision, deliverable).await?.status() == "open" {
        Ok(Scope::Open)
    } else {
        Ok(Scope::Satisfied)
    }
}

pub(super) async fn pending_receipts(
    db: &mut SqliteConnection,
    request: i64,
) -> Result<Vec<i64>, AppError> {
    use super::dispositions::{load_dispositions, resolved_intervals};
    let receipts: Vec<i64> = sqlx::query_scalar(
        "SELECT DISTINCT receipt_id FROM revisions WHERE request_id=? ORDER BY receipt_id",
    )
    .bind(request)
    .fetch_all(&mut *db)
    .await?;
    let mut pending = Vec::new();
    for id in receipts {
        let receipt = crate::messaging::get_receipt(db, id)
            .await?
            .ok_or_else(|| AppError::NotFound(format!("missing receipt {id}")))?;
        let resolved = resolved_intervals(&load_dispositions(db, id).await?)?;
        if !coord_domain::unresolved_segments(&receipt.text, &resolved).is_empty() {
            pending.push(id);
        }
    }
    Ok(pending)
}
