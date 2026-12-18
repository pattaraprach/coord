//! Integration tests for native Rust GitHub sync, deploy promotion, 60s monitor loop, and `LaunchAgent` plist rendering.

use std::collections::BTreeMap;
use std::fs;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use coord_domain::{DraftStatus, FetchedClosedPr, FetchedOpenPr};
use coord_intake::{
    CommitInclusion, GitHubClient, PaseoSessionsConfig, WatchConfig, WatchMode, administer, board,
    launchd_plist, mark_github_deployed_with_client, run_watch_cycle_with_client,
    run_watch_loop_with_client, sync_github_workboard_with_client,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

struct ScriptedGitHub {
    open_batches: Mutex<Vec<Result<Vec<FetchedOpenPr>, String>>>,
    closed_views: BTreeMap<i64, FetchedClosedPr>,
    included_shas: Vec<String>,
    compare_calls: AtomicUsize,
}

impl ScriptedGitHub {
    fn new(
        open_batches: Vec<Result<Vec<FetchedOpenPr>, String>>,
        closed_views: BTreeMap<i64, FetchedClosedPr>,
        included_shas: Vec<String>,
    ) -> Self {
        Self {
            open_batches: Mutex::new(open_batches),
            closed_views,
            included_shas,
            compare_calls: AtomicUsize::new(0),
        }
    }
}

impl GitHubClient for ScriptedGitHub {
    fn list_open_prs(&self, _repo: &str, _limit: usize) -> Result<Vec<FetchedOpenPr>, String> {
        let mut guard = self.open_batches.lock().expect("lock batches");
        if guard.is_empty() {
            return Ok(Vec::new());
        }
        guard.remove(0)
    }

    fn view_pr(&self, _repo: &str, number: i64) -> Result<FetchedClosedPr, String> {
        self.closed_views
            .get(&number)
            .cloned()
            .ok_or_else(|| format!("unexpected view_pr({number})"))
    }

    fn compare_commit_included(
        &self,
        _repo: &str,
        merged_sha: &str,
        _deploy_sha: &str,
    ) -> Result<CommitInclusion, String> {
        self.compare_calls.fetch_add(1, Ordering::Relaxed);
        if self.included_shas.iter().any(|sha| sha == merged_sha) {
            Ok(CommitInclusion::Included)
        } else {
            Ok(CommitInclusion::NotIncluded)
        }
    }
}

fn sample_open_pr(number: i64, branch: &str) -> FetchedOpenPr {
    FetchedOpenPr {
        number,
        title: format!("PR #{number}"),
        draft: DraftStatus::Ready,
        merge_state: "CLEAN".to_owned(),
        checks: "success".to_owned(),
        branch: branch.to_owned(),
        base: "main".to_owned(),
        head_sha: format!("{number:040x}"),
        updated_at: "2026-12-17T03:00:00Z".to_owned(),
    }
}

#[tokio::test]
async fn github_sync_reconciles_merges_refuses_truncation_and_marks_deployed_concurrently() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("utf8 path");
    let repo = "royalsilkholidays/rsh-erp";

    let mut closed_views = BTreeMap::new();
    let mut included = Vec::new();
    let mut initial_open = Vec::new();
    for n in 101_i64..=112_i64 {
        initial_open.push(sample_open_pr(n, "main-batch"));
        let sha = format!("{n:040x}");
        if n <= 108 {
            included.push(sha.clone());
        }
        closed_views.insert(
            n,
            FetchedClosedPr {
                number: n,
                state: "merged".to_owned(),
                title: format!("PR #{n}"),
                merged_sha: sha,
                merged_at: "2026-12-17T03:05:00Z".to_owned(),
                branch: "main-batch".to_owned(),
                base: "main".to_owned(),
                updated_at: "2026-12-17T03:05:00Z".to_owned(),
            },
        );
    }

    let client = ScriptedGitHub::new(
        vec![
            Ok(initial_open),
            Ok(vec![sample_open_pr(113, "pp/perf")]),
            Ok(vec![
                sample_open_pr(113, "pp/perf"),
                sample_open_pr(114, "main-extra"),
            ]),
        ],
        closed_views,
        included,
    );

    let first = sync_github_workboard_with_client(db_str, repo, 500, 1_797_479_000, &client)
        .await
        .expect("initial sync");
    assert_eq!(first["open_pr_count"], 12);
    assert_eq!(first["new_tasks_created"], 12);

    let second = sync_github_workboard_with_client(db_str, repo, 500, 1_797_479_100, &client)
        .await
        .expect("merge sync");
    assert_eq!(second["closed_prs_checked"], 12);
    assert_eq!(second["tasks_promoted_merged"], 12);
    assert_eq!(second["new_tasks_created"], 1);

    let trunc_err = sync_github_workboard_with_client(db_str, repo, 2, 1_797_479_200, &client)
        .await
        .expect_err("must refuse truncated open list");
    assert!(format!("{trunc_err:?}").contains("refusing partial sync"));

    let freshness_reply = administer(
        db_str,
        &json!({
            "kind": "tracker_freshness",
            "project": repo,
            "now_ms": 1_797_479_250_000_i64
        })
        .to_string(),
    )
    .await;
    assert!(freshness_reply.succeeded());
    let freshness: Value = serde_json::from_str(freshness_reply.json()).expect("json");
    assert_eq!(freshness["state"], "degraded");
    assert_eq!(freshness["lastSuccessAt"], 1_797_479_100_000_i64);

    let deployed = mark_github_deployed_with_client(
        db_str,
        repo,
        "36bc962a1234567890abcdef",
        1_797_479_300,
        &client,
    )
    .await
    .expect("deployed promotion");
    assert_eq!(client.compare_calls.load(Ordering::Relaxed), 12);
    assert_eq!(deployed["checked_candidates"], 12);
    assert_eq!(deployed["prs_updated"], 8);
    assert_eq!(deployed["tasks_marked_live"], 8);

    let freshness_after_deploy = administer(
        db_str,
        &json!({
            "kind": "tracker_freshness",
            "project": repo,
            "now_ms": 1_797_479_350_000_i64
        })
        .to_string(),
    )
    .await;
    let parsed_after: Value = serde_json::from_str(freshness_after_deploy.json()).expect("json");
    assert_eq!(parsed_after["lastSuccessAt"], 1_797_479_100_000_i64);
}

