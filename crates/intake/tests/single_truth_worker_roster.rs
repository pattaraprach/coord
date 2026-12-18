//! Single-truth worker roster parity and architecture ratchet tests.
//!
//! Proves that Owner Board and Staff Page share one canonical resolver (`worker_roster`),
//! agree identically on live running/idle counts after Paseo WebSocket `LivePresenceStore`
//! overlays, resolve all real live VPS worker link patterns (`pr_owners.note`, bidirectional
//! `waiting.tsv` / `ledger_entries`, embedded PR codes), and prevents client-side
//! `buildTaskLookup` guessing from returning.

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use coord_domain::LiveWorkerPhase;
use coord_intake::{LivePresenceStore, worker_roster};
use serde_json::{Value, json};
use sqlx::Connection as _;
use tempfile::tempdir;
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

const AGENT_W3042E: &str = "22222222-aaaa-4444-bbbb-000000000003";
const AGENT_WPRO1: &str = "3cc29087-aaaa-4444-bbbb-000000000004";

struct EnvVarGuard {
    key: &'static str,
    prior: Option<String>,
}

impl EnvVarGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prior = std::env::var(key).ok();
        // SAFETY: ENV_LOCK serializes every env-mutating test in this integration test binary.
        unsafe { std::env::set_var(key, val) };
        Self { key, prior }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(ref prev) = self.prior {
            // SAFETY: ENV_LOCK is still held while restoring the overridden variable.
            unsafe { std::env::set_var(self.key, prev) };
        } else {
            // SAFETY: ENV_LOCK is still held while removing the test-only override.
            unsafe { std::env::remove_var(self.key) };
        }
    }
}

async fn admin(db: &str, payload: Value) {
    let reply = coord_intake::administer(db, &payload.to_string()).await;
    assert!(reply.succeeded(), "{}", reply.json());
}

fn task(id: &str, title: &str, who: &str, state: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "who": who,
        "state": state,
        "created": "2026-12-17T03:00:00Z",
        "touched": "2026-12-18T03:50:00Z"
    })
}

fn open_pr(n: i64, task_id: &str, title: &str) -> Value {
    json!({
        "n": n,
        "task": task_id,
        "title": title,
        "state": "open",
        "head_sha": "30d1f45a11111111111111111111111111111111"
    })
}

