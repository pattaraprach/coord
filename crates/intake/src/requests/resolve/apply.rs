use super::plan::{PlannedAction, PlannedKind};
use super::{ResolveInput, ResolveTransactionOutcome};
use crate::error::{AppError, CommandReply};
use crate::requests::dispositions::{load_dispositions, resolved_intervals};
use crate::{fault, messaging::ReceiptRow};
use coord_domain::{ByteRange, unresolved_segments};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::collections::BTreeMap;
struct NewDisposition<'a> {
    receipt_id: i64,
    change_id: &'a str,
    actor: &'a str,
    seq: i64,
    kind: &'a str,
    passage: &'a str,
    range: ByteRange,
    request_id: Option<i64>,
    revision: Option<i64>,
    title: Option<&'a str>,
    deliverables: Option<&'a [String]>,
    criteria: Option<&'a BTreeMap<String, Vec<String>>>,
    reason: Option<&'a str>,
}

fn to_i64(value: usize, field: &str) -> Result<i64, AppError> {
    i64::try_from(value).map_err(|_| AppError::Invalid(format!("{field} is out of range: {value}")))
}

async fn insert_disposition(
    connection: &mut SqliteConnection,
    disposition: &NewDisposition<'_>,
) -> Result<(), AppError> {
    let deliverables_json = disposition
        .deliverables
        .map(serde_json::to_string)
        .transpose()?;
    let criteria_json = disposition
        .criteria
        .map(serde_json::to_string)
        .transpose()?;
    sqlx::query(
        "INSERT INTO dispositions \
         (receipt_id, change_id, actor, seq, kind, passage, start_byte, end_byte, \
          request_id, revision, title, deliverables_json, criteria_json, reason) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
    )
    .bind(disposition.receipt_id)
    .bind(disposition.change_id)
    .bind(disposition.actor)
    .bind(disposition.seq)
    .bind(disposition.kind)
    .bind(disposition.passage)
    .bind(to_i64(disposition.range.start, "start_byte")?)
    .bind(to_i64(disposition.range.end, "end_byte")?)
    .bind(disposition.request_id)
    .bind(disposition.revision)
    .bind(disposition.title)
    .bind(deliverables_json)
    .bind(criteria_json)
    .bind(disposition.reason)
    .execute(&mut *connection)
    .await?;
    Ok(())
}

async fn insert_deliverables(
    connection: &mut SqliteConnection,
    request_id: i64,
    revision: i64,
    deliverables: &[String],
    criteria: &BTreeMap<String, Vec<String>>,
) -> Result<(), AppError> {
    for (index, name) in deliverables.iter().enumerate() {
        let position = i64::try_from(index + 1)
            .map_err(|_| AppError::Invalid("too many deliverables".into()))?;
        let list = criteria.get(name).cloned().unwrap_or_default();
        let criteria_json = serde_json::to_string(&list)?;
        sqlx::query(
            "INSERT INTO deliverables (request_id, revision, position, name, criteria_json) \
             VALUES (?1, ?2, ?3, ?4, ?5)",
        )
        .bind(request_id)
        .bind(revision)
        .bind(position)
        .bind(name)
        .bind(criteria_json)
        .execute(&mut *connection)
        .await?;
    }
    Ok(())
}

async fn apply_action(
    connection: &mut SqliteConnection,
    input: &ResolveInput,
    planned: &PlannedAction,
) -> Result<Value, AppError> {
    let mut entry = NewDisposition {
        receipt_id: input.receipt,
        change_id: &input.change_id,
        actor: &input.actor,
        seq: planned.seq,
        range: planned.range,
        kind: "pending",
        passage: "",
        request_id: None,
        revision: None,
        title: None,
        deliverables: None,
        criteria: None,
        reason: None,
    };
    let result = match &planned.kind {
        PlannedKind::Pending { passage } => {
            entry.passage = passage;
            json!({"kind":"pending","passage":passage,"pending":true})
        }
        PlannedKind::NoWork { passage, reason } => {
            entry.passage = passage;
            entry.kind = "no_work";
            entry.reason = Some(reason);
            json!({"kind":"no_work","passage":passage,"reason":reason,"actor":input.actor})
        }
        PlannedKind::New { .. } | PlannedKind::Amend { .. } => {
            return write_revision(connection, entry, &planned.kind).await;
        }
    };
    insert_disposition(connection, &entry).await?;
    Ok(result)
}

async fn open_request(
    connection: &mut SqliteConnection,
    receipt: i64,
    title: Option<&str>,
) -> Result<(i64, String), AppError> {
    let id = sqlx::query(
        "INSERT INTO requests (title,current_revision,created_receipt) VALUES (?1,1,?2)",
    )
    .bind(title.unwrap_or_default())
    .bind(receipt)
    .execute(&mut *connection)
    .await?
    .last_insert_rowid();
    let title = if let Some(t) = title {
        t.to_owned()
    } else {
        let t = format!("Request {id}");
        sqlx::query("UPDATE requests SET title=?1 WHERE id=?2")
            .bind(&t)
            .bind(id)
            .execute(&mut *connection)
            .await?;
        t
    };
    Ok((id, title))
}