#[tokio::test]
async fn watch_loop_survives_transient_github_error_and_reports_ci_and_ledger() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let monitor_json = dir.path().join("monitor.json");
    let waiting_tsv = dir.path().join("waiting.tsv");

    fs::write(
        &monitor_json,
        json!({
            "at": 1_797_478_600_i64,
            "ci": {
                "at": 1_797_478_600_i64,
                "hosts": {
                    "pat-dev-ts": {
                        "at": 1_797_478_600_i64,
                        "state": "clear",
                        "flags": []
                    }
                },
                "history": []
            }
        })
        .to_string(),
    )
    .expect("write monitor.json");
    fs::write(
        &waiting_tsv,
        "2026-12-17T03:28:00Z\tR3003->main\tVERDICT APPROVE\t#3003 a1b2c3d4: ok\t-\n",
    )
    .expect("write waiting.tsv");

    let client = ScriptedGitHub::new(
        vec![
            Ok(vec![sample_open_pr(3003, "main-notes")]),
            Err("gh api transient 502".to_owned()),
            Ok(vec![sample_open_pr(3003, "main-notes")]),
        ],
        BTreeMap::new(),
        Vec::new(),
    );

    let mut config = WatchConfig::new(
        db.to_str().expect("db path").to_owned(),
        "royalsilkholidays/rsh-erp".to_owned(),
        WatchMode::Continuous {
            max_cycles: Some(3),
        },
    );
    config.interval_secs = 60;
    config.monitor_json_path = Some(monitor_json.to_str().expect("monitor path").to_owned());
    config.waiting_tsv_path = Some(waiting_tsv.to_str().expect("tsv path").to_owned());

    let mut ticks = vec![1_797_479_100_i64, 1_797_479_160, 1_797_479_220].into_iter();
    let mut sleeps: Vec<Duration> = Vec::new();
    let mut cycles: Vec<Value> = Vec::new();

    let summary = run_watch_loop_with_client(
        &config,
        &client,
        || Ok(ticks.next().expect("tick")),
        |d| sleeps.push(d),
        |report| cycles.push(report.clone()),
    )
    .await
    .expect("watch loop completes 3 cycles");

    assert_eq!(summary["cycles_completed"], 3);
    assert_eq!(cycles.len(), 3);
    assert_eq!(sleeps.len(), 2);
    assert!(sleeps.iter().all(|d| *d <= Duration::from_secs(60)));
    assert_eq!(cycles[0]["github_sync"]["ok"], true);
    assert_eq!(cycles[0]["freshness"]["state"], "fresh");
    assert_eq!(cycles[0]["ci_health"]["liveness"], "stopped");
    assert_eq!(cycles[0]["ledger_checks"]["verdict_format_findings"], 1);
    assert_eq!(cycles[1]["github_sync"]["ok"], false);
    assert_eq!(cycles[1]["freshness"]["state"], "degraded");
    assert_eq!(cycles[2]["github_sync"]["ok"], true);
    assert_eq!(cycles[2]["freshness"]["state"], "fresh");
}

