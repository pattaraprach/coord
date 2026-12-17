//! Integration tests for migration 0016 consolidated sidecar tables (`answer_notices`,
//! `briefings`, and `release_history`) and host-neutral answer wording.

use coord_intake::{
    ReleaseHistoryEntry, administer, list_answer_notices, list_recent_briefings,
    list_release_history, record_answer_notice, save_briefing_snapshot,
    upsert_release_history_batch,
};
use serde_json::{Value, json};
use tempfile::tempdir;

const FOURTEEN_DAYS_SECS: i64 = 14 * 86_400;

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

#[tokio::test]
async fn answer_notices_lifecycle_idempotency_and_host_neutral_wording() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().expect("db path");
    let batch_id = "11111111-2222-3333-4444-555555555555";
    let target_id = "ebc9cd5f-0a78-466a-9c07-6e7caf200936";
    let now_secs = 1_797_480_000_i64;
    let now_ms = now_secs * 1_000;

    let empty = list_answer_notices(db, batch_id).await;
    assert!(empty.succeeded(), "{}", empty.json());
    assert_eq!(parse(&empty)["notices"], json!([]));
    assert!(!path.exists(), "read-only notice list must not create db");

    let enqueue = json!({
        "kind": "enqueue_answers",
        "id": batch_id,
        "target": target_id,
        "now_ms": now_ms,
        "answers": [{
            "ref": "main.1",
            "revision": "rev-1",
            "question": { "kind": "q", "title": "Ship slice 2b?", "lane": "main" },
            "choice": "A",
            "note": "Proceed"
        }]
    });
    let enqueued = administer(db, &enqueue.to_string()).await;
    assert!(enqueued.succeeded(), "{}", enqueued.json());

    let first = record_answer_notice(db, batch_id, "tok-a", "sending", now_secs).await;
    assert!(first.succeeded(), "{}", first.json());
    assert_eq!(parse(&first)["changed"], true);

    let replay = record_answer_notice(db, batch_id, "tok-a", "sending", now_secs).await;
    assert!(replay.succeeded(), "{}", replay.json());
    assert_eq!(parse(&replay)["changed"], false);

    let sent = record_answer_notice(db, batch_id, "tok-a", "sent", now_secs + 12).await;
    assert!(sent.succeeded(), "{}", sent.json());
    assert_eq!(parse(&sent)["changed"], true);

    let regress_queued = record_answer_notice(db, batch_id, "tok-a", "queued", now_secs + 30).await;
    assert!(regress_queued.succeeded(), "{}", regress_queued.json());
    let regress_body = parse(&regress_queued);
    assert_eq!(regress_body["changed"], false);
    assert_eq!(regress_body["state"], "sent");
    assert_eq!(regress_body["at"], now_secs + 12);

    let second = record_answer_notice(db, batch_id, "tok-b", "sending", now_secs + 5).await;
    assert!(second.succeeded(), "{}", second.json());

    let bad = record_answer_notice(db, batch_id, "tok-bad", "sending", -1).await;
    assert!(!bad.succeeded(), "negative timestamp must be refused");

    let listed = parse(&list_answer_notices(db, batch_id).await);
    let notices = listed["notices"].as_array().expect("notices array");
    assert_eq!(notices.len(), 2);
    assert_eq!(notices[0]["token"], "tok-b");
    assert_eq!(notices[0]["state"], "sending");
    assert_eq!(notices[1]["token"], "tok-a");
    assert_eq!(notices[1]["state"], "sent");

    let snapshot = parse(
        &administer(
            db,
            &json!({ "kind": "list_answers", "batch": batch_id, "now_ms": now_ms + 1_000 })
                .to_string(),
        )
        .await,
    );
    let detail = snapshot["answers"][0]["history"][0]["detail"]
        .as_str()
        .expect("history detail");
    assert!(
        detail.contains("Saved locally"),
        "expected host-neutral wording, got: {detail}"
    );
    assert!(
        !detail.contains("Mac"),
        "must not contain macOS-specific wording: {detail}"
    );
    assert_eq!(snapshot["notices"].as_array().expect("notices").len(), 2);

    let all_snapshot = parse(
        &administer(
            db,
            &json!({ "kind": "list_answers", "batch": null, "now_ms": now_ms + 1_000 }).to_string(),
        )
        .await,
    );
    assert_eq!(
        all_snapshot["notices"]
            .as_array()
            .expect("all notices")
            .len(),
        2
    );
}

