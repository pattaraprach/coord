use crate::{
    db,
    error::{AppError, CommandReply},
};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::collections::BTreeSet;

pub(crate) async fn latest(
    db: &mut SqliteConnection,
) -> Result<(Option<i64>, Vec<Value>), AppError> {
    let stored: Option<(i64, String)> =
        sqlx::query_as("SELECT checked_at,items FROM due_snapshot WHERE singleton=1")
            .fetch_optional(db)
            .await?;
    match stored {
        Some((at, items)) => Ok((Some(at), serde_json::from_str(&items)?)),
        None => Ok((None, vec![])),
    }
}

fn keys(rows: &[Value]) -> BTreeSet<&str> {
    rows.iter().filter_map(|item| item["id"].as_str()).collect()
}

async fn scan(db: &mut SqliteConnection, now: i64) -> Result<CommandReply, AppError> {
    let (at, prior) = latest(db).await?;
    if now < 0 || at.is_some_and(|time| time > now) {
        return Err(AppError::Conflict(
            "invalid or regressing check time".into(),
        ));
    }
    let due: Vec<_> = super::list(db, Some(now))
        .await?
        .into_iter()
        .filter(|row| row["due"] == true)
        .map(|row| {
            json!({
                "id": row["id"], "request": row["request"], "status": row["status"],
                "next_actor": row["next_actor"], "next_action": row["next_action"],
                "check_at": row["check_at"]
            })
        })
        .collect();
    let old = keys(&prior);
    let current = keys(&due);
    let opened: Vec<_> = current.difference(&old).collect();
    let cleared: Vec<_> = old.difference(&current).collect();
    sqlx::query(
        "INSERT INTO due_snapshot(singleton,checked_at,items) VALUES(1,?,?) ON CONFLICT(singleton) \
        DO UPDATE SET checked_at=excluded.checked_at,items=excluded.items",
    )
    .bind(now)
    .bind(serde_json::to_string(&due)?)
    .execute(db)
    .await?;
    CommandReply::ok(&json!({"checked_at":now,"due":due,"opened":opened,"cleared":cleared}))
}

pub(crate) async fn tick(db: &mut SqliteConnection, now: i64) -> Result<CommandReply, AppError> {
    db::begin_immediate(db).await?;
    match scan(db, now).await {
        Ok(reply) => {
            db::commit(db).await?;
            Ok(reply)
        }
        Err(error) => {
            db::rollback(db).await?;
            Err(error)
        }
    }
}