#[test]
fn launchd_plist_endpoint_renders_and_validates_spec() {
    let valid = json!({
        "label": "com.rsh.coord.watch",
        "coord_bin": "/Users/boon/App/coord/target/release/coord",
        "db_path": "/Users/boon/Library/Application Support/Coord/coord.sqlite",
        "repo": "royalsilkholidays/rsh-erp",
        "interval_secs": 60,
        "monitor_json_path": "/Users/boon/Library/Application Support/Coord/coord.sqlite.monitor.json",
        "waiting_tsv_path": "/Users/boon/coord/waiting.tsv",
        "working_directory": "/Users/boon/Library/Application Support/Coord",
        "stdout_log_path": "/Users/boon/Library/Logs/Coord/watch.out.log",
        "stderr_log_path": "/Users/boon/Library/Logs/Coord/watch.err.log",
        "environment": {
            "HOME": "/Users/boon",
            "PATH": "/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin"
        }
    })
    .to_string();
    let reply = launchd_plist(&valid);
    assert!(reply.succeeded(), "{}", reply.json());
    let parsed: Value = serde_json::from_str(reply.json()).expect("json");
    let xml = parsed["plist_xml"].as_str().expect("plist xml");
    assert!(xml.contains("<key>KeepAlive</key>"));
    assert!(xml.contains("royalsilkholidays/rsh-erp"));

    let bad = json!({
        "label": "com.rsh.coord.watch",
        "coord_bin": "relative/coord",
        "db_path": "/tmp/coord.sqlite",
        "repo": "royalsilkholidays/rsh-erp",
        "interval_secs": 60,
        "working_directory": "/tmp",
        "stdout_log_path": "/tmp/out.log",
        "stderr_log_path": "/tmp/err.log"
    })
    .to_string();
    assert!(!launchd_plist(&bad).succeeded());
}

type PaseoHandler = Arc<dyn Fn(&Value) -> Vec<Value> + Send + Sync>;

struct MockPaseoServer {
    port: u16,
    handle: JoinHandle<()>,
}

