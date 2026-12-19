//! Integration tests for the native `SQLite` `ledger_entries` -> Main push relay.

use std::fs;
use std::sync::Mutex;

use coord_intake::ledger_bus::{self, LedgerAddInput};
use coord_intake::{
    ActiveTurnBehavior, CoordinatorRole, CoordinatorTargetSource, LedgerRelayConfig,
    LedgerRelayOutcome, MAX_BATCH_BYTES, MAX_BATCH_LINES, PaseoRoutedTransport,
    PaseoSessionsConfig, RegisterCoordinatorInput, ResolvedCoordinatorTarget,
    RoutedDeliveryOutcome, RoutedMessageRequest, RoutedMessageTransport,
    deliver_pending_ledger_all_with, deliver_pending_ledger_with, is_actionable_for_main,
    read_ledger_relay_status, register_coordinator, relay_message_id,
};
use serde_json::Value;
use sqlx::{Connection as _, SqliteConnection};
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

impl RoutedMessageTransport for FakeTransport {
    fn send(
        &self,
        request: RoutedMessageRequest<'_>,
    ) -> impl std::future::Future<Output = Result<RoutedDeliveryOutcome, String>> + Send {
        self.sent.lock().expect("lock").push((
            request.target.route_label(),
            request.text.to_owned(),
            request.message_id.to_owned(),
        ));
        let err = self.fail_with.lock().expect("lock").clone();
        let coordinator = request.target.name.clone();
        let method = if request.target.server_id.is_some() {
            "paseo-remote"
        } else {
            "paseo-local"
        };
        std::future::ready(match err {
            Some(e) => Err(e),
            None => Ok(RoutedDeliveryOutcome {
                coordinator,
                delivered: true,
                method: method.to_owned(),
                error: None,
            }),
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
fn paseo_routed_transport_always_uses_queue_mode_never_steer() {
    let target = ResolvedCoordinatorTarget {
        name: "main".to_owned(),
        session_id: COORD_UUID.to_owned(),
        server_id: Some("srv_vps".to_owned()),
        source: CoordinatorTargetSource::PointerFile,
    };
    let mid = relay_message_id(PROJECT, 1, 3);
    let request = RoutedMessageRequest::queued(
        &target,
        "[ledger 1 new · ids 1..3]\n- [#1] W1->main READY: ok",
        &mid,
    );
    let params = PaseoRoutedTransport::build_message_params(&request);
    assert_eq!(params.agent_id, COORD_UUID);
    assert_eq!(params.message_id.as_deref(), Some(mid.as_str()));
    assert_eq!(params.active_turn_behavior, Some(ActiveTurnBehavior::Queue));
    assert_ne!(params.active_turn_behavior, Some(ActiveTurnBehavior::Steer));
}

#[tokio::test]
async fn migration_0028_preserves_main_cursor_from_ledger_relay_state_without_replay() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("legacy_v27.sqlite");
    let pre_v28_dir = dir.path().join("pre_v28_migrations");
    fs::create_dir_all(&pre_v28_dir).expect("create pre_v28_migrations");

    let migrations_dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("migrations");
    for entry in fs::read_dir(&migrations_dir).expect("read migrations") {
        let path = entry.expect("entry").path();
        if path.extension().is_none_or(|e| e != "sql") {
            continue;
        }
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        if name.starts_with("0028_") {
            continue;
        }
        fs::copy(&path, pre_v28_dir.join(name)).expect("copy pre-v28 migration");
    }

    // Apply genuine SQLx migrations 0001..0027 to simulate a live v27 VPS database.
    let db_url = format!("sqlite://{}?mode=rwc", db_path.display());
    let mut conn = SqliteConnection::connect(&db_url).await.expect("connect");
    let pre_v28 = sqlx::migrate::Migrator::new(pre_v28_dir)
        .await
        .expect("build pre-v28 migrator");
    pre_v28
        .run_direct(&mut conn)
        .await
        .expect("apply pre-v28 migrations");

    // Seed historical ledger entries and an existing v26 cursor at id=2.
    sqlx::query(
        "INSERT INTO ledger_entries (ts, ts_epoch, from_agent, to_agent, route, status, text) \
         VALUES ('2026-12-19T00:00:01Z', 100, 'W1', 'main', 'W1->main', 'READY', 'Old row 1'), \
                ('2026-12-19T00:00:02Z', 101, 'W2', 'main', 'W2->main', 'READY', 'Old row 2')",
    )
    .execute(&mut conn)
    .await
    .expect("seed ledger");
    sqlx::query(
        "INSERT INTO ledger_relay_state \
         (project, last_ledger_id, last_sent_at, last_attempt_at, last_error, sent_count, consecutive_fails, updated_at) \
         VALUES (?1, 2, 101, 101, '', 7, 0, 101)",
    )
    .bind(PROJECT)
    .execute(&mut conn)
    .await
    .expect("seed legacy cursor");
    drop(conn);

    // Calling deliver_pending_ledger_with triggers the real SQLx v27->v28 upgrade,
    // preserving Main's exact cursor (id=2, sent_count=7) with zero historical replay.
    let db_str = db_path.to_str().expect("db str");
    let pointer = dir.path().join("coordinator-id");
    fs::write(&pointer, format!("{COORD_UUID}\n")).expect("write pointer");
    let sessions =
        PaseoSessionsConfig::from_options(Some("srv_vps"), Some(&pointer), &[]).expect("sessions");
    let cfg = LedgerRelayConfig::new(6767, Some(sessions), PROJECT);
    let transport = FakeTransport::default();

    let outcome = deliver_pending_ledger_with(db_str, &cfg, NOW, &transport)
        .await
        .expect("deliver after upgrade");
    assert_eq!(outcome, LedgerRelayOutcome::Clear { advanced_to: 2 });
    assert_eq!(
        transport.sent_records().len(),
        0,
        "must not replay old rows"
    );

    let status = read_status_json(db_str).await;
    assert_eq!(status["bootstrapped"], true);
    assert_eq!(status["last_ledger_id"], 2);
    assert_eq!(status["sent_count"], 7);
    assert_eq!(status["coordinators"][0]["coordinator"], "main");
    assert_eq!(status["coordinators"][0]["last_ledger_id"], 2);
}

async fn register_fleet_coordinators(db: &str, pp_uuid: &str, alpha_uuid: &str) {
    for (name, role, server, sess) in [
        ("main", CoordinatorRole::Primary, None, COORD_UUID),
        ("pp", CoordinatorRole::Secondary, None, pp_uuid),
        (
            "alpha",
            CoordinatorRole::Secondary,
            Some("srv_7tuFhuo86P5u".to_owned()),
            alpha_uuid,
        ),
    ] {
        let reply = register_coordinator(
            db,
            &RegisterCoordinatorInput {
                project: Some(PROJECT.to_owned()),
                name: name.to_owned(),
                role,
                host_server_id: server,
                session_id: sess.to_owned(),
            },
            NOW,
        )
        .await;
        assert!(reply.succeeded(), "register {name}: {}", reply.json());
    }
}

#[tokio::test]
async fn multi_coordinator_main_pp_and_remote_alpha_have_independent_cursors_and_zero_crosstalk() {
    let fx = fixture();
    let pp_uuid = "92b7428b-2222-4333-8444-555555555555";
    let alpha_uuid = "a3c8539c-3333-4444-8555-666666666666";
    register_fleet_coordinators(&fx.db, pp_uuid, alpha_uuid).await;

    let transport = FakeTransport::default();

    // First pass bootstraps all 3 independent cursors without flood.
    let boot = deliver_pending_ledger_all_with(&fx.db, &fx.config, NOW, &transport)
        .await
        .expect("bootstrap all");
    assert_eq!(boot.len(), 3);
    assert!(
        boot.iter()
            .all(|(_, o)| matches!(o, LedgerRelayOutcome::Bootstrapped { .. }))
    );
    assert_eq!(transport.sent_records().len(), 0);

    // Write 4 rows: pp->main, main->pp, W1->alpha, and W1->all broadcast.
    add_row(&fx.db, "pp", "main", "READY", "PR #501 ready for main").await;
    add_row(&fx.db, "main", "pp", "FYI", "Please triage UI audit").await;
    add_row(&fx.db, "W1", "alpha", "BLOCKED", "Need Mac build signoff").await;
    add_row(&fx.db, "W1", "all", "BLOCKED", "CI queue spike ERP-99").await;

    let outcomes = deliver_pending_ledger_all_with(&fx.db, &fx.config, NOW + 10, &transport)
        .await
        .expect("deliver all");
    assert_eq!(outcomes.len(), 3);

    let sent = transport.sent_records();
    assert_eq!(
        sent.len(),
        3,
        "each coordinator gets exactly one batch: {sent:?}"
    );

    // main gets pp->main AND actionable W1->all (never main->pp or W1->alpha).
    let main_msg = sent
        .iter()
        .find(|(route, _, _)| route == &format!("local/{COORD_UUID}"))
        .expect("main local delivery");
    assert!(main_msg.1.contains("pp->main READY"), "{}", main_msg.1);
    assert!(main_msg.1.contains("W1->all BLOCKED"), "{}", main_msg.1);
    assert!(
        !main_msg.1.contains("main->pp"),
        "no cross-talk: {}",
        main_msg.1
    );
    assert!(
        !main_msg.1.contains("W1->alpha"),
        "no cross-talk: {}",
        main_msg.1
    );

    // pp gets ONLY main->pp over local loopback (no all flood, no main/alpha traffic).
    let pp_msg = sent
        .iter()
        .find(|(route, _, _)| route == &format!("local/{pp_uuid}"))
        .expect("pp local delivery");
    assert!(pp_msg.1.contains("main->pp FYI"), "{}", pp_msg.1);
    assert!(
        !pp_msg.1.contains("pp->main"),
        "no self/cross-talk: {}",
        pp_msg.1
    );
    assert!(
        !pp_msg.1.contains("W1->all"),
        "no all flood to pp: {}",
        pp_msg.1
    );

    // alpha gets ONLY W1->alpha with remote server_id preserved.
    let alpha_msg = sent
        .iter()
        .find(|(route, _, _)| route == &format!("paseo/srv_7tuFhuo86P5u/{alpha_uuid}"))
        .expect("alpha remote delivery");
    assert!(alpha_msg.1.contains("W1->alpha BLOCKED"), "{}", alpha_msg.1);
    assert!(
        !alpha_msg.1.contains("W1->all"),
        "no all flood to alpha: {}",
        alpha_msg.1
    );

    // Status reports per-coordinator cursors cleanly.
    let status = read_status_json(&fx.db).await;
    let coords = status["coordinators"]
        .as_array()
        .expect("coordinators array");
    assert_eq!(coords.len(), 3);
    assert_eq!(coords[0]["coordinator"], "main");
    assert_eq!(coords[0]["sent_count"], 2);
    let pp_stat = coords
        .iter()
        .find(|c| c["coordinator"] == "pp")
        .expect("pp stat");
    assert_eq!(pp_stat["sent_count"], 1);
    let alpha_stat = coords
        .iter()
        .find(|c| c["coordinator"] == "alpha")
        .expect("alpha stat");
    assert_eq!(alpha_stat["sent_count"], 1);
}
