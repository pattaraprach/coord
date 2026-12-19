//! `COORD_SQLITE_ONLY=1` keeps stale legacy `~/.rsh-coord/work.db` rows out of `coord.sqlite`.
//! Each case runs the real `coord` binary with its own `HOME`, so no test mutates its own
//! process environment.

use std::path::Path;
use std::process::{Command, Output};

use serde_json::Value;
use sqlx::{Connection as _, SqliteConnection, sqlite::SqliteConnectOptions};

const EDITED_TITLE: &str = "Edited directly in coord.sqlite";
const STALE_TITLE: &str = "Stale legacy title";

#[derive(Clone, Copy)]
enum Flag {
    Unset,
    SqliteOnly,
}

fn coord(home: &Path, flag: Flag, args: &[&str]) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_coord"));
    cmd.args(args)
        .env("HOME", home)
        .env_remove("COORD_SQLITE_ONLY")
        .env_remove("COORD_DB");
    if let Flag::SqliteOnly = flag {
        cmd.env("COORD_SQLITE_ONLY", "1");
    }
    cmd.output().expect("run coord")
}

fn ok_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "coord failed: {}",
        String::from_utf8_lossy(&output.stdout)
    );
    serde_json::from_slice(&output.stdout).expect("coord prints JSON")
}

fn write_stale_legacy_work_db(home: &Path) {
    let dir = home.join(".rsh-coord");
    std::fs::create_dir_all(&dir).expect("create legacy dir");
    let options = SqliteConnectOptions::new()
        .filename(dir.join("work.db"))
        .create_if_missing(true);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    runtime.block_on(async {
        let mut conn = SqliteConnection::connect_with(&options)
            .await
            .expect("open legacy work.db");
        for sql in [
            "CREATE TABLE tasks(id TEXT, title TEXT, lane TEXT, who TEXT, next TEXT, waits TEXT, \
             state TEXT, eta TEXT, created TEXT, touched TEXT)",
            "CREATE TABLE prs(n INTEGER, task TEXT, title TEXT, state TEXT, draft INTEGER, \
             merge TEXT, checks TEXT, branch TEXT, base TEXT, pushed TEXT, merged_sha TEXT, \
             merged_at TEXT, live TEXT)",
            "CREATE TABLE notes(task TEXT, at TEXT, text TEXT)",
        ] {
            sqlx::query(sql)
                .execute(&mut conn)
                .await
                .expect("create legacy table");
        }
        sqlx::query(
            "INSERT INTO tasks VALUES('W1', ?, '', '', '', '', 'planned', '', \
             '2020-01-01T00:00:00Z', '2020-01-01T00:00:00Z')",
        )
        .bind(STALE_TITLE)
        .execute(&mut conn)
        .await
        .expect("insert stale task");
    });
}

/// Edit W1 in `coord.sqlite`, plant a stale legacy W1, run the dropped-work check that
/// refreshes from legacy files, and return W1's title afterwards.
fn title_after_dropped_work(flag: Flag) -> String {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8 path");
    ok_json(&coord(
        &home,
        flag,
        &[db, "work", "new", "W1", EDITED_TITLE, "--state", "doing"],
    ));
    write_stale_legacy_work_db(&home);
    ok_json(&coord(&home, flag, &[db, "feedback", "dropped-work"]));
    let listed = ok_json(&coord(&home, flag, &[db, "work", "ls", "--all"]));
    let tasks = listed["tasks"].as_array().expect("tasks array");
    let w1 = tasks
        .iter()
        .find(|task| task["id"] == "W1")
        .expect("W1 listed");
    w1["title"].as_str().expect("title").to_owned()
}

#[test]
fn sqlite_only_keeps_stale_legacy_rows_out_of_coord_sqlite() {
    assert_eq!(
        title_after_dropped_work(Flag::Unset),
        STALE_TITLE,
        "negative control: without the flag the legacy refresh overwrites the edit"
    );
    assert_eq!(title_after_dropped_work(Flag::SqliteOnly), EDITED_TITLE);
}

#[test]
fn sqlite_only_refuses_explicit_legacy_migration() {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    write_stale_legacy_work_db(&home);
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().expect("utf8 path");
    for args in [
        vec![db, "migrate-legacy"],
        vec![db, "feedback", "migrate-legacy"],
    ] {
        let refused = coord(&home, Flag::SqliteOnly, &args);
        assert!(!refused.status.success(), "{args:?} must be refused");
        let reply: Value = serde_json::from_slice(&refused.stdout).expect("JSON refusal");
        assert!(
            reply["message"]
                .as_str()
                .is_some_and(|m| m.contains("COORD_SQLITE_ONLY")),
            "unexpected refusal: {reply}"
        );
    }
}