impl MockPaseoServer {
    async fn start(handler: PaseoHandler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock Paseo listener");
        let port = listener
            .local_addr()
            .expect("read mock listener addr")
            .port();
        let handle = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let Ok(mut ws) = accept_async(stream).await else {
                        return;
                    };
                    while let Some(Ok(msg)) = ws.next().await {
                        match msg {
                            Message::Text(text) => {
                                let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
                                    break;
                                };
                                for reply in handler(&parsed) {
                                    if ws
                                        .send(Message::Text(reply.to_string().into()))
                                        .await
                                        .is_err()
                                    {
                                        return;
                                    }
                                }
                            }
                            Message::Close(_) => break,
                            Message::Ping(data) => {
                                let _ = ws.send(Message::Pong(data)).await;
                            }
                            Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {}
                        }
                    }
                });
            }
        });
        Self { port, handle }
    }
}

impl Drop for MockPaseoServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn paseo_session_frame(msg_type: &str, payload: &Value) -> Value {
    json!({
        "type": "session",
        "message": {
            "type": msg_type,
            "payload": payload
        }
    })
}

fn build_watch_paseo_handler(agent_id: String, message_text: String) -> PaseoHandler {
    Arc::new(move |frame| {
        if frame["type"] == "hello" {
            return vec![paseo_session_frame(
                "status",
                &json!({
                    "status": "server_info",
                    "serverId": "srv_local",
                    "protocolVersion": 1
                }),
            )];
        }
        let msg = &frame["message"];
        let req_id = msg["requestId"].as_str().unwrap_or_default();
        match msg["type"].as_str() {
            Some("hosts.list.request") => vec![paseo_session_frame(
                "hosts.list.response",
                &json!({
                    "requestId": req_id,
                    "directory": {
                        "self": { "serverId": "srv_local", "label": "local" },
                        "hosts": []
                    }
                }),
            )],
            Some("fetch_agent_request") => vec![paseo_session_frame(
                "fetch_agent_response",
                &json!({
                    "requestId": req_id,
                    "agent": {
                        "id": agent_id,
                        "status": "idle",
                        "pendingPermissions": []
                    },
                    "error": null
                }),
            )],
            Some("fetch_agent_timeline_request") => vec![paseo_session_frame(
                "fetch_agent_timeline_response",
                &json!({
                    "requestId": req_id,
                    "agentId": agent_id,
                    "epoch": "ep1",
                    "reset": false,
                    "staleCursor": false,
                    "gap": false,
                    "startCursor": { "epoch": "ep1", "seq": 1 },
                    "endCursor": { "epoch": "ep1", "seq": 1 },
                    "hasNewer": false,
                    "entries": [{
                        "seqStart": 1,
                        "seqEnd": 1,
                        "item": { "type": "user_message", "text": message_text },
                        "timestamp": "2026-12-17T03:30:00Z"
                    }],
                    "error": null
                }),
            )],
            other => panic!("unexpected mock Paseo RPC: {other:?}"),
        }
    })
}

#[tokio::test]
async fn watch_cycle_syncs_paseo_ws_messages_into_board() {
    let coordinator_uuid = "12345678-1234-4123-8123-123456789abc";
    let server = MockPaseoServer::start(build_watch_paseo_handler(
        coordinator_uuid.to_owned(),
        "Please verify VPS Paseo watch sync".to_owned(),
    ))
    .await;

    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db utf8");
    let coord_file = dir.path().join("coordinator-id");
    fs::write(&coord_file, format!("{coordinator_uuid}\n")).expect("write coordinator pointer");

    let client = ScriptedGitHub::new(vec![Ok(Vec::new())], BTreeMap::new(), Vec::new());
    let mut config = WatchConfig::new(
        db_str.to_owned(),
        "royalsilkholidays/rsh-erp".to_owned(),
        WatchMode::Once,
    );
    config.paseo_port = server.port;
    config.paseo_sessions = Some(
        PaseoSessionsConfig::from_options(Some("srv_local"), Some(&coord_file), &[])
            .expect("valid paseo sessions config"),
    );

    let report = run_watch_cycle_with_client(&config, 1, 1_797_481_000, &client)
        .await
        .expect("watch cycle succeeds with live Paseo server");
    assert_eq!(report["github_sync"]["ok"], true);
    assert_eq!(
        report["paseo"],
        json!({
            "configured": 1,
            "synced": 1,
            "failed": 0,
            "missing": false
        })
    );

    let board_reply = board(db_str).await;
    assert!(board_reply.succeeded(), "{}", board_reply.json());
    let board_json: Value = serde_json::from_str(board_reply.json()).expect("board json");
    let messages = board_json["messages"].as_array().expect("messages array");
    assert_eq!(messages.len(), 1);
    assert_eq!(
        messages[0]["source"],
        format!("paseo/srv_local/{coordinator_uuid}")
    );
    assert_eq!(messages[0]["text"], "Please verify VPS Paseo watch sync");
    let feeds = board_json["feeds"].as_array().expect("feeds array");
    assert_eq!(feeds.len(), 1);
    assert_eq!(feeds[0]["state"], "idle");
}

