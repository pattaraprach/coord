//! Owner answers the board queues reach the coordinator exactly once, and a failed send retries
//! only after its cooldown.

use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

use coord_intake::oq_rich::oq_cli_rich;
use coord_intake::{
    AnswerDeliveryConfig, AnswerMessage, AnswerTransport, OWNER_API_NOTICE_TOKEN, administer,
    deliver_pending_answers_with, list_answer_notices, record_answer_notice,
};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const NOW: i64 = 1_797_480_000;
const BATCH: &str = "a7960320-e393-43c4-81bd-b2b90d073a8b";
const MAIN: &str = "81a6317a-123c-4eec-aa8e-f52481ca9f51";
const COOLDOWN: i64 = 300;
const TITLE: &str = "Approve the W1533 hotfix for production?";

/// `(agent, server, text, message_id)` of one send.
type Sent = (String, Option<String>, String, String);

#[derive(Default)]
struct FakeTransport {
    fail: AtomicBool,
    sent: Mutex<Vec<Sent>>,
}

impl FakeTransport {
    fn count(&self) -> usize {
        self.sent.lock().expect("lock").len()
    }

    fn last(&self) -> Sent {
        self.sent
            .lock()
            .expect("lock")
            .last()
            .cloned()
            .expect("a send")
    }
}

impl AnswerTransport for FakeTransport {
    fn send(&self, message: AnswerMessage<'_>) -> impl Future<Output = Result<(), String>> {
        self.sent.lock().expect("lock").push((
            message.agent_id.to_owned(),
            message.server.map(str::to_owned),
            message.text.to_owned(),
            message.message_id.to_owned(),
        ));
        std::future::ready(if self.fail.load(Ordering::SeqCst) {
            Err("paseo daemon unreachable".to_owned())
        } else {
            Ok(())
        })
    }
}

