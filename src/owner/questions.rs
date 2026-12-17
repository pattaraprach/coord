//! Owner questions read/write endpoints (`GET /api/questions` and `POST /api/questions`)
//! backed natively by `coord.sqlite` via `coord-intake` with no Mac trial cutoff.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::owner::sse::QuestionEventBus;

const DEFAULT_VERIFY_TEXT: &str = "Owner verified the evidence.";
const OWNER_API_NOTICE_TOKEN: &str = "owner-api";
/// File holding the live coordinator's agent id, as the monitor and Paseo sessions read it.
const COORDINATOR_FILE_ENV: &str = "COORD_COORDINATOR_FILE";
const NO_TARGET_WARNING: &str = "No live coordinator found. Sending is paused.";
/// Title phrases the board treats as information or a parked wait, never a decision.
const NOT_A_DECISION: &[&str] = &["no action", "info", "waits until", "counts them first"];
/// Sentence openings that ask the owner a direct yes-or-no question.
const YES_NO_LEADS: &[&str] = &[
    "ship ",
    "approve ",
    "keep ",
    "build ",
    "use ",
    "move ",
    "merge ",
    "allow ",
    "enable ",
    "remove ",
    "should ",
    "do we ",
    "can we ",
    "deploy ",
    "release ",
    "proceed ",
    "go ahead ",
    "accept ",
    "retire ",
    "drop ",
    "delete ",
    "land ",
];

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
        return session_uuid(raw);
    }
    let active = load_active_target(db_path).await;
    (!active.is_empty()).then_some(active)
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
    let mut view = json!({
        "target": target,
        "checked": now_ms,
        "error": "",
        "questions": open_questions,
        "approvals": [],
        "history": history
    });
    if target.is_empty() {
        view["warning"] = json!(NO_TARGET_WARNING);
    }
    Ok(view)
}

/// The live coordinator's agent UUID that answers go to, or empty when none is known.
async fn load_active_target(db_path: &str) -> String {
    let coordinator_file = std::env::var_os(COORDINATOR_FILE_ENV).map(PathBuf::from);
    active_target(coordinator_file.as_deref(), db_path).await
}

/// Prefer the coordinator file the live host maintains; fall back to the active rotation term.
async fn active_target(coordinator_file: Option<&Path>, db_path: &str) -> String {
    if let Some(id) = coordinator_file
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|raw| session_uuid(&raw))
    {
        return id;
    }
    let reply = coord_intake::rotation(db_path).await;
    if !reply.succeeded() {
        return String::new();
    }
    serde_json::from_str::<Value>(reply.json())
        .ok()
        .as_ref()
        .and_then(rotation_target)
        .unwrap_or_default()
}

fn rotation_target(doc: &Value) -> Option<String> {
    doc.get("active")?
        .get("session")?
        .as_str()
        .and_then(session_uuid)
}

/// Read an agent UUID from a bare id or a `paseo/<server>/<agent>` session path.
fn session_uuid(raw: &str) -> Option<String> {
    let agent = raw.trim().rsplit('/').next()?.trim();
    (agent.len() == 36 && Uuid::try_parse(agent).is_ok()).then(|| agent.to_owned())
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
    let reply = coord_intake::oq_rich::oq_cli_rich(db_path, &args, now_secs).await;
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
    let text = |name: &str| raw.get(name).and_then(Value::as_str).map_or("", str::trim);
    let kind = match text("kind") {
        "later" => "later",
        _ => "q",
    };
    let stored = raw
        .get("choices")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let (choices, comparison) = if stored.is_empty() && is_yes_no_decision(item_ref, kind, title) {
        (vec![json!(["yes", "Yes"]), json!(["no", "No"])], None)
    } else {
        board_choices(stored)
    };
    let mut question = json!({
        "ref": item_ref,
        "revision": revision,
        "updated": updated,
        "title": title,
        "body": text("body"),
        "kind": kind,
        "choices": choices,
        "rec": text("rec"),
        "why": text("why"),
        "refs": refs,
        "prs": prs,
        "images": []
    });
    if let Some(comparison) = comparison {
        question["comparison"] = comparison;
    }
    Some(question)
}

/// Turn stored `{key, label, detail?, benefit?, cost?}` choices into the board's
/// `[key, label]` pairs, plus the asker's trade-off cards when every choice has one.
fn board_choices(stored: &[Value]) -> (Vec<Value>, Option<Value>) {
    let field = |choice: &Value, name: &str| {
        choice
            .get(name)
            .and_then(Value::as_str)
            .map_or("", str::trim)
            .to_owned()
    };
    let mut pairs = Vec::with_capacity(stored.len());
    let mut cards = Vec::with_capacity(stored.len());
    for choice in stored {
        let key = field(choice, "key");
        let label = field(choice, "label");
        if key.is_empty() || label.is_empty() {
            continue;
        }
        let detail = field(choice, "detail");
        let shown = if detail.is_empty() {
            label
        } else {
            format!("{label} — {detail}")
        };
        let (benefit, cost) = (field(choice, "benefit"), field(choice, "cost"));
        if !benefit.is_empty() && !cost.is_empty() {
            cards.push(json!({ "key": key, "benefit": benefit, "cost": cost }));
        }
        pairs.push(json!([key, shown]));
    }
    let comparison = (!pairs.is_empty() && cards.len() == pairs.len())
        .then(|| json!({ "cards": cards, "source": "Asker" }));
    (pairs, comparison)
}

