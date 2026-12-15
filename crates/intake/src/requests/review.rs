use crate::{
    db, decisions,
    error::{AppError, CommandReply},
    evidence,
};
use serde::Deserialize;
use serde_json::json;
use sqlx::SqliteConnection;

#[derive(Debug, Deserialize)]
pub(crate) struct Review {
    actor: String,
    request: i64,
    revision: i64,
    #[serde(flatten)]
    action: Action,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Action {
    Accept {
        deliverable: String,
        criteria: Vec<String>,
        sha256: String,
        environment: String,
        submission: Option<crate::execution::Submission>,
    },
    Waive {
        deliverable: String,
        reason: String,
    },
    Withdraw {
        deliverable: String,
    },
    Cancel {
        reason: String,
    },
}

pub(super) async fn cancellation(
    db: &mut SqliteConnection,
    request: i64,
) -> Result<Option<String>, AppError> {
    if db::version(db).await? < 3 {
        return Ok(None);
    }
    Ok(
        sqlx::query_scalar("SELECT reason FROM cancellations WHERE request=?")
            .bind(request)
            .fetch_optional(db)
            .await?,
    )
}

async fn apply(db: &mut SqliteConnection, input: Review) -> Result<(), AppError> {
    let Review {
        request,
        revision,
        action,
        ..
    } = input;
    let current: Option<i64> =
        sqlx::query_scalar("SELECT current_revision FROM requests WHERE id=?")
            .bind(request)
            .fetch_optional(&mut *db)
            .await?;
    if current != Some(revision) {
        return Err(AppError::Conflict(
            "review requires the current revision".into(),
        ));
    }
    if let Some(prior) = cancellation(db, request).await? {
        return if matches!(action,Action::Cancel{reason} if reason==prior) {
            Ok(())
        } else {
            Err(AppError::Conflict("request cancelled".into()))
        };
    }
    let name = match &action {
        Action::Accept { deliverable, .. }
        | Action::Waive { deliverable, .. }
        | Action::Withdraw { deliverable } => deliverable.clone(),
        Action::Cancel { reason } => {
            if reason.trim().is_empty() {
                return Err(AppError::Invalid("cancellation requires a reason".into()));
            }
            sqlx::query("INSERT INTO cancellations(request,revision,reason) VALUES(?,?,?)")
                .bind(request)
                .bind(revision)
                .bind(reason)
                .execute(db)
                .await?;
            return Ok(());
        }
    };
    let criteria_json: String = sqlx::query_scalar(
        "SELECT criteria_json FROM deliverables WHERE request_id=? AND revision=? AND name=?",
    )
    .bind(request)
    .bind(revision)
    .bind(&name)
    .fetch_optional(&mut *db)
    .await?
    .ok_or_else(|| AppError::NotFound("no such deliverable".into()))?;
    match action {
        Action::Accept {
            criteria,
            sha256,
            environment,
            submission,
            ..
        } => {
            if serde_json::from_str::<Vec<String>>(&criteria_json)? != criteria {
                return Err(AppError::Conflict(
                    "review must cover all current criteria".into(),
                ));
            }
            let proof = evidence::Proof {
                sha256,
                environment,
            };
            if let Some(binding) = submission {
                binding.verify(db, request, revision, &name, &proof).await?;
            }
            evidence::accept(db, request, revision, &name, &criteria, &proof).await
        }
        Action::Waive { ref reason, .. } => {
            decisions::waive(db, request, revision, &name, reason).await
        }
        Action::Withdraw { .. } => decisions::withdraw(db, request, revision, &name).await,
        Action::Cancel { .. } => unreachable!(),
    }
}

pub(crate) async fn review(
    db: &mut SqliteConnection,
    input: Review,
) -> Result<CommandReply, AppError> {
    if input.actor != "owner" {
        return Err(AppError::Denied("only the owner may review".into()));
    }
    db::begin_immediate(db).await?;
    match apply(db, input).await {
        Ok(()) => {
            db::commit(db).await?;
            CommandReply::ok(&json!({"recorded":true}))
        }
        Err(error) => {
            db::rollback(db).await?;
            Err(error)
        }
    }
}
