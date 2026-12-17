use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use coord_domain::{
    AnswerFlag, AnswerStage, MAX_ANSWER_NOTE_CHARS, MAX_ANSWERS_PER_BATCH, ReceiptMode,
    TransitionAction, evaluate_answer_flag, is_valid_uuid, validate_stage_transition,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::SqliteConnection;

const SEVEN_DAYS_MS: i64 = 7 * 86_400_000;
const MIN_NOTICE_SCHEMA_VERSION: i64 = 16;
const MAX_NOTICE_BATCH_LEN: usize = 128;
const MAX_NOTICE_TOKEN_LEN: usize = 256;
const MAX_NOTICE_STATE_LEN: usize = 64;

/// Payload to enqueue an owner answer batch atomically into `coord.sqlite`.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EnqueueBatchInput {
    pub(super) id: String,
    pub(super) target: String,
    pub(super) now_ms: i64,
    pub(super) answers: Vec<EnqueueAnswerItem>,
}

/// One answer item inside an [`EnqueueBatchInput`].
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub(super) struct EnqueueAnswerItem {
    #[serde(rename = "ref")]
    pub(super) item_ref: String,
    pub(super) revision: String,
    pub(super) question: Value,
    pub(super) choice: String,
    #[serde(default)]
    pub(super) note: String,
}

/// Payload to advance all items in a batch from one delivery stage to another.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct MoveBatchInput {
    pub(super) id: String,
    pub(super) from: String,
    pub(super) to: String,
    pub(super) detail: String,
    pub(super) now_ms: i64,
}

/// Payload for coordinator/owner stage reporting (`ack`, `progress`, `proof`, `verified`).
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct ReportAnswerInput {
    pub(super) batch: String,
    #[serde(rename = "ref")]
    pub(super) item_ref: String,
    pub(super) stage: String,
    #[serde(default)]
    pub(super) text: String,
    pub(super) now_ms: i64,
}

/// Payload to retarget a recorded or sent batch to a successor coordinator session.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RetargetBatchInput {
    pub(super) id: String,
    pub(super) before: String,
    pub(super) after: String,
}

#[derive(sqlx::FromRow)]
struct BatchDigestRow {
    digest: String,
}

#[derive(sqlx::FromRow)]
struct StoredAnswerRow {
    batch: String,
    #[sqlx(rename = "ref")]
    item_ref: String,
    revision: String,
    question: String,
    choice: String,
    note: String,
    stage: String,
    at: i64,
    evidence: Option<String>,
}

#[derive(sqlx::FromRow)]
struct StoredEventRow {
    batch: String,
    #[sqlx(rename = "ref")]
    item_ref: String,
    stage: String,
    at: i64,
    detail: String,
}

#[derive(sqlx::FromRow, Serialize)]
struct StoredNoticeRow {
    batch: String,
    token: String,
    at: i64,
    state: String,
}

#[derive(Serialize)]
struct BatchItemPayload<'a> {
    #[serde(rename = "ref")]
    item_ref: &'a str,
    revision: &'a str,
    question: String,
    choice: &'a str,
    note: &'a str,
}

#[derive(Serialize)]
struct ReportUpdatePayload<'a> {
    #[serde(rename = "ref")]
    item_ref: &'a str,
}

fn validate_enqueue(input: &EnqueueBatchInput) -> Result<String, AppError> {
    if !is_valid_uuid(&input.id) {
        return Err(AppError::Invalid("Invalid message ID".into()));
    }
    if !is_valid_uuid(&input.target)
        || input.answers.is_empty()
        || input.answers.len() > MAX_ANSWERS_PER_BATCH
        || input.now_ms < 1
    {
        return Err(AppError::Invalid("Check recipient or count".into()));
    }
    for item in &input.answers {
        if item.item_ref.trim().is_empty()
            || item.revision.trim().is_empty()
            || item.choice.trim().is_empty()
            || item.note.len() > MAX_ANSWER_NOTE_CHARS
            || item.note.contains('\0')
        {
            return Err(AppError::Invalid("Invalid answer".into()));
        }
    }
    let canonical = serde_json::to_vec(input)?;
    Ok(hex::encode(Sha256::digest(&canonical)))
}