#[tokio::test]
async fn briefings_upsert_and_recent_eight_ordering() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().expect("db path");
    let base_secs = 1_797_400_000_i64;

    let empty = list_recent_briefings(db, 8).await;
    assert!(empty.succeeded(), "{}", empty.json());
    assert_eq!(parse(&empty)["briefings"], json!([]));
    assert!(
        !path.exists(),
        "read-only briefings list must not create db"
    );

    for idx in 1..=10_i64 {
        let slot = format!("2026-12-17-slot-{idx:02}");
        let snap =
            json!({ "tasks": [{ "id": format!("W{idx}") }], "coverage": "full" }).to_string();
        let summary = json!({ "total": idx, "needsAttention": [] }).to_string();
        let saved =
            save_briefing_snapshot(db, &slot, &snap, &summary, base_secs + idx * 3_600).await;
        assert!(saved.succeeded(), "{}", saved.json());
    }

    let recent = parse(&list_recent_briefings(db, 8).await);
    let items = recent["briefings"].as_array().expect("briefings array");
    assert_eq!(items.len(), 8);
    assert_eq!(items[0]["slot"], "2026-12-17-slot-10");
    assert_eq!(items[7]["slot"], "2026-12-17-slot-03");
    assert_eq!(items[0]["summary"]["total"], 10);

    let updated = save_briefing_snapshot(
        db,
        "2026-12-17-slot-01",
        &json!({ "tasks": [{ "id": "W1", "updated": true }] }).to_string(),
        &json!({ "total": 99 }).to_string(),
        base_secs + 99_999,
    )
    .await;
    assert!(updated.succeeded(), "{}", updated.json());

    let after_upsert = parse(&list_recent_briefings(db, 8).await);
    let after_items = after_upsert["briefings"]
        .as_array()
        .expect("briefings after upsert");
    assert_eq!(after_items.len(), 8);
    assert_eq!(after_items[0]["slot"], "2026-12-17-slot-01");
    assert_eq!(after_items[0]["summary"]["total"], 99);
    assert_eq!(after_items[1]["slot"], "2026-12-17-slot-10");

    assert_eq!(
        parse(&list_recent_briefings(db, 0).await)["briefings"],
        json!([])
    );
    let invalid_json = save_briefing_snapshot(db, "bad-slot", "{not-json", "{}", base_secs).await;
    assert!(!invalid_json.succeeded(), "invalid JSON must be refused");
}

