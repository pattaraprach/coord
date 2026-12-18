//! Correctness, zero-N+1 AST guard, and scale/latency proof for Rust Slice 2 & 3 batch storage.
use std::{fs, path::Path, time::Instant};

use serde_json::{Value, json};
use syn::{
    Expr, ExprCall,
    visit::{self, Visit},
};
use tempfile::tempdir;

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

async fn admin(path: &str, payload: Value) -> Value {
    let reply = coord_intake::administer(path, &payload.to_string()).await;
    assert!(reply.succeeded(), "{}", reply.json());
    parse(&reply)
}

struct NoQueryInLoops<'a> {
    file: &'a str,
    loop_depth: usize,
    violations: Vec<String>,
}

impl<'ast> Visit<'ast> for NoQueryInLoops<'_> {
    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        self.loop_depth += 1;
        visit::visit_expr_for_loop(self, node);
        self.loop_depth -= 1;
    }

    fn visit_expr_while(&mut self, node: &'ast syn::ExprWhile) {
        self.loop_depth += 1;
        visit::visit_expr_while(self, node);
        self.loop_depth -= 1;
    }

    fn visit_expr_loop(&mut self, node: &'ast syn::ExprLoop) {
        self.loop_depth += 1;
        visit::visit_expr_loop(self, node);
        self.loop_depth -= 1;
    }

    fn visit_expr_call(&mut self, call: &'ast ExprCall) {
        if self.loop_depth > 0
            && let Expr::Path(path) = call.func.as_ref()
            && let Some(method) = path.path.segments.last()
            && matches!(
                method.ident.to_string().as_str(),
                "query" | "query_as" | "query_scalar" | "raw_sql"
            )
        {
            self.violations
                .push(format!("{}: sqlx::{} inside loop", self.file, method.ident));
        }
        visit::visit_expr_call(self, call);
    }
}

#[test]
fn zero_n_plus_one_sql_queries_in_batch_sync_and_digest_modules() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/execution");
    for file in [
        "workboard_sync.rs",
        "digest_store.rs",
        "answer_store.rs",
        "owner_work_store.rs",
        "host_observer.rs",
        "tracker_cli.rs",
        "github_transport.rs",
        "monitor_loop.rs",
        "staff_status_store.rs",
        "workflow_store.rs",
        "workflow_cli.rs",
    ] {
        let source = fs::read_to_string(root.join(file)).expect("read execution module");
        let syntax = syn::parse_file(&source).expect("parse execution module");
        let mut checker = NoQueryInLoops {
            file,
            loop_depth: 0,
            violations: Vec::new(),
        };
        checker.visit_file(&syntax);
        assert!(
            checker.violations.is_empty(),
            "N+1 SQL queries detected: {:?}",
            checker.violations
        );
    }
}

