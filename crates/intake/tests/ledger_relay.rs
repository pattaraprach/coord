//! Integration tests for the native `SQLite` `ledger_entries` -> Main push relay.

use std::fs;
use std::sync::Mutex;

use coord_intake::ledger_bus::{self, LedgerAddInput};
use coord_intake::{
    ActiveTurnBehavior, DigestTransport, LedgerRelayConfig, LedgerRelayOutcome, MAX_BATCH_BYTES,
    MAX_BATCH_LINES, PaseoDigestTransport, PaseoSessionTarget, PaseoSessionsConfig,
    deliver_pending_ledger_with, is_actionable_for_main, read_ledger_relay_status,
    relay_message_id,
};
use serde_json::Value;
use tempfile::{TempDir, tempdir};

const NOW: i64 = 1_797_600_000;
const PROJECT: &str = "acme/demo";
const COORD_UUID: &str = "81a6317a-1111-4222-8333-444444444444";

#[derive(Default)]
struct FakeTransport {
    fail_with: Mutex<Option<String>>,
    sent: Mutex<Vec<(String, String, String)>>,
}

impl FakeTransport {
    fn failing(msg: &str) -> Self {
        Self {
            fail_with: Mutex::new(Some(msg.to_owned())),
            sent: Mutex::default(),
        }
    }

    fn set_failure(&self, msg: Option<&str>) {
        *self.fail_with.lock().expect("lock") = msg.map(str::to_owned);
    }

    fn sent_records(&self) -> Vec<(String, String, String)> {
        self.sent.lock().expect("lock").clone()
    }
}

impl DigestTransport for FakeTransport {
    fn send(
        &self,
        target: &PaseoSessionTarget,
        text: &str,
        message_id: &str,
    ) -> impl std::future::Future<Output = Result<(), String>> + Send {
        self.sent.lock().expect("lock").push((
            target.source.clone(),
            text.to_owned(),
            message_id.to_owned(),
        ));
        let err = self.fail_with.lock().expect("lock").clone();
        std::future::ready(match err {
            Some(e) => Err(e),
            None => Ok(()),
        })
    }
}

struct Fixture {
    _dir: TempDir,
    db: String,
    pointer: std::path::PathBuf,
    config: LedgerRelayConfig,
}

fn fixture() -> Fixture {
    let dir = tempdir().expect("tempdir");
    let db = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("db path")
        .to_owned();
    let pointer = dir.path().join("coordinator-id");
    fs::write(&pointer, format!("{COORD_UUID}\n")).expect("write coordinator pointer");
    let sessions =
        PaseoSessionsConfig::from_options(Some("srv_vps"), Some(&pointer), &[]).expect("sessions");
    Fixture {
        _dir: dir,
        db,
        pointer,
        config: LedgerRelayConfig::new(6767, Some(sessions), PROJECT),
    }
}

async fn add_row(db: &str, from: &str, to: &str, status: &str, text: &str) -> i64 {
    let input = LedgerAddInput {
        from: from.to_owned(),
        to: to.to_owned(),
        status: status.to_owned(),
        text: text.to_owned(),
        ..LedgerAddInput::default()
    };
    let reply = ledger_bus::ledger_add(db, &input).await;
    assert!(reply.succeeded(), "ledger_add failed: {}", reply.json());
    let parsed: Value = serde_json::from_str(reply.json()).expect("parse reply");
    parsed["id"].as_i64().expect("row id")
}

async fn read_status_json(db: &str) -> Value {
    let reply = read_ledger_relay_status(db, Some(PROJECT)).await;
    assert!(reply.succeeded(), "status failed: {}", reply.json());
    serde_json::from_str(reply.json()).expect("parse status json")
}

#[tokio::test]
async fn first_run_bootstraps_to_max_id_without_historical_flood() {
    let fx = fixture();
    let id1 = add_row(&fx.db, "W1", "main", "READY", "Old PR #100 ready").await;
    let id2 = add_row(&fx.db, "W2", "main", "BLOCKED", "Old blocker on W1000").await;
    assert!(id2 > id1);

    let before = read_status_json(&fx.db).await;
    assert_eq!(before["bootstrapped"], false);
    assert_eq!(before["max_ledger_id"], id2);

    let transport = FakeTransport::default();
    let outcome = deliver_pending_ledger_with(&fx.db, &fx.config, NOW, &transport)
        .await
        .expect("bootstrap");
    assert_eq!(outcome, LedgerRelayOutcome::Bootstrapped { cursor: id2 });
    assert!(
        transport.sent_records().is_empty(),
        "bootstrap must send 0 historical messages"
    );

    let after = read_status_json(&fx.db).await;
    assert_eq!(after["bootstrapped"], true);
    assert_eq!(after["last_ledger_id"], id2);
    assert_eq!(after["pending_entries"], 0);
    assert_eq!(after["sent_count"], 0);

    // Next pass with no new rows returns Clear without sending.
    let clear = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 5, &transport)
        .await
        .expect("clear");
    assert_eq!(clear, LedgerRelayOutcome::Clear { advanced_to: id2 });
    assert_eq!(transport.sent_records().len(), 0);
}

