use std::fs;

use serde_json::{Value, json};

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::{
    answer_store::{self, ReportAnswerInput},
    checks_cli, digest_store, dispatch,
};

/// Native Rust equivalent of `coord-feedback` for `admit`, `ci`, `list`, `show`,
/// `ack`, `progress`, `proof`, `verified`, `seen`, and `queue`.
pub async fn feedback(
    db_path: &str,
    args: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Reply {
    run_feedback(db_path, args, monitor_json_path, now_secs)
        .await
        .into()
}

async fn run_feedback(
    db_path: &str,
    args: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return CommandReply::ok(&json!({
            "commands": [
                "admit [HOST]",
                "ci [HOST]",
                "list",
                "show BATCH [REF]",
                "ack BATCH REF|all [NOTE]",
                "progress BATCH REF TEXT",
                "proof BATCH REF TEXT",
                "verified BATCH REF TEXT",
                "seen VERSION",
                "queue"
            ]
        }));
    };
    let rest = &args[1..];
    let now_ms = now_secs
        .checked_mul(1_000)
        .ok_or_else(|| AppError::Invalid("clock overflow".into()))?;

    match cmd {
        "admit" => feedback_admit(rest, monitor_json_path, now_secs),
        "ci" => feedback_ci(rest, monitor_json_path, now_secs),
        "list" => feedback_list(db_path, now_ms).await,
        "show" => feedback_show(db_path, rest, now_ms).await,
        "ack" | "progress" | "proof" | "verified" => {
            feedback_report(db_path, cmd, rest, now_ms).await
        }
        "seen" => feedback_seen(db_path, rest, now_ms).await,
        "queue" => feedback_queue(db_path, now_secs).await,
        other => Err(AppError::Invalid(format!(
            "unsupported feedback command: {other}"
        ))),
    }
}

fn read_ci_assessment(monitor_json_path: Option<&str>, now_secs: i64) -> Result<Value, AppError> {
    let path = monitor_json_path
        .ok_or_else(|| AppError::Invalid("monitor snapshot path required".into()))?;
    let raw = fs::read_to_string(path)?;
    let reply = checks_cli::ci_health(&raw, now_secs);
    if !reply.succeeded() {
        return Err(AppError::Invalid(reply.json().to_owned()));
    }
    Ok(serde_json::from_str(reply.json())?)
}

fn feedback_admit(
    rest: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let health = read_ci_assessment(monitor_json_path, now_secs)?;
    match rest {
        [] => CommandReply::ok(&health["admissible_hosts"]),
        [host] => {
            let entry = health["hosts"].get(host);
            let allowed = entry
                .and_then(|row| row.get("state"))
                .and_then(Value::as_str)
                == Some("clear");
            if allowed {
                CommandReply::ok(&json!({
                    "allowed": true,
                    "host": host,
                    "liveness": health["liveness"]
                }))
            } else {
                let reason = entry
                    .and_then(|row| row.get("block_signal"))
                    .and_then(Value::as_str)
                    .unwrap_or("Host unknown or not configured");
                CommandReply::rejected(&json!({
                    "allowed": false,
                    "host": host,
                    "liveness": health["liveness"],
                    "reason": reason
                }))
            }
        }
        _ => Err(AppError::Invalid("Use admit [HOST]".into())),
    }
}

fn feedback_ci(
    rest: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let mut health = read_ci_assessment(monitor_json_path, now_secs)?;
    match rest {
        [] => CommandReply::ok(&health),
        [host] => {
            let Some(row) = health["hosts"].get(host).cloned() else {
                return Err(AppError::NotFound(format!("CI host not found: {host}")));
            };
            health["hosts"] = json!({ host: row });
            CommandReply::ok(&health)
        }
        _ => Err(AppError::Invalid("Use ci [HOST]".into())),
    }
}

async fn feedback_list(db_path: &str, now_ms: i64) -> Result<CommandReply, AppError> {
    let mut conn = db::open_writer(db_path).await?;
    let view = answer_store::list_answers(&mut conn, None, now_ms).await?;
    CommandReply::ok(&view)
}

async fn feedback_show(
    db_path: &str,
    rest: &[String],
    now_ms: i64,
) -> Result<CommandReply, AppError> {
    let Some(batch) = rest.first() else {
        return Err(AppError::Invalid("Supply a batch ID".into()));
    };
    let item_filter = rest.get(1).map(String::as_str);
    let mut conn = db::open_writer(db_path).await?;
    let view = answer_store::list_answers(&mut conn, Some(batch), now_ms).await?;
    let filtered: Vec<Value> = view["answers"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|row| {
            item_filter.is_none_or(|wanted| row.get("ref").and_then(Value::as_str) == Some(wanted))
        })
        .collect();
    if filtered.is_empty() {
        return Err(AppError::NotFound("Unknown decision".into()));
    }
    CommandReply::ok(&json!({ "batch": batch, "answers": filtered }))
}

async fn feedback_report(
    db_path: &str,
    stage: &str,
    rest: &[String],
    now_ms: i64,
) -> Result<CommandReply, AppError> {
    let [batch, item_ref, note @ ..] = rest else {
        return Err(AppError::Invalid(format!("Use {stage} BATCH REF [TEXT]")));
    };
    let text = note.join(" ");
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = answer_store::report_answer(
        &mut conn,
        ReportAnswerInput {
            batch: batch.clone(),
            item_ref: item_ref.clone(),
            stage: stage.to_owned(),
            text,
            now_ms,
        },
    )
    .await;
    match res {
        Ok(value) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&value)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn feedback_seen(
    db_path: &str,
    rest: &[String],
    now_ms: i64,
) -> Result<CommandReply, AppError> {
    let [version] = rest else {
        return Err(AppError::Invalid(
            "Supply the version from coord-feedback checks".into(),
        ));
    };
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = digest_store::mark_seen(&mut conn, version, now_ms).await;
    match res {
        Ok(value) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&value)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn feedback_queue(db_path: &str, now_secs: i64) -> Result<CommandReply, AppError> {
    let reply = dispatch(db_path, now_secs, r#"{"kind":"status"}"#).await;
    let parsed: Value = serde_json::from_str(reply.json())?;
    if reply.succeeded() {
        CommandReply::ok(&parsed)
    } else {
        CommandReply::rejected(&parsed)
    }
}
