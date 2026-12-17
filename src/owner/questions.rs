//! Owner questions read/write endpoints (`GET /api/questions` and `POST /api/questions`)
//! backed natively by `coord.sqlite` via `coord-intake` with no Mac trial cutoff.

use std::collections::{BTreeMap, BTreeSet};

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::owner::sse::QuestionEventBus;

const DEFAULT_VERIFY_TEXT: &str = "Owner verified the evidence.";
const OWNER_API_NOTICE_TOKEN: &str = "owner-api";

/// Serve `GET /api/questions` returning `{ target, checked, error, questions, approvals, history }`.
pub(crate) async fn handle_get(db_path: &str, now_secs: i64) -> Response {
    match build_questions_view(db_path, now_secs).await {
        Ok(view) => (StatusCode::OK, Json(view)).into_response(),
        Err(_) => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({ "error": "Questions unavailable." })),
        )
            .into_response(),
    }
}

/// Serve `POST /api/questions` supporting `op: "refresh" | "verify" | "send"`.
pub(crate) async fn handle_post(
    db_path: &str,
    data: &Value,
    now_secs: i64,
    bus: &QuestionEventBus,
) -> Response {
    match data.get("op").and_then(Value::as_str) {
        Some("refresh") => handle_get(db_path, now_secs).await,
        Some("verify") => handle_verify(db_path, data, now_secs, bus).await,
        Some("send") => handle_send(db_path, data, now_secs, bus).await,
        _ => (
            StatusCode::BAD_REQUEST,
            Json(json!({ "error": "unsupported questions op" })),
        )
            .into_response(),
    }
}

async fn handle_verify(
    db_path: &str,
    data: &Value,
    now_secs: i64,
    bus: &QuestionEventBus,
) -> Response {
    let Some(batch_id) = data
        .get("id")
        .or_else(|| data.get("batch"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return bad_request("invalid id");
    };
    let Some(item_ref) = data
        .get("ref")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return bad_request("invalid ref");
    };
    let text = data
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_VERIFY_TEXT);
    let now_ms = unix_millis(now_secs);
    let cmd = json!({
        "kind": "report_answer",
        "batch": batch_id,
        "ref": item_ref,
        "stage": "verified",
        "text": text,
        "now_ms": now_ms
    });
    let reply = coord_intake::administer(db_path, &cmd.to_string()).await;
    if !reply.succeeded() {
        return conflict_from_reply(&reply);
    }
    bus.notify_refresh();
    handle_get(db_path, now_secs).await
}

async fn handle_send(
    db_path: &str,
    data: &Value,
    now_secs: i64,
    bus: &QuestionEventBus,
) -> Response {
    let Some(batch_id) = data
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| Uuid::try_parse(s).is_ok())
    else {
        return bad_request("invalid id");
    };
    let Some(target) = resolve_send_target(db_path, data).await else {
        return bad_request("invalid target");
    };
    let Some(raw_answers) = data
        .get("answers")
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
    else {
        return bad_request("invalid answers");
    };

    let open_by_ref = load_open_question_map(db_path, now_secs).await;
    let Ok(normalized) = normalize_send_answers(raw_answers, &open_by_ref) else {
        return bad_request("invalid answer");
    };
    let now_ms = unix_millis(now_secs);
    let cmd = json!({
        "kind": "enqueue_answers",
        "id": batch_id,
        "target": target,
        "now_ms": now_ms,
        "answers": normalized
    });
    let reply = coord_intake::administer(db_path, &cmd.to_string()).await;
    if !reply.succeeded() {
        return conflict_from_reply(&reply);
    }
    let _ = coord_intake::record_answer_notice(
        db_path,
        batch_id,
        OWNER_API_NOTICE_TOKEN,
        "queued",
        now_secs.max(0),
    )
    .await;
    bus.notify_refresh();
    handle_get(db_path, now_secs).await
}

