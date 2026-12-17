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

#[tokio::test]
async fn unified_admit_excludes_capacity_blocked_hosts_and_reported_accepts_work_id_without_topic()
{
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db");
    let monitor = dir.path().join("coord.sqlite.monitor.json");
    fs::write(
        &monitor,
        json!({
            "at": 1_797_482_627_i64,
            "ci": {
                "at": 1_797_482_627_i64,
                "hosts": {
                    "pat-dev-ts": { "at": 1_797_482_627_i64, "state": "clear", "flags": [] },
                    "pat-dev2-ts": { "at": 1_797_482_627_i64, "state": "clear", "flags": [] },
                    "pat-dev3-ts": { "at": 1_797_482_627_i64, "state": "clear", "flags": [] }
                },
                "history": []
            },
            "observers": {
                "workers": [
                    { "host": "pat-dev-ts", "at": 1_797_482_627_i64, "status": "ok", "placement": { "name": "pat-dev", "reasons": ["CPU busy"] } },
                    { "host": "pat-dev2-ts", "at": 1_797_482_627_i64, "status": "ok", "placement": { "name": "pat-dev2", "reasons": ["worker cap", "heavy slots busy"] } },
                    { "host": "pat-dev3-ts", "at": 1_797_482_627_i64, "status": "ok", "placement": { "name": "pat-dev3", "reasons": [] } }
                ]
            }
        })
        .to_string(),
    )
    .expect("write monitor");

    let unified = feedback(
        db_str,
        &["admit".to_owned()],
        monitor.to_str(),
        1_797_482_640,
    )
    .await;
    assert!(unified.succeeded());
    assert_eq!(parse(&unified), json!(["pat-dev3"]));

    let ci_only = feedback(
        db_str,
        &["admit".to_owned(), "--ci-only".to_owned()],
        monitor.to_str(),
        1_797_482_640,
    )
    .await;
    assert!(ci_only.succeeded());
    assert_eq!(parse(&ci_only), json!(["pat-dev", "pat-dev2", "pat-dev3"]));

    let refused = feedback(
        db_str,
        &["admit".to_owned(), "pat-dev2".to_owned()],
        monitor.to_str(),
        1_797_482_640,
    )
    .await;
    assert!(!refused.succeeded());
    assert_eq!(parse(&refused)["reason"], "worker cap, heavy slots busy");

    let ci_alias = feedback(
        db_str,
        &["ci".to_owned(), "pat-dev2".to_owned()],
        monitor.to_str(),
        1_797_482_640,
    )
    .await;
    assert!(ci_alias.succeeded(), "{}", ci_alias.json());
    let ci_alias_json = parse(&ci_alias);
    assert_eq!(
        ci_alias_json["hosts"]["pat-dev2"]["ssh_host"],
        "pat-dev2-ts"
    );
    assert_eq!(ci_alias_json["hosts"]["pat-dev2"]["eligible"], false);
    assert_eq!(
        ci_alias_json["hosts"]["pat-dev2"]["blockers"],
        json!(["worker cap", "heavy slots busy"])
    );

    let rep = feedback(
        db_str,
        &[
            "reported".to_owned(),
            "message/2659".to_owned(),
            "W1532".to_owned(),
            "Linked to W1532 transfer report bug (WTRR1)".to_owned(),
        ],
        None,
        1_797_482_640,
    )
    .await;
    assert!(rep.succeeded(), "{}", rep.json());
    assert_eq!(parse(&rep)["message"], "message/2659");
    assert_eq!(parse(&rep)["work_id"], "W1532");
}

#[test]
fn clears_message_checks_from_receipt_reports_or_linked_followup_work_ids() {
    let cleared = coord_domain::filter_cleared_message_checks(
        &[
            coord_domain::DigestItem::new(
                "message/2659",
                "Multiple outcomes",
                Some("Check".to_owned()),
            ),
            coord_domain::DigestItem::new(
                "message/2667",
                "Unclassified message",
                Some("Check".to_owned()),
            ),
            coord_domain::DigestItem::new(
                "message/9999",
                "Unclassified message",
                Some("Check".to_owned()),
            ),
        ],
        &std::collections::BTreeSet::from(["message/2659".to_owned()]),
        &[coord_domain::FollowupLinkRow {
            receipt_id: 2667,
            state: "linked".to_owned(),
            evidence: "W1419: owner approved itinerary rev 10:59".to_owned(),
        }],
    );
    assert_eq!(cleared.len(), 1);
    assert_eq!(cleared[0].id, "message/9999");
}
