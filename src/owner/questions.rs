//! Owner questions read/write endpoints (`GET /api/questions` and `POST /api/questions`)
//! backed natively by `coord.sqlite` via `coord-intake` with no Mac trial cutoff.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::owner::sse::QuestionEventBus;

const DEFAULT_VERIFY_TEXT: &str = "Owner verified the evidence.";
/// File holding the live coordinator's agent id, as the monitor and Paseo sessions read it.
const COORDINATOR_FILE_ENV: &str = "COORD_COORDINATOR_FILE";
/// Paseo server hosting the coordinator, as the monitor reads it.
const COORDINATOR_SERVER_ENV: &str = "COORD_COORDINATOR_SERVER";
/// Fixed-session Paseo server fallback (matching `owner::view::configured_coordinator_source`).
const PASEO_SERVER_ENV: &str = "COORD_PASEO_SERVER";
/// Fixed-session coordinator agent id (matching `owner::view::configured_coordinator_source`).
const PASEO_AGENT_ENV: &str = "COORD_PASEO_AGENT";
/// Local Paseo daemon port, as the monitor reads it.
const PASEO_PORT_ENV: &str = "COORD_PASEO_PORT";
const DEFAULT_PASEO_PORT: u16 = 6767;
/// Feed signals that mean the session is being read right now (matching `owner::view::LIVE_FEED_SIGNALS`).
const LIVE_FEED_SIGNALS: [&str; 4] = ["running", "idle", "catching_up", "quiet"];
/// Title prefix older board builds wrote in place of a missing question.
const SYNTHESIZED_TITLE_PREFIX: &str = "Selected · ";
/// Canonical choice key for an owner-written manual reply.
const MANUAL_CHOICE_KEY: &str = "manual";
/// Legacy/alternate alias accepted for a manual reply.
const MANUAL_CHOICE_ALIAS: &str = "custom";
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
        coord_intake::OWNER_API_NOTICE_TOKEN,
        "queued",
        now_secs.max(0),
    )
    .await;
    spawn_answer_delivery(db_path, &target, now_secs, bus);
    bus.notify_refresh();
    handle_get(db_path, now_secs).await
}

/// Send the queued answers to the coordinator now instead of waiting for the next monitor
/// cycle, then refresh every open board. The monitor retries anything this attempt misses.
fn spawn_answer_delivery(db_path: &str, target: &str, now_secs: i64, bus: &QuestionEventBus) {
    let config = answer_delivery_config(target, |key| std::env::var(key).ok());
    let db_path = db_path.to_owned();
    let bus = bus.clone();
    tokio::spawn(async move {
        let reply = coord_intake::deliver_pending_answers(&db_path, &config, now_secs).await;
        if !reply.succeeded() {
            let _ = writeln!(
                std::io::stderr().lock(),
                "coord: owner answer delivery failed: {}",
                reply.json()
            );
        }
        bus.notify_refresh();
    });
}

