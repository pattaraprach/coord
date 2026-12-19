//! Integration tests for:
//! 1. Stale unlinked failed playbook expiry (24h unlinked vs 72h linked) and operator dismissal.
//! 2. Cross-host `pr-owners.tsv` import into canonical `SQLite` `pr_owners` and atomic mirror sync.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use coord_intake::ledger_bus::{
    PrOwnerInput, import_pr_owners_tsv_text, pr_owner_get, pr_owner_set,
};
use coord_intake::pr_owners_sync::{
    DEFAULT_REMOTE_PR_OWNERS_PATH, DEFAULT_TIMEOUT_SECS, MAX_TIMEOUT_SECS, PrOwnersSyncConfig,
    sync_all_configured_pr_owners, sync_pr_owners_from_text_and_mirror,
};
use coord_intake::{LegacySyncMode, dismiss_playbook_run, dropped_work_check};
use serde_json::{Value, json};
use sqlx::{Connection as _, Row as _};
use tempfile::tempdir;

const PROJECT: &str = "royalsilkholidays/rsh-erp";
/// 2026-12-17T09:33:20Z.
const NOW: i64 = 1_797_500_000;
const HOUR: i64 = 3_600;

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

async fn seed_empty_board(db: &str) {
    let reply = coord_intake::administer(
        db,
        &json!({
            "kind": "sync_workboard",
            "project": PROJECT,
            "attempt_at": NOW * 1_000 - 5_000,
            "completed_at": NOW * 1_000,
            "tasks": [],
            "prs": []
        })
        .to_string(),
    )
    .await;
    assert!(reply.succeeded(), "{}", reply.json());
}

fn write_empty_monitor(path: &Path) {
    fs::write(
        path,
        json!({
            "at": NOW,
            "observers": { "workers": [{ "host": "pat-dev-ts", "status": "ok", "agents": [] }] }
        })
        .to_string(),
    )
    .expect("write monitor json");
}

struct RunFixture<'a> {
    run_id: &'a str,
    worker: &'a str,
    task_id: &'a str,
    pr_number: Option<i64>,
    status: &'a str,
    step: &'a str,
    age_secs: i64,
}

fn failed_run<'a>(
    run_id: &'a str,
    worker: &'a str,
    task_id: &'a str,
    pr_number: Option<i64>,
    step: &'a str,
    age_hours: i64,
) -> RunFixture<'a> {
    RunFixture {
        run_id,
        worker,
        task_id,
        pr_number,
        status: "failed",
        step,
        age_secs: age_hours * HOUR,
    }
}