#[tokio::test]
async fn batch_workboard_sync_load_and_deploy_at_400_items_is_fast_and_exact() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().unwrap();
    let project = "royalsilkholidays/rsh-erp";
    let now = 1_797_474_600_000_i64;

    let tasks: Vec<Value> = (1..=400)
        .map(|i| {
            json!({
                "id": format!("W{i}"),
                "title": format!("Task {i}"),
                "lane": "main",
                "who": "worker",
                "next": "verify",
                "waits": "",
                "state": if i <= 200 { "merged" } else { "building" },
                "touched": "2026-12-17T02:00:00Z"
            })
        })
        .collect();
    let prs: Vec<Value> = (1..=400)
        .map(|i| {
            json!({
                "n": i,
                "task": format!("W{i}"),
                "title": format!("PR {i}"),
                "state": if i <= 200 { "merged" } else { "open" },
                "draft": false,
                "base": "main",
                "merged_sha": if i <= 200 { format!("{i:040x}") } else { String::new() }
            })
        })
        .collect();

    let sync_start = Instant::now();
    let synced = admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": project,
            "attempt_at": now - 5_000,
            "completed_at": now,
            "tasks": tasks,
            "prs": prs
        }),
    )
    .await;
    let sync_ms = sync_start.elapsed().as_millis();
    assert_eq!(synced["prs"], 400);
    assert_eq!(synced["tasks"], 400);
    assert_eq!(synced["open_pr_count"], 200);
    assert!(sync_ms < 500, "400-row batch sync took {sync_ms}ms");

    // Truncated open-PR batch (>= 500) must fail closed without advancing sync_state.
    let truncated_prs: Vec<Value> = (1..=500)
        .map(|i| json!({"n": i, "state": "open"}))
        .collect();
    let refused = coord_intake::administer(
        db,
        &json!({
            "kind": "sync_workboard",
            "project": project,
            "attempt_at": now + 1_000,
            "completed_at": now + 2_000,
            "prs": truncated_prs
        })
        .to_string(),
    )
    .await;
    assert!(!refused.succeeded(), "truncated PR batch must be refused");

    // Load all 400 tasks + 400 PRs in 2 queries.
    let load_start = Instant::now();
    let loaded = admin(db, json!({"kind": "load_workboard", "project": project})).await;
    let load_ms = load_start.elapsed().as_millis();
    assert_eq!(loaded["tasks"].as_array().unwrap().len(), 400);
    assert!(load_ms < 250, "400-row load_workboard took {load_ms}ms");

    // Mark 150 of the 200 merged PRs live; sync_state.last_success_at must remain untouched.
    let deploy_start = Instant::now();
    let deployed = admin(
        db,
        json!({
            "kind": "mark_deployed",
            "project": project,
            "sha": "36bc962a",
            "pr_numbers": (1..=150).collect::<Vec<i64>>(),
            "at_iso": "2026-12-17T03:00:00Z"
        }),
    )
    .await;
    let deploy_ms = deploy_start.elapsed().as_millis();
    assert_eq!(deployed["prs_updated"], 150);
    assert_eq!(deployed["tasks_marked_live"], 150);
    assert!(deploy_ms < 250, "150-PR mark_deployed took {deploy_ms}ms");

    let freshness = admin(
        db,
        json!({"kind": "tracker_freshness", "project": project, "now_ms": now + 10_000}),
    )
    .await;
    assert_eq!(freshness["lastSuccessAt"], now);
    assert_eq!(freshness["state"], "fresh");
}

fn build_digest_items(report_digest: &str) -> Vec<Value> {
    let mut items: Vec<Value> = (1..=250)
        .map(|i| {
            json!({
                "id": format!("W{i}"),
                "reason": "Worker pickup",
                "action": "Check progress."
            })
        })
        .collect();
    items.push(json!({
        "id": "message/1001",
        "reason": "Check result",
        "action": "Compare outcomes to evidence.",
        "results": [{
            "digest": report_digest,
            "stableFingerprint": "stable0123456789abcdef01",
            "reference": "W42 #82 merged abcd1234",
            "outstanding": ["Check the requested result"]
        }]
    }));
    items.push(json!({
        "id": "message/2008",
        "reason": "Unclassified message",
        "action": "Check W1460. W1460 is marked merged. Check for a new request."
    }));
    items
}