/// Whether a choice-less question is a direct yes-or-no decision the owner can answer now.
///
/// Parked notes (`P<n>`, kind `later`), information notes and open-ended or either-or
/// questions stay choice-less so the board keeps them with the coordinator.
fn is_yes_no_decision(item_ref: &str, kind: &str, title: &str) -> bool {
    let parked_ref = item_ref
        .strip_prefix(['P', 'p'])
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    if kind != "q" || parked_ref {
        return false;
    }
    let lower = title.to_lowercase();
    if NOT_A_DECISION
        .iter()
        .any(|phrase| contains_phrase(&lower, phrase))
    {
        return false;
    }
    sentences(&lower).into_iter().any(|sentence| {
        let sentence = sentence.trim_start_matches(|c: char| !c.is_alphanumeric());
        sentence.ends_with('?')
            && !contains_phrase(sentence, "or")
            && YES_NO_LEADS.iter().any(|lead| sentence.starts_with(lead))
    })
}

/// Find `phrase` as whole words, so "info" does not match "information".
fn contains_phrase(text: &str, phrase: &str) -> bool {
    text.match_indices(phrase).any(|(at, _)| {
        let before = text[..at].chars().next_back();
        let after = text[at + phrase.len()..].chars().next();
        !before.is_some_and(char::is_alphanumeric) && !after.is_some_and(char::is_alphanumeric)
    })
}

/// Split text into sentences at `.`, `?`, `!`, `;` or `:` before a space, and at dashes.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start = 0;
    let mut chars = text.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        let next_is_space = chars.peek().is_none_or(|(_, n)| n.is_whitespace());
        let end = match c {
            '.' | '?' | '!' | ';' | ':' if next_is_space => at + c.len_utf8(),
            '—' | '–' => at,
            _ => continue,
        };
        out.push(text[start..end].trim());
        start = at + c.len_utf8();
    }
    out.push(text[start..].trim());
    out.retain(|s| !s.is_empty());
    out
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

#[cfg(test)]
mod tests {
    use super::*;

