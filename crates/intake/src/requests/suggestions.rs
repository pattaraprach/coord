use crate::{
    db,
    error::{AppError, CommandReply},
    messaging,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;
use std::collections::BTreeSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Batch {
    source: String,
    items: Vec<Suggestion>,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Suggestion {
    key: String,
    revision: i64,
    kind: Kind,
    title: String,
    outcomes: Vec<String>,
    #[serde(default)]
    depends: Option<String>,
    #[serde(default)]
    related: Vec<String>,
    evidence: Vec<Evidence>,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Kind {
    Request,
    Question,
    OperatingRule,
    Decision,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Evidence {
    receipt: i64,
    role: Role,
    quote: String,
}

#[derive(Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
enum Role {
    Ask,
    Amendment,
    FollowUp,
    Context,
    Answer,
}

fn invalid() -> AppError {
    AppError::Invalid("expected a scoped suggestion with original receipt text".into())
}

async fn validate(
    db: &mut SqliteConnection,
    source: &str,
    item: &Suggestion,
) -> Result<(), AppError> {
    if item.key.trim().is_empty()
        || item.title.trim().is_empty()
        || item.evidence.is_empty()
        || item.outcomes.is_empty()
        || item.outcomes.iter().any(|x| x.trim().is_empty())
        || item.related.iter().any(|id| {
            !id.strip_prefix('W')
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
    {
        return Err(invalid());
    }
    for link in &item.evidence {
        let receipt = messaging::get_receipt(db, link.receipt)
            .await?
            .ok_or_else(invalid)?;
        if receipt.source != source
            || link.quote.trim().is_empty()
            || !receipt.text.contains(&link.quote)
        {
            return Err(invalid());
        }
        let version: i64 =
            sqlx::query_scalar("SELECT version FROM intake_state WHERE receipt_id=?")
                .bind(link.receipt)
                .fetch_one(&mut *db)
                .await?;
        if version != 0 {
            return Err(AppError::Conflict("receipt already reviewed".into()));
        }
    }
    Ok(())
}

async fn save(db: &mut SqliteConnection, batch: Batch) -> Result<CommandReply, AppError> {
    if batch.items.is_empty() {
        return Err(invalid());
    }
    let mut saved = 0;
    let mut keys = BTreeSet::new();
    for item in &batch.items {
        if !keys.insert(&item.key) {
            return Err(invalid());
        }
        let prior:Option<(i64,String)>=sqlx::query_as("SELECT revision,body FROM suggestions WHERE source=? AND topic=? ORDER BY revision DESC LIMIT 1")
            .bind(&batch.source).bind(&item.key).fetch_optional(&mut *db).await?;
        let body = serde_json::to_string(item)?;
        if prior.as_ref().is_some_and(|(_, stored)| *stored == body) {
            continue;
        }
        let rev = prior.map_or(0, |(rev, _)| rev);
        if rev.checked_add(1) != Some(item.revision) {
            return Err(AppError::Conflict("unexpected suggestion revision".into()));
        }
        validate(db, &batch.source, item).await?;
        sqlx::query("INSERT INTO suggestions(source,topic,revision,body) VALUES(?,?,?,?)")
            .bind(&batch.source)
            .bind(&item.key)
            .bind(item.revision)
            .bind(body)
            .execute(&mut *db)
            .await?;
        saved += 1;
    }
    CommandReply::ok(&json!({"saved":saved}))
}

pub(crate) async fn suggest(
    db: &mut SqliteConnection,
    batch: Batch,
) -> Result<CommandReply, AppError> {
    db::begin_immediate(db).await?;
    match save(db, batch).await {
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

pub(crate) async fn active(
    db: &mut SqliteConnection,
    reviewed: &BTreeSet<i64>,
    history: &mut [Value],
) -> Result<Vec<Value>, AppError> {
    if db::version(db).await? < 5 {
        return Ok(vec![]);
    }
    let bodies: Vec<(String, String)> = sqlx::query_as(
        "SELECT s.source,s.body FROM suggestions s WHERE NOT EXISTS \
        (SELECT 1 FROM suggestions n WHERE n.source=s.source AND n.topic=s.topic AND n.revision>s.revision) ORDER BY s.rowid",
    )
        .fetch_all(db).await?;
    let mut visible = vec![];
    for (source, body) in bodies {
        let item: Suggestion = serde_json::from_str(&body)?;
        if item.evidence.iter().all(|e| !reviewed.contains(&e.receipt)) {
            let mut view = serde_json::to_value(item)?;
            view["source"] = json!(source);
            visible.push(view);
        } else if !item.related.is_empty() {
            retain_candidates(history, &item);
        }
    }
    Ok(visible)
}

fn retain_candidates(history: &mut [Value], item: &Suggestion) {
    for part in history {
        if part["request"].is_null() {
            continue;
        }
        let Some(text) = part["quote"].as_str() else {
            continue;
        };
        if item
            .evidence
            .iter()
            .any(|link| part["receipt"] == link.receipt && text.contains(&link.quote))
        {
            let mut candidates = part["related"].as_array().cloned().unwrap_or_default();
            for id in &item.related {
                if !candidates.iter().any(|prior| prior == id) {
                    candidates.push(json!(id));
                }
            }
            part["related"] = Value::Array(candidates);
        }
    }
}
