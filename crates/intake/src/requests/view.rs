use crate::error::AppError;
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection};
mod history;
use super::dispositions::{Disposition, load_dispositions, resolved_intervals};
use crate::messaging::{self, ReceiptRow};
use coord_domain::unresolved_segments;
use history::{load_requests, request_json, revision_json};
use std::collections::BTreeSet;

pub(crate) async fn pending_ids(db: &mut SqliteConnection) -> Result<Vec<i64>, AppError> {
    Ok(sqlx::query_scalar(
        "SELECT i.receipt_id FROM intake_state i WHERE NOT EXISTS (SELECT 1 FROM changes c \
        WHERE c.receipt_id=i.receipt_id AND json_extract(c.outcome_json,'$.fully_resolved')=1)",
    )
    .fetch_all(db)
    .await?)
}

pub(crate) async fn owner_board(db: &mut SqliteConnection) -> Result<Value, AppError> {
    let pending: BTreeSet<_> = pending_ids(db).await?.into_iter().collect();
    let reviewed: BTreeSet<i64> =
        sqlx::query_scalar("SELECT receipt_id FROM intake_state WHERE version>0")
            .fetch_all(&mut *db)
            .await?
            .into_iter()
            .collect();
    let mut messages = Vec::new();
    let mut history = Vec::new();
    for row in messaging::list_receipts(db).await?.into_iter().rev() {
        if pending.contains(&row.id) {
            let mut message = json!({"id":row.id,"source":row.source,"text":row.text});
            if reviewed.contains(&row.id) {
                message["reviewed"] = json!(true);
            }
            messages.push(message);
        }
        if reviewed.contains(&row.id) {
            for part in load_dispositions(db, row.id).await? {
                if part.kind != "pending" {
                    history.push(json!({
                        "receipt":row.id, "source":row.source, "quote":part.passage,
                        "request":part.request_id, "revision":part.revision,
                        "kind":part.kind,"reason":part.reason
                    }));
                }
            }
        }
    }
    let requests: Vec<_> = load_requests(db)
        .await?
        .into_iter()
        .map(|r| {
            json!({
                "id":r["id"], "title":r["title"], "revision":r["revision"],
                "status":r["status"], "missing":r["missing"], "next_action":r["next_action"],
                "receipts":r["receipts"], "deliverables":r["deliverables"],
                "cancellation":r["cancellation"]
            })
        })
        .collect();
    let suggestions = super::suggestions::active(db, &reviewed, &mut history).await?;
    Ok(json!({"requests":requests,"messages":messages,"suggestions":suggestions,"history":history}))
}

fn parse_json_or_null(raw: Option<&str>) -> Result<Value, AppError> {
    Ok(raw
        .map(serde_json::from_str)
        .transpose()?
        .unwrap_or(Value::Null))
}

fn disposition_json(disposition: &Disposition) -> Result<Value, AppError> {
    Ok(json!({
        "change_id": &disposition.change_id,
        "actor": &disposition.actor,
        "seq": disposition.seq,
        "kind": &disposition.kind,
        "passage": &disposition.passage,
        "start": disposition.start_byte,
        "end": disposition.end_byte,
        "request": disposition.request_id,
        "request_id": disposition.request_id,
        "revision": disposition.revision,
        "title": &disposition.title,
        "reason": &disposition.reason,
        "deliverables": parse_json_or_null(disposition.deliverables_json.as_deref())?,
        "criteria": parse_json_or_null(disposition.criteria_json.as_deref())?,
        "resolved": disposition.kind != "pending",
    }))
}

async fn receipt_json(
    connection: &mut SqliteConnection,
    receipt: &ReceiptRow,
) -> Result<Value, AppError> {
    let version: i64 = sqlx::query_scalar("SELECT version FROM intake_state WHERE receipt_id = ?1")
        .bind(receipt.id)
        .fetch_one(&mut *connection)
        .await?;
    let dispositions = load_dispositions(connection, receipt.id).await?;
    let resolved = resolved_intervals(&dispositions)?;
    let pending = unresolved_segments(&receipt.text, &resolved);
    let status = if pending.is_empty() {
        "resolved"
    } else {
        "pending"
    };
    let disposition_values: Vec<Value> = dispositions
        .iter()
        .map(disposition_json)
        .collect::<Result<_, _>>()?;
    let links: Vec<Value> = dispositions
        .iter()
        .filter_map(|disposition| {
            disposition.request_id.map(|request_id| {
                json!({
                    "receipt": receipt.id,
                    "request": request_id,
                    "revision": disposition.revision,
                    "kind": disposition.kind,
                    "change_id": disposition.change_id,
                })
            })
        })
        .collect();
    let (next_actor, next_action, next_check) = if pending.is_empty() {
        (Value::Null, Value::Null, Value::Null)
    } else {
        (
            json!("owner"),
            json!(format!("resolve pending input: {}", pending.join(" | "))),
            json!("owner reviews the pending phrase before work starts"),
        )
    };
    Ok(json!({
        "id": receipt.id,
        "receipt": receipt.id,
        "source": receipt.source,
        "event_id": receipt.event_id,
        "position": receipt.position,
        "text": receipt.text,
        "original_text": receipt.text,
        "status": status,
        "version": version,
        "pending": pending,
        "unresolved": pending,
        "fully_resolved": pending.is_empty(),
        "is_pending": !pending.is_empty(),
        "dispositions": disposition_values,
        "parts": disposition_values,
        "links": links,
        "actor": next_actor,
        "next_actor": next_actor,
        "next_action": next_action,
        "next_check": next_check,
    }))
}