async fn insert_runs(db: &str, runs: &[RunFixture<'_>]) {
    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .expect("connect sqlite");
    for run in runs {
        sqlx::query(
            "INSERT INTO playbook_runs \
             (run_id, host, playbook, worker, task_id, pr_number, status, current_step, \
              failure_class, evidence_path, updated_at) \
             VALUES (?, 'pat-dev-ts', 'rsh-pr', ?, ?, ?, ?, ?, 'ci_failed', '/tmp/run.json', ?)",
        )
        .bind(run.run_id)
        .bind(run.worker)
        .bind(run.task_id)
        .bind(run.pr_number)
        .bind(run.status)
        .bind(run.step)
        .bind(NOW - run.age_secs)
        .execute(&mut conn)
        .await
        .expect("insert playbook run");
    }
}

async fn finding_ids(db: &str, monitor: &Path) -> Vec<String> {
    let reply = dropped_work_check(
        db,
        Some(PROJECT),
        Some(monitor.to_str().expect("monitor utf8")),
        LegacySyncMode::CoordSqliteOnly,
        NOW,
    )
    .await;
    assert!(reply.succeeded(), "{}", reply.json());
    parse(&reply)["findings"]
        .as_array()
        .expect("findings array")
        .iter()
        .filter_map(|f| f["id"].as_str().map(str::to_owned))
        .collect()
}

#[tokio::test]
async fn unlinked_failed_playbooks_expire_at_24h_while_linked_runs_keep_72h_window() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db utf8");
    let monitor = dir.path().join("monitor.json");

    seed_empty_board(db).await;
    write_empty_monitor(&monitor);

    insert_runs(
        db,
        &[
            failed_run("run_unlinked_23h", "WARCH1d", "", None, "ci", 23),
            failed_run("run_unlinked_24h", "WITRD2", "", None, "ci", 24),
            failed_run("run_unlinked_25h", "WOLD1", "", None, "ci", 25),
            failed_run("run_linked_task_25h", "WTASK1", "W100", None, "review", 25),
            failed_run("run_linked_pr_25h", "WPR3000", "", Some(3000), "ci", 25),
            failed_run("run_linked_task_73h", "WTASK73", "W101", None, "review", 73),
            failed_run("run_linked_pr_73h", "WPR3001", "", Some(3001), "ci", 73),
        ],
    )
    .await;

    let ids = finding_ids(db, &monitor).await;
    assert!(
        ids.iter()
            .any(|id| id == "playbook-failed/run_unlinked_23h/ci"),
        "23h unlinked failed run must still be reported: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("run_unlinked_24h")),
        "24h unlinked failed run must be expired: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("run_unlinked_25h")),
        "25h unlinked failed run must be expired: {ids:?}"
    );
    assert!(
        ids.iter()
            .any(|id| id == "playbook-failed/run_linked_task_25h/review"),
        "25h task-linked failed run must still be reported: {ids:?}"
    );
    assert!(
        ids.iter()
            .any(|id| id == "playbook-failed/run_linked_pr_25h/ci"),
        "25h PR-linked failed run must still be reported: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("run_linked_task_73h")),
        "73h task-linked failed run must be expired: {ids:?}"
    );
    assert!(
        !ids.iter().any(|id| id.contains("run_linked_pr_73h")),
        "73h PR-linked failed run must be expired: {ids:?}"
    );
}

#[tokio::test]
async fn dismiss_playbook_run_hides_recent_failure_immediately_and_validates_inputs() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db utf8");
    let monitor = dir.path().join("monitor.json");

    seed_empty_board(db).await;
    write_empty_monitor(&monitor);

    let failed_at = NOW - HOUR;
    insert_runs(
        db,
        &[RunFixture {
            run_id: "run_f32520",
            worker: "WARCH1d",
            task_id: "",
            pr_number: None,
            status: "failed",
            step: "ci",
            age_secs: HOUR,
        }],
    )
    .await;

    let before = finding_ids(db, &monitor).await;
    assert!(
        before
            .iter()
            .any(|id| id == "playbook-failed/run_f32520/ci"),
        "1h-old failed run must appear before dismissal: {before:?}"
    );

    // Invalid run_id and missing run_id are rejected cleanly.
    let bad = dismiss_playbook_run(db, "../bad;id", NOW).await;
    assert!(!bad.succeeded());
    assert_eq!(parse(&bad)["error"], "invalid_input");

    let empty = dismiss_playbook_run(db, "   ", NOW).await;
    assert!(!empty.succeeded());
    assert_eq!(parse(&empty)["error"], "invalid_input");

    let missing = dismiss_playbook_run(db, "run_missing_999", NOW).await;
    assert!(!missing.succeeded());
    assert_eq!(parse(&missing)["error"], "not_found");

    // Dismissing hides the run immediately without bumping updated_at.
    let ok = dismiss_playbook_run(db, "run_f32520", NOW).await;
    assert!(ok.succeeded(), "{}", ok.json());
    let body = parse(&ok);
    assert_eq!(body["run_id"], "run_f32520");
    assert_eq!(body["status"], "dismissed");
    assert_eq!(body["dismissed_at"], NOW);

    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .expect("connect sqlite");
    let row = sqlx::query("SELECT status, updated_at FROM playbook_runs WHERE run_id = ?")
        .bind("run_f32520")
        .fetch_one(&mut conn)
        .await
        .expect("fetch dismissed row");
    assert_eq!(row.get::<String, _>("status"), "dismissed");
    assert_eq!(
        row.get::<i64, _>("updated_at"),
        failed_at,
        "dismiss_playbook_run must keep updated_at untouched"
    );

    let after = finding_ids(db, &monitor).await;
    assert!(
        !after.iter().any(|id| id.contains("run_f32520")),
        "dismissed run must never emit playbook-failed/*: {after:?}"
    );
}