#[tokio::test]
async fn batch_digest_publish_dedup_and_topic_reports_scale_cleanly() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().unwrap();
    let now = 1_800_000_000_000_i64;
    let report_digest = "a".repeat(64);
    let mut items = build_digest_items(&report_digest);

    let start = Instant::now();
    let first = admin(
        db,
        json!({
            "kind": "publish_digest",
            "target": "main",
            "observed": now,
            "items": items,
            "eligible_ids": ["W1"]
        }),
    )
    .await;
    let publish_ms = start.elapsed().as_millis();
    assert_eq!(first["published"], true);
    assert_eq!(first["delivery"], "pending");
    assert!(
        publish_ms < 250,
        "252-item publish_digest took {publish_ms}ms"
    );

    let version = first["version"].as_str().unwrap().to_owned();
    admin(
        db,
        json!({"kind": "mark_checks_seen", "version": version, "now_ms": now + 1_000}),
    )
    .await;

    // Moving W42 / W1460 from merged -> live preserves seen/delivery (no noisy re-raise).
    items[250]["results"][0]["reference"] = json!("W42 #82 live 36bc962a");
    items[251]["action"] = json!("Check W1460. W1460 is marked live. Check for a new request.");
    let after_deploy = admin(
        db,
        json!({
            "kind": "publish_digest",
            "target": "main",
            "observed": now + 60_000,
            "items": items,
            "eligible_ids": ["W1"]
        }),
    )
    .await;
    assert_eq!(after_deploy["delivery"], "pending");

    let report_req = json!({
        "kind": "record_topic_report",
        "digest": report_digest,
        "source": "paseo/srv/main",
        "topic": "neon-cost",
        "revision": 1,
        "actor": "paseo/srv/main",
        "reference": "report-1",
        "summary": "Verified live",
        "at": now + 61_000,
        "linked": true
    });
    assert_eq!(admin(db, report_req.clone()).await["saved"], 1);
    assert_eq!(admin(db, report_req).await["saved"], 0);

    let batch_digests: Vec<String> = std::iter::once(report_digest)
        .chain((1..=199).map(|i| format!("{i:064x}")))
        .collect();
    let loaded = admin(
        db,
        json!({"kind": "load_topic_reports", "digests": batch_digests}),
    )
    .await;
    assert_eq!(loaded["reports"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn staff_status_store_projects_sanitized_readonly_snapshot() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().unwrap();
    let project = "royalsilkholidays/rsh-erp";
    let now_secs = 1_797_480_000_i64;
    let now_ms = now_secs * 1_000;

    // Missing database returns an empty snapshot without creating the file.
    let empty_reply = coord_intake::staff_status(db, now_secs).await;
    assert!(empty_reply.succeeded(), "{}", empty_reply.json());
    let empty_body = parse(&empty_reply);
    assert_eq!(empty_body["items"].as_array().unwrap().len(), 0);
    assert!(!path.exists(), "read-only staff_status must not create db");

    // Seed mixed user-facing and internal tasks plus linked PRs.
    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": project,
            "attempt_at": now_ms - 5_000,
            "completed_at": now_ms,
            "tasks": [
                {
                    "id": "W1526",
                    "title": "Bug: ERP-161 Package transfers can set the smallest vehicle (#2837)",
                    "state": "building",
                    "touched": "2026-12-17T03:50:00Z"
                },
                {
                    "id": "W1527",
                    "title": "Optimize EF Core StoredCopySql query budget in CI runner",
                    "state": "building",
                    "touched": "2026-12-17T03:55:00Z"
                },
                {
                    "id": "W1528",
                    "title": "Hotfix: WDBL1 Hotel room check-in date shows wrong timezone (pat-dev-12)",
                    "state": "live",
                    "touched": "2026-12-17T03:00:00Z"
                }
            ],
            "prs": [
                {
                    "n": 2837,
                    "task": "W1526",
                    "title": "Package transfers vehicle",
                    "state": "open",
                    "draft": false,
                    "checks": "success"
                },
                {
                    "n": 2838,
                    "task": "W1528",
                    "title": "Hotel room timezone",
                    "state": "merged",
                    "draft": false,
                    "live": "36bc962a"
                }
            ]
        }),
    )
    .await;

    let reply = coord_intake::staff_status(db, now_secs).await;
    assert!(reply.succeeded(), "{}", reply.json());
    let snapshot = parse(&reply);
    let items = snapshot["items"].as_array().unwrap();
    assert_eq!(items.len(), 2);
    assert!(items[0]["id"].as_str().unwrap().starts_with("item-"));
    assert_eq!(
        items[0]["title"],
        "Package transfers can set the smallest vehicle"
    );
    assert_eq!(items[0]["stage"], "Being checked");
    assert_eq!(items[0]["progress"], 80);
    assert_eq!(items[0]["area"], "Transfers");
    assert!(items[0]["latest_update"].as_str().unwrap().len() >= 20);
    assert!(items[0]["timeline"]["checking"].is_string());
    assert!(items[0]["timeline"]["ready"].is_null());
    assert_eq!(
        items[1]["title"],
        "Hotel room check-in date shows wrong timezone"
    );
    assert_eq!(items[1]["stage"], "Ready to use");
    assert_eq!(items[1]["progress"], 100);
    assert_eq!(items[1]["area"], "Hotels");
    assert!(items[1]["timeline"]["ready"].is_string());
    assert_eq!(snapshot["summary"]["all"], 2);
    assert_eq!(snapshot["summary"]["ready"], 1);
    assert_eq!(snapshot["summary"]["live_recently"], 1);
    assert_eq!(snapshot["summary"]["checking"], 1);
    assert_eq!(snapshot["workers_active"], 0);
    assert_eq!(snapshot["workers"].as_array().unwrap().len(), 0);
}

async fn seed_single_transfer_task(db: &str, now_secs: i64) {
    let now_ms = now_secs * 1_000;
    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": now_ms - 5_000,
            "completed_at": now_ms,
            "tasks": [{
                "id": "W1526",
                "title": "Bug: ERP-161 Package transfers can set the smallest vehicle (#2837)",
                "who": "WDBL1",
                "state": "building",
                "created": "2026-12-16T03:00:00Z",
                "touched": "2026-12-17T03:50:00Z"
            }],
            "prs": []
        }),
    )
    .await;
}