#[tokio::test]
async fn routing_and_status_filters_match_actionable_policy() {
    let fx = fixture();
    let transport = FakeTransport::default();
    // Bootstrap on empty ledger (cursor = 0).
    let boot = deliver_pending_ledger_with(&fx.db, &fx.config, NOW, &transport)
        .await
        .expect("bootstrap");
    assert_eq!(boot, LedgerRelayOutcome::Bootstrapped { cursor: 0 });

    // Skipped entries: self-writes, non-target, pure chatter, clean JOB-DONE, noisy broadcast FYI.
    add_row(&fx.db, "main", "all", "READY", "Self write from main").await;
    add_row(&fx.db, "coord", "main", "BLOCKED", "Self write from coord").await;
    add_row(&fx.db, "W1", "W2", "READY", "Worker to worker only").await;
    add_row(&fx.db, "W1", "main", "WORKING", "Still coding").await;
    add_row(&fx.db, "W1", "main", "ACK", "Got it").await;
    add_row(&fx.db, "W1", "main", "PR-OWNER", "#3001 W1 abcd1234").await;
    add_row(&fx.db, "W1", "main", "STACK-TAKEN", "slot 1").await;
    add_row(&fx.db, "W1", "main", "STACK-FREE", "slot 1").await;
    add_row(&fx.db, "W1", "main", "JOB-DONE", "exit=0 14s clean run").await;
    let last_chatter = add_row(&fx.db, "W1", "all", "FYI", "rebased my local workspace").await;

    let clear = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 10, &transport)
        .await
        .expect("skip chatter");
    assert_eq!(
        clear,
        LedgerRelayOutcome::Clear {
            advanced_to: last_chatter
        }
    );
    assert_eq!(transport.sent_records().len(), 0);

    // Actionable entries across main, coord, all, full UUID, 8-char prefix, 7-char prefix.
    let a1 = add_row(&fx.db, "W1", "main", "READY", "PR #3040 ready").await;
    let a2 = add_row(&fx.db, "R1", "coord", "VERDICT", "APPROVE #3040").await;
    let a3 = add_row(&fx.db, "W2", "all", "BLOCKED", "Needs schema review").await;
    let a4 = add_row(&fx.db, "R2", COORD_UUID, "CHANGES", "Fix null guard").await;
    let a5 = add_row(&fx.db, "W3", "81a6317a", "FYI", "Direct ping by 8-char id").await;
    let a6 = add_row(&fx.db, "W4", "81a6317", "NOTE", "Direct ping by 7-char id").await;
    let a7 = add_row(&fx.db, "W5", "all", "FYI", "Merged #3041 for W1580").await;
    let a8 = add_row(&fx.db, "W6", "all", "PASS", "ERP-214 verified green").await;
    let a9 = add_row(&fx.db, "W7", "main", "JOB-DONE", "exit=1 test failure").await;
    let trailing_skip = add_row(&fx.db, "W8", "main", "HEARTBEAT", "alive").await;

    let sent = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 20, &transport)
        .await
        .expect("deliver actionable");
    match sent {
        LedgerRelayOutcome::Sent {
            count,
            first_id,
            last_id,
            advanced_to,
            ..
        } => {
            assert_eq!(count, 9);
            assert_eq!(first_id, a1);
            assert_eq!(last_id, a9);
            assert_eq!(
                advanced_to, trailing_skip,
                "cursor must advance past trailing skipped entries in window"
            );
        }
        other => panic!("expected Sent, got {other:?}"),
    }

    let records = transport.sent_records();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].0, format!("paseo/srv_vps/{COORD_UUID}"));
    let body = &records[0].1;
    assert!(body.starts_with(&format!("[ledger 9 new · ids {a1}..{a9}]")));
    for id in [a1, a2, a3, a4, a5, a6, a7, a8, a9] {
        assert!(
            body.contains(&format!("- [#{id}] ")),
            "missing #{id}: {body}"
        );
    }
    assert!(!body.contains("HEARTBEAT"));
}