const ROSTER_PROBE_ENV: &str = "COORD_TEST_ROSTER_PROBE";

fn write_tsv_overlay_fixtures(
    dir: &Path,
    now: i64,
) -> (std::path::PathBuf, std::path::PathBuf, std::path::PathBuf) {
    let pr_owners_tsv = dir.join("pr-owners.tsv");
    std::fs::write(
        &pr_owners_tsv,
        "9001\taaaaaaaa\tWENV1 implementer\t2026-12-18T12:00:00Z\n",
    )
    .expect("write pr-owners.tsv");

    let waiting_tsv = dir.join("waiting.tsv");
    std::fs::write(
        &waiting_tsv,
        concat!(
            "2026-12-18T12:00:00Z\tmain->WENV2\tLAUNCH\tW9002 (#9002) Env waiting.tsv leaked summary\t-\n",
            "2026-12-18T12:01:00Z\tmain->all\tPR-OWNER\t#9001 aaaaaaaa WENV1 implementer\t-\n",
        ),
    )
    .expect("write waiting.tsv");

    let accounting_dir = dir.join("accounting");
    std::fs::create_dir_all(&accounting_dir).expect("create accounting dir");
    std::fs::write(
        accounting_dir.join("waiting.tsv"),
        "2026-12-18T12:02:00Z\tmain->WENV3\tLAUNCH\tW9003 (#9003) Accounting sibling waiting.tsv row\t-\n",
    )
    .expect("write accounting/waiting.tsv");

    let monitor_path = dir.join("monitor.json");
    std::fs::write(
        &monitor_path,
        serde_json::json!({
            "at": now - 5,
            "observers": {
                "workers": [{
                    "host": "pat-dev-ts",
                    "at": now - 5,
                    "status": "ok",
                    "agents": [
                        {
                            "id": "aaaaaaaa-1111-4444-8888-000000000001",
                            "label": "WENV1",
                            "status": "running",
                            "provider": "codex"
                        },
                        {
                            "id": "bbbbbbbb-1111-4444-8888-000000000002",
                            "label": "WENV2",
                            "status": "running",
                            "provider": "codex"
                        }
                    ]
                }]
            }
        })
        .to_string(),
    )
    .expect("write monitor.json");
    (pr_owners_tsv, waiting_tsv, monitor_path)
}

fn write_fake_gh(dir: &Path) -> std::path::PathBuf {
    let bin_dir = dir.join("bin");
    std::fs::create_dir_all(&bin_dir).expect("create fake bin dir");
    let gh_path = bin_dir.join("gh");
    std::fs::write(&gh_path, "#!/bin/sh\necho '[]'\n").expect("write fake gh");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mut perms = std::fs::metadata(&gh_path)
            .expect("stat fake gh")
            .permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&gh_path, perms).expect("chmod fake gh");
    }
    bin_dir
}

async fn count_table_rows_async(db_path: &Path, table: &str) -> i64 {
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .read_only(true);
    let mut conn = SqliteConnection::connect_with(&options)
        .await
        .expect("open coord.sqlite");
    let exists: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(table)
            .fetch_one(&mut conn)
            .await
            .expect("check table exists");
    if exists == 0 {
        return 0;
    }
    let sql = format!("SELECT COUNT(*) FROM {table}");
    sqlx::query_scalar(&sql)
        .fetch_one(&mut conn)
        .await
        .expect("count rows")
}

fn count_table_rows(db_path: &Path, table: &str) -> i64 {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .expect("runtime");
    runtime.block_on(count_table_rows_async(db_path, table))
}