async fn seed_vps_fleet_fixture(db: &str, dir: &Path, now: i64) -> (EnvVarGuard, EnvVarGuard) {
    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": (now - 10) * 1_000,
            "completed_at": now * 1_000,
            "tasks": [
                task("W1590", "Auto-assign transfer drivers for morning arrivals", "WAUTO1", "building"),
                task("W1588", "Supplier invoice export includes booking reference", "", "building"),
                task("W1452", "Combines-with links on product detail", "", "building"),
                task("W1568", "Extra protection checks only its own lines", "", "building"),
            ],
            "prs": [
                open_pr(3042, "W1588", "Supplier invoice export booking reference"),
                open_pr(3041, "W1452", "Combines-with links on product detail"),
                open_pr(2847, "", "Manual service description and service type picker"),
                open_pr(3046, "", "Hotel voucher print includes room notes"),
                open_pr(2817, "", "Fix booking date picker timezone shift"),
                open_pr(2814, "", "Guide assignment keeps pickup hotel name"),
            ]
        }),
    )
    .await;

    // Seed `pr_owners` row with empty `session_id` and `owner="main"`, embedding `agent <8-hex>`
    // and `note <CODE>` inside `note` — the exact live VPS pattern that previously failed.
    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .expect("connect sqlite");
    sqlx::query(
        "INSERT INTO pr_owners (pr, owner, host, session_id, updated_at, note) \
         VALUES (3041, 'main', '', '', ?, '#3041 agent 3cc29087 note WPRO1 Combines-with links on product detail')",
    )
    .bind(now - 120)
    .execute(&mut conn)
    .await
    .expect("insert pr_owners");
    conn.close().await.expect("close sqlite");

    let owners_path = dir.join("pr-owners.tsv");
    fs::write(&owners_path, "").expect("write empty pr-owners.tsv");
    let waiting_path = dir.join("waiting.tsv");
    fs::write(
        &waiting_path,
        "\
2026-12-18T10:00:00Z\tmain->WWRAP1\tLAUNCH\tW1591 grid text wrap per column + Wrap all (a115edef)\t-\n\
2026-12-18T10:01:00Z\tmain->WPR4\tLAUNCH\tW1568 Extra protection checks only its own lines (9823d8a0)\t-\n\
2026-12-18T10:02:00Z\tmain->WPRO1\tGO\tW1452 #3041 Combines-with links on product detail\t-\n\
2026-12-18T10:03:00Z\tmain->main\tPR-OWNER\t#2817 agent 0427855b note W2817f Fix booking date picker\t-\n\
2026-12-18T10:04:00Z\tmain->main\tPR-OWNER\t#3046 agent b7664cc9 note R3046 Review hotel voucher print\t-\n\
2026-12-18T10:05:00Z\tWPR4->main\tPLAN\tW1568\t-\n",
    )
    .expect("write waiting.tsv");

    fs::write(
        format!("{db}.monitor.json"),
        json!({
            "at": now - 15,
            "observers": {
                "workers": [{
                    "host": "pat-dev2-ts",
                    "at": now - 15,
                    "status": "ok",
                    "agents": [
                        {"id": "11111111-aaaa-4444-bbbb-000000000001", "label": "WAUTO1", "status": "running", "provider": "codex"},
                        {"id": "a115edef-aaaa-4444-bbbb-000000000002", "label": "WWRAP1", "status": "running", "provider": "codex"},
                        {"id": AGENT_W3042E, "label": "W3042e", "status": "running", "provider": "codex"},
                        {"id": AGENT_WPRO1, "label": "WPRO1", "status": "idle", "provider": "claude"},
                        {"id": "33333333-aaaa-4444-bbbb-000000000005", "label": "R2847p", "status": "running", "provider": "codex"},
                        {"id": "b7664cc9-aaaa-4444-bbbb-000000000006", "label": "R3046", "status": "running", "provider": "codex"},
                        {"id": "9823d8a0-aaaa-4444-bbbb-000000000007", "label": "WPR4", "status": "running", "provider": "claude"},
                        {"id": "0427855b-aaaa-4444-bbbb-000000000008", "label": "W2817f", "status": "running", "provider": "codex"},
                        {"id": "44444444-aaaa-4444-bbbb-000000000009", "label": "R2814e", "status": "running", "provider": "codex"},
                        {"id": "55555555-aaaa-4444-bbbb-000000000010", "label": "RSH", "status": "idle", "provider": "codex"},
                        {"id": "66666666-aaaa-4444-bbbb-000000000011", "label": "RSH", "status": "idle", "provider": "claude"}
                    ]
                }]
            }
        })
        .to_string(),
    )
    .expect("write monitor.json");

    (
        EnvVarGuard::set(
            "COORD_PR_OWNERS_TSV",
            owners_path.to_str().expect("owners path utf8"),
        ),
        EnvVarGuard::set(
            "COORD_WAITING_TSV",
            waiting_path.to_str().expect("waiting path utf8"),
        ),
    )
}