    const VPS_MAIN: &str = "81a6317a-123c-4eec-aa8e-f52481ca9f51";
    const T1217M_13: &str = "W1533 airport rep menu fix is merged on main. \
        Ship it to production now as a hotfix on its own? It does not wait for the train.";

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    fn by_ref<'a>(questions: &'a [Value], item_ref: &str) -> &'a Value {
        questions
            .iter()
            .find(|q| q["ref"] == item_ref)
            .unwrap_or_else(|| panic!("{item_ref} missing from {questions:?}"))
    }

    #[test]
    fn yes_no_fallback_only_for_direct_decisions() {
        assert!(is_yes_no_decision("T1217M.13", "q", T1217M_13));
        assert!(is_yes_no_decision("T9.1", "q", "Approve the rate change?"));
        assert!(is_yes_no_decision(
            "T9.2",
            "q",
            "Plan B — should we merge #812 today?"
        ));

        assert!(
            !is_yes_no_decision("P3", "q", "Ship the font swap?"),
            "parked ref"
        );
        assert!(
            !is_yes_no_decision("T9.3", "later", "Ship the font swap?"),
            "parked kind"
        );
        assert!(
            !is_yes_no_decision("T9.4", "q", "Ship A or B?"),
            "either-or question"
        );
        assert!(!is_yes_no_decision(
            "T9.5",
            "q",
            "Which cache should checkout use?"
        ));
        assert!(!is_yes_no_decision(
            "T9.6",
            "q",
            "Info: merge train is green. Ship it?"
        ));
        assert!(!is_yes_no_decision(
            "T9.7",
            "q",
            "No action. Keep the old flag?"
        ));
        assert!(!is_yes_no_decision(
            "T9.8",
            "q",
            "Ship rates — waits until Friday?"
        ));
        assert!(
            !is_yes_no_decision("T9.9", "q", "Ship the rates page."),
            "not a question"
        );
        assert!(
            is_yes_no_decision("T9.10", "q", "Use the information banner?"),
            "info only matches as a whole word"
        );
    }

    #[test]
    fn stored_choices_become_board_pairs_with_trade_offs() {
        let raw = json!({
            "ref": "T5.1", "task_id": "W5", "prs": "12", "title": "Which cache?",
            "body": "Checkout reads prices twice.", "kind": "q", "rec": "redis",
            "why": "Hosts disagree", "updated_at": 100,
            "choices": [
                {"key": "memory", "label": "Keep memory", "benefit": "No new service", "cost": "Hosts drift"},
                {"key": "redis", "label": "Move to Redis", "benefit": "Shared", "cost": "One more service"}
            ]
        });
        let q = format_open_question(&raw).unwrap();
        assert_eq!(
            q["choices"],
            json!([["memory", "Keep memory"], ["redis", "Move to Redis"]])
        );
        assert_eq!(q["rec"], "redis");
        assert_eq!(q["why"], "Hosts disagree");
        assert_eq!(q["body"], "Checkout reads prices twice.");
        assert_eq!(q["revision"], "v100");
        assert_eq!(q["comparison"]["source"], "Asker");
        assert_eq!(q["comparison"]["cards"][1]["cost"], "One more service");

        // A detail joins the label; without a trade-off on every choice there are no cards.
        let raw = json!({
            "ref": "T5.2", "title": "Ship?", "kind": "q", "updated_at": 1,
            "choices": [
                {"key": "yes", "label": "Ship", "detail": "Tonight"},
                {"key": "no", "label": "Wait"}
            ]
        });
        let q = format_open_question(&raw).unwrap();
        assert_eq!(
            q["choices"],
            json!([["yes", "Ship — Tonight"], ["no", "Wait"]])
        );
        assert!(q.get("comparison").is_none());
    }

    #[test]
    fn target_reads_the_agent_uuid_from_bare_ids_and_paseo_paths() {
        assert_eq!(
            session_uuid(&format!(" {VPS_MAIN}\n")).as_deref(),
            Some(VPS_MAIN)
        );
        assert_eq!(
            session_uuid(&format!("paseo/srv_vps1/{VPS_MAIN}")).as_deref(),
            Some(VPS_MAIN)
        );
        assert_eq!(session_uuid("paseo/srv_vps1/not-a-uuid"), None);
        assert_eq!(session_uuid(""), None);
        assert_eq!(
            rotation_target(&json!({"active": {"session": format!("paseo/srv_mac/{VPS_MAIN}")}}))
                .as_deref(),
            Some(VPS_MAIN)
        );
        assert_eq!(rotation_target(&json!({"active": null})), None);
    }

    #[tokio::test]
    async fn coordinator_file_wins_and_a_missing_target_warns() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("coord.sqlite");
        let db = db.to_str().unwrap();
        let file = dir.path().join("coordinator-id");
        std::fs::write(&file, format!("{VPS_MAIN}\n")).unwrap();
        assert_eq!(active_target(Some(&file), db).await, VPS_MAIN);

        std::fs::write(&file, "garbage").unwrap();
        assert_eq!(active_target(Some(&file), db).await, "");
        assert_eq!(active_target(None, db).await, "");
    }

    #[tokio::test]
    async fn open_questions_carry_stored_and_fallback_choices() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("coord.sqlite");
        let db = db.to_str().unwrap();
        for argv in [
            args(&["add", "T1217M.13", T1217M_13, "--task", "W1533"]),
            args(&["add", "P3", "Ship the font swap?"]),
            args(&["add", "T5.1", "Which cache should checkout use?"]),
            args(&[
                "add",
                "T5.2",
                "Pick a rollout",
                "--body",
                "Two hosts first.",
                "--choice",
                "slow:Two hosts first",
                "--choice",
                "fast:All hosts",
                "--rec",
                "slow",
                "--why",
                "Cheaper to undo",
            ]),
        ] {
            let reply = coord_intake::oq_rich::oq_cli_rich(db, &argv, 50).await;
            assert!(reply.succeeded(), "{argv:?}: {}", reply.json());
        }

        let view = build_questions_view(db, 60).await.unwrap();
        let questions = view["questions"].as_array().unwrap();
        assert_eq!(questions.len(), 4);
        let hotfix = by_ref(questions, "T1217M.13");
        assert_eq!(hotfix["choices"], json!([["yes", "Yes"], ["no", "No"]]));
        assert_eq!(hotfix["refs"], json!(["W1533"]));
        assert_eq!(by_ref(questions, "P3")["choices"], json!([]));
        assert_eq!(by_ref(questions, "T5.1")["choices"], json!([]));
        let rollout = by_ref(questions, "T5.2");
        assert_eq!(
            rollout["choices"],
            json!([["slow", "Two hosts first"], ["fast", "All hosts"]])
        );
        assert_eq!(rollout["rec"], "slow");
        assert_eq!(rollout["why"], "Cheaper to undo");
        assert_eq!(rollout["body"], "Two hosts first.");
        // No coordinator in this fixture: the board gets an empty target and a reason.
        assert_eq!(view["target"], "");
        assert_eq!(view["warning"], NO_TARGET_WARNING);
    }
}