async fn write_revision(
    connection: &mut SqliteConnection,
    entry: NewDisposition<'_>,
    kind: &PlannedKind,
) -> Result<Value, AppError> {
    let (request, revision, base, title, passage, deliverables, criteria) = match kind {
        PlannedKind::New {
            passage,
            title,
            deliverables,
            criteria,
        } => {
            let (id, title) = open_request(connection, entry.receipt_id, title.as_deref()).await?;
            (id, 1, None, title, passage, deliverables, criteria)
        }
        PlannedKind::Amend {
            request,
            new_revision,
            base_revision,
            title,
            passage,
            deliverables,
            criteria,
        } => {
            let update = sqlx::query(
                "UPDATE requests SET title=?1,current_revision=?2
                 WHERE id=?3 AND current_revision=?4",
            )
            .bind(title)
            .bind(new_revision)
            .bind(request)
            .bind(base_revision)
            .execute(&mut *connection)
            .await?;
            if update.rows_affected() != 1 {
                return Err(AppError::Conflict(
                    "concurrent amendment changed the request revision".into(),
                ));
            }
            (
                *request,
                *new_revision,
                Some(*base_revision),
                title.clone(),
                passage,
                deliverables,
                criteria,
            )
        }
        _ => {
            return Err(AppError::Invalid(
                "a revision needs a new or amended request".into(),
            ));
        }
    };
    sqlx::query(
        "INSERT INTO revisions (request_id,revision,title,receipt_id,base_revision)
         VALUES (?1,?2,?3,?4,?5)",
    )
    .bind(request)
    .bind(revision)
    .bind(&title)
    .bind(entry.receipt_id)
    .bind(base)
    .execute(&mut *connection)
    .await?;
    insert_deliverables(connection, request, revision, deliverables, criteria).await?;
    let tag = if base.is_some() { "amend" } else { "new" };
    let revision_entry = NewDisposition {
        kind: tag,
        passage,
        request_id: Some(request),
        revision: Some(revision),
        title: Some(&title),
        deliverables: Some(deliverables),
        criteria: Some(criteria),
        ..entry
    };
    insert_disposition(connection, &revision_entry).await?;
    if base.is_some() {
        fault::crash_if("after_amend");
    }
    let mut response = json!({"kind":tag,"passage":passage,"request":request,"revision":revision,"title":title,
        "deliverables":deliverables,"criteria":criteria,"receipt":entry.receipt_id});
    if let Some(previous) = base {
        response["base_revision"] = json!(previous);
    }
    Ok(response)
}
pub(super) async fn apply_plan(
    connection: &mut SqliteConnection,
    input: &ResolveInput,
    receipt: &ReceiptRow,
    version: i64,
    plan: Vec<PlannedAction>,
) -> Result<ResolveTransactionOutcome, AppError> {
    let mut actions = Vec::with_capacity(plan.len());

    for action in &plan {
        actions.push(apply_action(connection, input, action).await?);
    }
    let updated = load_dispositions(connection, receipt.id).await?;
    let resolved = resolved_intervals(&updated)?;
    let pending = unresolved_segments(&receipt.text, &resolved);
    let new_version = version
        .checked_add(1)
        .ok_or_else(|| AppError::Invalid("receipt version overflow".into()))?;
    let status = if pending.is_empty() {
        "resolved"
    } else {
        "pending"
    };
    let outcome = json!({
        "status": status,
        "receipt": receipt.id,
        "version": new_version,
        "receipt_version": new_version,
        "change_id": input.change_id,
        "actor": input.actor,
        "actions": actions,
        "pending": pending,
        "fully_resolved": pending.is_empty(),
    });
    let outcome_json = serde_json::to_string(&outcome)?;
    sqlx::query(
        "INSERT INTO changes (change_id, actor, input_json, outcome_json, receipt_id) \
         VALUES (?1, ?2, ?3, ?4, ?5)",
    )
    .bind(&input.change_id)
    .bind(&input.actor)
    .bind(serde_json::to_string(&serde_json::to_value(input)?)?)
    .bind(&outcome_json)
    .bind(receipt.id)
    .execute(&mut *connection)
    .await?;
    let update =
        sqlx::query("UPDATE intake_state SET version = ?1 WHERE receipt_id = ?2 AND version = ?3")
            .bind(new_version)
            .bind(receipt.id)
            .bind(version)
            .execute(&mut *connection)
            .await?;
    if update.rows_affected() != 1 {
        return Err(AppError::Conflict(
            "receipt version changed while resolving".into(),
        ));
    }
    Ok(ResolveTransactionOutcome::Applied(CommandReply {
        json: outcome_json,
        success: true,
    }))
}