/// Enqueue an owner answer batch in O(1) SQL statements with idempotent digest replay check.
pub(super) async fn enqueue_batch(
    db: &mut SqliteConnection,
    input: EnqueueBatchInput,
) -> Result<Value, AppError> {
    let digest = validate_enqueue(&input)?;
    let existing: Option<BatchDigestRow> =
        sqlx::query_as("SELECT digest FROM answer_batches WHERE id = ?")
            .bind(&input.id)
            .fetch_optional(&mut *db)
            .await?;
    if let Some(prior) = existing {
        if prior.digest != digest {
            return Err(AppError::Conflict("Different answer on retry".into()));
        }
        return Ok(json!({
            "batch": input.id,
            "replayed": true,
            "count": input.answers.len()
        }));
    }

    sqlx::query(
        "INSERT INTO answer_batches (id, digest, target, state, created) \
         VALUES (?, ?, ?, 'recording', ?)",
    )
    .bind(&input.id)
    .bind(&digest)
    .bind(&input.target)
    .bind(input.now_ms)
    .execute(&mut *db)
    .await?;

    let payload: Vec<BatchItemPayload<'_>> = input
        .answers
        .iter()
        .map(|item| {
            Ok(BatchItemPayload {
                item_ref: item.item_ref.trim(),
                revision: item.revision.trim(),
                question: serde_json::to_string(&item.question)?,
                choice: item.choice.trim(),
                note: item.note.trim(),
            })
        })
        .collect::<Result<_, AppError>>()?;
    let encoded = serde_json::to_string(&payload)?;

    sqlx::query(
        "INSERT INTO answer_items (batch, ref, revision, question, choice, note, stage, at) \
         SELECT ?, \
                json_extract(value, '$.ref'), \
                json_extract(value, '$.revision'), \
                json_extract(value, '$.question'), \
                json_extract(value, '$.choice'), \
                json_extract(value, '$.note'), \
                'recording', \
                ? \
         FROM json_each(?)",
    )
    .bind(&input.id)
    .bind(input.now_ms)
    .bind(&encoded)
    .execute(&mut *db)
    .await?;

    sqlx::query(
        "INSERT INTO answer_events (batch, ref, stage, at, detail) \
         SELECT ?, json_extract(value, '$.ref'), 'recording', ?, \
                'Saved locally. Checking the source revision.' \
         FROM json_each(?)",
    )
    .bind(&input.id)
    .bind(input.now_ms)
    .bind(&encoded)
    .execute(db)
    .await?;

    Ok(json!({
        "batch": input.id,
        "replayed": false,
        "count": input.answers.len()
    }))
}

/// Move all items in a batch from stage `from` to `to` in 3 O(1) SQL statements.
pub(super) async fn move_batch(
    db: &mut SqliteConnection,
    input: MoveBatchInput,
) -> Result<Value, AppError> {
    let from = AnswerStage::parse_wire(&input.from)
        .ok_or_else(|| AppError::Invalid("invalid source stage".into()))?;
    let to = AnswerStage::parse_wire(&input.to)
        .ok_or_else(|| AppError::Invalid("invalid destination stage".into()))?;
    if input.now_ms < 1 {
        return Err(AppError::Invalid("invalid timestamp".into()));
    }
    let updated = sqlx::query("UPDATE answer_batches SET state = ? WHERE id = ? AND state = ?")
        .bind(to.as_str())
        .bind(&input.id)
        .bind(from.as_str())
        .execute(&mut *db)
        .await?;
    if updated.rows_affected() == 0 {
        return Ok(json!({ "moved": false, "batch": input.id }));
    }
    sqlx::query(
        "INSERT INTO answer_events (batch, ref, stage, at, detail) \
         SELECT batch, ref, ?, ?, ? \
         FROM answer_items \
         WHERE batch = ? AND stage = ?",
    )
    .bind(to.as_str())
    .bind(input.now_ms)
    .bind(&input.detail)
    .bind(&input.id)
    .bind(from.as_str())
    .execute(&mut *db)
    .await?;
    let items =
        sqlx::query("UPDATE answer_items SET stage = ?, at = ? WHERE batch = ? AND stage = ?")
            .bind(to.as_str())
            .bind(input.now_ms)
            .bind(&input.id)
            .bind(from.as_str())
            .execute(db)
            .await?;
    Ok(json!({
        "moved": true,
        "batch": input.id,
        "items_moved": items.rows_affected()
    }))
}

