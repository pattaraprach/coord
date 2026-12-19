//! Integration tests for Wave 2B single-source-of-truth invariants:
//! - H1: `resolve_project()` precedence across `staff_status_store`, `worker_roster`, and `tracker_cli`,
//!   plus removal of the silent 200-task truncation cap.
//! - C3 + C4: SQLite-only `pr_owners` and `ledger_entries` (with NO `pr-owners.tsv` or `waiting.tsv`
//!   on disk, and ignoring stale `$HOME/coord/*.tsv` files) observed by `worker_roster`,
//!   `staff_status_store`, `workflow_cli` (`triage-ledger`, `playbooks`, `stack-seed`), and `monitor_loop`.
//! - C1: Unified monitor snapshot candidate resolution (`.monitor.json` -> `.rust-monitor.json`).
//! - H5-backend: Safe SQLite-only default that does not resurrect stale `~/.rsh-coord/*.db` or
//!   `.briefings.sqlite` sidecars over native `coord.sqlite` tables.

use std::fs;
use std::path::Path;

use coord_domain::{FetchedClosedPr, FetchedOpenPr};
use coord_intake::{
    CommitInclusion, GitHubClient, LEGACY_IMPORT_ENV, LegacySyncMode, SQLITE_ONLY_ENV, WatchConfig,
    WatchMode, administer, dropped_work_check, feedback,
    ledger_bus::{self, LedgerAddInput, PrOwnerInput},
    resolve_project, run_watch_cycle_with_client, staff_copy_list, staff_copy_set, staff_status,
    work_cli, worker_roster,
};

const TEST_DEFAULT_PROJECT: &str = "royalsilkholidays/rsh-erp";
use serde_json::{Value, json};
use sqlx::Connection as _;
use tempfile::tempdir;
use tokio::sync::{Mutex, MutexGuard};

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

struct EnvScope {
    _lock: MutexGuard<'static, ()>,
    saved: Vec<(String, Option<String>)>,
}

impl EnvScope {
    async fn acquire() -> Self {
        Self {
            _lock: ENV_LOCK.lock().await,
            saved: Vec::new(),
        }
    }

    fn set(&mut self, key: &str, value: &str) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_owned(), std::env::var(key).ok()));
        }
        // SAFETY: `ENV_LOCK` serializes every env-mutating test in this binary.
        unsafe { std::env::set_var(key, value) };
    }

    fn remove(&mut self, key: &str) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_owned(), std::env::var(key).ok()));
        }
        // SAFETY: `ENV_LOCK` serializes every env-mutating test in this binary.
        unsafe { std::env::remove_var(key) };
    }
}

impl Drop for EnvScope {
    fn drop(&mut self) {
        for (key, prev) in self.saved.iter().rev() {
            match prev {
                Some(val) => {
                    // SAFETY: `ENV_LOCK` is held until `self._lock` drops after this loop.
                    unsafe { std::env::set_var(key, val) };
                }
                None => {
                    // SAFETY: `ENV_LOCK` is held until `self._lock` drops after this loop.
                    unsafe { std::env::remove_var(key) };
                }
            }
        }
    }
}

struct EmptyGitHub;

impl GitHubClient for EmptyGitHub {
    fn list_open_prs(&self, _repo: &str, _limit: usize) -> Result<Vec<FetchedOpenPr>, String> {
        Ok(Vec::new())
    }

    fn view_pr(&self, _repo: &str, number: i64) -> Result<FetchedClosedPr, String> {
        Err(format!("unexpected view_pr({number})"))
    }

    fn compare_commit_included(
        &self,
        _repo: &str,
        _merged_sha: &str,
        _deploy_sha: &str,
    ) -> Result<CommitInclusion, String> {
        Ok(CommitInclusion::NotIncluded)
    }
}

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