#[tokio::test]
async fn staff_copy_round_trip_and_jargon_rejection() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().unwrap();
    let now_secs = 1_797_480_000_i64;

    let empty_list = coord_intake::staff_copy_list(db).await;
    assert!(empty_list.succeeded());
    assert_eq!(parse(&empty_list)["items"].as_array().unwrap().len(), 0);
    assert!(!path.exists(), "staff_copy_list must stay read-only");

    seed_single_transfer_task(db, now_secs).await;

    let bad_title = coord_intake::staff_copy_set(
        db,
        "W1526",
        "Fix W1526 SQL query",
        "We are fixing transfer vehicle options now.",
        now_secs,
    )
    .await;
    assert!(!bad_title.succeeded(), "jargony title must be rejected");

    let bad_update = coord_intake::staff_copy_set(
        db,
        "W1526",
        "Package transfer vehicle picker",
        "Merged PR #2837 on pat-dev2-ts.",
        now_secs,
    )
    .await;
    assert!(!bad_update.succeeded(), "jargony update must be rejected");

    let saved = coord_intake::staff_copy_set(
        db,
        "W1526",
        "Package transfer vehicle picker",
        "We are updating package transfers so the right vehicle size can be chosen.",
        now_secs,
    )
    .await;
    assert!(saved.succeeded(), "{}", saved.json());
    assert_eq!(parse(&saved)["saved"], true);

    let listed = parse(&coord_intake::staff_copy_list(db).await);
    assert_eq!(listed["items"].as_array().unwrap().len(), 1);
    assert_eq!(listed["items"][0]["task_id"], "W1526");

    let snapshot = parse(&coord_intake::staff_status(db, now_secs).await);
    assert_eq!(
        snapshot["items"][0]["title"],
        "Package transfer vehicle picker"
    );
    assert_eq!(
        snapshot["items"][0]["latest_update"],
        "We are updating package transfers so the right vehicle size can be chosen."
    );
}

#[tokio::test]
async fn staff_status_projects_fresh_live_workers_and_ignores_stale_monitor() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().unwrap();
    let now_secs = 1_797_480_000_i64;

    seed_single_transfer_task(db, now_secs).await;
    let saved = coord_intake::staff_copy_set(
        db,
        "W1526",
        "Package transfer vehicle picker",
        "We are updating package transfers so the right vehicle size can be chosen.",
        now_secs,
    )
    .await;
    assert!(saved.succeeded(), "{}", saved.json());

    let monitor_path = format!("{db}.monitor.json");
    fs::write(
        &monitor_path,
        json!({
            "at": now_secs - 30,
            "observers": {
                "workers": [{
                    "host": "pat-dev2-ts",
                    "status": "ok",
                    "agents": [
                        {"id": "8a2931f9-0000-0000-0000-000000000000", "label": "WDBL1", "status": "running"},
                        {"id": "11111111-0000-0000-0000-000000000000", "label": "WIDLE1", "status": "idle"}
                    ]
                }]
            }
        })
        .to_string(),
    )
    .unwrap();

    let snapshot = parse(&coord_intake::staff_status(db, now_secs).await);
    assert_eq!(snapshot["workers_active"], 1);
    let workers = snapshot["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    assert_eq!(workers[0]["state"], "working");
    assert_eq!(workers[0]["activity"], "Package transfer vehicle picker");
    assert_eq!(workers[1]["state"], "idle");
    let raw_json = snapshot.to_string();
    assert!(!raw_json.contains("WDBL1"));
    assert!(!raw_json.contains("pat-dev2-ts"));
    assert!(!raw_json.contains("8a2931f9"));

    fs::write(
        &monitor_path,
        json!({"at": now_secs - 900, "observers": {"workers": []}}).to_string(),
    )
    .unwrap();
    let stale_snapshot = parse(&coord_intake::staff_status(db, now_secs).await);
    assert_eq!(stale_snapshot["workers_active"], 0);
    assert_eq!(stale_snapshot["workers"].as_array().unwrap().len(), 0);
}

