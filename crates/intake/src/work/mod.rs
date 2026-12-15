mod checks;
pub(crate) use checks::{latest, scan};
mod items;
mod readiness;
pub(crate) use readiness::{Check, Schedule, Status, Target, list, target};

use crate::{
    db, decisions,
    error::{AppError, CommandReply},
    evidence, fault,
};
use items::Item;
pub(crate) use items::validate_repo;
use serde::Deserialize;
use serde_json::json;
use sqlx::SqliteConnection;

#[derive(Debug, Deserialize)]
pub(crate) struct Input {
    actor: String,
    #[serde(flatten)]
    command: Command,
}

#[derive(Debug, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Command {
    Import(Item),
    Confirm {
        id: String,
        repo: String,
        prs: Vec<i64>,
    },
    Observe {
        repo: String,
        pr: i64,
        seq: i64,
        state: evidence::State,
    },
    Approve {
        id: String,
        revision: i64,
        subject: String,
    },
    Revoke {
        id: String,
        revision: i64,
        subject: String,
    },
}

async fn apply(db: &mut SqliteConnection, command: &Command) -> Result<Vec<Item>, AppError> {
    match command {
        Command::Import(item) => {
            crate::project::require_repo(db, &item.repo).await?;
            items::import(db, item).await?;
            Ok(vec![])
        }
        Command::Confirm { id, repo, prs } => {
            items::confirm(db, id, repo, prs).await?;
            Ok(vec![items::get(db, id).await?])
        }
        Command::Observe {
            repo,
            pr,
            seq,
            state,
        } => {
            items::validate_repo(repo)?;
            crate::project::require_repo(db, repo).await?;
            evidence::observe(db, repo, *pr, *seq, *state).await?;
            Ok(sqlx::query_as(
                "SELECT w.* FROM work_items w JOIN prerequisites p ON p.item=w.id \
                WHERE w.repo=? AND p.pr=? AND w.released=0 ORDER BY w.id",
            )
            .bind(repo)
            .bind(pr)
            .fetch_all(db)
            .await?)
        }
        Command::Approve {
            id,
            revision,
            subject,
        }
        | Command::Revoke {
            id,
            revision,
            subject,
        } => {
            let item = items::get(db, id).await?;
            let revoke = matches!(command, Command::Revoke { .. });
            if item.revision != *revision
                || &item.subject != subject
                || (!revoke && !item.current(db).await?)
            {
                return Err(AppError::Conflict(
                    "approval scope does not match the item".into(),
                ));
            }
            let decision = if revoke {
                decisions::Decision::Revoke
            } else {
                decisions::Decision::Approve
            };
            decisions::decide(db, id, *revision, subject, decision).await?;
            Ok(vec![item])
        }
    }
}

async fn reconcile(db: &mut SqliteConnection, input: &Input) -> Result<CommandReply, AppError> {
    let mut released = vec![];
    for item in apply(db, &input.command).await? {
        if readiness::release(db, &item).await? {
            released.push(item.id);
        }
    }
    CommandReply::ok(&json!({"released":released}))
}

pub(crate) async fn track(
    db: &mut SqliteConnection,
    input: &Input,
) -> Result<CommandReply, AppError> {
    let actor = if matches!(input.command, Command::Observe { .. }) {
        "source"
    } else {
        "owner"
    };
    if input.actor != actor {
        return Err(AppError::Denied(format!("{actor} required")));
    }
    db::begin_immediate(db).await?;
    match reconcile(db, input).await {
        Ok(reply) => {
            fault::crash_if("before_track_commit");
            db::commit(db).await?;
            fault::crash_if("after_track_commit");
            Ok(reply)
        }
        Err(error) => {
            db::rollback(db).await?;
            Err(error)
        }
    }
}

pub(crate) async fn repositories(conn: &mut SqliteConnection) -> Result<Vec<String>, AppError> {
    Ok(sqlx::query_scalar("SELECT DISTINCT repo FROM work_items")
        .fetch_all(conn)
        .await?)
}
