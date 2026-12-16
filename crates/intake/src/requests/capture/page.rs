use super::{CaptureInput, capture_in_transaction};
use crate::{
    db,
    error::{AppError, CommandReply},
    fault,
    messaging::checkpoints::{self, Checkpoint},
};
use serde::Deserialize;
use serde_json::json;
use sqlx::SqliteConnection;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Message {
    seq: i64,
    text: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Page {
    source: String,
    observed_at: i64,
    state: String,
    epoch: Option<String>,
    after: Option<i64>,
    replay: Option<checkpoints::Replay>,
    through: Option<i64>,
    activity_at: Option<i64>,
    #[serde(default)]
    backlog: bool,
    #[serde(default)]
    messages: Vec<Message>,
}

async fn apply(db: &mut SqliteConnection, page: Page) -> Result<CommandReply, AppError> {
    if page.source.trim().is_empty() || page.observed_at < 0 || page.messages.len() > 200 {
        return Err(AppError::Invalid("invalid feed page".into()));
    }
    let captured = page.messages.len();
    let mut cursor = checkpoints::read(db, &page.source)
        .await?
        .unwrap_or(Checkpoint {
            source: page.source,
            epoch: None,
            through: 0,
            position: 0,
            observed_at: 0,
            activity_at: None,
            state: String::new(),
            backlog: false,
        });
    if page
        .activity_at
        .is_some_and(|t| t < 0 || t > page.observed_at)
        || page.observed_at < cursor.observed_at
    {
        return Err(AppError::Conflict("older observation".into()));
    }
    cursor.observed_at = page.observed_at;
    if matches!(page.state.as_str(), "unavailable" | "gap") {
        if !page.messages.is_empty()
            || page.after.is_some()
            || page.through.is_some()
            || page.epoch.is_some()
            || page.replay.is_some()
        {
            return Err(AppError::Invalid(
                "feed failures cannot advance history".into(),
            ));
        }
    } else {
        if !matches!(
            page.state.as_str(),
            "idle" | "running" | "permission" | "error" | "stopped" | "unknown"
        ) {
            return Err(AppError::Invalid("invalid session state".into()));
        }
        let epoch = page
            .epoch
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| AppError::Invalid("missing epoch".into()))?;
        let end = page
            .through
            .ok_or_else(|| AppError::Invalid("missing end cursor".into()))?;
        if let Some(proof) = &page.replay {
            cursor.through = cursor.verify_replay(db, proof, &epoch, page.after).await?;
        } else if cursor.epoch.as_ref().is_some_and(|prior| prior != &epoch) {
            return Err(AppError::Conflict("history changed".into()));
        }
        if page.after != Some(cursor.through) || end < cursor.through {
            return Err(AppError::Conflict(
                "history changed or cursor is stale".into(),
            ));
        }
        for message in page.messages {
            if message.seq <= cursor.through || message.seq > end {
                return Err(AppError::Invalid("message outside ordered page".into()));
            }
            cursor.position = cursor
                .position
                .checked_add(1)
                .ok_or_else(|| AppError::Invalid("position overflow".into()))?;
            let event = CaptureInput {
                source: cursor.source.clone(),
                id: format!("{epoch}:{}", message.seq),
                position: cursor.position,
                text: message.text,
            };
            if !capture_in_transaction(db, &event).await?.success {
                return Err(AppError::Conflict("receipt conflicts with feed".into()));
            }
            cursor.through = message.seq;
        }
        cursor.epoch = Some(epoch);
        cursor.through = end;
        cursor.activity_at = cursor.activity_at.max(page.activity_at);
        cursor.backlog = page.backlog;
    }
    cursor.state = page.state;
    checkpoints::save(db, &cursor).await?;
    CommandReply::ok(&json!({"feed":cursor,"captured":captured}))
}

pub(crate) async fn sync(db: &mut SqliteConnection, page: Page) -> Result<CommandReply, AppError> {
    db::begin_immediate(db).await?;
    match apply(db, page).await {
        Ok(reply) => {
            fault::crash_if("before_sync_commit");
            db::commit(db).await?;
            fault::crash_if("after_sync_commit");
            Ok(reply)
        }
        Err(error) => {
            db::rollback(db).await?;
            Err(error)
        }
    }
}
