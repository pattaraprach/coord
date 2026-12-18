//! Integration tests for native online `SQLite` backup (`coord_intake::backup_database`).

use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;

use serde_json::{Value, json};
use sqlx::Connection as _;
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection};
use tempfile::tempdir;

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

async fn seed_live_coord_db(db: &str, now_secs: i64) {
    let now_ms = now_secs * 1_000;
    let sync = coord_intake::administer(
        db,
        &json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": now_ms - 5_000,
            "completed_at": now_ms,
            "tasks": [{
                "id": "W1601",
                "title": "Bug: Hotel room check-in date shows wrong timezone",
                "who": "WBACK1",
                "state": "building",
                "created": "2026-12-16T03:00:00Z",
                "touched": "2026-12-17T03:50:00Z"
            }],
            "prs": [{
                "n": 3101,
                "task": "W1601",
                "title": "Fix hotel check-in timezone",
                "state": "open",
                "draft": false,
                "checks": "success"
            }]
        })
        .to_string(),
    )
    .await;
    assert!(sync.succeeded(), "seed workboard failed: {}", sync.json());

    let copy = coord_intake::staff_copy_set(
        db,
        "W1601",
        "Hotel check-in timezone fix",
        "We are updating hotel check-in dates so they display in local time.",
        now_secs,
    )
    .await;
    assert!(copy.succeeded(), "seed staff copy failed: {}", copy.json());
}

fn list_dir_names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .expect("read dir")
        .map(|entry| {
            entry
                .expect("dir entry")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn backup_database_creates_verified_private_snapshot_with_live_rows_and_cleans_staging() {
    let dir = tempdir().unwrap();
    let src_path = dir.path().join("coord.sqlite");
    let src = src_path.to_str().unwrap();
    let now_secs = 1_797_495_000_i64;
    seed_live_coord_db(src, now_secs).await;

    let backup_dir = dir.path().join("backups/nested");
    let dest_path = backup_dir.join("coord-backup.sqlite");
    let dest = dest_path.to_str().unwrap();

    let reply = coord_intake::backup_database(src, dest).await;
    assert!(reply.succeeded(), "backup failed: {}", reply.json());
    let body = parse(&reply);
    assert_eq!(body["ok"], true);
    assert_eq!(body["source"], src);
    assert_eq!(body["destination"], dest);
    assert_eq!(body["integrity"], "ok");

    let actual_bytes = fs::metadata(&dest_path).unwrap().len();
    assert!(actual_bytes > 0);
    assert_eq!(body["bytes"].as_u64(), Some(actual_bytes));

    assert_eq!(list_dir_names(&backup_dir), vec!["coord-backup.sqlite"]);

    #[cfg(unix)]
    {
        let mode = fs::metadata(&dest_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "backup must have 0600 permissions");
    }

    let opts = SqliteConnectOptions::new()
        .filename(&dest_path)
        .read_only(true);
    let mut conn = SqliteConnection::connect_with(&opts).await.unwrap();
    let integrity: Vec<String> = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_all(&mut conn)
        .await
        .unwrap();
    assert_eq!(integrity, vec!["ok"]);
    let task_count: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM tracker_tasks WHERE id = 'W1601'")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(task_count, 1);
    conn.close().await.unwrap();

    let staff = parse(&coord_intake::staff_status(dest, now_secs).await);
    assert_eq!(staff["items"][0]["title"], "Hotel check-in timezone fix");
}

#[tokio::test]
async fn backup_database_refuses_overwrite_missing_source_and_cleans_staging_on_error() {
    let dir = tempdir().unwrap();
    let src_path = dir.path().join("coord.sqlite");
    let src = src_path.to_str().unwrap();
    seed_live_coord_db(src, 1_797_495_000).await;

    // Refuses missing source DB without creating destination or staging artifacts.
    let missing_src = dir.path().join("missing.sqlite");
    let dest_for_missing = dir.path().join("out-missing.sqlite");
    let missing_reply = coord_intake::backup_database(
        missing_src.to_str().unwrap(),
        dest_for_missing.to_str().unwrap(),
    )
    .await;
    assert!(!missing_reply.succeeded(), "{}", missing_reply.json());
    assert!(!dest_for_missing.exists());

    // Refuses to overwrite an existing destination file.
    let existing_dir = dir.path().join("existing");
    fs::create_dir_all(&existing_dir).unwrap();
    let existing_dest = existing_dir.join("coord.sqlite");
    fs::write(&existing_dest, b"sentinel-do-not-overwrite").unwrap();
    let overwrite_reply = coord_intake::backup_database(src, existing_dest.to_str().unwrap()).await;
    assert!(!overwrite_reply.succeeded(), "{}", overwrite_reply.json());
    assert_eq!(
        fs::read(&existing_dest).unwrap(),
        b"sentinel-do-not-overwrite"
    );
    assert_eq!(list_dir_names(&existing_dir), vec!["coord.sqlite"]);

    // Fails closed on a corrupt non-SQLite source and leaves zero staging files behind.
    let corrupt_src = dir.path().join("corrupt.sqlite");
    fs::write(&corrupt_src, b"not-a-valid-sqlite-database").unwrap();
    let corrupt_out_dir = dir.path().join("corrupt-out");
    let corrupt_dest = corrupt_out_dir.join("backup.sqlite");
    let corrupt_reply = coord_intake::backup_database(
        corrupt_src.to_str().unwrap(),
        corrupt_dest.to_str().unwrap(),
    )
    .await;
    assert!(!corrupt_reply.succeeded(), "{}", corrupt_reply.json());
    assert!(!corrupt_dest.exists());
    assert_eq!(list_dir_names(&corrupt_out_dir).len(), 0);

    // Refuses empty paths.
    assert!(
        !coord_intake::backup_database("", dest_for_missing.to_str().unwrap())
            .await
            .succeeded()
    );
    assert!(!coord_intake::backup_database(src, "   ").await.succeeded());
}

#[tokio::test]
async fn backup_database_parallel_same_destination_refuses_overwrite_and_leaves_no_staging() {
    let dir = tempdir().unwrap();
    let src_path = dir.path().join("coord.sqlite");
    let src = src_path.to_str().unwrap();
    seed_live_coord_db(src, 1_797_495_100).await;

    let out_dir = dir.path().join("race-out");
    let dest_path = out_dir.join("coord-backup.sqlite");
    let dest = dest_path.to_str().unwrap();

    let (first, second) = tokio::join!(
        coord_intake::backup_database(src, dest),
        coord_intake::backup_database(src, dest)
    );
    let successes = usize::from(first.succeeded()) + usize::from(second.succeeded());
    assert_eq!(
        successes,
        1,
        "exactly one concurrent backup must win: first={} second={}",
        first.json(),
        second.json()
    );
    assert_eq!(list_dir_names(&out_dir), vec!["coord-backup.sqlite"]);
    #[cfg(unix)]
    {
        let mode = fs::metadata(&dest_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}