fn assert_all_vps_workers_resolved(roster: &worker_roster::ResolvedWorkerRoster) {
    let by_label: BTreeMap<&str, &worker_roster::ResolvedWorker> = roster
        .workers
        .iter()
        .filter_map(|w| w.label.as_deref().map(|label| (label, w)))
        .collect();

    let w3042e = by_label["W3042e"];
    assert_eq!(w3042e.status, "idle", "W3042e should be overlaid to idle");
    assert_eq!(w3042e.pr_number, Some(3042), "W3042e PR number");
    assert_eq!(w3042e.task_id.as_deref(), Some("W1588"), "W3042e task id");

    let wpro1 = by_label["WPRO1"];
    assert_eq!(
        wpro1.status, "running",
        "WPRO1 should be overlaid to running"
    );
    assert_eq!(
        wpro1.live_phase,
        Some(LiveWorkerPhase::Testing),
        "WPRO1 live_phase"
    );
    assert_eq!(wpro1.live_action, Some("Running checks"), "WPRO1 action");
    assert_eq!(wpro1.task_id.as_deref(), Some("W1452"), "WPRO1 task id");
    assert_eq!(wpro1.pr_number, Some(3041), "WPRO1 PR number");

    for (code, expected_fragment) in [
        ("WAUTO1", "Auto-assign transfer drivers"),
        ("WWRAP1", "grid text wrap per column + Wrap all"),
        (
            "W3042e",
            "Supplier invoice export includes booking reference",
        ),
        ("WPRO1", "Combines-with links on product detail"),
        ("R2847p", "Manual service description"),
        ("R3046", "Hotel voucher print includes room notes"),
        ("WPR4", "Extra protection checks only its own lines"),
        ("W2817f", "Fix booking date picker"),
        ("R2814e", "Guide assignment keeps pickup hotel name"),
    ] {
        let worker = by_label
            .get(code)
            .unwrap_or_else(|| panic!("missing worker {code}"));
        let title = worker
            .owner_title
            .as_deref()
            .unwrap_or_else(|| panic!("{code} had no owner_title"));
        assert_ne!(title, "Active helper", "{code} fell back to Active helper");
        assert!(
            title.contains(expected_fragment),
            "{code} owner_title `{title}` missing `{expected_fragment}`"
        );
    }

    assert_eq!(
        by_label["WWRAP1"].task_id.as_deref(),
        Some("W1591"),
        "WWRAP1 task id"
    );
    assert_eq!(
        by_label["WPR4"].task_id.as_deref(),
        Some("W1568"),
        "WPR4 task id"
    );
    assert_eq!(by_label["W2817f"].pr_number, Some(2817), "W2817f PR");
    assert_eq!(by_label["R3046"].pr_number, Some(3046), "R3046 PR");
    assert_eq!(by_label["R2847p"].pr_number, Some(2847), "R2847p PR");
    assert_eq!(by_label["R2814e"].pr_number, Some(2814), "R2814e PR");
}

#[tokio::test]
async fn live_vps_fleet_has_exact_owner_staff_parity_and_zero_placeholder_topics() {
    let _env_lock = ENV_LOCK.lock().await;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_797_580_000_i64;
    let (_owners_guard, _waiting_guard) = seed_vps_fleet_fixture(db, dir.path(), now).await;

    let presence_store = LivePresenceStore::new();
    assert!(presence_store.apply_session_frame(
        "srv_pat_dev2",
        "agent_status",
        &json!({ "agentId": AGENT_W3042E, "status": "idle" }),
        now - 2
    ));
    assert!(presence_store.apply_session_frame(
        "srv_pat_dev2",
        "agent_stream",
        &json!({
            "agentId": AGENT_WPRO1,
            "event": {
                "type": "timeline",
                "item": { "type": "tool_call", "name": "run_command", "status": "running" }
            }
        }),
        now - 1
    ));
    let presence_snap = presence_store.snapshot_at(now);

    let owner_roster =
        worker_roster::resolve_live_worker_roster(db, None, None, now, Some(&presence_snap))
            .await
            .expect("resolve live worker roster");

    let staff_reply = coord_intake::staff_status_with_presence(db, now, Some(&presence_snap)).await;
    assert!(staff_reply.succeeded(), "{}", staff_reply.json());
    let staff_doc: Value = serde_json::from_str(staff_reply.json()).unwrap();

    let staff_workers = staff_doc["workers"].as_array().unwrap();
    let staff_working_count =
        usize::try_from(staff_doc["workers_active"].as_u64().unwrap()).unwrap();
    let staff_idle_count = staff_workers
        .iter()
        .filter(|w| w["state"].as_str() == Some("idle"))
        .count();

    assert_eq!(owner_roster.running_count(), staff_working_count);
    assert_eq!(owner_roster.idle_count(), staff_idle_count);
    assert_eq!(owner_roster.running_count(), 8);
    assert_eq!(owner_roster.idle_count(), 3);

    assert_all_vps_workers_resolved(&owner_roster);

    let staff_working_badges: Vec<&Value> = staff_workers
        .iter()
        .filter(|w| w["state"].as_str() == Some("working"))
        .collect();
    assert_eq!(staff_working_badges.len(), 8);
    for badge in &staff_working_badges {
        let activity = badge["activity"].as_str().unwrap();
        assert_ne!(activity, "Improving the app", "placeholder badge: {badge}");
        assert_ne!(activity, "Working on an update", "generic badge: {badge}");
    }
    assert!(
        staff_working_badges
            .iter()
            .any(|b| b["live_phase"] == "testing" && b["live_action"] == "Running checks"),
        "expected WPRO1 testing live_action in staff snapshot: {staff_working_badges:?}"
    );
}