async fn resolve_send_target(db_path: &str, data: &Value) -> Option<String> {
    if let Some(raw) = data
        .get("target")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        return Uuid::try_parse(raw).ok().map(|_| raw.to_owned());
    }
    let active = load_active_target(db_path).await;
    Uuid::try_parse(&active).ok().map(|_| active)
}

fn normalize_send_answers(
    raw_answers: &[Value],
    open_by_ref: &BTreeMap<String, Value>,
) -> Result<Vec<Value>, ()> {
    let mut out = Vec::with_capacity(raw_answers.len());
    for item in raw_answers {
        let item_ref = item
            .get("ref")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(())?;
        let revision = item
            .get("revision")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(())?;
        let choice = item
            .get("choice")
            .or_else(|| item.get("key"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(())?;
        let note = item.get("note").and_then(Value::as_str).unwrap_or("");
        let question = match item.get("question").filter(|v| v.is_object()) {
            Some(explicit) => explicit.clone(),
            None => open_by_ref.get(item_ref).cloned().unwrap_or_else(|| {
                json!({
                    "ref": item_ref,
                    "revision": revision,
                    "kind": "q",
                    "title": item_ref
                })
            }),
        };
        out.push(json!({
            "ref": item_ref,
            "revision": revision,
            "question": question,
            "choice": choice,
            "note": note
        }));
    }
    Ok(out)
}

async fn build_questions_view(db_path: &str, now_secs: i64) -> Result<Value, String> {
    let now_ms = unix_millis(now_secs);
    let target = load_active_target(db_path).await;
    let list_cmd = json!({ "kind": "list_answers", "batch": null, "now_ms": now_ms });
    let answers_reply = coord_intake::administer(db_path, &list_cmd.to_string()).await;
    if !answers_reply.succeeded() {
        return Err(answers_reply.json().to_owned());
    }
    let answers_doc: Value =
        serde_json::from_str(answers_reply.json()).map_err(|err| err.to_string())?;
    let notices_by_batch = group_notices_by_batch(answers_doc.get("notices"));
    let history = build_history_entries(answers_doc.get("answers"), &notices_by_batch);
    let hidden = collect_hidden_revisions(&history);

    let open_questions = load_open_questions(db_path, now_secs, &hidden).await;
    Ok(json!({
        "target": target,
        "checked": now_ms,
        "error": "",
        "questions": open_questions,
        "approvals": [],
        "history": history
    }))
}

async fn load_active_target(db_path: &str) -> String {
    let reply = coord_intake::rotation(db_path).await;
    if !reply.succeeded() {
        return String::new();
    }
    serde_json::from_str::<Value>(reply.json())
        .ok()
        .and_then(|doc| {
            doc.get("active")
                .and_then(|active| active.get("session"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

fn group_notices_by_batch(raw_notices: Option<&Value>) -> BTreeMap<String, Vec<Value>> {
    let mut grouped: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let Some(items) = raw_notices.and_then(Value::as_array) else {
        return grouped;
    };
    for notice in items {
        let Some(batch) = notice.get("batch").and_then(Value::as_str) else {
            continue;
        };
        grouped.entry(batch.to_owned()).or_default().push(json!({
            "token": notice.get("token").cloned().unwrap_or(Value::Null),
            "state": notice.get("state").cloned().unwrap_or(Value::Null),
            "at": notice.get("at").cloned().unwrap_or(Value::Null)
        }));
    }
    grouped
}

fn build_history_entries(
    raw_answers: Option<&Value>,
    notices_by_batch: &BTreeMap<String, Vec<Value>>,
) -> Vec<Value> {
    let Some(items) = raw_answers.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .cloned()
        .map(|mut entry| {
            ensure_question_title(&mut entry);
            let batch = entry
                .get("batch")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let notices = notices_by_batch.get(batch).cloned().unwrap_or_default();
            if let Some(obj) = entry.as_object_mut() {
                obj.insert("notices".to_owned(), Value::Array(notices));
            }
            entry
        })
        .collect()
}

fn ensure_question_title(entry: &mut Value) {
    let item_ref = entry
        .get("ref")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let choice = entry
        .get("choice")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let Some(q) = entry.get_mut("question").and_then(Value::as_object_mut) else {
        return;
    };
    let needs_title = q
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .is_none_or(|title| title.is_empty() || title == item_ref);
    if !needs_title {
        return;
    }
    let selected_label = q
        .get("choices")
        .and_then(Value::as_array)
        .and_then(|choices| {
            choices.iter().find_map(|pair| {
                let arr = pair.as_array()?;
                (arr.first().and_then(Value::as_str) == Some(choice.as_str()))
                    .then(|| arr.get(1).and_then(Value::as_str).map(str::trim))
                    .flatten()
                    .filter(|s| !s.is_empty())
            })
        });
    let fallback = match selected_label {
        Some(label) => format!("Selected · {label}"),
        None => format!("Decision {item_ref}"),
    };
    q.insert("title".to_owned(), Value::String(fallback));
}

fn collect_hidden_revisions(history: &[Value]) -> BTreeSet<(String, String)> {
    history
        .iter()
        .filter(|item| item.get("stage").and_then(Value::as_str) != Some("conflict"))
        .filter_map(|item| {
            let item_ref = item.get("ref").and_then(Value::as_str)?;
            let revision = item.get("revision").and_then(Value::as_str)?;
            Some((item_ref.to_owned(), revision.to_owned()))
        })
        .collect()
}

async fn load_open_question_map(db_path: &str, now_secs: i64) -> BTreeMap<String, Value> {
    let open = load_open_questions(db_path, now_secs, &BTreeSet::new()).await;
    open.into_iter()
        .filter_map(|q| {
            let item_ref = q.get("ref").and_then(Value::as_str)?.to_owned();
            Some((item_ref, q))
        })
        .collect()
}

async fn load_open_questions(
    db_path: &str,
    now_secs: i64,
    hidden: &BTreeSet<(String, String)>,
) -> Vec<Value> {
    let args = vec!["ls".to_owned()];
    let reply = coord_intake::oq_cli(db_path, &args, now_secs).await;
    if !reply.succeeded() {
        return Vec::new();
    }
    let Ok(doc) = serde_json::from_str::<Value>(reply.json()) else {
        return Vec::new();
    };
    let Some(items) = doc.get("items").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(format_open_question)
        .filter(|q| {
            let key = (
                q.get("ref")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                q.get("revision")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
            );
            !hidden.contains(&key)
        })
        .collect()
}

fn format_open_question(raw: &Value) -> Option<Value> {
    let item_ref = raw.get("ref").and_then(Value::as_str)?.trim();
    if item_ref.is_empty() {
        return None;
    }
    let title = raw
        .get("title")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(item_ref);
    let updated_at = raw.get("updated_at").and_then(Value::as_i64).unwrap_or(0);
    let revision = format!("v{updated_at}");
    let updated = coord_intake::format_utc_iso(updated_at);
    let mut refs = Vec::new();
    if let Some(task_id) = raw
        .get("task_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        refs.push(Value::String(task_id.to_owned()));
    }
    let prs = raw.get("prs").and_then(Value::as_str).map_or("", str::trim);
    Some(json!({
        "ref": item_ref,
        "revision": revision,
        "updated": updated,
        "title": title,
        "body": "",
        "kind": "q",
        "choices": [],
        "rec": "",
        "why": "",
        "refs": refs,
        "prs": prs,
        "images": []
    }))
}

fn unix_millis(now_secs: i64) -> i64 {
    now_secs.saturating_mul(1_000).max(1)
}

fn bad_request(msg: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": msg }))).into_response()
}

fn conflict_from_reply(reply: &coord_intake::Reply) -> Response {
    let body: Value = serde_json::from_str(reply.json()).unwrap_or_else(|_| json!({}));
    (StatusCode::CONFLICT, Json(body)).into_response()
}
