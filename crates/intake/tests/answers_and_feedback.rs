//! Integration tests for single-DB answer batches (migration 0011) and native Rust feedback CLI.

use std::fs;

use coord_intake::{administer, feedback};
use serde_json::{Value, json};
use tempfile::tempdir;

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

fn sample_batch_payload(batch_id: &str, target_id: &str) -> Value {
    let answers: Vec<Value> = (1..=20)
        .map(|idx| {
            json!({
                "ref": format!("main.{idx}"),
                "revision": format!("rev-{idx}"),
                "question": { "kind": "q", "title": format!("Decision #{idx}"), "lane": "main" },
                "choice": "A",
                "note": format!("Ship option A for item {idx}")
            })
        })
        .collect();
    json!({
        "kind": "enqueue_answers",
        "id": batch_id,
        "target": target_id,
        "now_ms": 1_797_480_000_000_i64,
        "answers": answers
    })
}

async fn run_feedback_stage(
    db_str: &str,
    stage: &str,
    batch_id: &str,
    item: &str,
    text: &str,
    at: i64,
) -> Value {
    let reply = feedback(
        db_str,
        &[
            stage.to_owned(),
            batch_id.to_owned(),
            item.to_owned(),
            text.to_owned(),
        ],
        None,
        at,
    )
    .await;
    assert!(reply.succeeded(), "{}", reply.json());
    parse(&reply)
}

async fn move_stage(db_str: &str, batch_id: &str, from: &str, to: &str, at: i64) -> Value {
    let reply = administer(
        db_str,
        &json!({ "kind": "move_answers", "id": batch_id, "from": from, "to": to, "detail": to, "now_ms": at }).to_string(),
    )
    .await;
    assert!(reply.succeeded(), "{}", reply.json());
    parse(&reply)
}

#[tokio::test]
async fn single_db_answer_batch_lifecycle_and_feedback_cli() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db path");
    let batch_id = "11111111-2222-3333-4444-555555555555";
    let target_id = "ebc9cd5f-0a78-466a-9c07-6e7caf200936";
    let next_target = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let enqueue = sample_batch_payload(batch_id, target_id);

    let first = administer(db_str, &enqueue.to_string()).await;
    assert_eq!(parse(&first)["count"], 20);
    assert_eq!(parse(&first)["replayed"], false);
    assert_eq!(
        parse(&administer(db_str, &enqueue.to_string()).await)["replayed"],
        true
    );

    let mut tampered = enqueue;
    tampered["answers"][0]["choice"] = json!("B");
    assert!(!administer(db_str, &tampered.to_string()).await.succeeded());

    assert_eq!(
        move_stage(db_str, batch_id, "recording", "recorded", 1_797_480_010_000).await["items_moved"],
        20
    );
    let retarget = administer(
        db_str,
        &json!({ "kind": "retarget_answers", "id": batch_id, "before": target_id, "after": next_target }).to_string(),
    )
    .await;
    assert_eq!(parse(&retarget)["retargeted"], true);
    assert_eq!(
        move_stage(db_str, batch_id, "recorded", "sent", 1_797_480_020_000).await["items_moved"],
        20
    );

    for (stage, item, text, at, expected) in [
        ("ack", "all", "received all 20", 1_797_480_030, 20),
        ("progress", "main.1", "worker started", 1_797_480_040, 1),
        ("proof", "main.1", "PR #3003 merged", 1_797_480_050, 1),
        ("verified", "main.1", "owner confirmed", 1_797_480_060, 1),
    ] {
        assert_eq!(
            run_feedback_stage(db_str, stage, batch_id, item, text, at).await["updated"],
            expected
        );
    }

    let shown = feedback(
        db_str,
        &["show".to_owned(), batch_id.to_owned(), "main.1".to_owned()],
        None,
        1_797_480_070,
    )
    .await;
    assert!(shown.succeeded());
    let shown_json = parse(&shown);
    assert_eq!(shown_json["answers"][0]["stage"], "verified");
    assert_eq!(
        shown_json["answers"][0]["history"]
            .as_array()
            .expect("history")
            .len(),
        7
    );
}

#[tokio::test]
async fn feedback_admit_and_ci_surface_named_block_signal_and_monitor_stopped() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let monitor = dir.path().join("coord.sqlite.monitor.json");
    fs::write(
        &monitor,
        json!({
            "at": 1_797_480_000_i64,
            "ci": {
                "at": 1_797_480_000_i64,
                "hosts": {
                    "pat-dev-ts": { "at": 1_797_480_000_i64, "state": "clear", "flags": [] },
                    "pat-dev3-ts": {
                        "at": 1_797_480_000_i64,
                        "state": "defer-heavy",
                        "flags": [],
                        "suites": [{ "name": "Rsh.Erp.Architecture.Tests", "count": 1, "anon": 7_806, "locations": 1 }]
                    }
                },
                "history": []
            }
        })
        .to_string(),
    )
    .expect("write monitor");

    let admit_list = feedback(
        db.to_str().expect("db"),
        &["admit".to_owned()],
        monitor.to_str(),
        1_797_480_030,
    )
    .await;
    assert!(admit_list.succeeded());
    assert_eq!(parse(&admit_list), json!(["pat-dev-ts"]));

    let blocked = feedback(
        db.to_str().expect("db"),
        &["admit".to_owned(), "pat-dev3-ts".to_owned()],
        monitor.to_str(),
        1_797_480_030,
    )
    .await;
    assert!(!blocked.succeeded());
    assert!(
        parse(&blocked)["reason"]
            .as_str()
            .expect("reason")
            .contains("Rsh.Erp.Architecture.Tests 7806 MiB")
    );

    let stopped = feedback(
        db.to_str().expect("db"),
        &["admit".to_owned()],
        monitor.to_str(),
        1_797_480_600,
    )
    .await;
    assert!(stopped.succeeded());
    assert_eq!(parse(&stopped), json!([]));
}