#[tokio::test]
async fn import_pr_owners_tsv_parses_pat_dev_lines_preserves_newer_vps_claims_and_syncs_mirror() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db utf8");
    let mirror = dir.path().join("pr-owners-mirror.tsv");

    // Seed a newer VPS claim on PR #3051 that must NEVER be downgraded by an older remote row.
    let vps_reply = pr_owner_set(
        db,
        &PrOwnerInput {
            pr: 3051,
            owner: "WRO3051vps".to_owned(),
            host: Some("vps".to_owned()),
            session_id: Some("aaaaaaaa".to_owned()),
            note: Some("newer VPS claim".to_owned()),
        },
    )
    .await;
    assert!(vps_reply.succeeded(), "{}", vps_reply.json());

    // Push the VPS row's timestamp to a deterministic future instant (2026-12-17T12:00:00Z).
    let vps_ts = 1_797_508_800_i64;
    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .expect("connect sqlite");
    sqlx::query("UPDATE pr_owners SET updated_at = ? WHERE pr = 3051")
        .bind(vps_ts)
        .execute(&mut conn)
        .await
        .expect("pin vps updated_at");
    drop(conn);

    let sample_tsv = "\
# comment line should be ignored cleanly

3051\tff0f89ea\tR3051d reviewer older claim\t2026-12-17T10:00:00Z
3052\tff0f89ea\tPPC4 fixing CI checks\t2026-12-17T10:05:00Z
3053\t72b1a6d9\tWRO1453d implementer pat-dev\t2026-12-17T10:06:00Z
3054\tabc1234\t#3054 plain note without worker code\t2026-12-17T10:07:00Z
3055\tLINE\tWMG2847c queued in merge train\t2026-12-17T10:08:00Z
3056\tHOLD\towner requested hold\t2026-12-17T10:09:00Z
3057\tPARK\tdeferred to next sprint\t2026-12-17T10:10:00Z
3058\tdone\tmerged and verified\t2026-12-17T10:11:00Z
not-a-pr\tff0f89ea\tmalformed pr\t2026-12-17T10:12:00Z
3059\tff0f89ea\tbad timestamp\tnot-a-timestamp
";

    let outcome = sync_pr_owners_from_text_and_mirror(db, "pat-dev", sample_tsv, Some(&mirror))
        .await
        .expect("import and mirror");
    assert_eq!(outcome.parsed, 8);
    assert_eq!(outcome.upserted, 7, "PR #3051 older claim must be ignored");
    assert_eq!(outcome.skipped, 2);
    assert!(outcome.mirror_refreshed);
    assert!(outcome.mirror_warning.is_none());

    // PR #3051 must retain the newer VPS claim untouched.
    let pr3051 = parse(&pr_owner_get(db, 3051).await);
    assert_eq!(pr3051["owner"], "WRO3051vps");
    assert_eq!(pr3051["host"], "vps");
    assert_eq!(pr3051["session_id"], "aaaaaaaa");
    assert_eq!(pr3051["updated_at"], vps_ts);

    // Hex session ID with valid worker code in note extracts owner + stores session_id.
    let pr3052 = parse(&pr_owner_get(db, 3052).await);
    assert_eq!(pr3052["owner"], "PPC4");
    assert_eq!(pr3052["session_id"], "ff0f89ea");
    assert_eq!(pr3052["host"], "pat-dev");
    assert_eq!(pr3052["note"], "PPC4 fixing CI checks");

    let pr3053 = parse(&pr_owner_get(db, 3053).await);
    assert_eq!(pr3053["owner"], "WRO1453d");
    assert_eq!(pr3053["session_id"], "72b1a6d9");
    assert_eq!(pr3053["host"], "pat-dev");

    // 7-char hex session ID without a valid worker token falls back to session_id as owner.
    let pr3054 = parse(&pr_owner_get(db, 3054).await);
    assert_eq!(pr3054["owner"], "abc1234");
    assert_eq!(pr3054["session_id"], "abc1234");

    // Non-hex tags store owner = col2 and session_id = "".
    for (pr, tag) in [
        (3055, "LINE"),
        (3056, "HOLD"),
        (3057, "PARK"),
        (3058, "done"),
    ] {
        let row = parse(&pr_owner_get(db, pr).await);
        assert_eq!(row["owner"], tag);
        assert_eq!(row["session_id"], "");
        assert_eq!(row["host"], "pat-dev");
    }

    // Mirror file exists and reflects canonical SQLite rows.
    let mirror_body = fs::read_to_string(&mirror).expect("read mirror file");
    assert!(mirror_body.contains("3051\taaaaaaaa\t"));
    assert!(mirror_body.contains("3052\tff0f89ea\tPPC4 fixing CI checks\t2026-12-17T10:05:00Z"));
    assert!(
        mirror_body.contains("3055\tLINE\tWMG2847c queued in merge train\t2026-12-17T10:08:00Z")
    );

    // Repeating the exact same import must upsert 0 rows and NOT refresh the mirror.
    let repeat = sync_pr_owners_from_text_and_mirror(db, "pat-dev", sample_tsv, Some(&mirror))
        .await
        .expect("repeat import");
    assert_eq!(repeat.parsed, 8);
    assert_eq!(repeat.upserted, 0);
    assert!(!repeat.mirror_refreshed);

    // A strictly newer remote claim for PR #3051 DOES update PR #3051.
    let newer_tsv = "3051\tdeadbeef\tR3051d reviewer newer claim\t2026-12-17T13:00:00Z\n";
    let newer = import_pr_owners_tsv_text(db, "pat-dev2", newer_tsv)
        .await
        .expect("import newer claim");
    assert_eq!(newer.parsed, 1);
    assert_eq!(newer.upserted, 1);
    let updated = parse(&pr_owner_get(db, 3051).await);
    assert_eq!(updated["owner"], "R3051d");
    assert_eq!(updated["session_id"], "deadbeef");
    assert_eq!(updated["host"], "pat-dev2");
}

