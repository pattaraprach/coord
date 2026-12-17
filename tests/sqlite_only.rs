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