fn run_watch_cycle_counts(flag: Flag) -> (i64, i64, Value) {
    let dir = tempfile::tempdir().expect("tempdir");
    let home = dir.path().join("home");
    std::fs::create_dir_all(&home).expect("create home");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("utf8 db path");
    let now = 1_797_600_000_i64;
    let (pr_owners_tsv, waiting_tsv, monitor_path) = write_tsv_overlay_fixtures(dir.path(), now);
    let bin_dir = write_fake_gh(dir.path());
    let path_env = match std::env::var_os("PATH") {
        Some(existing) => {
            let mut joined = std::ffi::OsString::from(bin_dir.as_os_str());
            joined.push(":");
            joined.push(existing);
            joined
        }
        None => bin_dir.into_os_string(),
    };

    let mut cmd = Command::new(env!("CARGO_BIN_EXE_coord"));
    cmd.args([
        db,
        "watch",
        "--repo",
        "acme/demo",
        "--once",
        "--monitor-json",
        monitor_path.to_str().expect("utf8 monitor"),
        "--waiting-tsv",
        waiting_tsv.to_str().expect("utf8 waiting"),
    ])
    .env("HOME", &home)
    .env("PATH", path_env)
    .env("COORD_WAITING_TSV", &waiting_tsv)
    .env("COORD_PR_OWNERS_TSV", &pr_owners_tsv)
    .env_remove("COORD_SQLITE_ONLY")
    .env_remove("COORD_DB");
    if let Flag::SqliteOnly = flag {
        cmd.env("COORD_SQLITE_ONLY", "1");
    }
    let output = cmd.output().expect("run coord watch --once");
    let reply = ok_json(&output);
    let ledger_rows = count_table_rows(&db_path, "ledger_entries");
    let pr_owner_rows = count_table_rows(&db_path, "pr_owners");
    (ledger_rows, pr_owner_rows, reply)
}

#[test]
fn sqlite_only_watch_cycle_never_imports_waiting_tsv_or_pr_owners() {
    let (unset_ledger, unset_owners, unset_reply) = run_watch_cycle_counts(Flag::Unset);
    assert!(
        unset_ledger >= 3,
        "negative control: without COORD_SQLITE_ONLY=1 watch --once should import waiting.tsv and accounting/waiting.tsv (got {unset_ledger}, reply={unset_reply})"
    );
    assert!(
        unset_owners >= 1,
        "negative control: without COORD_SQLITE_ONLY=1 watch --once should project PR-OWNER rows into pr_owners (got {unset_owners}, reply={unset_reply})"
    );

    let (only_ledger, only_owners, only_reply) = run_watch_cycle_counts(Flag::SqliteOnly);
    assert_eq!(
        only_ledger, 0,
        "COORD_SQLITE_ONLY=1 must persist zero TSV-derived ledger_entries during watch --once (reply={only_reply})"
    );
    assert_eq!(
        only_owners, 0,
        "COORD_SQLITE_ONLY=1 must persist zero TSV-derived pr_owners during watch --once (reply={only_reply})"
    );
    assert_eq!(
        only_reply["last_cycle"]["ledger_import"]["skipped"], "COORD_SQLITE_ONLY=1",
        "COORD_SQLITE_ONLY=1 must surface an explicit skipped notice for watch ledger_import (reply={only_reply})"
    );
}

const LIB_WATCH_PROBE_ENV: &str = "COORD_TEST_LIB_WATCH_PROBE";

struct EmptyGitHub;

impl coord_intake::GitHubClient for EmptyGitHub {
    fn list_open_prs(
        &self,
        _repo: &str,
        _limit: usize,
    ) -> Result<Vec<coord_domain::FetchedOpenPr>, String> {
        Ok(Vec::new())
    }

    fn view_pr(&self, _repo: &str, _number: i64) -> Result<coord_domain::FetchedClosedPr, String> {
        Err("unexpected view_pr".to_owned())
    }

    fn compare_commit_included(
        &self,
        _repo: &str,
        _merged_sha: &str,
        _deploy_sha: &str,
    ) -> Result<coord_intake::CommitInclusion, String> {
        Ok(coord_intake::CommitInclusion::NotIncluded)
    }
}