#[tokio::test]
async fn config_from_lookup_rejects_unsafe_hosts_and_empty_config_never_runs_ssh() {
    let mut env: BTreeMap<&str, &str> = BTreeMap::new();
    env.insert(
        "COORD_PR_OWNERS_SYNC_HOSTS",
        "pat-dev, -oProxyCommand=id, pat-dev;rm -rf /, bad host, pat@pat-dev2.ts, pat-dev, $(id)",
    );
    env.insert("COORD_PR_OWNERS_REMOTE_PATH", "~/../etc/passwd");
    env.insert("COORD_PR_OWNERS_MIRROR", "/tmp/coord-pr-owners-mirror.tsv");
    env.insert("COORD_PR_OWNERS_SYNC_TIMEOUT_SECS", "999");

    let cfg = PrOwnersSyncConfig::from_lookup(|key| env.get(key).map(|v| (*v).to_owned()));
    assert_eq!(cfg.hosts, vec!["pat-dev", "pat@pat-dev2.ts"]);
    assert_eq!(cfg.remote_path, DEFAULT_REMOTE_PR_OWNERS_PATH);
    assert_eq!(
        cfg.mirror_path,
        Some(PathBuf::from("/tmp/coord-pr-owners-mirror.tsv"))
    );
    assert_eq!(cfg.timeout_secs, MAX_TIMEOUT_SECS);

    let defaults = PrOwnersSyncConfig::from_lookup(|_| None);
    assert_eq!(defaults.hosts, Vec::<String>::new());
    assert_eq!(defaults.remote_path, DEFAULT_REMOTE_PR_OWNERS_PATH);
    assert_eq!(defaults.mirror_path, None);
    assert_eq!(defaults.timeout_secs, DEFAULT_TIMEOUT_SECS);

    // Empty host list returns immediately without touching SSH or failing.
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let summary = sync_all_configured_pr_owners(db.to_str().expect("db utf8"), &defaults).await;
    assert_eq!(summary["ok"], true);
    assert_eq!(summary["configured"], 0);
    assert_eq!(summary["synced"], 0);
    assert_eq!(summary["failed"], 0);
    assert_eq!(summary["upserted"], 0);
}