#[tokio::test]
async fn watch_cycle_degrades_cleanly_when_paseo_port_is_unreachable() {
    let dead_listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind ephemeral port");
    let dead_port = dead_listener
        .local_addr()
        .expect("read ephemeral port")
        .port();
    drop(dead_listener);

    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db utf8");
    let absent_coord_file = dir.path().join("missing-coordinator-id");

    let client = ScriptedGitHub::new(vec![Ok(Vec::new())], BTreeMap::new(), Vec::new());
    let mut config = WatchConfig::new(
        db_str.to_owned(),
        "royalsilkholidays/rsh-erp".to_owned(),
        WatchMode::Once,
    );
    config.paseo_port = dead_port;
    config.paseo_sessions = Some(
        PaseoSessionsConfig::from_options(
            Some("srv_local"),
            Some(&absent_coord_file),
            &["srv_local/agent-dead".to_owned()],
        )
        .expect("valid paseo sessions config"),
    );

    let report = run_watch_cycle_with_client(&config, 1, 1_797_481_100, &client)
        .await
        .expect("watch cycle must survive unreachable Paseo");
    assert_eq!(report["github_sync"]["ok"], true);
    assert_eq!(
        report["paseo"],
        json!({
            "configured": 1,
            "synced": 0,
            "failed": 1,
            "missing": true
        })
    );

    let board_reply = board(db_str).await;
    assert!(board_reply.succeeded(), "{}", board_reply.json());
    let board_json: Value = serde_json::from_str(board_reply.json()).expect("board json");
    assert_eq!(
        board_json["messages"].as_array().expect("messages").len(),
        0
    );
    let feeds = board_json["feeds"].as_array().expect("feeds");
    assert_eq!(feeds.len(), 1);
    assert_eq!(feeds[0]["source"], "paseo/srv_local/agent-dead");
    assert_eq!(feeds[0]["state"], "unavailable");
}

async fn start_slow_paginating_paseo_server() -> MockPaseoServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind slow Paseo listener");
    let port = listener.local_addr().expect("addr").port();
    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            tokio::spawn(async move {
                let Ok(mut ws) = accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                        break;
                    };
                    let reply = slow_paseo_reply(&frame).await;
                    if ws
                        .send(Message::Text(reply.to_string().into()))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
            });
        }
    });
    MockPaseoServer { port, handle }
}

async fn slow_paseo_reply(frame: &Value) -> Value {
    if frame["type"] == "hello" {
        return paseo_session_frame(
            "status",
            &json!({ "status": "server_info", "serverId": "srv_local", "protocolVersion": 1 }),
        );
    }
    let msg = &frame["message"];
    let req_id = msg["requestId"].as_str().unwrap_or_default();
    tokio::time::sleep(Duration::from_secs(4)).await;
    match msg["type"].as_str() {
        Some("hosts.list.request") => paseo_session_frame(
            "hosts.list.response",
            &json!({
                "requestId": req_id,
                "directory": { "self": { "serverId": "srv_local", "label": "local" }, "hosts": [] }
            }),
        ),
        Some("fetch_agent_request") => paseo_session_frame(
            "fetch_agent_response",
            &json!({
                "requestId": req_id,
                "agent": { "id": "agent-slow", "status": "running", "pendingPermissions": [] },
                "error": null
            }),
        ),
        _ => paseo_session_frame(
            "fetch_agent_timeline_response",
            &json!({
                "requestId": req_id,
                "agentId": "agent-slow",
                "epoch": "ep1",
                "reset": false,
                "staleCursor": false,
                "gap": false,
                "startCursor": { "epoch": "ep1", "seq": 1 },
                "endCursor": { "epoch": "ep1", "seq": 1 },
                "hasNewer": false,
                "entries": [],
                "error": null
            }),
        ),
    }
}