/// Retarget a recorded or sent batch to a new coordinator UUID.
pub(super) async fn retarget_batch(
    db: &mut SqliteConnection,
    input: RetargetBatchInput,
) -> Result<Value, AppError> {
    if !is_valid_uuid(&input.after) {
        return Err(AppError::Invalid("Invalid coordinator".into()));
    }
    let res = sqlx::query(
        "UPDATE answer_batches \
         SET target = ? \
         WHERE id = ? AND target = ? AND state IN ('recorded', 'sent')",
    )
    .bind(&input.after)
    .bind(&input.id)
    .bind(&input.before)
    .execute(db)
    .await?;
    Ok(json!({
        "retargeted": res.rows_affected() > 0,
        "batch": input.id
    }))
}

/// List either one batch's answers or all active/recent answers in at most 3 SQL statements (zero N+1).
pub(super) async fn list_answers(
    db: &mut SqliteConnection,
    batch_filter: Option<&str>,
    now_ms: i64,
) -> Result<Value, AppError> {
    let (rows, events) = load_answer_rows_and_events(db, batch_filter, now_ms).await?;
    let notices = load_answer_notices(db, batch_filter, &rows).await?;
    let mut history_by_key: BTreeMap<(String, String), Vec<Value>> = BTreeMap::new();
    for ev in events {
        history_by_key
            .entry((ev.batch, ev.item_ref))
            .or_default()
            .push(json!({
                "at": ev.at,
                "stage": ev.stage,
                "detail": ev.detail
            }));
    }

    let items: Vec<Value> = rows
        .iter()
        .map(|row| build_answer_view(row, &mut history_by_key, now_ms))
        .collect();
    Ok(json!({ "answers": items, "notices": notices }))
}

/// Record or update an answer delivery notice in `answer_notices` idempotently.
pub async fn record_answer_notice(
    db_path: &str,
    batch: &str,
    token: &str,
    state: &str,
    now_secs: i64,
) -> Reply {
    save_answer_notice(db_path, batch, token, state, now_secs)
        .await
        .into()
}

/// List all delivery notices recorded for one answer batch from `coord.sqlite` (read-only).
pub async fn list_answer_notices(db_path: &str, batch: &str) -> Reply {
    read_answer_notices(db_path, batch).await.into()
}

fn validate_notice_field<'a>(
    raw: &'a str,
    max_len: usize,
    label: &str,
) -> Result<&'a str, AppError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > max_len {
        return Err(AppError::Invalid(format!("invalid {label}")));
    }
    Ok(trimmed)
}