fn str_args(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

#[tokio::test]
async fn resolve_project_env_precedence_applies_across_tracker_roster_and_staff_status() {
    let mut env = EnvScope::acquire().await;
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db utf8");
    let now = 1_797_600_000_i64;

    env.remove("COORD_TRACKER_REPO");
    env.remove("COORD_REPO");
    env.remove("COORD_PR_OWNERS_TSV");
    env.remove("COORD_WAITING_TSV");

    assert_eq!(resolve_project(None), TEST_DEFAULT_PROJECT);
    assert_eq!(resolve_project(Some("custom/explicit")), "custom/explicit");

    env.set("COORD_REPO", "fallback/repo");
    assert_eq!(resolve_project(None), "fallback/repo");

    env.set("COORD_TRACKER_REPO", "acme/demo");
    assert_eq!(resolve_project(None), "acme/demo");
    assert_eq!(resolve_project(Some("   ")), "acme/demo");
    assert_eq!(resolve_project(Some("custom/explicit")), "custom/explicit");

    let created = work_cli(
        db,
        &str_args(&[
            "new",
            "W9001",
            "Acme invoice PDF shows custom logo",
            "--state",
            "building",
            "--who",
            "WACME1",
        ]),
        now,
    )
    .await;
    assert!(created.succeeded(), "{}", created.json());

    let listed_json = parse(&work_cli(db, &str_args(&["ls"]), now).await);
    assert_eq!(listed_json["tasks"].as_array().unwrap().len(), 1);
    assert_eq!(listed_json["tasks"][0]["id"], "W9001");

    let copy_saved = staff_copy_set(
        db,
        "W9001",
        "Invoice PDF includes the company logo",
        "The team is adding the custom company logo to invoice exports.",
        now,
    )
    .await;
    assert!(copy_saved.succeeded(), "{}", copy_saved.json());
    assert_eq!(parse(&copy_saved)["project"], "acme/demo");
    assert_eq!(
        parse(&staff_copy_list(db).await)["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );

    fs::write(
        format!("{db}.monitor.json"),
        json!({
            "at": now - 5,
            "observers": {"workers": [{"host": "pat-dev-ts", "at": now - 5, "status": "ok", "agents": [
                {"id": "aaaaaaaa-1111-4444-8888-000000000001", "label": "WACME1", "status": "running", "provider": "codex"}
            ]}]}
        })
        .to_string(),
    )
    .expect("write monitor");

    let roster = worker_roster::resolve_live_worker_roster(db, None, None, now, None)
        .await
        .expect("resolve roster");
    assert_eq!(roster.workers[0].task_id.as_deref(), Some("W9001"));
    assert_eq!(
        roster.workers[0].owner_title.as_deref(),
        Some("Acme invoice PDF shows custom logo")
    );

    let staff = parse(&staff_status(db, now).await);
    assert_eq!(staff["workers_active"], 1);
    let titles: Vec<&str> = staff["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|item| item["title"].as_str())
        .collect();
    assert!(titles.contains(&"Invoice PDF includes the company logo"));
}

#[tokio::test]
async fn worker_roster_does_not_silently_truncate_past_200_tasks() {
    let mut env = EnvScope::acquire().await;
    env.remove("COORD_TRACKER_REPO");
    env.remove("COORD_REPO");
    env.remove("COORD_PR_OWNERS_TSV");
    env.remove("COORD_WAITING_TSV");

    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db utf8");
    let now = 1_797_600_500_i64;

    let tasks: Vec<Value> = (1..=220_usize)
        .map(|idx| {
            json!({
                "id": format!("W{idx:04}"),
                "title": format!("Booking workflow improvement number {idx}"),
                "who": if idx == 1 { "WOLD1" } else { "" },
                "state": "building",
                "created": "2026-12-10T01:00:00Z",
                "touched": format!("2026-12-17T{:02}:{:02}:00Z", idx / 60, idx % 60)
            })
        })
        .collect();

    let synced = administer(
        db,
        &json!({
            "kind": "sync_workboard",
            "project": TEST_DEFAULT_PROJECT,
            "attempt_at": (now - 5) * 1_000,
            "completed_at": now * 1_000,
            "tasks": tasks,
            "prs": []
        })
        .to_string(),
    )
    .await;
    assert!(synced.succeeded(), "{}", synced.json());

    fs::write(
        format!("{db}.monitor.json"),
        json!({
            "at": now - 5,
            "observers": {"workers": [{"host": "pat-dev-ts", "at": now - 5, "status": "ok", "agents": [
                {"id": "bbbbbbbb-1111-4444-8888-000000000001", "label": "WOLD1", "status": "running", "provider": "codex"}
            ]}]}
        })
        .to_string(),
    )
    .expect("write monitor");

    let roster = worker_roster::resolve_live_worker_roster(db, None, None, now, None)
        .await
        .expect("resolve roster past 200 tasks");
    assert_eq!(roster.workers[0].task_id.as_deref(), Some("W0001"));

    let staff = parse(&staff_status(db, now).await);
    assert_eq!(staff["workers_active"], 1);
    assert_eq!(
        staff["workers"][0]["activity"], "Booking workflow improvement number 1",
        "staff_status must see the 220th-oldest task W0001 beyond the old LIMIT 200 cap: {staff}"
    );
}

async fn seed_workboard_and_stale_home_tsvs(db: &str, fake_home: &Path, now: i64) {
    let stale_coord_dir = fake_home.join("coord");
    fs::create_dir_all(&stale_coord_dir).expect("mkdir stale coord");
    fs::write(
        stale_coord_dir.join("pr-owners.tsv"),
        "4101\t1fad9be7\tWSTALE999 implementer\t2026-12-18T12:00:00Z\n",
    )
    .expect("write stale pr-owners.tsv");
    fs::write(
        stale_coord_dir.join("waiting.tsv"),
        "2026-12-18T12:00:00Z\tWSTALE->main\tASK\tpoisoned stale home tsv line\t-\n",
    )
    .expect("write stale waiting.tsv");

    let synced = administer(
        db,
        &json!({
            "kind": "sync_workboard",
            "project": TEST_DEFAULT_PROJECT,
            "attempt_at": (now - 10) * 1_000,
            "completed_at": now * 1_000,
            "tasks": [
                {
                    "id": "W4101",
                    "title": "Booking transfer voucher prints flight arrival time",
                    "who": "",
                    "state": "building",
                    "created": "2026-12-17T01:00:00Z",
                    "touched": "2026-12-18T02:00:00Z"
                },
                {
                    "id": "W4102",
                    "title": "Invoice totals include child transfer surcharge",
                    "who": "",
                    "state": "review",
                    "created": "2026-12-17T01:00:00Z",
                    "touched": "2026-12-18T02:00:00Z"
                }
            ],
            "prs": [
                {"n": 4101, "task": "W4101", "title": "Transfer voucher arrival flight time", "state": "open", "head_sha": "30d1f45a11111111111111111111111111111111"},
                {"n": 4102, "task": "W4102", "title": "Child transfer surcharge in invoice totals", "state": "open", "head_sha": "40d1f45a11111111111111111111111111111111"}
            ]
        })
        .to_string(),
    )
    .await;
    assert!(synced.succeeded(), "{}", synced.json());
}

async fn seed_sqlite_only_fleet_fixture(db: &str, fake_home: &Path, now: i64) {
    seed_workboard_and_stale_home_tsvs(db, fake_home, now).await;

    let set_owner = ledger_bus::pr_owner_set(
        db,
        &PrOwnerInput {
            pr: 4101,
            owner: "WVOUCH1".to_owned(),
            host: Some("pat-dev-ts".to_owned()),
            session_id: Some("1fad9be7".to_owned()),
            note: Some("WVOUCH1 implementer".to_owned()),
        },
    )
    .await;
    assert!(set_owner.succeeded(), "{}", set_owner.json());

    for entry in [
        LedgerAddInput {
            from: "main".to_owned(),
            to: "WLEDGER1".to_owned(),
            status: "LAUNCH".to_owned(),
            text: "W4102 Child transfer surcharge (2222bbbb)".to_owned(),
            ..LedgerAddInput::default()
        },
        LedgerAddInput {
            from: "WASK1".to_owned(),
            to: "main".to_owned(),
            status: "ASK".to_owned(),
            text: "Should child surcharge apply to infant seats too?".to_owned(),
            ..LedgerAddInput::default()
        },
        LedgerAddInput {
            from: "main".to_owned(),
            to: "WVOUCH1".to_owned(),
            status: "STACK-GRANT".to_owned(),
            text: "pat-dev2 app slot is yours for #4101".to_owned(),
            ..LedgerAddInput::default()
        },
        LedgerAddInput {
            from: "V4102a".to_owned(),
            to: "main".to_owned(),
            status: "VERDICT".to_owned(),
            text: "#4102 40d1f45a: looks good to me".to_owned(),
            pr: Some(4102),
            ..LedgerAddInput::default()
        },
    ] {
        let added = ledger_bus::ledger_add(db, &entry).await;
        assert!(added.succeeded(), "{}", added.json());
    }

    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .expect("connect sqlite");
    sqlx::query(
        "INSERT INTO playbook_runs \
         (run_id, host, playbook, worker, task_id, pr_number, status, current_step, \
          head_sha, provider, model, waiting_question, failure_class, evidence_path, updated_at) \
         VALUES ('run_sql_yield', 'pat-dev-ts', 'rsh-pr', 'WOLD', 'W4101', 4101, 'failed', 'push_draft', \
                 '30d1f45a11111111111111111111111111111111', 'codex-m', 'gpt-5', '', 'infra_timeout', '/tmp/a.json', ?), \
                ('run_dup_verify', 'pat-dev-ts', 'rsh-pr', 'WREV', 'W4102', 4102, 'running', 'review', \
                 '40d1f45a11111111111111111111111111111111', 'codex-m', 'gpt-5', '', '', '/tmp/b.json', ?)",
    )
    .bind(now - 60)
    .bind(now - 30)
    .execute(&mut conn)
    .await
    .expect("insert playbook runs");
    conn.close().await.expect("close");

    fs::write(
        format!("{db}.rust-monitor.json"),
        json!({
            "at": now - 5,
            "ci": {"at": now - 5, "hosts": {"pat-dev-ts": {"at": now - 5, "state": "clear", "flags": []}}, "history": []},
            "observers": {"workers": [{"host": "pat-dev-ts", "at": now - 5, "status": "ok", "agents": [
                {"id": "1fad9be7-aaaa-4444-bbbb-111111111111", "label": "RSH", "status": "running", "provider": "codex"},
                {"id": "2222bbbb-aaaa-4444-bbbb-222222222222", "label": "RSH", "status": "running", "provider": "claude"},
                {"id": "3333cccc-aaaa-4444-bbbb-333333333333", "label": "V4102a", "status": "running", "provider": "codex"}
            ]}]}
        })
        .to_string(),
    )
    .expect("write rust-monitor.json");
}

#[tokio::test]
async fn sqlite_only_pr_owners_and_ledger_entries_drive_roster_staff_workflow_and_monitor_without_tsv_files()
 {
    let mut env = EnvScope::acquire().await;
    let dir = tempdir().expect("tempdir");
    let fake_home = dir.path().join("home");
    env.set("HOME", fake_home.to_str().expect("home utf8"));
    env.remove("COORD_PR_OWNERS_TSV");
    env.remove("COORD_WAITING_TSV");
    env.remove("COORD_TRACKER_REPO");
    env.remove("COORD_REPO");

    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db utf8");
    let now = 1_797_610_000_i64;
    seed_sqlite_only_fleet_fixture(db, &fake_home, now).await;

    let roster = worker_roster::resolve_live_worker_roster(db, None, None, now, None)
        .await
        .expect("resolve roster");
    assert_eq!(roster.workers.len(), 3);
    let w1 = roster
        .workers
        .iter()
        .find(|w| w.agent_id.starts_with("1fad9be7"))
        .expect("1fad9be7");
    assert_eq!(w1.task_id.as_deref(), Some("W4101"));
    assert_eq!(w1.pr_number, Some(4101));
    assert!(
        !w1.owner_detail
            .as_deref()
            .unwrap_or("")
            .contains("WSTALE999"),
        "stale home pr-owners.tsv leaked: {:?}",
        w1.owner_detail
    );
    let w2 = roster
        .workers
        .iter()
        .find(|w| w.agent_id.starts_with("2222bbbb"))
        .expect("2222bbbb");
    assert_eq!(w2.task_id.as_deref(), Some("W4102"));

    let staff = parse(&staff_status(db, now).await);
    assert_eq!(staff["workers_active"], 3);

    let triage = parse(&feedback(db, &str_args(&["triage-ledger"]), None, now).await);
    assert_eq!(triage["decision_required_count"], 1, "{triage}");
    assert_eq!(triage["decisions"][0]["sender"], "WASK1");
    assert!(!triage.to_string().contains("poisoned stale home tsv"));

    let seeded = parse(&feedback(db, &str_args(&["stack-seed"]), None, now).await);
    assert_eq!(seeded["slots"]["pat-dev2"][0]["worker"], "WVOUCH1");

    let rust_mon_path = format!("{db}.rust-monitor.json");
    let pl = parse(&feedback(db, &str_args(&["playbooks"]), Some(&rust_mon_path), now).await);
    let yielded = pl["runs"]
        .as_array()
        .expect("runs")
        .iter()
        .find(|r| r["run_id"] == "run_sql_yield")
        .expect("run_sql_yield");
    assert_eq!(yielded["status"], "running");
    assert_eq!(yielded["worker"], "WVOUCH1 (1fad9be7)");
    assert!(
        pl["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .any(|f| f["category"] == "playbook-dup-review"
                && f["id"].as_str().unwrap_or("").contains("4102")),
        "V* verifier label must match playbook-dup-review rule: {pl}"
    );

    let fleet = parse(&feedback(db, &str_args(&["fleet"]), None, now).await);
    assert_eq!(fleet["liveness"], "live");
    assert_eq!(fleet["hosts"].as_array().unwrap().len(), 1);

    let mut watch_cfg = WatchConfig::new(
        db.to_owned(),
        TEST_DEFAULT_PROJECT.to_owned(),
        WatchMode::Once,
    );
    watch_cfg.waiting_tsv_path = None;
    let watch_now = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    )
    .expect("unix secs");
    let report = run_watch_cycle_with_client(&watch_cfg, 1, watch_now, &EmptyGitHub)
        .await
        .expect("watch cycle");
    assert!(report["ledger_import"].is_null());
    assert_eq!(
        report["ledger_checks"]["verdict_format_findings"], 1,
        "monitor_loop must observe SQLite ledger_entries directly: {report}"
    );
}

#[tokio::test]
async fn sqlite_only_default_never_resurrects_stale_sidecar_or_legacy_dbs() {
    let mut env = EnvScope::acquire().await;
    let dir = tempdir().expect("tempdir");
    let fake_home = dir.path().join("home");
    let legacy_dir = fake_home.join(".rsh-coord");
    fs::create_dir_all(&legacy_dir).expect("mkdir .rsh-coord");

    env.set("HOME", fake_home.to_str().expect("home utf8"));
    env.remove(LEGACY_IMPORT_ENV);
    env.remove(SQLITE_ONLY_ENV);
    env.remove("COORD_TRACKER_REPO");
    env.remove("COORD_REPO");

    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db utf8");
    let now = 1_797_620_000_i64;

    let created = work_cli(
        db,
        &str_args(&["new", "W8001", "Native SQLite task", "--state", "building"]),
        now,
    )
    .await;
    assert!(created.succeeded(), "{}", created.json());

    let legacy_work_db = legacy_dir.join("work.db");
    let mut lconn =
        sqlx::SqliteConnection::connect(&format!("sqlite://{}?mode=rwc", legacy_work_db.display()))
            .await
            .expect("open legacy work.db");
    sqlx::query(
        "CREATE TABLE tasks (id TEXT, title TEXT, lane TEXT, who TEXT, next TEXT, waits TEXT, state TEXT, eta TEXT, created TEXT, touched TEXT); \
         CREATE TABLE prs (n INTEGER, task TEXT, title TEXT, state TEXT, draft INTEGER, merge TEXT, checks TEXT, branch TEXT, base TEXT, pushed TEXT, merged_sha TEXT, merged_at TEXT, live TEXT); \
         CREATE TABLE notes (task TEXT, at TEXT, text TEXT); \
         INSERT INTO tasks (id, title, lane, who, next, waits, state, eta, created, touched) \
         VALUES ('W9999', 'Stale legacy work.db ghost', '', 'WOLD', '', '', 'building', '', '2026-12-01T00:00:00Z', '2026-12-01T00:00:00Z');",
    )
    .execute(&mut lconn)
    .await
    .expect("seed legacy work.db");
    lconn.close().await.expect("close legacy work.db");

    let briefings_path = format!("{db}.briefings.sqlite");
    let pub_sidecar = administer(
        &briefings_path,
        &json!({
            "kind": "publish_digest",
            "target": "main",
            "observed": now * 1_000,
            "items": [{
                "id": "stale-sidecar/W9999",
                "reason": "Stale sidecar briefing item",
                "action": "Must not resurrect"
            }],
            "eligible_ids": ["stale-sidecar/W9999"]
        })
        .to_string(),
    )
    .await;
    assert!(pub_sidecar.succeeded(), "{}", pub_sidecar.json());

    let watch_cfg = WatchConfig::new(
        db.to_owned(),
        TEST_DEFAULT_PROJECT.to_owned(),
        WatchMode::Once,
    );
    let report = run_watch_cycle_with_client(&watch_cfg, 1, now + 10, &EmptyGitHub)
        .await
        .expect("watch cycle");
    assert_eq!(report["dropped_work"]["source"], "sqlite");

    let listed = parse(&work_cli(db, &str_args(&["ls", "--all"]), now + 10).await);
    let ids: Vec<&str> = listed["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert_eq!(
        ids,
        vec!["W8001"],
        "stale legacy work.db must not resurrect"
    );

    let checks = parse(&feedback(db, &str_args(&["checks"]), None, now + 10).await);
    assert!(
        !checks.to_string().contains("stale-sidecar/W9999"),
        "stale .briefings.sqlite sidecar must not resurrect in feedback checks: {checks}"
    );

    env.set(LEGACY_IMPORT_ENV, "1");
    let migrated = dropped_work_check(db, None, None, LegacySyncMode::RefreshIfPresent, now).await;
    assert!(migrated.succeeded(), "{}", migrated.json());
    let after_opt_in = parse(&work_cli(db, &str_args(&["ls", "--all"]), now).await);
    let ids_after: Vec<&str> = after_opt_in["tasks"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|t| t["id"].as_str())
        .collect();
    assert!(
        ids_after.contains(&"W9999"),
        "explicit COORD_LEGACY_IMPORT=1 must still allow RefreshIfPresent: {ids_after:?}"
    );
}
