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

struct EnvGuard {
    saved: Vec<(String, Option<String>)>,
}

impl EnvGuard {
    fn new() -> Self {
        Self { saved: Vec::new() }
    }

    fn set(&mut self, key: &str, value: &str) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_owned(), std::env::var(key).ok()));
        }
        // SAFETY: integration tests run with `--test-threads=1` and sibling tests in this binary
        // spawn child `coord` processes with explicit env overrides.
        unsafe { std::env::set_var(key, value) };
    }

    fn remove(&mut self, key: &str) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_owned(), std::env::var(key).ok()));
        }
        // SAFETY: integration tests run with `--test-threads=1` and sibling tests in this binary
        // spawn child `coord` processes with explicit env overrides.
        unsafe { std::env::remove_var(key) };
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, prev) in self.saved.iter().rev() {
            match prev {
                Some(val) => {
                    // SAFETY: restoring saved env var on teardown under single-threaded test run.
                    unsafe { std::env::set_var(key, val) };
                }
                None => {
                    // SAFETY: removing test-set env var on teardown under single-threaded test run.
                    unsafe { std::env::remove_var(key) };
                }
            }
        }
    }
}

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
        "2026-12-18T12:00:00Z\tmain->WENV2\tLAUNCH\tW9002 (#9002) Env waiting.tsv leaked summary\t-\n",
    )
    .expect("write waiting.tsv");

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

#[tokio::test]
async fn sqlite_only_ignores_tsv_env_overlays_in_worker_roster() {
    let dir = tempfile::tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("utf8 db path");
    let now = 1_797_600_000_i64;
    let (pr_owners_tsv, waiting_tsv, monitor_path) = write_tsv_overlay_fixtures(dir.path(), now);
    let monitor_str = monitor_path.to_str().expect("utf8 monitor path");

    let mut env = EnvGuard::new();
    env.set(
        "COORD_PR_OWNERS_TSV",
        pr_owners_tsv.to_str().expect("utf8 pr-owners"),
    );
    env.set(
        "COORD_WAITING_TSV",
        waiting_tsv.to_str().expect("utf8 waiting"),
    );

    // Negative control: when COORD_SQLITE_ONLY is unset, explicit env TSV overlays apply.
    env.remove("COORD_SQLITE_ONLY");
    assert_eq!(
        coord_intake::worker_roster::roster_auxiliary_paths().len(),
        2,
        "without COORD_SQLITE_ONLY=1 both explicit TSV env overlays should be reported"
    );
    let with_tsv = coord_intake::worker_roster::resolve_live_worker_roster(
        db,
        Some(monitor_str),
        None,
        now,
        None,
    )
    .await
    .expect("resolve roster with env overlays");
    let w1_with = with_tsv
        .workers
        .iter()
        .find(|w| w.label.as_deref() == Some("WENV1"))
        .expect("WENV1 present");
    let w2_with = with_tsv
        .workers
        .iter()
        .find(|w| w.label.as_deref() == Some("WENV2"))
        .expect("WENV2 present");
    assert_eq!(w1_with.pr_number, Some(9001));
    assert_eq!(
        w2_with.task_id.as_deref(),
        Some("W9002"),
        "negative control: waiting.tsv overlay should populate WENV2 task_id without COORD_SQLITE_ONLY=1: {w2_with:?}"
    );
    assert_eq!(
        w2_with.pr_number,
        Some(9002),
        "negative control: waiting.tsv overlay should populate WENV2 pr_number without COORD_SQLITE_ONLY=1: {w2_with:?}"
    );

    // Strict SQLite-only mode: both COORD_PR_OWNERS_TSV and COORD_WAITING_TSV are ignored.
    env.set("COORD_SQLITE_ONLY", "1");
    assert!(
        coord_intake::worker_roster::roster_auxiliary_paths().is_empty(),
        "COORD_SQLITE_ONLY=1 must ignore COORD_PR_OWNERS_TSV and COORD_WAITING_TSV paths"
    );
    let sqlite_only = coord_intake::worker_roster::resolve_live_worker_roster(
        db,
        Some(monitor_str),
        None,
        now,
        None,
    )
    .await
    .expect("resolve roster under COORD_SQLITE_ONLY=1");
    let w1_only = sqlite_only
        .workers
        .iter()
        .find(|w| w.label.as_deref() == Some("WENV1"))
        .expect("WENV1 present");
    let w2_only = sqlite_only
        .workers
        .iter()
        .find(|w| w.label.as_deref() == Some("WENV2"))
        .expect("WENV2 present");
    assert_eq!(
        w1_only.pr_number, None,
        "COORD_SQLITE_ONLY=1 must ignore COORD_PR_OWNERS_TSV overlay"
    );
    assert_eq!(
        w2_only.task_id, None,
        "COORD_SQLITE_ONLY=1 must ignore COORD_WAITING_TSV task overlay"
    );
    assert_eq!(
        w2_only.pr_number, None,
        "COORD_SQLITE_ONLY=1 must ignore COORD_WAITING_TSV PR overlay"
    );
}