async fn save_answer_notice(
    db_path: &str,
    batch: &str,
    token: &str,
    state: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    if now_secs < 0 {
        return Err(AppError::Invalid(
            "expected nonnegative Unix seconds".into(),
        ));
    }
    let clean_batch = validate_notice_field(batch, MAX_NOTICE_BATCH_LEN, "notice batch")?;
    let clean_token = validate_notice_field(token, MAX_NOTICE_TOKEN_LEN, "notice token")?;
    let clean_state = validate_notice_field(state, MAX_NOTICE_STATE_LEN, "notice state")?;

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let result = sqlx::query(
        "INSERT INTO answer_notices (batch, token, at, state) \
         VALUES (?, ?, ?, ?) \
         ON CONFLICT(batch, token) DO UPDATE SET \
             state = CASE WHEN answer_notices.state = 'sent' THEN 'sent' ELSE excluded.state END, \
             at = CASE WHEN answer_notices.state = 'sent' THEN answer_notices.at ELSE excluded.at END \
         WHERE answer_notices.state <> 'sent' \
           AND (answer_notices.state <> excluded.state OR answer_notices.at <> excluded.at)",
    )
    .bind(clean_batch)
    .bind(clean_token)
    .bind(now_secs)
    .bind(clean_state)
    .execute(&mut conn)
    .await;
    match result {
        Ok(outcome) => {
            let changed = outcome.rows_affected() > 0;
            let (final_state, final_at) = if changed {
                (clean_state.to_owned(), now_secs)
            } else {
                let stored: Result<(String, i64), sqlx::Error> = sqlx::query_as(
                    "SELECT state, at FROM answer_notices WHERE batch = ? AND token = ?",
                )
                .bind(clean_batch)
                .bind(clean_token)
                .fetch_one(&mut conn)
                .await;
                match stored {
                    Ok(pair) => pair,
                    Err(error) => {
                        db::rollback(&mut conn).await?;
                        return Err(error.into());
                    }
                }
            };
            db::commit(&mut conn).await?;
            CommandReply::ok(&json!({
                "saved": true,
                "changed": changed,
                "batch": clean_batch,
                "token": clean_token,
                "state": final_state,
                "at": final_at
            }))
        }
        Err(error) => {
            db::rollback(&mut conn).await?;
            Err(error.into())
        }
    }
}