#[test]
fn actionable_filter_handles_direct_vs_broadcast_signals() {
    assert!(is_actionable_for_main(
        "W1",
        "main",
        "FYI",
        "plain note",
        COORD_UUID
    ));
    assert!(!is_actionable_for_main(
        "W1",
        "all",
        "FYI",
        "plain broadcast chatter",
        COORD_UUID
    ));
    assert!(is_actionable_for_main(
        "W1",
        "all",
        "NOTE",
        "See W1234 for details",
        COORD_UUID
    ));
    assert!(!is_actionable_for_main(
        "W1",
        "81a631",
        "READY",
        "6-char prefix too short",
        COORD_UUID
    ));
    assert!(is_actionable_for_main(
        "W1",
        "other,81a6317a",
        "PASS",
        "direct match in comma list",
        COORD_UUID
    ));
}

#[tokio::test]
async fn deduplicates_within_batch_and_caps_lines_and_bytes_with_partial_cursor() {
    let fx = fixture();
    let transport = FakeTransport::default();
    deliver_pending_ledger_with(&fx.db, &fx.config, NOW, &transport)
        .await
        .expect("bootstrap");

    // Duplicate entries keep the newest id.
    let dup_old = add_row(&fx.db, "W1", "main", "READY", "PR #500 ready").await;
    let dup_new = add_row(&fx.db, "w1", "MAIN", "ready", "  PR #500 ready  ").await;
    let sent = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 10, &transport)
        .await
        .expect("dedup deliver");
    match sent {
        LedgerRelayOutcome::Sent {
            count,
            first_id,
            last_id,
            ..
        } => {
            assert_eq!(count, 1);
            assert_eq!(first_id, dup_new);
            assert_eq!(last_id, dup_new);
        }
        other => panic!("expected Sent, got {other:?}"),
    }
    let msg = &transport.sent_records()[0].1;
    assert!(!msg.contains(&format!("[#{dup_old}]")));
    assert!(msg.contains(&format!("[#{dup_new}]")));

    // Insert 30 distinct actionable entries -> batch 1 takes 25, batch 2 takes remaining 5.
    let mut ids = Vec::new();
    for i in 0..30 {
        let id = add_row(&fx.db, "W2", "main", "READY", &format!("Item {i}\nline2")).await;
        ids.push(id);
    }
    let batch1 = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 20, &transport)
        .await
        .expect("batch 1");
    match batch1 {
        LedgerRelayOutcome::Sent {
            count,
            first_id,
            last_id,
            bytes,
            advanced_to,
        } => {
            assert_eq!(count, MAX_BATCH_LINES);
            assert_eq!(first_id, ids[0]);
            assert_eq!(last_id, ids[24]);
            assert_eq!(advanced_to, ids[24]);
            assert!(bytes <= MAX_BATCH_BYTES, "bytes={bytes}");
        }
        other => panic!("expected Sent batch 1, got {other:?}"),
    }
    let batch1_text = &transport.sent_records()[1].1;
    assert!(
        !batch1_text.contains("Item 0\nline2"),
        "newlines must collapse to spaces"
    );
    assert!(batch1_text.contains("Item 0 line2"));

    let batch2 = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 25, &transport)
        .await
        .expect("batch 2");
    match batch2 {
        LedgerRelayOutcome::Sent {
            count,
            first_id,
            last_id,
            advanced_to,
            ..
        } => {
            assert_eq!(count, 5);
            assert_eq!(first_id, ids[25]);
            assert_eq!(last_id, ids[29]);
            assert_eq!(advanced_to, ids[29]);
        }
        other => panic!("expected Sent batch 2, got {other:?}"),
    }

    // Long entries enforce MAX_BATCH_BYTES (3,500 bytes) even when line count < 25.
    let long_text = "x".repeat(400);
    for i in 0..20 {
        add_row(
            &fx.db,
            "W3",
            "main",
            "BLOCKED",
            &format!("long-{i} {long_text}"),
        )
        .await;
    }
    let byte_capped = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 30, &transport)
        .await
        .expect("byte capped");
    match byte_capped {
        LedgerRelayOutcome::Sent { count, bytes, .. } => {
            assert!(count < MAX_BATCH_LINES, "expected byte cap before 25 lines");
            assert!(bytes <= MAX_BATCH_BYTES, "bytes={bytes}");
        }
        other => panic!("expected Sent byte_capped, got {other:?}"),
    }
}

