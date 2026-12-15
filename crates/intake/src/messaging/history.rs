use super::{ReceiptRow, SourceState};
use crate::error::AppError;
use coord_domain::gaps_for;
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection};
pub(super) async fn source_state(
    connection: &mut SqliteConnection,
    source: &str,
) -> Result<SourceState, AppError> {
    let row = sqlx::query("SELECT last_position, contiguous_position FROM sources WHERE name = ?1")
        .bind(source)
        .fetch_optional(&mut *connection)
        .await?;
    let (last_position, contiguous) = match row {
        Some(row) => (
            row.try_get::<i64, _>("last_position")?,
            row.try_get::<i64, _>("contiguous_position")?,
        ),
        None => (0, 0),
    };
    let positions: Vec<i64> = sqlx::query_scalar(
        "SELECT position FROM receipts WHERE source = ?1 AND position > ?2 ORDER BY position",
    )
    .bind(source)
    .bind(contiguous)
    .fetch_all(&mut *connection)
    .await?;
    let gaps = gaps_for(contiguous, &positions);
    Ok(SourceState {
        name: source.to_owned(),
        last_position,
        contiguous_position: contiguous,
        gaps,
    })
}

pub(crate) async fn source_receipt_ids(
    connection: &mut SqliteConnection,
    source: &str,
) -> Result<Vec<i64>, AppError> {
    let ids = sqlx::query_scalar("SELECT id FROM receipts WHERE source = ?1 ORDER BY position, id")
        .bind(source)
        .fetch_all(&mut *connection)
        .await?;
    Ok(ids)
}

pub(crate) async fn list_source_states(
    connection: &mut SqliteConnection,
) -> Result<Vec<SourceState>, AppError> {
    let names: Vec<String> = sqlx::query_scalar("SELECT name FROM sources ORDER BY name")
        .fetch_all(&mut *connection)
        .await?;
    let mut states = Vec::with_capacity(names.len());
    for name in names {
        states.push(source_state(connection, &name).await?);
    }
    Ok(states)
}

pub(crate) async fn get_receipt(
    connection: &mut SqliteConnection,
    receipt_id: i64,
) -> Result<Option<ReceiptRow>, AppError> {
    let row =
        sqlx::query("SELECT id, source, event_id, position, text FROM receipts WHERE id = ?1")
            .bind(receipt_id)
            .fetch_optional(&mut *connection)
            .await?;
    Ok(row.as_ref().map(receipt_from_row))
}

pub(crate) async fn list_receipts(
    connection: &mut SqliteConnection,
) -> Result<Vec<ReceiptRow>, AppError> {
    let rows = sqlx::query("SELECT id, source, event_id, position, text FROM receipts ORDER BY id")
        .fetch_all(&mut *connection)
        .await?;
    let mut receipts = Vec::with_capacity(rows.len());
    for row in &rows {
        receipts.push(receipt_from_row(row));
    }
    Ok(receipts)
}

fn receipt_from_row(row: &sqlx::sqlite::SqliteRow) -> ReceiptRow {
    ReceiptRow {
        id: row.get("id"),
        source: row.get("source"),
        event_id: row.get("event_id"),
        position: row.get("position"),
        text: row.get("text"),
    }
}

pub(crate) async fn identity_conflicts(
    connection: &mut SqliteConnection,
) -> Result<Vec<Value>, AppError> {
    let rows = sqlx::query(
        "SELECT c.source, c.event_id, c.position, c.text, c.existing_receipt, c.reason, \
         r.text AS original_text \
         FROM source_conflicts c JOIN receipts r ON r.id = c.existing_receipt \
         ORDER BY c.id",
    )
    .fetch_all(&mut *connection)
    .await?;
    let mut conflicts = Vec::with_capacity(rows.len());
    for row in rows {
        conflicts.push(json!({
            "kind": "identity",
            "source": row.get::<String, _>("source"),
            "event_id": row.get::<String, _>("event_id"),
            "position": row.get::<i64, _>("position"),
            "text": row.get::<String, _>("text"),
            "conflicting_text": row.get::<String, _>("text"),
            "existing_receipt": row.get::<i64, _>("existing_receipt"),
            "receipt": row.get::<i64, _>("existing_receipt"),
            "original_text": row.get::<String, _>("original_text"),
            "reason": row.get::<String, _>("reason"),
        }));
    }
    Ok(conflicts)
}