fn answer_delivery_config<F>(target: &str, get_env: F) -> coord_intake::AnswerDeliveryConfig
where
    F: Fn(&str) -> Option<String>,
{
    let env = |key: &str| {
        get_env(key)
            .map(|raw| raw.trim().to_owned())
            .filter(|raw| !raw.is_empty())
    };
    let port = env(PASEO_PORT_ENV)
        .and_then(|raw| raw.parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(DEFAULT_PASEO_PORT);
    let server = env(COORDINATOR_SERVER_ENV).or_else(|| env(PASEO_SERVER_ENV));
    coord_intake::AnswerDeliveryConfig::new(port, server, session_uuid(target))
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
        let raw_choice = item
            .get("choice")
            .or_else(|| item.get("key"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .ok_or(())?;
        let note = item.get("note").and_then(Value::as_str).unwrap_or("");
        let choice = if is_manual_choice(raw_choice) {
            if note.trim().is_empty() {
                return Err(());
            }
            MANUAL_CHOICE_KEY
        } else {
            raw_choice
        };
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
    let titles = load_question_titles(db_path, now_secs).await;
    let history = build_history_entries(answers_doc.get("answers"), &notices_by_batch, &titles);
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
    let paseo_agent = std::env::var(PASEO_AGENT_ENV).ok();
    active_target(coordinator_file.as_deref(), paseo_agent.as_deref(), db_path).await
}

/// Resolve the active coordinator UUID in the same precedence order as `owner::view`:
/// `COORD_COORDINATOR_FILE` -> `COORD_PASEO_AGENT` -> live rotation -> live Paseo feed -> stale rotation.
async fn active_target(
    coordinator_file: Option<&Path>,
    paseo_agent: Option<&str>,
    db_path: &str,
) -> String {
    if let Some(id) = coordinator_file
        .and_then(|path| std::fs::read_to_string(path).ok())
        .and_then(|raw| session_uuid(&raw))
    {
        return id;
    }
    if let Some(id) = paseo_agent.and_then(session_uuid) {
        return id;
    }
    let rotation_session = load_rotation_session(db_path).await;
    let feeds = load_feeds(db_path).await;
    resolve_coordinator_target(rotation_session.as_deref(), &feeds).unwrap_or_default()
}

async fn load_rotation_session(db_path: &str) -> Option<String> {
    let reply = coord_intake::rotation(db_path).await;
    if !reply.succeeded() {
        return None;
    }
    serde_json::from_str::<Value>(reply.json())
        .ok()
        .as_ref()
        .and_then(rotation_session_str)
}

async fn load_feeds(db_path: &str) -> Vec<Value> {
    let reply = coord_intake::status(db_path).await;
    if !reply.succeeded() {
        return Vec::new();
    }
    serde_json::from_str::<Value>(reply.json())
        .ok()
        .and_then(|doc| doc.get("feeds").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

fn rotation_session_str(doc: &Value) -> Option<String> {
    doc.get("active")?
        .get("session")?
        .as_str()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

/// Pick the coordinator agent UUID from rotation state and observed feeds, matching
/// `owner::view::active_coordinator`: live rotation session -> most recently observed live
/// `paseo/` feed -> stale rotation session.
fn resolve_coordinator_target(rotation_session: Option<&str>, feeds: &[Value]) -> Option<String> {
    fn source_of(feed: &Value) -> Option<&str> {
        feed.get("source").and_then(Value::as_str)
    }
    let is_live = |feed: &Value| {
        feed.get("signal")
            .and_then(Value::as_str)
            .is_some_and(|signal| LIVE_FEED_SIGNALS.contains(&signal))
    };
    if let Some(session) = rotation_session
        && let Some(uuid) = session_uuid(session)
        && feeds
            .iter()
            .any(|feed| source_of(feed) == Some(session) && is_live(feed))
    {
        return Some(uuid);
    }
    feeds
        .iter()
        .filter(|feed| is_live(feed))
        .filter_map(|feed| {
            let source = source_of(feed)?;
            let uuid = source
                .starts_with("paseo/")
                .then(|| session_uuid(source))??;
            let observed_at = feed.get("observed_at").and_then(Value::as_i64);
            Some((observed_at, uuid))
        })
        .max_by_key(|(observed_at, _)| *observed_at)
        .map(|(_, uuid)| uuid)
        .or_else(|| rotation_session.and_then(session_uuid))
}

/// Read an agent UUID from a bare id or a `paseo/<server>/<agent>` session path.
fn session_uuid(raw: &str) -> Option<String> {
    let agent = raw.trim().rsplit('/').next()?.trim();
    (agent.len() == 36 && Uuid::try_parse(agent).is_ok()).then(|| agent.to_owned())
}

const NOTICE_MILLIS_CUTOFF: i64 = 10_000_000_000;

fn normalize_notice_timestamp_ms(raw: Option<&Value>) -> Value {
    match raw.and_then(Value::as_i64) {
        Some(ts) if ts > 0 && ts < NOTICE_MILLIS_CUTOFF => json!(ts.saturating_mul(1_000)),
        Some(ts) => json!(ts),
        None => Value::Null,
    }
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
            "at": normalize_notice_timestamp_ms(notice.get("at"))
        }));
    }
    grouped
}

fn build_history_entries(
    raw_answers: Option<&Value>,
    notices_by_batch: &BTreeMap<String, Vec<Value>>,
    titles: &BTreeMap<String, String>,
) -> Vec<Value> {
    let Some(items) = raw_answers.and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .cloned()
        .map(|mut entry| {
            ensure_question_title(&mut entry, titles);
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

/// Give a history entry the question the owner was asked, never a restatement of the answer.
///
/// A stored title that is missing, equals the ref, or was synthesized as `Selected · <answer>`
/// is replaced by the question title in `owner_questions`; with no stored question the entry
/// gets a neutral `Decision <ref>` label.
fn ensure_question_title(entry: &mut Value, titles: &BTreeMap<String, String>) {
    let item_ref = entry
        .get("ref")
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
        .is_none_or(|title| is_placeholder_title(title, &item_ref));
    if !needs_title {
        return;
    }
    let title = titles
        .get(&item_ref)
        .cloned()
        .unwrap_or_else(|| format!("Decision {item_ref}"));
    q.insert("title".to_owned(), Value::String(title));
}

fn is_manual_choice(choice: &str) -> bool {
    choice.eq_ignore_ascii_case(MANUAL_CHOICE_KEY)
        || choice.eq_ignore_ascii_case(MANUAL_CHOICE_ALIAS)
}

fn is_placeholder_title(title: &str, item_ref: &str) -> bool {
    title.is_empty()
        || title == item_ref
        || title.starts_with(SYNTHESIZED_TITLE_PREFIX)
        || is_manual_choice(title)
}

/// Every stored owner question's title by ref (open, answered and closed).
async fn load_question_titles(db_path: &str, now_secs: i64) -> BTreeMap<String, String> {
    let args = vec!["ls".to_owned(), "--all".to_owned()];
    let reply = coord_intake::oq_rich::oq_cli_rich(db_path, &args, now_secs).await;
    if !reply.succeeded() {
        return BTreeMap::new();
    }
    serde_json::from_str::<Value>(reply.json())
        .ok()
        .as_ref()
        .and_then(|doc| doc.get("items"))
        .and_then(Value::as_array)
        .map(|items| question_titles(items))
        .unwrap_or_default()
}

fn question_titles(items: &[Value]) -> BTreeMap<String, String> {
    items
        .iter()
        .filter_map(|item| {
            let item_ref = item.get("ref").and_then(Value::as_str)?.trim();
            let title = item.get("title").and_then(Value::as_str)?.trim();
            (!is_placeholder_title(title, item_ref))
                .then(|| (item_ref.to_owned(), title.to_owned()))
        })
        .collect()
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
    if let Some(explainer) = raw.get("explainer").filter(|v| v.is_object()) {
        question["explainer"] = explainer.clone();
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
            rotation_session_str(
                &json!({"active": {"session": format!("paseo/srv_mac/{VPS_MAIN}")}})
            )
            .as_deref(),
            Some(format!("paseo/srv_mac/{VPS_MAIN}").as_str())
        );
        assert_eq!(rotation_session_str(&json!({"active": null})), None);
    }

    #[tokio::test]
    async fn coordinator_file_wins_then_paseo_agent_and_missing_target_warns() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("coord.sqlite");
        let db = db.to_str().unwrap();
        let file = dir.path().join("coordinator-id");
        let paseo_agent = "11111111-2222-4333-8444-555555555555";
        std::fs::write(&file, format!("{VPS_MAIN}\n")).unwrap();
        assert_eq!(
            active_target(Some(&file), Some(paseo_agent), db).await,
            VPS_MAIN,
            "COORD_COORDINATOR_FILE beats COORD_PASEO_AGENT"
        );

        // When COORD_COORDINATOR_FILE is unset or invalid, COORD_PASEO_AGENT resolves cleanly.
        assert_eq!(
            active_target(None, Some(paseo_agent), db).await,
            paseo_agent,
            "COORD_PASEO_AGENT resolves when COORD_COORDINATOR_FILE is unset"
        );
        std::fs::write(&file, "garbage").unwrap();
        assert_eq!(
            active_target(
                Some(&file),
                Some(&format!("paseo/srv_vps1/{paseo_agent}")),
                db
            )
            .await,
            paseo_agent
        );
        assert_eq!(active_target(Some(&file), None, db).await, "");
        assert_eq!(active_target(None, None, db).await, "");
    }

    #[test]
    fn resolve_coordinator_target_matches_view_precedence() {
        let rot_uuid = "aaaaaaaa-1111-4222-8333-444444444444";
        let live_old_uuid = "bbbbbbbb-1111-4222-8333-444444444444";
        let live_new_uuid = "cccccccc-1111-4222-8333-444444444444";
        let rot_source = format!("paseo/srv_vps1/{rot_uuid}");
        let live_old_source = format!("paseo/srv_vps1/{live_old_uuid}");
        let live_new_source = format!("paseo/srv_vps1/{live_new_uuid}");

        // Live rotation wins over a newer live Paseo feed.
        let feeds_with_live_rot = vec![
            json!({ "source": rot_source, "signal": "idle", "observed_at": 100 }),
            json!({ "source": live_new_source, "signal": "running", "observed_at": 200 }),
        ];
        assert_eq!(
            resolve_coordinator_target(Some(&rot_source), &feeds_with_live_rot).as_deref(),
            Some(rot_uuid)
        );

        // When rotation is stale, the most recently observed live Paseo feed wins.
        let feeds_with_stale_rot = vec![
            json!({ "source": rot_source, "signal": "stale", "observed_at": 300 }),
            json!({ "source": live_old_source, "signal": "quiet", "observed_at": 150 }),
            json!({ "source": live_new_source, "signal": "catching_up", "observed_at": 250 }),
            json!({ "source": "other/non-paseo/dddddddd-1111-4222-8333-444444444444", "signal": "running", "observed_at": 999 }),
        ];
        assert_eq!(
            resolve_coordinator_target(Some(&rot_source), &feeds_with_stale_rot).as_deref(),
            Some(live_new_uuid)
        );

        // When no live Paseo feed exists, fall back to the stale rotation session.
        let stale_only =
            vec![json!({ "source": rot_source, "signal": "stale", "observed_at": 50 })];
        assert_eq!(
            resolve_coordinator_target(Some(&rot_source), &stale_only).as_deref(),
            Some(rot_uuid)
        );
        assert_eq!(resolve_coordinator_target(None, &stale_only), None);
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

    #[tokio::test]
    async fn history_shows_the_stored_question_instead_of_the_answer() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("coord.sqlite");
        let db = db.to_str().unwrap();
        let asked = "How should W1500 land on main?";
        let reply = coord_intake::oq_rich::oq_cli_rich(
            db,
            &args(&[
                "add",
                "T1216M.11",
                asked,
                "--choice",
                "squash:Squash and merge",
            ]),
            50,
        )
        .await;
        assert!(reply.succeeded(), "{}", reply.json());
        let reply =
            coord_intake::oq_rich::oq_cli_rich(db, &args(&["answer", "T1216M.11"]), 55).await;
        assert!(reply.succeeded(), "{}", reply.json());

        let answer = |item_ref: &str, title: &str| {
            json!({
                "ref": item_ref, "revision": "v50", "choice": "squash", "note": "",
                "question": {
                    "ref": item_ref, "title": title, "kind": "q",
                    "choices": [["squash", "Squash and merge"]]
                }
            })
        };
        let enqueue = json!({
            "kind": "enqueue_answers",
            "id": "c0ffee00-1111-4222-8333-444444444444",
            "target": VPS_MAIN,
            "now_ms": 60_000,
            "answers": [
                answer("T1216M.11", "Selected · Squash and merge"),
                answer("T1216M.12", "T1216M.12"),
            ]
        });
        let reply = coord_intake::administer(db, &enqueue.to_string()).await;
        assert!(reply.succeeded(), "{}", reply.json());

        let view = build_questions_view(db, 70).await.unwrap();
        let history = view["history"].as_array().unwrap();
        assert_eq!(by_ref(history, "T1216M.11")["question"]["title"], asked);
        assert_eq!(
            by_ref(history, "T1216M.12")["question"]["title"],
            "Decision T1216M.12",
            "without a stored question the label must not repeat the answer"
        );
    }

    #[test]
    fn delivery_config_reads_the_monitor_environment() {
        let env = |pairs: &'static [(&'static str, &'static str)]| {
            move |key: &str| {
                pairs
                    .iter()
                    .find(|(k, _)| *k == key)
                    .map(|(_, v)| (*v).to_owned())
            }
        };
        let config = answer_delivery_config(
            &format!("paseo/srv_vps1/{VPS_MAIN}"),
            env(&[
                ("COORD_PASEO_PORT", "7001"),
                ("COORD_COORDINATOR_SERVER", " srv_vps1 "),
            ]),
        );
        assert_eq!(config.paseo_port, 7001);
        assert_eq!(config.coordinator_server.as_deref(), Some("srv_vps1"));
        assert_eq!(config.fallback_target.as_deref(), Some(VPS_MAIN));

        let config = answer_delivery_config("garbage", env(&[("COORD_PASEO_PORT", "0")]));
        assert_eq!(config.paseo_port, DEFAULT_PASEO_PORT);
        assert_eq!(config.coordinator_server, None);
        assert_eq!(config.fallback_target, None);
    }

    #[test]
    fn manual_answers_require_non_empty_note_and_canonicalize_custom() {
        let open = BTreeMap::from([(
            "T5.1".to_owned(),
            json!({ "ref": "T5.1", "revision": "v10", "title": "Which cache?", "kind": "q", "choices": [] }),
        )]);

        let ok = normalize_send_answers(
            &[
                json!({ "ref": "T5.1", "revision": "v10", "key": "manual", "note": "Hold until Monday" }),
                json!({ "ref": "T5.1", "revision": "v10", "key": "custom", "note": "Use Redis in staging" }),
            ],
            &open,
        )
        .expect("manual and custom with notes must normalize");
        assert_eq!(ok[0]["choice"], "manual");
        assert_eq!(ok[0]["note"], "Hold until Monday");
        assert_eq!(ok[1]["choice"], "manual");
        assert_eq!(ok[1]["note"], "Use Redis in staging");

        for key in ["manual", "custom", "MANUAL"] {
            assert!(
                normalize_send_answers(
                    &[json!({ "ref": "T5.1", "revision": "v10", "key": key, "note": "   " })],
                    &open,
                )
                .is_err(),
                "{key} with blank note must fail validation"
            );
        }

        let mut manual_history = json!({
            "ref": "T5.1",
            "choice": "manual",
            "note": "Hold until Monday",
            "question": { "ref": "T5.1", "title": "Selected · manual" }
        });
        ensure_question_title(
            &mut manual_history,
            &BTreeMap::from([("T5.1".to_owned(), "Which cache?".to_owned())]),
        );
        assert_eq!(manual_history["question"]["title"], "Which cache?");

        let mut raw_manual_title = json!({
            "ref": "T5.2",
            "choice": "manual",
            "note": "Hold",
            "question": { "ref": "T5.2", "title": "manual" }
        });
        ensure_question_title(&mut raw_manual_title, &BTreeMap::new());
        assert_eq!(raw_manual_title["question"]["title"], "Decision T5.2");
    }

    #[test]
    fn format_open_question_passes_through_explainer_object_and_omits_when_absent() {
        let explainer = json!({
            "schema": "coord.question_explainer.v1",
            "blocks": [{ "type": "SummaryCallout", "tone": "info", "title": "Heads up", "text": "Details." }]
        });
        let with_explainer = json!({
            "ref": "T1218M.7",
            "title": "Ship hotfix?",
            "kind": "q",
            "updated_at": 200,
            "choices": [{ "key": "yes", "label": "Yes" }],
            "explainer": explainer
        });
        let formatted = format_open_question(&with_explainer).unwrap();
        assert_eq!(formatted["explainer"], explainer);

        let without_explainer = json!({
            "ref": "T1218M.8",
            "title": "Ship hotfix?",
            "kind": "q",
            "updated_at": 201,
            "choices": []
        });
        let legacy = format_open_question(&without_explainer).unwrap();
        assert!(legacy.get("explainer").is_none());
    }

    #[test]
    fn group_notices_by_batch_converts_unix_seconds_to_milliseconds() {
        let raw = json!([
            { "batch": "b1", "token": "owner-api", "state": "sent", "at": 1_797_574_000_i64 },
            { "batch": "b1", "token": "handoff-1", "state": "sent", "at": 1_797_574_123_000_i64 }
        ]);
        let grouped = group_notices_by_batch(Some(&raw));
        let notices = grouped.get("b1").expect("batch notices");
        assert_eq!(notices[0]["at"], json!(1_797_574_000_000_i64));
        assert_eq!(notices[1]["at"], json!(1_797_574_123_000_i64));
    }
}
