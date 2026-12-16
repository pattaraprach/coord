use super::{cli, fixture, inbox, rejected, run, success};
use serde_json::{Value, json};
use std::path::Path;

fn page() -> Value {
    json!({"source":"test/project","epoch":"history-1","after":0,"through":7,"observed_at":110,
        "activity_at":100,"state":"running","backlog":false,
        "messages":[{"seq":1,"text":"Compare the mockups"},{"seq":6,"text":"Measure again"}]})
}

fn tick(db: &Path, now: &str) -> Value {
    success(&cli(db, &["tick", now], &Value::Null, None))
}

#[test]
#[cfg(debug_assertions)]
fn page_and_cursor_survive_only_together() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("feed.db");
    let batch = page();
    assert_eq!(
        cli(db, &["sync"], &batch, Some("before_sync_commit"))
            .status
            .code(),
        Some(86)
    );
    assert_eq!(inbox(db)["receipts"], json!([]));
    assert_eq!(
        cli(db, &["sync"], &batch, Some("after_sync_commit"))
            .status
            .code(),
        Some(86)
    );
    rejected(&cli(db, &["sync"], &batch, None));
    let snapshot = inbox(db);
    assert_eq!(snapshot["receipts"].as_array().unwrap().len(), 2);
    assert_eq!(snapshot["receipts"][1]["pending"], json!(["Measure again"]));
    assert_eq!(snapshot["sources"][0]["contiguous_position"], 2);
    let saved = run(db, "status", &Value::Null);
    assert_eq!(saved["feeds"][0]["through"], 7);
    assert!(!saved.to_string().contains("mockups"));
}

#[test]
fn fail_closed_on_missing_or_rewritten_history() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("feed.db");
    run(db, "sync", &page());
    for (after, epoch) in [(8, "history-1"), (7, "history-2")] {
        let bad = json!({"source":"test/project","epoch":epoch,"after":after,"through":10,"observed_at":111,"activity_at":101,"state":"running","backlog":false,"messages":[{"seq":9,"text":"unexpected"}]});
        rejected(&cli(db, &["sync"], &bad, None));
    }
    run(
        db,
        "sync",
        &json!({"source":"test/project","state":"unavailable","observed_at":112}),
    );
    let status = run(db, "status", &Value::Null);
    assert_eq!(status["feeds"][0]["through"], 7);
    assert_eq!(status["feeds"][0]["state"], "unavailable");
    assert_eq!(inbox(db)["receipts"].as_array().unwrap().len(), 2);
}

#[test]
fn overdue_checks_survive_a_restart_and_clear_on_cancellation() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("due.db");
    fixture(db, 1, "capture");
    fixture(db, 1, "resolve");
    run(
        db,
        "track",
        &serde_json::from_str(include_str!("../../fixtures/wait.json")).unwrap(),
    );
    assert_eq!(tick(db, "99")["due"], json!([]));
    assert_eq!(tick(db, "100")["opened"], json!(["board:42"]));
    assert_eq!(tick(db, "101")["opened"], json!([]));
    let status = run(db, "status", &Value::Null);
    assert_eq!(status["pending"], 0);
    assert!(!status.to_string().contains("Waiting for #11"));
    assert_eq!(status["due"][0]["next_actor"], "owner");
    assert_eq!(status["due"][0]["status"], "needs_links");
    run(
        db,
        "review",
        &json!({"kind":"cancel","actor":"owner","request":1,"revision":1,"reason":"cancelled"}),
    );
    assert_eq!(tick(db, "102")["cleared"], json!(["board:42"]));
    assert_eq!(run(db, "status", &Value::Null)["due"], json!([]));
}

#[test]
fn malformed_second_message_rolls_back_the_entire_page() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("feed.db");
    let mut batch = page();
    batch["messages"][1]["text"] = json!(" ");
    rejected(&cli(db, &["sync"], &batch, None));
    let status = run(db, "status", &Value::Null);
    assert_eq!(status["pending"], 0);
    assert_eq!(status["feeds"], json!([]));
    assert_eq!(run(db, "sync", &page())["captured"], 2);
}

#[test]
fn owner_board_shows_captured_messages_separately_from_confirmed_work() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("owner.db");
    fixture(db, 1, "capture");
    fixture(db, 1, "resolve");
    run(
        db,
        "track",
        &serde_json::from_str(include_str!("../../fixtures/wait.json")).unwrap(),
    );
    run(db, "sync", &page());
    tick(db, "101");
    let board = run(db, "board", &Value::Null);
    assert_eq!(board["requests"].as_array().unwrap().len(), 1);
    assert_eq!(board["requests"][0]["title"], "Design and measure");
    assert_eq!(board["requests"][0]["missing"].as_array().unwrap().len(), 5);
    assert_eq!(board["work"][0]["due"], true);
    assert_eq!(board["messages"].as_array().unwrap().len(), 2);
    assert_eq!(board["messages"][0]["text"], "Measure again");
    assert_eq!(board["feeds"][0]["through"], 7);
    assert!(!board.to_string().contains("Waiting for #11"));
    assert!(
        !run(db, "status", &Value::Null)
            .to_string()
            .contains("Measure again")
    );
}

fn replay() -> Value {
    json!({"source":"test/project","epoch":"history-2","after":3,"through":4,
        "state":"running","observed_at":115,"messages":[{"seq":4,"text":"Measure again"}],
        "replay":{"epoch":"history-1","through":7,"position":2,
        "sha256":"7b61d29b1d83bd94150630ea34d8943571285f7fa26dc47d58f7efd0b2f92e05"}})
}

#[test]
fn only_an_exact_replay_can_change_history() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("feed.db");
    run(db, "sync", &page());
    let original = inbox(db);
    for (key, value) in [
        ("epoch", json!("obsolete")),
        ("through", json!(6)),
        ("position", json!(1)),
        ("sha256", json!("wrong")),
    ] {
        let mut bad = replay();
        bad["replay"][key] = value;
        rejected(&cli(db, &["sync"], &bad, None));
        assert_eq!(inbox(db), original);
    }
    let mut bad = replay();
    bad["messages"][0]["seq"] = json!(3);
    rejected(&cli(db, &["sync"], &bad, None));
    assert_eq!(run(db, "status", &Value::Null)["feeds"][0]["through"], 7);
    let saved = run(db, "sync", &replay());
    assert_eq!(saved["captured"], 1);
    assert_eq!(saved["feed"]["position"], 3);
    assert_eq!(saved["feed"]["through"], 4);
    rejected(&cli(db, &["sync"], &replay(), None));
    let snapshot = inbox(db);
    assert_eq!(snapshot["receipts"][0], original["receipts"][0]);
    assert_eq!(snapshot["receipts"][1], original["receipts"][1]);
    assert_eq!(snapshot["receipts"][2]["pending"], json!(["Measure again"]));
}

#[test]
#[cfg(debug_assertions)]
fn replay_checkpoint_and_suffix_survive_together() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("feed.db");
    run(db, "sync", &page());
    for (point, epoch, position) in [
        ("before_sync_commit", "history-1", 2),
        ("after_sync_commit", "history-2", 3),
    ] {
        assert_eq!(
            cli(db, &["sync"], &replay(), Some(point)).status.code(),
            Some(86)
        );
        let status = run(db, "status", &Value::Null);
        assert_eq!(status["feeds"][0]["epoch"], epoch);
        assert_eq!(inbox(db)["receipts"].as_array().unwrap().len(), position);
    }
}
