mod apply;
mod plan;
use super::dispositions::{load_dispositions, resolved_intervals};
use crate::db;
use crate::error::{AppError, CommandReply};
use crate::messaging::{self, ReceiptRow};
use apply::apply_plan;
use coord_domain::{match_passages, unresolved_segments};
use plan::build_plan;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::collections::BTreeMap;
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, tag = "kind", rename_all = "snake_case")]
enum Part {
    New {
        passage: String,
        #[serde(default)]
        title: Option<String>,
        deliverables: Vec<String>,
        #[serde(default)]
        criteria: BTreeMap<String, Vec<String>>,
    },
    Amend {
        passage: String,
        request: i64,
        base_revision: i64,
        deliverables: Vec<String>,
        #[serde(default)]
        title: Option<String>,
        #[serde(default)]
        criteria: BTreeMap<String, Vec<String>>,
    },
    Pending {
        passage: String,
    },
    NoWork {
        passage: String,
        reason: String,
    },
}

impl Part {
    fn passage(&self) -> &str {
        match self {
            Self::New { passage, .. }
            | Self::Amend { passage, .. }
            | Self::Pending { passage }
            | Self::NoWork { passage, .. } => passage,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ResolveInput {
    actor: String,
    receipt: i64,
    expected_version: i64,
    change_id: String,
    parts: Vec<Part>,
}

enum ResolveTransactionOutcome {
    Applied(CommandReply),
    Conflict(CommandReply),
    Replay(String),
}

pub(crate) async fn resolve(
    connection: &mut SqliteConnection,
    input: &ResolveInput,
) -> Result<CommandReply, AppError> {
    if input.actor != "owner" {
        return Err(AppError::Denied(format!(
            "actor {} is not authorized to resolve receipts",
            input.actor
        )));
    }
    if input.change_id.trim().is_empty() {
        return Err(AppError::Invalid("change_id must not be empty".into()));
    }
    if input.parts.is_empty() {
        return Err(AppError::Invalid("parts must not be empty".into()));
    }
    let canonical_input = serde_json::to_string(&serde_json::to_value(input)?)?;

    db::begin_immediate(connection).await?;
    let result = resolve_in_transaction(connection, input, &canonical_input).await;
    match result {
        Ok(
            ResolveTransactionOutcome::Applied(reply) | ResolveTransactionOutcome::Conflict(reply),
        ) => {
            db::commit(connection).await?;
            Ok(reply)
        }
        Ok(ResolveTransactionOutcome::Replay(raw)) => {
            db::rollback(connection).await?;
            Ok(CommandReply {
                json: raw,
                success: true,
            })
        }
        Err(error) => {
            db::rollback(connection).await?;
            Err(error)
        }
    }
}

async fn resolve_in_transaction(
    connection: &mut SqliteConnection,
    input: &ResolveInput,
    canonical_input: &str,
) -> Result<ResolveTransactionOutcome, AppError> {
    if let Some(replay) = replay_or_reject_change(connection, input, canonical_input).await? {
        return Ok(replay);
    }

    let receipt = messaging::get_receipt(connection, input.receipt)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("receipt {} was not found", input.receipt)))?;
    let version: i64 = sqlx::query_scalar("SELECT version FROM intake_state WHERE receipt_id = ?1")
        .bind(receipt.id)
        .fetch_one(&mut *connection)
        .await?;

    if version != input.expected_version {
        let detail = json!({
            "expected_version": input.expected_version,
            "actual_version": version,
        });
        return record_resolution_conflict(
            connection,
            input,
            &receipt,
            version,
            "version_conflict",
            detail,
        )
        .await;
    }

    let dispositions = load_dispositions(connection, receipt.id).await?;
    let resolved = resolved_intervals(&dispositions)?;
    let ranges = match match_passages(
        &receipt.text,
        input.parts.iter().map(Part::passage),
        &resolved,
    ) {
        Ok(ranges) => ranges,
        Err(message) => {
            let detail = json!({
                "message": message,
                "passages": input.parts.iter().map(Part::passage).collect::<Vec<_>>(),
                "original_text": receipt.text,
            });
            return record_resolution_conflict(
                connection,
                input,
                &receipt,
                version,
                "passage_conflict",
                detail,
            )
            .await;
        }
    };

    let plan = match build_plan(connection, &input.parts, &ranges).await? {
        Ok(plan) => plan,
        Err(conflict) => {
            return record_resolution_conflict(
                connection,
                input,
                &receipt,
                version,
                conflict.reason,
                conflict.detail,
            )
            .await;
        }
    };

    apply_plan(connection, input, &receipt, version, plan).await
}

async fn replay_or_reject_change(
    connection: &mut SqliteConnection,
    input: &ResolveInput,
    canonical_input: &str,
) -> Result<Option<ResolveTransactionOutcome>, AppError> {
    let existing: Option<(String, String, String)> =
        sqlx::query_as("SELECT actor, input_json, outcome_json FROM changes WHERE change_id = ?1")
            .bind(&input.change_id)
            .fetch_optional(&mut *connection)
            .await?;
    let Some((actor, stored_input, outcome_json)) = existing else {
        return Ok(None);
    };
    if actor == input.actor && stored_input == canonical_input {
        return Ok(Some(ResolveTransactionOutcome::Replay(outcome_json)));
    }
    Err(AppError::ChangeConflict(format!(
        "change_id {} was already used with different actor or input",
        input.change_id
    )))
}

async fn record_resolution_conflict(
    connection: &mut SqliteConnection,
    input: &ResolveInput,
    receipt: &ReceiptRow,
    version: i64,
    reason: &str,
    detail: Value,
) -> Result<ResolveTransactionOutcome, AppError> {
    let detail_json = serde_json::to_string(&detail)?;
    sqlx::query(
        "INSERT OR IGNORE INTO resolution_conflicts \
         (receipt_id, change_id, actor, reason, detail_json) VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(receipt.id)
    .bind(&input.change_id)
    .bind(&input.actor)
    .bind(reason)
    .bind(&detail_json)
    .execute(&mut *connection)
    .await?;
    let dispositions = load_dispositions(connection, receipt.id).await?;
    let resolved = resolved_intervals(&dispositions)?;
    let pending = unresolved_segments(&receipt.text, &resolved);
    let conflict_value = detail.clone();
    let body = json!({
        "error": "conflict",
        "status": "conflict",
        "message": format!("{reason}: {detail}"),
        "receipt": receipt.id,
        "change_id": input.change_id,
        "reason": reason,
        "detail": detail,
        "conflict": conflict_value,
        "version": version,
        "pending": pending,
    });
    Ok(ResolveTransactionOutcome::Conflict(CommandReply::rejected(
        &body,
    )?))
}
