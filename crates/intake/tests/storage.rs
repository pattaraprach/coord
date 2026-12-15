//! Reject alternate capture paths even when the normal handler is bypassed.
use sqlx::{Connection, Executor, SqliteConnection};

#[tokio::test]
async fn alternate_writer_cannot_skip_capture_or_triage() {
    let dir = tempfile::tempdir().unwrap();
    let options = sqlx::sqlite::SqliteConnectOptions::new()
        .filename(dir.path().join("attempt.db"))
        .create_if_missing(true)
        .foreign_keys(true);
    let mut conn = SqliteConnection::connect_with(&options).await.unwrap();
    sqlx::migrate!("./migrations").run(&mut conn).await.unwrap();
    conn.execute("INSERT INTO sources(name) VALUES ('demo')")
        .await
        .unwrap();
    let skipped = conn
        .execute("UPDATE sources SET last_position=1,contiguous_position=1 WHERE name='demo'")
        .await
        .unwrap_err();
    assert!(skipped.to_string().contains("source cursor"));
    conn.execute("BEGIN").await.unwrap();
    conn.execute(
        "INSERT INTO receipts(source,event_id,position,text) VALUES ('demo','e1',1,'not triaged')",
    )
    .await
    .unwrap();
    conn.execute("UPDATE sources SET last_position=1,contiguous_position=1 WHERE name='demo'")
        .await
        .unwrap();
    let missing = conn.execute("COMMIT").await.unwrap_err();
    assert!(
        missing
            .as_database_error()
            .unwrap()
            .is_foreign_key_violation()
    );
    conn.execute("ROLLBACK").await.unwrap();
    let state: (i64, i64) =
        sqlx::query_as("SELECT contiguous_position, (SELECT count(*) FROM receipts) FROM sources")
            .fetch_one(&mut conn)
            .await
            .unwrap();
    assert_eq!(state, (0, 0));
}