#[tokio::test]
async fn sqlite_only_run_watch_cycle_with_client_gates_tsv_at_import_point() {
    if std::env::var(LIB_WATCH_PROBE_ENV).is_ok() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("coord.sqlite");
        let db = db_path.to_str().expect("utf8 db path").to_owned();
        let now = 1_797_600_000_i64;
        let (_pr_owners_tsv, waiting_tsv, monitor_path) =
            write_tsv_overlay_fixtures(dir.path(), now);
        let mut config = coord_intake::WatchConfig::new(
            db,
            "acme/demo".to_owned(),
            coord_intake::WatchMode::Once,
        );
        config.monitor_json_path = Some(monitor_path.to_str().expect("utf8 monitor").to_owned());
        config.waiting_tsv_path = Some(waiting_tsv.to_str().expect("utf8 waiting").to_owned());

        let report = coord_intake::run_watch_cycle_with_client(&config, 1, now, &EmptyGitHub)
            .await
            .expect("watch cycle succeeds under COORD_SQLITE_ONLY=1");
        assert_eq!(
            report["ledger_import"]["skipped"], "COORD_SQLITE_ONLY=1",
            "library-level run_watch_cycle_with_client must gate waiting.tsv at import_optional_ledgers: {report}"
        );
        assert!(
            report["ledger_checks"].is_null(),
            "skipped TSV import with empty SQLite ledger_entries must not synthesize ledger_checks: {report}"
        );
        assert_eq!(
            count_table_rows_async(&db_path, "ledger_entries").await,
            0,
            "zero TSV rows may be persisted under COORD_SQLITE_ONLY=1"
        );
        assert_eq!(
            count_table_rows_async(&db_path, "pr_owners").await,
            0,
            "zero TSV-derived pr_owners may be persisted under COORD_SQLITE_ONLY=1"
        );
        return;
    }

    let exe = std::env::current_exe().expect("current test exe");
    let output = Command::new(&exe)
        .args([
            "--exact",
            "sqlite_only_run_watch_cycle_with_client_gates_tsv_at_import_point",
            "--nocapture",
        ])
        .env(LIB_WATCH_PROBE_ENV, "1")
        .env("COORD_SQLITE_ONLY", "1")
        .output()
        .expect("spawn library watch probe");
    assert!(
        output.status.success(),
        "library watch probe failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

async fn run_worker_roster_probe(mode: &str) {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("utf8 db path");
    let now = 1_797_600_000_i64;
    let monitor_path = std::env::var("COORD_TEST_MONITOR_PATH").expect("monitor path env");

    let roster = coord_intake::worker_roster::resolve_live_worker_roster(
        db,
        Some(&monitor_path),
        None,
        now,
        None,
    )
    .await
    .expect("resolve roster");
    let w1 = roster
        .workers
        .iter()
        .find(|w| w.label.as_deref() == Some("WENV1"))
        .expect("WENV1 present");
    let w2 = roster
        .workers
        .iter()
        .find(|w| w.label.as_deref() == Some("WENV2"))
        .expect("WENV2 present");

    match mode {
        "unset" => {
            assert_eq!(
                coord_intake::worker_roster::roster_auxiliary_paths().len(),
                2,
                "without COORD_SQLITE_ONLY=1 both explicit TSV env overlays should be reported"
            );
            assert_eq!(w1.pr_number, Some(9001));
            assert_eq!(w2.task_id.as_deref(), Some("W9002"));
            assert_eq!(w2.pr_number, Some(9002));
        }
        "sqlite_only" => {
            assert!(
                coord_intake::worker_roster::roster_auxiliary_paths().is_empty(),
                "COORD_SQLITE_ONLY=1 must ignore COORD_PR_OWNERS_TSV and COORD_WAITING_TSV paths"
            );
            assert_eq!(w1.pr_number, None);
            assert_eq!(w2.task_id, None);
            assert_eq!(w2.pr_number, None);
        }
        other => panic!("unexpected probe mode: {other}"),
    }
}

#[tokio::test]
async fn sqlite_only_ignores_tsv_env_overlays_in_worker_roster() {
    if let Ok(mode) = std::env::var(ROSTER_PROBE_ENV) {
        run_worker_roster_probe(&mode).await;
        return;
    }

    let dir = tempfile::tempdir().expect("tempdir");
    let now = 1_797_600_000_i64;
    let (pr_owners_tsv, waiting_tsv, monitor_path) = write_tsv_overlay_fixtures(dir.path(), now);
    let exe = std::env::current_exe().expect("current test exe");

    for (mode, flag) in [("unset", Flag::Unset), ("sqlite_only", Flag::SqliteOnly)] {
        let mut cmd = Command::new(&exe);
        cmd.args([
            "--exact",
            "sqlite_only_ignores_tsv_env_overlays_in_worker_roster",
            "--nocapture",
        ])
        .env(ROSTER_PROBE_ENV, mode)
        .env("COORD_TEST_MONITOR_PATH", &monitor_path)
        .env("COORD_PR_OWNERS_TSV", &pr_owners_tsv)
        .env("COORD_WAITING_TSV", &waiting_tsv)
        .env_remove("COORD_SQLITE_ONLY");
        if let Flag::SqliteOnly = flag {
            cmd.env("COORD_SQLITE_ONLY", "1");
        }
        let output = cmd.output().expect("spawn worker_roster probe");
        assert!(
            output.status.success(),
            "worker_roster probe `{mode}` failed:\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
    }
}