#[tokio::test]
async fn watch_cycle_bounds_slow_paseo_session_and_publishes_staff_snapshot() {
    let server = start_slow_paginating_paseo_server().await;
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db utf8");
    let staff_snapshot = dir.path().join("staff-status.json");

    let client = ScriptedGitHub::new(
        vec![Ok(vec![sample_open_pr(3105, "main-staff")])],
        BTreeMap::new(),
        Vec::new(),
    );
    let mut config = WatchConfig::new(
        db_str.to_owned(),
        "royalsilkholidays/rsh-erp".to_owned(),
        WatchMode::Once,
    );
    config.interval_secs = 10;
    config.paseo_port = server.port;
    config.paseo_sessions = Some(
        PaseoSessionsConfig::from_options(None, None, &["srv_local/agent-slow".to_owned()])
            .expect("valid paseo sessions config"),
    );
    config.staff_snapshot_path = Some(staff_snapshot.to_str().expect("snapshot utf8").to_owned());

    let started = std::time::Instant::now();
    let report = run_watch_cycle_with_client(&config, 1, 1_797_481_200, &client)
        .await
        .expect("watch cycle finishes within per-session Paseo budget");
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_secs(9) && elapsed < Duration::from_secs(13),
        "slow Paseo session should terminate at the 10s per-session budget, got: {elapsed:?}"
    );
    assert_eq!(report["paseo"]["failed"], 1);
    assert_eq!(report["paseo"]["synced"], 0);
    assert_eq!(report["staff_snapshot"]["ok"], true);
    assert!(
        staff_snapshot.exists(),
        "watch cycle must publish staff snapshot"
    );

    let board_json: Value = serde_json::from_str(board(db_str).await.json()).expect("board json");
    let feeds = board_json["feeds"].as_array().expect("feeds");
    assert_eq!(feeds.len(), 1);
    assert_eq!(feeds[0]["source"], "paseo/srv_local/agent-slow");
    assert_eq!(feeds[0]["state"], "unavailable");
}

async fn seed_verdict_and_playbook_precision_fixture(db_str: &str, repo: &str, now: i64) {
    use sqlx::Connection as _;

    let sync = coord_intake::administer(
        db_str,
        &json!({
            "kind": "sync_workboard",
            "project": repo,
            "attempt_at": now * 1_000,
            "completed_at": now * 1_000,
            "tasks": [
                {
                    "id": "W1501",
                    "title": "Translate languages",
                    "who": "WTRLANG1",
                    "state": "live",
                    "touched": "2026-12-17T08:00:00Z"
                },
                {
                    "id": "W1620",
                    "title": "Manifest follow-up",
                    "who": "WMF5",
                    "state": "building",
                    "touched": "2026-12-17T08:00:00Z"
                }
            ],
            "prs": [
                {"n": 3008, "task": "W1500", "title": "Merged PR", "state": "merged"},
                {"n": 3009, "task": "W1620", "title": "Still open PR", "state": "open"},
                {"n": 3010, "task": "W1502", "title": "Closed PR", "state": "closed"},
                {
                    "n": 3025,
                    "task": "W1501",
                    "title": "Translate languages",
                    "branch": "feat/wtrlang1-i18n",
                    "state": "merged",
                    "live": "0.26.4"
                }
            ]
        })
        .to_string(),
    )
    .await;
    assert!(sync.succeeded(), "{}", sync.json());

    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db_str}"))
        .await
        .expect("connect sqlite");
    sqlx::query(
        "INSERT INTO playbook_runs \
         (run_id, host, playbook, worker, task_id, pr_number, status, current_step, \
          failure_class, evidence_path, updated_at) \
         VALUES ('run_befa65', 'pat-dev-ts', 'rsh-pr', 'WMF5', '', NULL, 'failed', '', 'ci', '/tmp/a.json', ?), \
                ('run_trlang1', 'pat-dev-ts', 'rsh-pr', 'WTRLANG1', '', NULL, 'failed', 'ci', 'ci', '/tmp/b.json', ?)",
    )
    .bind(now - 600)
    .bind(now - 600)
    .execute(&mut conn)
    .await
    .expect("insert playbook runs");
}