fn parse(reply: &coord_intake::Reply) -> Value {
    assert!(reply.succeeded(), "{}", reply.json());
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

fn config() -> AnswerDeliveryConfig {
    AnswerDeliveryConfig {
        paseo_port: 6767,
        coordinator_server: Some("srv_vps1".to_owned()),
        fallback_target: None,
        cooldown_secs: COOLDOWN,
    }
}

/// The live VPS shape: an open owner question, then one board answer queued as `recording`.
async fn queued_batch() -> (TempDir, String) {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("db path").to_owned();
    let args: Vec<String> = [
        "add",
        "T1217M.14",
        TITLE,
        "--choice",
        "approve:Ship it tonight",
        "--choice",
        "hold:Wait for the train",
    ]
    .iter()
    .map(|s| (*s).to_owned())
    .collect();
    parse(&oq_cli_rich(&db, &args, NOW - 60).await);
    let enqueue = json!({
        "kind": "enqueue_answers",
        "id": BATCH,
        "target": MAIN,
        "now_ms": (NOW - 10) * 1_000,
        "answers": [{
            "ref": "T1217M.14",
            "revision": "v1797479940",
            "question": {
                "ref": "T1217M.14",
                "title": TITLE,
                "kind": "q",
                "choices": [["approve", "Ship it tonight"], ["hold", "Wait for the train"]]
            },
            "choice": "approve",
            "note": "Tell the airport team first."
        }]
    });
    parse(&administer(&db, &enqueue.to_string()).await);
    parse(&record_answer_notice(&db, BATCH, OWNER_API_NOTICE_TOKEN, "queued", NOW - 10).await);
    (dir, db)
}

async fn item_stage(db: &str) -> String {
    let list = json!({ "kind": "list_answers", "batch": BATCH, "now_ms": NOW * 1_000 });
    let doc = parse(&administer(db, &list.to_string()).await);
    doc["answers"][0]["stage"]
        .as_str()
        .expect("stage")
        .to_owned()
}

async fn notice_state(db: &str) -> String {
    let doc = parse(&list_answer_notices(db, BATCH).await);
    doc["notices"]
        .as_array()
        .expect("notices")
        .iter()
        .find(|n| n["token"] == OWNER_API_NOTICE_TOKEN)
        .and_then(|n| n["state"].as_str())
        .expect("owner-api notice")
        .to_owned()
}

async fn question_status(db: &str) -> String {
    let args = vec!["ls".to_owned(), "--all".to_owned()];
    let doc = parse(&oq_cli_rich(db, &args, NOW).await);
    doc["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|q| q["ref"] == "T1217M.14")
        .and_then(|q| q["status"].as_str())
        .expect("T1217M.14 stored")
        .to_owned()
}

async fn deliver(db: &str, at: i64, transport: &FakeTransport) -> Value {
    parse(&deliver_pending_answers_with(db, &config(), at, transport).await)
}

#[tokio::test]
async fn queued_answer_reaches_the_coordinator_once() {
    let (_dir, db) = queued_batch().await;
    let transport = FakeTransport::default();

    let first = deliver(&db, NOW, &transport).await;
    assert_eq!(first["sent"], 1, "{first}");
    assert_eq!(transport.count(), 1);
    let (agent, server, text, message_id) = transport.last();
    assert_eq!(agent, MAIN);
    assert_eq!(server.as_deref(), Some("srv_vps1"));
    assert_eq!(message_id, "coord-answers-a7960320e39343c481bdb2b90d073a8b");
    assert!(text.starts_with("[owner-answers batch=a7960320]"), "{text}");
    assert!(text.contains("T1217M.14"), "{text}");
    assert!(text.contains(TITLE), "{text}");
    assert!(text.contains("Ship it tonight (key approve)"), "{text}");
    assert!(text.contains("Tell the airport team first."), "{text}");
    assert!(
        text.contains(&format!("coord-feedback ack {BATCH} all")),
        "{text}"
    );

    assert_eq!(item_stage(&db).await, "sent");
    assert_eq!(notice_state(&db).await, "sent");
    assert_eq!(question_status(&db).await, "answered");

    let again = deliver(&db, NOW + 1, &transport).await;
    assert_eq!(again["batches"], json!([]), "{again}");
    assert_eq!(
        transport.count(),
        1,
        "a delivered batch is never sent twice"
    );
}

#[tokio::test]
async fn failed_send_waits_for_the_cooldown_then_retries() {
    let (_dir, db) = queued_batch().await;
    let transport = FakeTransport::default();
    transport.fail.store(true, Ordering::SeqCst);

    let failed = deliver(&db, NOW, &transport).await;
    assert_eq!(failed["uncertain"], 1, "{failed}");
    assert_eq!(failed["batches"][0]["error"], "paseo daemon unreachable");
    assert_eq!(transport.count(), 1);
    assert_eq!(item_stage(&db).await, "sending");
    assert_eq!(notice_state(&db).await, "uncertain");
    // The answer is recorded in the source even though the message did not go out yet.
    assert_eq!(question_status(&db).await, "answered");

    transport.fail.store(false, Ordering::SeqCst);
    let cooling = deliver(&db, NOW + COOLDOWN - 1, &transport).await;
    assert_eq!(
        cooling["batches"][0]["outcome"], "cooling-down",
        "{cooling}"
    );
    assert_eq!(cooling["batches"][0]["retry_in_secs"], 1);
    assert_eq!(transport.count(), 1, "no resend inside the cooldown");

    let retried = deliver(&db, NOW + COOLDOWN, &transport).await;
    assert_eq!(retried["sent"], 1, "{retried}");
    assert_eq!(transport.count(), 2);
    let (_, _, _, message_id) = transport.last();
    assert_eq!(
        message_id, "coord-answers-a7960320e39343c481bdb2b90d073a8b",
        "the retry reuses the id the daemon deduplicates by"
    );
    assert_eq!(item_stage(&db).await, "sent");
    assert_eq!(notice_state(&db).await, "sent");

    let settled = deliver(&db, NOW + 2 * COOLDOWN, &transport).await;
    assert_eq!(settled["batches"], json!([]), "{settled}");
    assert_eq!(transport.count(), 2);
}

#[tokio::test]
async fn only_batches_the_owner_api_queued_are_delivered() {
    let (_dir, db) = queued_batch().await;
    let transport = FakeTransport::default();
    // Without a notice the owner API never queued the batch, so it is not delivered.
    let other = "bbbbbbbb-1111-4222-8333-444444444444";
    let enqueue = json!({
        "kind": "enqueue_answers", "id": other, "target": MAIN, "now_ms": NOW * 1_000,
        "answers": [{ "ref": "T9.1", "revision": "v1", "question": {"title": "Old"}, "choice": "yes" }]
    });
    parse(&administer(&db, &enqueue.to_string()).await);

    let result = deliver(&db, NOW, &transport).await;
    assert_eq!(result["sent"], 1, "{result}");
    assert_eq!(result["batches"].as_array().expect("batches").len(), 1);
    assert_eq!(transport.last().0, MAIN);
}

#[tokio::test]
async fn manual_and_custom_replies_format_cleanly_close_questions_and_reject_blank_notes() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("db path").to_owned();
    let title = "Which cache should checkout use?";
    let add_args: Vec<String> = ["add", "T1217M.15", title]
        .iter()
        .map(|s| (*s).to_owned())
        .collect();
    parse(&oq_cli_rich(&db, &add_args, NOW - 60).await);

    let blank = json!({
        "kind": "enqueue_answers",
        "id": "cccccccc-1111-4222-8333-444444444444",
        "target": MAIN,
        "now_ms": (NOW - 10) * 1_000,
        "answers": [{
            "ref": "T1217M.15",
            "revision": "v1797479940",
            "question": { "ref": "T1217M.15", "title": title, "kind": "q", "choices": [] },
            "choice": "manual",
            "note": "   "
        }]
    });
    assert!(
        !administer(&db, &blank.to_string()).await.succeeded(),
        "manual reply without note text must be rejected"
    );

    let batch_manual = "dddddddd-1111-4222-8333-444444444444";
    let enqueue = json!({
        "kind": "enqueue_answers",
        "id": batch_manual,
        "target": MAIN,
        "now_ms": (NOW - 10) * 1_000,
        "answers": [
            {
                "ref": "T1217M.15",
                "revision": "v1797479940",
                "question": { "ref": "T1217M.15", "title": title, "kind": "q", "choices": [] },
                "choice": "manual",
                "note": "Hold until Monday"
            },
            {
                "ref": "T1217M.16",
                "revision": "v1797479940",
                "question": { "ref": "T1217M.16", "title": "Review screenshot", "kind": "look", "choices": [] },
                "choice": "custom",
                "note": "Check mobile header spacing"
            }
        ]
    });
    parse(&administer(&db, &enqueue.to_string()).await);
    parse(
        &record_answer_notice(
            &db,
            batch_manual,
            OWNER_API_NOTICE_TOKEN,
            "queued",
            NOW - 10,
        )
        .await,
    );

    let transport = FakeTransport::default();
    let sent = deliver(&db, NOW, &transport).await;
    assert_eq!(sent["sent"], 1, "{sent}");
    let (_, _, text, _) = transport.last();
    assert!(
        text.contains(&format!(
            "- T1217M.15 · Q: {title} → Manual reply: Hold until Monday"
        )),
        "{text}"
    );
    assert!(
        text.contains(
            "- T1217M.16 · Q: Review screenshot → Manual reply: Check mobile header spacing"
        ),
        "{text}"
    );
    assert!(!text.contains("→ manual · note:"), "{text}");
    assert!(!text.contains("→ custom · note:"), "{text}");

    let list_args = vec!["ls".to_owned(), "--all".to_owned()];
    let doc = parse(&oq_cli_rich(&db, &list_args, NOW).await);
    let status = doc["items"]
        .as_array()
        .expect("items")
        .iter()
        .find(|q| q["ref"] == "T1217M.15")
        .and_then(|q| q["status"].as_str())
        .expect("T1217M.15 stored");
    assert_eq!(status, "answered");
}