#[tokio::test]
async fn failure_preserves_cursor_applies_backoff_and_retries_with_same_message_id() {
    let fx = fixture();
    let transport = FakeTransport::failing("paseo socket refused");
    deliver_pending_ledger_with(&fx.db, &fx.config, NOW, &transport)
        .await
        .expect("bootstrap");

    let row_id = add_row(&fx.db, "W9", "main", "BLOCKED", "Deploy blocked on #3050").await;

    // Attempt 1 fails -> cursor stays at 0, consecutive_fails = 1.
    let fail1 = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 10, &transport)
        .await
        .expect("fail 1");
    assert_eq!(
        fail1,
        LedgerRelayOutcome::Uncertain {
            first_id: row_id,
            last_id: row_id,
            error: "paseo socket refused".to_owned(),
        }
    );
    let st1 = read_status_json(&fx.db).await;
    assert_eq!(st1["last_ledger_id"], 0);
    assert_eq!(st1["consecutive_fails"], 1);
    assert_eq!(st1["last_error"], "paseo socket refused");

    // Inside 15s backoff -> CoolingDown, no transport call.
    let cool = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 20, &transport)
        .await
        .expect("cooling down");
    assert_eq!(cool, LedgerRelayOutcome::CoolingDown { retry_in_secs: 5 });
    assert_eq!(transport.sent_records().len(), 1);

    // After 15s backoff passes, attempt 2 fails -> consecutive_fails = 2 (30s backoff).
    let fail2 = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 25, &transport)
        .await
        .expect("fail 2");
    assert!(matches!(fail2, LedgerRelayOutcome::Uncertain { .. }));
    let st2 = read_status_json(&fx.db).await;
    assert_eq!(st2["last_ledger_id"], 0);
    assert_eq!(st2["consecutive_fails"], 2);

    // Inside 30s backoff -> CoolingDown.
    let cool2 = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 45, &transport)
        .await
        .expect("cooling down 2");
    assert_eq!(cool2, LedgerRelayOutcome::CoolingDown { retry_in_secs: 10 });

    // Transport recovers after 30s -> succeeds with identical deterministic UUIDv5 message_id.
    transport.set_failure(None);
    let ok = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 55, &transport)
        .await
        .expect("retry ok");
    match ok {
        LedgerRelayOutcome::Sent {
            count,
            first_id,
            last_id,
            advanced_to,
            ..
        } => {
            assert_eq!(count, 1);
            assert_eq!(first_id, row_id);
            assert_eq!(last_id, row_id);
            assert_eq!(advanced_to, row_id);
        }
        other => panic!("expected Sent after recovery, got {other:?}"),
    }

    let records = transport.sent_records();
    assert_eq!(records.len(), 3);
    let expected_mid = relay_message_id(PROJECT, row_id, row_id);
    assert_eq!(records[0].2, expected_mid);
    assert_eq!(records[1].2, expected_mid);
    assert_eq!(records[2].2, expected_mid);

    let st_ok = read_status_json(&fx.db).await;
    assert_eq!(st_ok["last_ledger_id"], row_id);
    assert_eq!(st_ok["consecutive_fails"], 0);
    assert_eq!(st_ok["last_error"], "");
    assert_eq!(st_ok["sent_count"], 1);
    assert_eq!(st_ok["last_sent_at"], NOW + 55);
}

#[tokio::test]
async fn follows_atomic_coordinator_pointer_flip_dynamically() {
    let fx = fixture();
    let transport = FakeTransport::default();
    deliver_pending_ledger_with(&fx.db, &fx.config, NOW, &transport)
        .await
        .expect("bootstrap");

    let new_uuid = "99999999-aaaa-4bbb-8ccc-dddddddddddd";
    fs::write(&fx.pointer, format!("{new_uuid}\n")).expect("flip pointer");
    add_row(
        &fx.db,
        "W1",
        "99999999",
        "READY",
        "Targeted at rotated main",
    )
    .await;

    let outcome = deliver_pending_ledger_with(&fx.db, &fx.config, NOW + 10, &transport)
        .await
        .expect("deliver after pointer flip");
    assert!(matches!(outcome, LedgerRelayOutcome::Sent { count: 1, .. }));
    assert_eq!(
        transport.sent_records()[0].0,
        format!("paseo/srv_vps/{new_uuid}")
    );
}

#[test]
fn paseo_digest_transport_always_uses_queue_mode_never_steer() {
    let target = PaseoSessionTarget::new("srv_vps", COORD_UUID).expect("valid target");
    let mid = relay_message_id(PROJECT, 1, 3);
    let params = PaseoDigestTransport::build_message_params(
        &target,
        "[ledger 1 new · ids 1..3]\n- [#1] W1->main READY: ok",
        &mid,
    );
    assert_eq!(params.agent_id, COORD_UUID);
    assert_eq!(params.message_id.as_deref(), Some(mid.as_str()));
    assert_eq!(params.active_turn_behavior, Some(ActiveTurnBehavior::Queue));
    assert_ne!(params.active_turn_behavior, Some(ActiveTurnBehavior::Steer));
}