#[tokio::test]
async fn sqlite_ledger_entries_resolve_workers_even_without_waiting_tsv() {
    let _env_lock = ENV_LOCK.lock().await;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_797_580_000_i64;

    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": (now - 10) * 1_000,
            "completed_at": now * 1_000,
            "tasks": [
                task("W1568", "Extra protection checks only its own lines", "", "building"),
            ],
            "prs": [
                open_pr(2817, "", "Fix booking date picker timezone shift"),
            ]
        }),
    )
    .await;

    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO ledger_entries (ts, ts_epoch, from_agent, to_agent, route, status, text, pr, extra) VALUES \
         ('2026-12-18T10:00:00Z', ?, 'main', 'WWRAP1', 'main->WWRAP1', 'LAUNCH', 'Grid text wrap per column + Wrap all (a115edef)', NULL, 'W1591'), \
         ('2026-12-18T10:01:00Z', ?, 'main', 'main', 'main->main', 'PR-OWNER', '#2817 agent 0427855b note W2817f Fix booking date picker', 2817, ''), \
         ('2026-12-18T10:02:00Z', ?, 'WPR4', 'main', 'WPR4->main', 'PLAN', 'W1568 implementation plan', NULL, '')",
    )
    .bind(now - 300)
    .bind(now - 240)
    .bind(now - 180)
    .execute(&mut conn)
    .await
    .unwrap();
    conn.close().await.unwrap();

    let empty_owners = dir.path().join("empty-owners.tsv");
    let empty_waiting = dir.path().join("empty-waiting.tsv");
    fs::write(&empty_owners, "").unwrap();
    fs::write(&empty_waiting, "").unwrap();
    let _owners_guard = EnvVarGuard::set("COORD_PR_OWNERS_TSV", empty_owners.to_str().unwrap());
    let _waiting_guard = EnvVarGuard::set("COORD_WAITING_TSV", empty_waiting.to_str().unwrap());

    fs::write(
        format!("{db}.monitor.json"),
        json!({
            "at": now - 5,
            "observers": {
                "workers": [{
                    "host": "pat-dev2-ts",
                    "at": now - 5,
                    "status": "ok",
                    "agents": [
                        {"id": "a115edef-0000-4000-8000-000000000001", "label": "RSH", "status": "running", "provider": "codex"},
                        {"id": "0427855b-0000-4000-8000-000000000002", "label": "RSH", "status": "running", "provider": "codex"},
                        {"id": "9823d8a0-0000-4000-8000-000000000003", "label": "WPR4", "status": "running", "provider": "claude"}
                    ]
                }]
            }
        })
        .to_string(),
    )
    .unwrap();

    let roster = worker_roster::resolve_live_worker_roster(db, None, None, now, None)
        .await
        .expect("resolve roster from SQLite ledger_entries");
    assert_eq!(roster.workers.len(), 3);
    assert_eq!(roster.running_count(), 3);

    let by_id: BTreeMap<&str, &worker_roster::ResolvedWorker> = roster
        .workers
        .iter()
        .map(|w| (&w.agent_id[..8], w))
        .collect();

    assert_eq!(by_id["a115edef"].task_id.as_deref(), Some("W1591"));
    assert_eq!(
        by_id["a115edef"].owner_title.as_deref(),
        Some("W1591 Grid text wrap per column + Wrap all")
    );
    assert_eq!(by_id["0427855b"].pr_number, Some(2817));
    assert_eq!(
        by_id["0427855b"].owner_title.as_deref(),
        Some("Fix booking date picker timezone shift")
    );
    assert_eq!(by_id["9823d8a0"].task_id.as_deref(), Some("W1568"));
    assert_eq!(
        by_id["9823d8a0"].owner_title.as_deref(),
        Some("Extra protection checks only its own lines")
    );
}