#[tokio::test]
async fn release_history_batch_upsert_and_fourteen_day_window() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().expect("db path");
    let now_secs = 1_797_480_000_i64;
    let window_start = now_secs - FOURTEEN_DAYS_SECS;

    let empty = list_release_history(db, window_start, 50).await;
    assert!(empty.succeeded(), "{}", empty.json());
    assert_eq!(parse(&empty)["entries"], json!([]));
    assert!(
        !path.exists(),
        "read-only release history must not create db"
    );

    let mut batch: Vec<ReleaseHistoryEntry> = Vec::new();
    for idx in 1..=10_i64 {
        batch.push(ReleaseHistoryEntry {
            pr: 2900 + idx,
            at: window_start - (idx * 3_600),
            body: json!({ "state": "deployed", "live": "old-sha" }).to_string(),
        });
    }
    for idx in 1..=20_i64 {
        batch.push(ReleaseHistoryEntry {
            pr: 3000 + idx,
            at: window_start + (idx * 3_600),
            body: json!({ "state": "open", "checks": "pending" }).to_string(),
        });
    }

    let first_write = upsert_release_history_batch(db, &batch).await;
    assert!(first_write.succeeded(), "{}", first_write.json());
    assert_eq!(parse(&first_write)["upserted"], 30);

    let in_window = parse(&list_release_history(db, window_start, 50).await);
    let rows = in_window["entries"].as_array().expect("entries array");
    assert_eq!(rows.len(), 20);
    assert_eq!(rows[0]["pr"], 3020);
    assert_eq!(rows[19]["pr"], 3001);

    let update_batch = vec![
        ReleaseHistoryEntry {
            pr: 3001,
            at: now_secs,
            body: json!({ "state": "deployed", "live": "36bc962a" }).to_string(),
        },
        ReleaseHistoryEntry {
            pr: 3099,
            at: now_secs - 60,
            body: json!({ "state": "merged on main", "checks": "success" }).to_string(),
        },
    ];
    let second_write = upsert_release_history_batch(db, &update_batch).await;
    assert!(second_write.succeeded(), "{}", second_write.json());
    assert_eq!(parse(&second_write)["upserted"], 2);

    let top_two = parse(&list_release_history(db, window_start, 2).await);
    let top_rows = top_two["entries"].as_array().expect("top entries");
    assert_eq!(top_rows.len(), 2);
    assert_eq!(top_rows[0]["pr"], 3001);
    assert_eq!(top_rows[0]["body"]["live"], "36bc962a");
    assert_eq!(top_rows[1]["pr"], 3099);

    let all_in_window = parse(&list_release_history(db, window_start, 50).await);
    let pr3001_events: Vec<&Value> = all_in_window["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter(|row| row["pr"] == 3001)
        .collect();
    assert_eq!(
        pr3001_events.len(),
        2,
        "distinct (pr, at) events for the same PR must both be retained"
    );
    assert_eq!(pr3001_events[0]["at"], now_secs);
    assert_eq!(pr3001_events[1]["at"], window_start + 3_600);

    let invalid = upsert_release_history_batch(
        db,
        &[ReleaseHistoryEntry {
            pr: 0,
            at: now_secs,
            body: "{}".to_owned(),
        }],
    )
    .await;
    assert!(!invalid.succeeded(), "non-positive PR number must fail");
}

#[tokio::test]
async fn release_history_keeps_multi_events_upserts_same_key_and_prunes_to_newest_12() {
    let dir = tempdir().expect("tempdir");
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().expect("db path");
    let base_secs = 1_797_480_000_i64;

    let entries: Vec<ReleaseHistoryEntry> = (1..=15_i64)
        .map(|idx| ReleaseHistoryEntry {
            pr: 4001,
            at: base_secs + idx * 60,
            body: json!({ "state": "open", "seq": idx }).to_string(),
        })
        .collect();
    let res = upsert_release_history_batch(db, &entries).await;
    assert!(res.succeeded(), "{}", res.json());

    let listed = parse(&list_release_history(db, 0, 50).await);
    let rows = listed["entries"].as_array().expect("entries");
    assert_eq!(rows.len(), 12, "must retain only the newest 12 per PR");
    assert_eq!(rows[0]["body"]["seq"], 15);
    assert_eq!(rows[11]["body"]["seq"], 4);

    let overwrite_same_key = upsert_release_history_batch(
        db,
        &[ReleaseHistoryEntry {
            pr: 4001,
            at: base_secs + 15 * 60,
            body: json!({ "state": "merged", "seq": 15 }).to_string(),
        }],
    )
    .await;
    assert!(
        overwrite_same_key.succeeded(),
        "{}",
        overwrite_same_key.json()
    );
    let after = parse(&list_release_history(db, 0, 50).await);
    let after_rows = after["entries"].as_array().expect("entries after");
    assert_eq!(after_rows.len(), 12);
    assert_eq!(after_rows[0]["body"]["state"], "merged");
}
