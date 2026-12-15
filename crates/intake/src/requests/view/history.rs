use crate::error::AppError;
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection};
fn deliverable_json(name: &str, criteria: &[String]) -> Value {
    let action = format!("produce {name}");
    let check = format!("owner verifies {name} with evidence");
    json!({
        "name": name,
        "criteria": criteria,
        "status": "open",
        "actor": "worker",
        "next_actor": "worker",
        "next_action": action,
        "next_check": check,
        "action": action,
        "check": check,
        "evidence": [],
        "has_evidence": false,
    })
}

pub(super) async fn revision_json(
    connection: &mut SqliteConnection,
    request_id: i64,
    revision: i64,
    title: &str,
    receipt_id: i64,
    base_revision: Option<i64>,
) -> Result<Value, AppError> {
    let rows = sqlx::query(
        "SELECT name, criteria_json FROM deliverables \
         WHERE request_id = ?1 AND revision = ?2 ORDER BY position",
    )
    .bind(request_id)
    .bind(revision)
    .fetch_all(&mut *connection)
    .await?;
    let mut deliverables = Vec::with_capacity(rows.len());
    let mut criteria_map = serde_json::Map::new();
    for row in rows {
        let name: String = row.get("name");
        let criteria_json: String = row.get("criteria_json");
        let criteria: Vec<String> = serde_json::from_str(&criteria_json)?;
        criteria_map.insert(name.clone(), json!(criteria));
        deliverables.push(deliverable_json(&name, &criteria));
    }
    Ok(json!({
        "request": request_id,
        "request_id": request_id,
        "revision": revision,
        "title": title,
        "receipt": receipt_id,
        "receipt_id": receipt_id,
        "base_revision": base_revision,
        "deliverables": deliverables,
        "criteria": Value::Object(criteria_map),
    }))
}

pub(super) async fn request_json(
    connection: &mut SqliteConnection,
    request_id: i64,
    title: &str,
    current_revision: i64,
    created_receipt: i64,
) -> Result<Value, AppError> {
    let rows = sqlx::query(
        "SELECT revision, title, receipt_id, base_revision FROM revisions \
         WHERE request_id = ?1 ORDER BY revision",
    )
    .bind(request_id)
    .fetch_all(&mut *connection)
    .await?;
    let mut revisions = Vec::with_capacity(rows.len());
    let mut receipt_ids: Vec<i64> = Vec::new();
    let mut links = Vec::new();
    let mut current_deliverables = Value::Array(Vec::new());
    let mut current_receipt = created_receipt;
    for row in rows {
        let revision: i64 = row.get("revision");
        let revision_title: String = row.get("title");
        let receipt_id: i64 = row.get("receipt_id");
        let base_revision: Option<i64> = row.get("base_revision");
        let revision_value = revision_json(
            connection,
            request_id,
            revision,
            &revision_title,
            receipt_id,
            base_revision,
        )
        .await?;
        if revision == current_revision {
            current_deliverables = revision_value
                .get("deliverables")
                .cloned()
                .unwrap_or(Value::Array(Vec::new()));
            current_receipt = receipt_id;
        }
        if !receipt_ids.contains(&receipt_id) {
            receipt_ids.push(receipt_id);
        }
        links.push(json!({"receipt": receipt_id, "revision": revision}));
        revisions.push(revision_value);
    }
    Ok(json!({
        "id": request_id,
        "request": request_id,
        "title": title,
        "current_revision": current_revision,
        "revision": current_revision,
        "created_receipt": created_receipt,
        "receipt": current_receipt,
        "receipts": receipt_ids,
        "revisions": revisions,
        "deliverables": current_deliverables,
        "links": links,
        "status": "open",
        "actor": "worker",
        "next_actor": "worker",
        "next_action": "produce current deliverables",
        "next_check": "owner verifies each deliverable has evidence",
        "evidence": [],
        "has_evidence": false,
    }))
}

pub(super) async fn load_requests(
    connection: &mut SqliteConnection,
) -> Result<Vec<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT id, title, current_revision, created_receipt FROM requests ORDER BY id",
    )
    .fetch_all(&mut *connection)
    .await?;
    let mut requests = Vec::with_capacity(rows.len());
    for row in rows {
        let id: i64 = row.get("id");
        let title: String = row.get("title");
        let current_revision: i64 = row.get("current_revision");
        let created_receipt: i64 = row.get("created_receipt");
        requests
            .push(request_json(connection, id, &title, current_revision, created_receipt).await?);
    }
    Ok(requests)
}