#[test]
fn architecture_ratchet_enforces_single_server_worker_roster_resolver() {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .expect("workspace root");

    let owner_view =
        fs::read_to_string(repo_root.join("src/owner/view.rs")).expect("read src/owner/view.rs");
    assert!(
        owner_view.contains("worker_roster::resolve_live_worker_roster"),
        "src/owner/view.rs must resolve workers through canonical worker_roster::resolve_live_worker_roster"
    );

    let staff_store =
        fs::read_to_string(repo_root.join("crates/intake/src/execution/staff_status_store.rs"))
            .expect("read staff_status_store.rs");
    assert!(
        staff_store.contains("worker_roster::"),
        "staff_status_store.rs must delegate worker resolution to worker_roster"
    );
    assert!(
        !staff_store.contains("fn join_workers(")
            && !staff_store.contains("fn overlay_live_presence("),
        "staff_status_store.rs must not duplicate join_workers or overlay_live_presence"
    );

    let client_worker_activity =
        fs::read_to_string(repo_root.join("mockup/src/lib/worker-activity.ts"))
            .expect("read mockup/src/lib/worker-activity.ts");
    assert!(
        !client_worker_activity.contains("buildTaskLookup"),
        "mockup/src/lib/worker-activity.ts must NOT define buildTaskLookup client guessing"
    );

    let main_rs = fs::read_to_string(repo_root.join("src/main.rs")).expect("read src/main.rs");
    assert!(
        main_rs.contains("LivePresenceStore::new()") && main_rs.contains("watch_with_presence"),
        "src/main.rs must share one Arc<LivePresenceStore> between http_server and watch_with_presence"
    );

    assert!(
        owner_view.contains("overlay_live_coordinator_feed"),
        "src/owner/view.rs must overlay live presence onto the coordinator feed"
    );
    let http_server =
        fs::read_to_string(repo_root.join("src/http_server.rs")).expect("read src/http_server.rs");
    assert!(
        http_server.contains("subscribe_version()") && http_server.contains("notify_board()"),
        "src/http_server.rs must subscribe to LivePresenceStore::subscribe_version() and push board SSE events"
    );
}

#[tokio::test]
async fn staff_status_exposes_live_coordinator_without_jargon_or_ids() {
    let _env_lock = ENV_LOCK.lock().await;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_797_580_000_i64;
    let coord_uuid = "81a6317a-0000-4000-8000-000000000001";
    let coord_file = dir.path().join("coordinator-id");
    fs::write(&coord_file, format!("{coord_uuid}\n")).unwrap();
    let _srv_guard = EnvVarGuard::set("COORD_COORDINATOR_SERVER", "srv_7tuFhuo86P5u");
    let _file_guard = EnvVarGuard::set("COORD_COORDINATOR_FILE", coord_file.to_str().unwrap());

    let sync = coord_intake::sync(
        db,
        &json!({
            "source": format!("paseo/srv_7tuFhuo86P5u/{coord_uuid}"),
            "observed_at": now - 600,
            "state": "idle",
            "epoch": "ep1",
            "after": 0,
            "through": 0
        })
        .to_string(),
    )
    .await;
    assert!(sync.succeeded(), "{}", sync.json());

    let store = LivePresenceStore::new();
    assert!(store.apply_session_frame(
        "srv_7tuFhuo86P5u",
        "agent_stream",
        &json!({
            "agentId": coord_uuid,
            "event": {
                "type": "timeline",
                "item": { "type": "tool_call", "name": "edit_file", "status": "running" }
            }
        }),
        now - 1,
    ));
    let reply =
        coord_intake::staff_status_with_presence(db, now, Some(&store.snapshot_at(now))).await;
    assert!(reply.succeeded(), "{}", reply.json());
    let raw = reply.json();
    let doc: Value = serde_json::from_str(raw).unwrap();
    assert_eq!(doc["coordinator"]["state"], "working");
    assert_eq!(doc["coordinator"]["live_phase"], "writing");
    assert_eq!(doc["coordinator"]["live_action"], "Writing code");
    for forbidden in [coord_uuid, "srv_7tuFhuo86P5u", "edit_file", "paseo/"] {
        assert!(!raw.contains(forbidden), "leaked {forbidden}: {raw}");
    }
}