#[tokio::test]
async fn staff_keys_follow_sessions_with_a_shared_prefix_when_work_changes() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().unwrap();
    let now = 1_797_480_000;
    seed_single_transfer_task(db, now).await;
    let first = "9a5aacff-bde5-4090-9a5b-48a2ec1818bd";
    let second = "9a5aacff-1334-40ef-b3ce-48968ba6408c";
    let publish = |a, b| {
        fs::write(
            format!("{db}.monitor.json"),
            json!({"at":now, "observers":{"workers":[{"host":"private-host","agents":[
                {"id":first,"label":"WPRIV1","status":a},
                {"id":second,"label":"WPRIV2","status":b}
            ]}]}})
            .to_string(),
        )
        .unwrap();
    };
    publish("idle", "running");
    let initial = parse(&coord_intake::staff_status(db, now).await);
    let workers = initial["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 2);
    assert_eq!(workers[0]["state"], "working");
    assert_eq!(workers[1]["state"], "idle");
    assert_ne!(workers[0]["key"], workers[1]["key"]);
    for worker in workers {
        let key = worker["key"].as_str().unwrap();
        assert_eq!(key.len(), 16);
        assert!(key.bytes().all(|b| b.is_ascii_hexdigit()));
    }
    publish("running", "completed");
    let next = parse(&coord_intake::staff_status(db, now + 1).await);
    assert_eq!(next["workers_active"], 1);
    assert_eq!(next["workers"][0]["key"], workers[1]["key"]);
    assert_eq!(next["workers"][1]["key"], workers[0]["key"]);
    assert_eq!(next["workers"][1]["state"], "completed");
    publish("blocked", "idle");
    let stopped = parse(&coord_intake::staff_status(db, now + 2).await);
    assert_eq!(stopped["workers_active"], 0);
    assert_eq!(stopped["workers"][0]["state"], "blocked");
    assert_eq!(stopped["workers"][0]["key"], workers[1]["key"]);
    let raw = json!([initial, next, stopped]).to_string();
    for private in [
        "WPRIV",
        "private-host",
        "9a5aacff",
        "48a2ec1818bd",
        "48968ba6408c",
    ] {
        assert!(!raw.contains(private), "leaked {private}");
    }
}

#[cfg(unix)]
struct RestoreDirMode(std::path::PathBuf);

#[cfg(unix)]
impl Drop for RestoreDirMode {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt as _;
        let _ = fs::set_permissions(&self.0, fs::Permissions::from_mode(0o755));
    }
}

#[tokio::test]
async fn publish_staff_snapshot_writes_0640_readable_from_readonly_dir() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now_secs = 1_797_480_000_i64;

    seed_single_transfer_task(db, now_secs).await;
    let saved = coord_intake::staff_copy_set(
        db,
        "W1526",
        "Package transfer vehicle picker",
        "We are updating package transfers so the right vehicle size can be chosen.",
        now_secs,
    )
    .await;
    assert!(saved.succeeded(), "{}", saved.json());

    let monitor_path = format!("{db}.monitor.json");
    fs::write(
        &monitor_path,
        json!({
            "at": now_secs - 20,
            "observers": {
                "workers": [{
                    "host": "pat-dev2-ts",
                    "status": "ok",
                    "agents": [
                        {"id": "8a2931f9-0000-0000-0000-000000000000", "label": "WDBL1", "status": "running"}
                    ]
                }]
            }
        })
        .to_string(),
    )
    .unwrap();

    let snapshot_dir = dir.path().join("published");
    let snapshot_path = snapshot_dir.join("staff-status.json");
    let snapshot_str = snapshot_path.to_str().unwrap();
    let reply = coord_intake::publish_staff_snapshot(db, snapshot_str, now_secs).await;
    assert!(reply.succeeded(), "{}", reply.json());
    let receipt = parse(&reply);
    assert_eq!(receipt["ok"], true);
    assert_eq!(receipt["path"], snapshot_str);
    assert_eq!(receipt["generated_at"], now_secs);
    let expected_bytes = usize::try_from(receipt["bytes"].as_u64().unwrap()).unwrap();
    assert!(expected_bytes > 0);

    #[cfg(unix)]
    let _restore_guard = {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&snapshot_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o640, "published snapshot must have 0640 permissions");
        fs::set_permissions(&snapshot_dir, fs::Permissions::from_mode(0o555)).unwrap();
        RestoreDirMode(snapshot_dir.clone())
    };

    let raw = fs::read_to_string(&snapshot_path).unwrap();
    assert_eq!(raw.len(), expected_bytes);
    let snapshot: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(snapshot["generated_at"], now_secs);
    assert_eq!(snapshot["workers_active"], 1);
    assert_eq!(
        snapshot["items"][0]["title"],
        "Package transfer vehicle picker"
    );
    for forbidden in ["WDBL1", "W1526", "pat-dev2-ts", "8a2931f9"] {
        assert!(!raw.contains(forbidden), "leaked {forbidden} in snapshot");
    }
}