async fn read_answer_notices(db_path: &str, batch: &str) -> Result<CommandReply, AppError> {
    let clean_batch = validate_notice_field(batch, MAX_NOTICE_BATCH_LEN, "notice batch")?;
    if !Path::new(db_path).try_exists()? {
        return CommandReply::ok(&json!({ "batch": clean_batch, "notices": [] }));
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_NOTICE_SCHEMA_VERSION {
        return CommandReply::ok(&json!({ "batch": clean_batch, "notices": [] }));
    }
    let notices: Vec<StoredNoticeRow> = sqlx::query_as(
        "SELECT batch, token, at, state \
         FROM answer_notices \
         WHERE batch = ? \
         ORDER BY at ASC, token ASC",
    )
    .bind(clean_batch)
    .fetch_all(&mut conn)
    .await?;
    CommandReply::ok(&json!({ "batch": clean_batch, "notices": notices }))
}

async fn load_answer_notices(
    db: &mut SqliteConnection,
    batch_filter: Option<&str>,
    rows: &[StoredAnswerRow],
) -> Result<Vec<StoredNoticeRow>, AppError> {
    if let Some(batch_id) = batch_filter {
        let notices: Vec<StoredNoticeRow> = sqlx::query_as(
            "SELECT batch, token, at, state \
             FROM answer_notices \
             WHERE batch = ? \
             ORDER BY at ASC, token ASC",
        )
        .bind(batch_id)
        .fetch_all(db)
        .await?;
        return Ok(notices);
    }
    let batch_ids: Vec<&str> = rows
        .iter()
        .map(|row| row.batch.as_str())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if batch_ids.is_empty() {
        return Ok(Vec::new());
    }
    let encoded = serde_json::to_string(&batch_ids)?;
    let notices: Vec<StoredNoticeRow> = sqlx::query_as(
        "SELECT batch, token, at, state \
         FROM answer_notices \
         WHERE batch IN (SELECT value FROM json_each(?)) \
         ORDER BY batch ASC, at ASC, token ASC",
    )
    .bind(encoded)
    .fetch_all(db)
    .await?;
    Ok(notices)
}

/// Record coordinator/owner stage feedback (`ack`, `progress`, `proof`, `verified`) in O(1) SQL.
pub(super) async fn report_answer(
    db: &mut SqliteConnection,
    input: ReportAnswerInput,
) -> Result<Value, AppError> {
    let next_stage = AnswerStage::parse_wire(&input.stage)
        .ok_or_else(|| AppError::Invalid("Unexpected stage".into()))?;
    if input.now_ms < 1 {
        return Err(AppError::Invalid("invalid timestamp".into()));
    }

    let (rows, events) = load_answer_rows_and_events(db, Some(&input.batch), input.now_ms).await?;
    let mut last_detail_by_ref: BTreeMap<String, String> = BTreeMap::new();
    for ev in events {
        last_detail_by_ref.insert(ev.item_ref, ev.detail);
    }

    let targets: Vec<&StoredAnswerRow> = rows
        .iter()
        .filter(|row| {
            row.item_ref == input.item_ref
                || (next_stage == AnswerStage::Ack && input.item_ref == "all")
        })
        .collect();
    if targets.is_empty() {
        return Err(AppError::NotFound("Unknown decision".into()));
    }

    let mut to_apply: Vec<ReportUpdatePayload<'_>> = Vec::new();
    for row in targets {
        let current = AnswerStage::parse_wire(&row.stage)
            .ok_or_else(|| AppError::Invalid("corrupt stored answer stage".into()))?;
        let question: Value = serde_json::from_str(&row.question).unwrap_or(Value::Null);
        let receipt_mode = receipt_mode_for(row, &question);
        let last_detail = last_detail_by_ref.get(&row.item_ref).map(String::as_str);
        let action =
            validate_stage_transition(current, last_detail, next_stage, &input.text, receipt_mode)
                .map_err(|err| AppError::Invalid(err.to_string()))?;
        if action == TransitionAction::Apply {
            to_apply.push(ReportUpdatePayload {
                item_ref: &row.item_ref,
            });
        }
    }

    if !to_apply.is_empty() {
        let encoded = serde_json::to_string(&to_apply)?;
        sqlx::query(
            "INSERT INTO answer_events (batch, ref, stage, at, detail) \
             SELECT ?, json_extract(value, '$.ref'), ?, ?, ? \
             FROM json_each(?)",
        )
        .bind(&input.batch)
        .bind(next_stage.as_str())
        .bind(input.now_ms)
        .bind(&input.text)
        .bind(&encoded)
        .execute(&mut *db)
        .await?;

        sqlx::query(
            "UPDATE answer_items \
             SET stage = ?, at = ? \
             WHERE batch = ? \
               AND ref IN (SELECT json_extract(value, '$.ref') FROM json_each(?))",
        )
        .bind(next_stage.as_str())
        .bind(input.now_ms)
        .bind(&input.batch)
        .bind(&encoded)
        .execute(db)
        .await?;
    }

    Ok(json!({
        "batch": input.batch,
        "stage": next_stage.as_str(),
        "updated": to_apply.len()
    }))
}

async fn load_answer_rows_and_events(
    db: &mut SqliteConnection,
    batch_filter: Option<&str>,
    now_ms: i64,
) -> Result<(Vec<StoredAnswerRow>, Vec<StoredEventRow>), AppError> {
    if let Some(batch_id) = batch_filter {
        let rows: Vec<StoredAnswerRow> = sqlx::query_as(
            "SELECT a.batch, a.ref, a.revision, a.question, a.choice, a.note, a.stage, a.at, o.evidence \
             FROM answer_items a \
             LEFT JOIN answer_review_outcomes o \
               ON o.batch = a.batch AND o.ref = a.ref AND o.revision = a.revision \
             WHERE a.batch = ? \
             ORDER BY a.ref",
        )
        .bind(batch_id)
        .fetch_all(&mut *db)
        .await?;
        let events: Vec<StoredEventRow> = sqlx::query_as(
            "SELECT e.batch, e.ref, e.stage, e.at, e.detail \
             FROM answer_events e \
             WHERE e.batch = ? \
             ORDER BY e.id",
        )
        .bind(batch_id)
        .fetch_all(db)
        .await?;
        return Ok((rows, events));
    }

    let cutoff = now_ms.saturating_sub(SEVEN_DAYS_MS);
    let rows: Vec<StoredAnswerRow> = sqlx::query_as(
        "SELECT a.batch, a.ref, a.revision, a.question, a.choice, a.note, a.stage, a.at, o.evidence \
         FROM answer_items a \
         LEFT JOIN answer_review_outcomes o \
           ON o.batch = a.batch AND o.ref = a.ref AND o.revision = a.revision \
         WHERE a.stage <> 'verified' OR a.at > ? \
         ORDER BY a.at DESC, a.batch, a.ref",
    )
    .bind(cutoff)
    .fetch_all(&mut *db)
    .await?;
    let events: Vec<StoredEventRow> = sqlx::query_as(
        "SELECT e.batch, e.ref, e.stage, e.at, e.detail \
         FROM answer_events e \
         JOIN answer_items a ON a.batch = e.batch AND a.ref = e.ref \
         WHERE a.stage <> 'verified' OR a.at > ? \
         ORDER BY e.id",
    )
    .bind(cutoff)
    .fetch_all(db)
    .await?;
    Ok((rows, events))
}

fn receipt_mode_for(row: &StoredAnswerRow, question: &Value) -> ReceiptMode {
    let has_outcome = row.evidence.is_some();
    let look_proof_without_external = row.stage == "proof"
        && question.get("kind").and_then(Value::as_str) == Some("look")
        && question.get("external").is_none_or(Value::is_null);
    if has_outcome || look_proof_without_external {
        ReceiptMode::ReceiptOnly
    } else {
        ReceiptMode::FullLifecycle
    }
}

fn build_answer_view(
    row: &StoredAnswerRow,
    history_by_key: &mut BTreeMap<(String, String), Vec<Value>>,
    now_ms: i64,
) -> Value {
    let question: Value = serde_json::from_str(&row.question).unwrap_or(Value::Null);
    let review_outcome: Option<Value> = row
        .evidence
        .as_deref()
        .and_then(|raw| serde_json::from_str(raw).ok());
    let receipt_only = receipt_mode_for(row, &question) == ReceiptMode::ReceiptOnly;
    let flag = if review_outcome.is_some() {
        None
    } else {
        AnswerStage::parse_wire(&row.stage)
            .and_then(|stage| evaluate_answer_flag(stage, row.at, now_ms))
            .map(AnswerFlag::as_str)
    };
    let history = history_by_key
        .remove(&(row.batch.clone(), row.item_ref.clone()))
        .unwrap_or_default();
    json!({
        "batch": row.batch,
        "ref": row.item_ref,
        "revision": row.revision,
        "question": question,
        "choice": row.choice,
        "note": row.note,
        "stage": row.stage,
        "at": row.at,
        "reviewOutcome": review_outcome,
        "receiptOnly": receipt_only,
        "flag": flag,
        "history": history
    })
}

/// Raw sidecar `.answers.sqlite` batch import payload (all tables written in O(1) batch SQL).
#[derive(serde::Serialize)]
pub(super) struct LegacyAnswersImport {
    pub(super) batches: Vec<Value>,
    pub(super) answers: Vec<Value>,
    pub(super) events: Vec<Value>,
    pub(super) review_outcomes: Vec<Value>,
    pub(super) source_decisions: Vec<Value>,
    pub(super) source_reopened: Vec<Value>,
}

/// Import legacy `.answers.sqlite` tables into `coord.sqlite` in at most 6 O(1) batch SQL statements.
pub(super) async fn import_legacy_answers(
    db: &mut SqliteConnection,
    input: &LegacyAnswersImport,
) -> Result<Value, AppError> {
    if !input.batches.is_empty() {
        let raw = serde_json::to_string(&input.batches)?;
        sqlx::query(
            "INSERT OR IGNORE INTO answer_batches (id, digest, target, state, created) \
             SELECT json_extract(j.value, '$.id'), json_extract(j.value, '$.digest'), \
                    json_extract(j.value, '$.target'), json_extract(j.value, '$.state'), \
                    CAST(json_extract(j.value, '$.created') AS INTEGER) \
             FROM json_each(?) AS j",
        )
        .bind(raw)
        .execute(&mut *db)
        .await?;
    }
    if !input.answers.is_empty() {
        let raw = serde_json::to_string(&input.answers)?;
        sqlx::query(
            "INSERT OR IGNORE INTO answer_items (batch, ref, revision, question, choice, note, stage, at) \
             SELECT json_extract(j.value, '$.batch'), json_extract(j.value, '$.ref'), \
                    json_extract(j.value, '$.revision'), json_extract(j.value, '$.question'), \
                    json_extract(j.value, '$.choice'), json_extract(j.value, '$.note'), \
                    json_extract(j.value, '$.stage'), CAST(json_extract(j.value, '$.at') AS INTEGER) \
             FROM json_each(?) AS j",
        )
        .bind(raw)
        .execute(&mut *db)
        .await?;
    }
    if !input.events.is_empty() {
        let raw = serde_json::to_string(&input.events)?;
        sqlx::query(
            "INSERT OR IGNORE INTO answer_events (id, batch, ref, stage, at, detail) \
             SELECT CAST(json_extract(j.value, '$.id') AS INTEGER), json_extract(j.value, '$.batch'), \
                    json_extract(j.value, '$.ref'), json_extract(j.value, '$.stage'), \
                    CAST(json_extract(j.value, '$.at') AS INTEGER), COALESCE(json_extract(j.value, '$.detail'), '') \
             FROM json_each(?) AS j",
        )
        .bind(raw)
        .execute(&mut *db)
        .await?;
    }
    if !input.review_outcomes.is_empty() {
        let raw = serde_json::to_string(&input.review_outcomes)?;
        sqlx::query(
            "INSERT OR IGNORE INTO answer_review_outcomes (batch, ref, revision, evidence) \
             SELECT json_extract(j.value, '$.batch'), json_extract(j.value, '$.ref'), \
                    json_extract(j.value, '$.revision'), json_extract(j.value, '$.evidence') \
             FROM json_each(?) AS j",
        )
        .bind(raw)
        .execute(&mut *db)
        .await?;
    }
    if !input.source_decisions.is_empty() {
        let raw = serde_json::to_string(&input.source_decisions)?;
        sqlx::query(
            "INSERT OR IGNORE INTO answer_source_decisions (ref, observed) \
             SELECT json_extract(j.value, '$.ref'), CAST(json_extract(j.value, '$.observed') AS INTEGER) \
             FROM json_each(?) AS j",
        )
        .bind(raw)
        .execute(&mut *db)
        .await?;
    }
    if !input.source_reopened.is_empty() {
        let raw = serde_json::to_string(&input.source_reopened)?;
        sqlx::query(
            "INSERT OR IGNORE INTO answer_source_reopened (ref, observed) \
             SELECT json_extract(j.value, '$.ref'), CAST(json_extract(j.value, '$.observed') AS INTEGER) \
             FROM json_each(?) AS j",
        )
        .bind(raw)
        .execute(&mut *db)
        .await?;
    }
    Ok(json!({
        "batches": input.batches.len(),
        "answers": input.answers.len(),
        "events": input.events.len(),
        "review_outcomes": input.review_outcomes.len(),
        "source_decisions": input.source_decisions.len(),
        "source_reopened": input.source_reopened.len()
    }))
}