#[tokio::test]
async fn watch_cycle_suppresses_verdict_format_for_merged_pr_and_dedups_failed_playbooks() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db utf8");
    let now = 1_797_516_500_i64;
    let repo = "royalsilkholidays/rsh-erp";

    seed_verdict_and_playbook_precision_fixture(db_str, repo, now).await;

    let mon = dir.path().join("monitor.json");
    fs::write(
        &mon,
        json!({
            "at": now - 5,
            "observers": {"workers": [{"host": "pat-dev-ts", "at": now - 5, "status": "ok", "agents": []}]}
        })
        .to_string(),
    )
    .expect("write monitor");
    let tsv = dir.path().join("waiting.tsv");
    fs::write(
        &tsv,
        "2026-12-17T14:07:38Z\tR3008b->main\tVERDICT\t#3008 deadbeef: looks ok\t-\n\
         2026-12-17T14:07:39Z\tR3009a->main\tVERDICT\t#3009 deadbeef: looks ok\t-\n\
         2026-12-17T14:07:40Z\tR3010a->main\tVERDICT\t#3010 deadbeef: looks ok\t-\n",
    )
    .expect("write waiting.tsv");

    let client = ScriptedGitHub::new(
        vec![Ok(vec![sample_open_pr(3009, "feat/wmf5")])],
        BTreeMap::new(),
        Vec::new(),
    );
    let mut config = WatchConfig::new(db_str.to_owned(), repo.to_owned(), WatchMode::Once);
    config.monitor_json_path = Some(mon.to_str().expect("mon utf8").to_owned());
    config.waiting_tsv_path = Some(tsv.to_str().expect("tsv utf8").to_owned());

    let report = run_watch_cycle_with_client(&config, 1, now, &client)
        .await
        .expect("watch cycle");
    assert_eq!(report["digest"]["published"], true);
    assert_eq!(report["ledger_checks"]["verdict_format_findings"], 1);

    let checks = coord_intake::feedback(
        db_str,
        &["checks".to_owned()],
        Some(mon.to_str().expect("mon utf8")),
        now,
    )
    .await;
    assert!(checks.succeeded(), "{}", checks.json());
    let body: Value = serde_json::from_str(checks.json()).expect("checks json");
    let ids: Vec<&str> = body["items"]
        .as_array()
        .expect("items")
        .iter()
        .filter_map(|i| i["id"].as_str())
        .collect();

    assert!(
        !ids.iter().any(|id| id.contains("R3008b")),
        "merged PR #3008 verdict-format must be suppressed: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("R3010a")),
        "closed PR #3010 verdict-format must be suppressed: {ids:?}"
    );
    assert!(
        ids.iter()
            .any(|id| id.starts_with("verdict-format/R3009a/")),
        "open PR #3009 verdict-format must still fire: {ids:?}"
    );
    assert_eq!(
        ids.iter()
            .filter(|id| id.starts_with("playbook-failed/run_befa65/"))
            .count(),
        1,
        "failed playbook run_befa65 must appear exactly once: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("run_trlang1")),
        "shipped WTRLANG1 playbook must not leak via check_playbook_runs: {ids:?}"
    );
}
