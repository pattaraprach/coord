mod page;
use crate::error::{AppError, CommandReply};
use crate::messaging::{CaptureDecision, CaptureInput};
use crate::{db, fault, messaging};
pub(crate) use page::sync;
use sqlx::SqliteConnection;

pub(crate) struct CapturePermit(());
pub(crate) async fn capture(
    connection: &mut SqliteConnection,
    input: &CaptureInput,
) -> Result<CommandReply, AppError> {
    db::begin_immediate(connection).await?;
    let result = capture_in_transaction(connection, input).await;
    match result {
        Ok(reply) => {
            fault::crash_if("before_commit");
            db::commit(connection).await?;
            fault::crash_if("after_commit");
            Ok(reply)
        }
        Err(error) => {
            db::rollback(connection).await?;
            Err(error)
        }
    }
}

async fn capture_in_transaction(
    connection: &mut SqliteConnection,
    input: &CaptureInput,
) -> Result<CommandReply, AppError> {
    let decision = messaging::capture_event(connection, input, CapturePermit(())).await?;
    if let CaptureDecision::New { receipt_id, .. } = &decision {
        create_triage(connection, *receipt_id).await?;
    }
    let (body, success) = messaging::capture_response_json(input, &decision);
    if success {
        CommandReply::ok(&body)
    } else {
        CommandReply::rejected(&body)
    }
}

async fn create_triage(connection: &mut SqliteConnection, receipt_id: i64) -> Result<(), AppError> {
    sqlx::query("INSERT INTO intake_state (receipt_id, version) VALUES (?1, 0)")
        .bind(receipt_id)
        .execute(&mut *connection)
        .await?;
    Ok(())
}