async fn resolution_conflicts(
    connection: &mut SqliteConnection,
    receipts: &[ReceiptRow],
) -> Result<Vec<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT c.receipt_id, c.change_id, c.actor, c.reason, c.detail_json \
         FROM resolution_conflicts c ORDER BY c.id",
    )
    .fetch_all(&mut *connection)
    .await?;
    let mut conflicts = Vec::with_capacity(rows.len());
    for row in rows {
        let detail_json: String = row.get("detail_json");
        let detail: Value = serde_json::from_str(&detail_json)?;
        let id: i64 = row.try_get("receipt_id")?;
        let index = receipts.binary_search_by_key(&id, |r| r.id).map_err(|_| {
            AppError::NotFound(format!("missing receipt {id} for resolution conflict"))
        })?;
        let original_text = &receipts[index].text;
        conflicts.push(json!({
            "kind": "resolution",
            "receipt": row.get::<i64, _>("receipt_id"),
            "change_id": row.get::<String, _>("change_id"),
            "actor": row.get::<String, _>("actor"),
            "reason": row.get::<String, _>("reason"),
            "detail": detail.clone(),
            "conflict": detail,
            "original_text": original_text,
            "text": original_text,
        }));
    }
    Ok(conflicts)
}

pub(crate) fn empty_inbox() -> Value {
    json!({
        "requests": [],
        "receipts": [],
        "sources": [],
        "conflicts": [],
    })
}

pub(crate) async fn inbox(connection: &mut SqliteConnection) -> Result<Value, AppError> {
    let requests = load_requests(connection).await?;
    let receipt_rows = messaging::list_receipts(connection).await?;
    let mut receipts = Vec::with_capacity(receipt_rows.len());
    for receipt in &receipt_rows {
        receipts.push(receipt_json(connection, receipt).await?);
    }
    let source_rows = messaging::list_source_states(connection).await?;
    let mut sources = Vec::with_capacity(source_rows.len());
    for source in source_rows {
        let receipt_ids = messaging::source_receipt_ids(connection, &source.name).await?;
        let receipt_count = receipt_ids.len();
        sources.push(json!({
            "source": source.name,
            "name": source.name,
            "position": source.contiguous_position,
            "contiguous_position": source.contiguous_position,
            "acknowledged_position": source.contiguous_position,
            "last_position": source.last_position,
            "expected_next": source.contiguous_position.checked_add(1),
            "gaps": source.gap_ranges(),
            "receipts": receipt_ids,
            "receipt_count": receipt_count,
        }));
    }
    let mut conflicts = messaging::identity_conflicts(connection).await?;
    conflicts.extend(resolution_conflicts(connection, &receipt_rows).await?);
    Ok(json!({
        "requests": requests,
        "receipts": receipts,
        "sources": sources,
        "conflicts": conflicts,
    }))
}

pub(crate) async fn inspect(
    connection: &mut SqliteConnection,
    receipt_id: i64,
) -> Result<Value, AppError> {
    let receipt = messaging::get_receipt(connection, receipt_id)
        .await?
        .ok_or_else(|| AppError::NotFound(format!("receipt {receipt_id} was not found")))?;
    let mut detail = receipt_json(connection, &receipt).await?;
    let rows = sqlx::query(
        "SELECT request_id, revision, title, receipt_id, base_revision \
         FROM revisions WHERE receipt_id = ?1 ORDER BY request_id, revision",
    )
    .bind(receipt_id)
    .fetch_all(&mut *connection)
    .await?;
    let mut linked_revisions = Vec::with_capacity(rows.len());
    let mut request_ids = BTreeSet::new();
    for row in rows {
        let request_id: i64 = row.get("request_id");
        let revision: i64 = row.get("revision");
        let title: String = row.get("title");
        let linked_receipt: i64 = row.get("receipt_id");
        let base_revision: Option<i64> = row.get("base_revision");
        request_ids.insert(request_id);
        linked_revisions.push(
            revision_json(
                connection,
                request_id,
                revision,
                &title,
                linked_receipt,
                base_revision,
            )
            .await?,
        );
    }
    let mut linked_requests = Vec::with_capacity(request_ids.len());
    for request_id in request_ids {
        let row = sqlx::query(
            "SELECT id, title, current_revision, created_receipt FROM requests WHERE id = ?1",
        )
        .bind(request_id)
        .fetch_optional(&mut *connection)
        .await?;
        if let Some(row) = row {
            let id: i64 = row.get("id");
            let title: String = row.get("title");
            let current_revision: i64 = row.get("current_revision");
            let created_receipt: i64 = row.get("created_receipt");
            linked_requests.push(
                request_json(connection, id, &title, current_revision, created_receipt).await?,
            );
        }
    }
    if let Some(object) = detail.as_object_mut() {
        object.insert("linked_revisions".into(), json!(linked_revisions));
        object.insert("requests".into(), json!(linked_requests));
    }
    Ok(detail)
}
