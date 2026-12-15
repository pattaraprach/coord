use super::{CaptureInput, SourceState, history::source_state};
use crate::error::AppError;
use sqlx::SqliteConnection;
#[derive(Debug)]
pub(crate) enum CaptureDecision {
    New {
        receipt_id: i64,
        source_state: SourceState,
    },
    Duplicate {
        receipt_id: i64,
        text: String,
        source_state: SourceState,
    },
    Conflict {
        existing_receipt: i64,
        existing_text: String,
        reason: String,
        source_state: SourceState,
    },
}

pub(crate) async fn capture_event(
    connection: &mut SqliteConnection,
    input: &CaptureInput,
    _permit: crate::requests::CapturePermit,
) -> Result<CaptureDecision, AppError> {
    if input.text.trim().is_empty() {
        return Err(AppError::Invalid("message text is empty".into()));
    }
    if input.source.trim().is_empty() {
        return Err(AppError::Invalid("source must not be empty".into()));
    }
    if input.id.trim().is_empty() {
        return Err(AppError::Invalid("event id must not be empty".into()));
    }
    if input.position < 1 {
        return Err(AppError::Invalid("position must be at least 1".into()));
    }

    let existing_by_id: Option<(i64, i64, String)> = sqlx::query_as(
        "SELECT id, position, text FROM receipts WHERE source = ?1 AND event_id = ?2",
    )
    .bind(&input.source)
    .bind(&input.id)
    .fetch_optional(&mut *connection)
    .await?;

    if let Some((receipt_id, position, text)) = existing_by_id {
        if position == input.position && text == input.text {
            let source_state = source_state(connection, &input.source).await?;
            return Ok(CaptureDecision::Duplicate {
                receipt_id,
                text,
                source_state,
            });
        }
        let reason = if text == input.text {
            "event id was already captured at a different position"
        } else {
            "event id was already captured with different content"
        };
        record_source_conflict(connection, input, receipt_id, reason).await?;
        let source_state = source_state(connection, &input.source).await?;
        return Ok(CaptureDecision::Conflict {
            existing_receipt: receipt_id,
            existing_text: text,
            reason: reason.into(),
            source_state,
        });
    }

    let existing_at_position: Option<(i64, String, String)> = sqlx::query_as(
        "SELECT id, event_id, text FROM receipts WHERE source = ?1 AND position = ?2",
    )
    .bind(&input.source)
    .bind(input.position)
    .fetch_optional(&mut *connection)
    .await?;

    if let Some((receipt_id, _event_id, text)) = existing_at_position {
        let reason = "position was already captured by another event";
        record_source_conflict(connection, input, receipt_id, reason).await?;
        let source_state = source_state(connection, &input.source).await?;
        return Ok(CaptureDecision::Conflict {
            existing_receipt: receipt_id,
            existing_text: text,
            reason: reason.into(),
            source_state,
        });
    }

    sqlx::query("INSERT INTO sources (name) VALUES (?1) ON CONFLICT(name) DO NOTHING")
        .bind(&input.source)
        .execute(&mut *connection)
        .await?;

    let insert = sqlx::query(
        "INSERT INTO receipts (source, event_id, position, text) VALUES (?1, ?2, ?3, ?4)",
    )
    .bind(&input.source)
    .bind(&input.id)
    .bind(input.position)
    .bind(&input.text)
    .execute(&mut *connection)
    .await?;
    let receipt_id = insert.last_insert_rowid();

    let mut source_state = source_state(connection, &input.source).await?;
    source_state.last_position = source_state.last_position.max(input.position);
    source_state.contiguous_position = source_state
        .gaps
        .first()
        .map_or(source_state.last_position, |gap| gap.first - 1);
    sqlx::query("UPDATE sources SET last_position = ?1, contiguous_position = ?2 WHERE name = ?3")
        .bind(source_state.last_position)
        .bind(source_state.contiguous_position)
        .bind(&input.source)
        .execute(&mut *connection)
        .await?;
    Ok(CaptureDecision::New {
        receipt_id,
        source_state,
    })
}

async fn record_source_conflict(
    connection: &mut SqliteConnection,
    input: &CaptureInput,
    existing_receipt: i64,
    reason: &str,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT OR IGNORE INTO source_conflicts \
         (source, event_id, position, text, existing_receipt, reason) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )
    .bind(&input.source)
    .bind(&input.id)
    .bind(input.position)
    .bind(&input.text)
    .bind(existing_receipt)
    .bind(reason)
    .execute(&mut *connection)
    .await?;
    Ok(())
}
