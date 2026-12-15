use super::{cli, fixture, inbox, rejected, run, success};
use serde_json::{Value, json};
use std::path::Path;

fn import(db: &Path) -> Value {
    fixture(db, 1, "capture");
    fixture(db, 1, "resolve");
    let row: Value = serde_json::from_str(include_str!("../../fixtures/wait.json"))
        .expect("well-formed wait fixture");
    run(db, "track", &row);
    row
}

fn confirm() -> Value {
    json!({"kind":"confirm","actor":"owner","id":"board:42","repo":"demo/design","prs":[11,12,13]})
}

fn decide(kind: &str) -> Value {
    json!({"kind":kind,"actor":"owner","id":"board:42","revision":1,"subject":"preview-b:v2"})
}

fn fact(pr: i64, state: &str, seq: i64) -> Value {
    json!({"kind":"observe","actor":"source","repo":"demo/design","pr":pr,"state":state,"seq":seq})
}

fn at(db: &Path, now: &str) -> Value {
    success(&cli(db, &["waits", now], &Value::Null, None))["work"][0].clone()
}

#[test]
fn notes_and_deadlines_cannot_authorize_work() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("wait.db");
    let row = import(db);
    run(db, "track", &row);
    assert_eq!(at(db, "99")["due"], false);
    assert_eq!(at(db, "100")["due"], true);
    for pr in [11, 12, 13] {
        run(db, "track", &fact(pr, "merged", 1));
    }
    let item = &inbox(db)["work"][0];
    assert_eq!(item["candidates"], json!([11, 12, 13]));
    assert_eq!(item["status"], "needs_links");
    assert_eq!(item["next_actor"], "owner");
    let mut partial = confirm();
    partial["prs"] = json!([11, 12]);
    rejected(&cli(db, &["track"], &partial, None));
    run(db, "track", &confirm());
    assert_eq!(at(db, "200")["status"], "needs_approval");
    run(db, "track", &decide("approve"));
    let snapshot = inbox(db);
    assert_eq!(snapshot["work"][0]["status"], "eligible");
    assert_eq!(snapshot["requests"][0]["status"], "open");
    assert_eq!(
        snapshot["requests"][0]["deliverables"][4]["has_evidence"],
        false
    );
    run(db, "track", &decide("revoke"));
    rejected(&cli(db, &["track"], &decide("approve"), None));
    assert_eq!(at(db, "200")["status"], "revoked");
}

#[test]
fn a_closed_pr_is_a_decision_and_concurrent_final_facts_release_one_item() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("wait.db");
    import(db);
    run(db, "track", &confirm());
    run(db, "track", &decide("approve"));
    for pr in [11, 12] {
        run(db, "track", &fact(pr, "merged", 1));
    }
    assert_eq!(at(db, "101")["status"], "waiting");
    run(db, "track", &fact(13, "closed", 2));
    assert_eq!(at(db, "101")["status"], "needs_decision");
    assert_eq!(at(db, "101")["next_actor"], "owner");
    rejected(&cli(db, &["track"], &fact(13, "merged", 1), None));
    rejected(&cli(db, &["track"], &fact(13, "merged", 2), None));
    assert_eq!(at(db, "101")["status"], "needs_decision");
    let final_fact = fact(13, "merged", 3);
    std::thread::scope(|s| {
        let a = s.spawn(|| run(db, "track", &final_fact));
        let b = s.spawn(|| run(db, "track", &final_fact));
        let replies = [a.join().unwrap(), b.join().unwrap()];
        assert_eq!(
            replies
                .iter()
                .filter(|r| r["released"] == json!(["board:42"]))
                .count(),
            1
        );
    });
    assert_eq!(run(db, "track", &final_fact)["released"], json!([]));
    assert_eq!(inbox(db)["work"].as_array().unwrap().len(), 1);
    assert_eq!(at(db, "110")["status"], "eligible");
    for n in [2, 3] {
        fixture(db, n, "capture");
        fixture(db, n, "resolve");
    }
    assert_eq!(at(db, "110")["status"], "scope_changed");
}

#[test]
fn authority_scope_and_source_identity_are_checked() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("wait.db");
    let mut row = import(db);
    row["note"] = json!("changed");
    let mut bad_actor = decide("approve");
    bad_actor["actor"] = json!("worker");
    let mut changed = decide("approve");
    changed["subject"] = json!("preview-b:v3");
    let mut wrong_repo = confirm();
    wrong_repo["repo"] = json!("other/project");
    let mut fake = fact(11, "merged", 1);
    fake["actor"] = json!("worker");
    for value in [row, bad_actor, changed, wrong_repo, fake] {
        rejected(&cli(db, &["track"], &value, None));
    }
    assert_eq!(at(db, "100")["status"], "needs_links");
    run(db, "track", &confirm());
    assert_eq!(at(db, "100")["status"], "waiting");
}

#[test]
#[cfg(debug_assertions)]
fn crash_during_final_observation_cannot_split_the_release() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("wait.db");
    import(db);
    run(db, "track", &confirm());
    run(db, "track", &decide("approve"));
    for pr in [11, 12] {
        run(db, "track", &fact(pr, "merged", 1));
    }
    let input = fact(13, "merged", 1);
    assert_eq!(
        cli(db, &["track"], &input, Some("before_track_commit"))
            .status
            .code(),
        Some(86)
    );
    assert_eq!(at(db, "200")["status"], "waiting");
    assert_eq!(
        cli(db, &["track"], &input, Some("after_track_commit"))
            .status
            .code(),
        Some(86)
    );
    assert_eq!(run(db, "track", &input)["released"], json!([]));
    assert_eq!(at(db, "200")["status"], "eligible");
}

#[test]
fn cancelling_an_eligible_request_stops_work_and_preserves_the_history() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("cancel.db");
    import(db);
    run(db, "track", &confirm());
    run(db, "track", &decide("approve"));
    for n in [11, 12, 13] {
        run(db, "track", &fact(n, "merged", 1));
    }
    assert_eq!(at(db, "101")["status"], "eligible");
    let cancel =
        json!({"kind":"cancel","actor":"owner","request":1,"revision":1,"reason":"superseded"});
    run(db, "review", &cancel);
    run(db, "review", &cancel);
    let item = at(db, "101");
    assert_eq!(item["status"], "cancelled");
    assert_eq!(item["due"], false);
    assert_eq!(item["approval"], "approved");
    assert_eq!(item["links"].as_array().unwrap().len(), 3);
    rejected(&cli(db, &["track"], &decide("approve"), None));
    fixture(db, 2, "capture");
    fixture(db, 2, "resolve");
    fixture(db, 3, "capture");
    let amendment: Value =
        serde_json::from_str(include_str!("../../fixtures/3-resolve.json")).unwrap();
    rejected(&cli(db, &["resolve"], &amendment, None));
    let view = inbox(db);
    assert_eq!(view["requests"].as_array().unwrap().len(), 1);
    assert_eq!(view["receipts"][2]["is_pending"], true);
}

#[test]
fn any_of_the_five_prerequisites_can_arrive_last_and_release_once() {
    let dir = tempfile::tempdir().unwrap();
    let operations = [
        confirm(),
        decide("approve"),
        fact(11, "merged", 1),
        fact(12, "merged", 1),
        fact(13, "merged", 1),
    ];
    for last in 0..operations.len() {
        let db = &dir.path().join(format!("last-{last}.db"));
        import(db);
        for (index, input) in operations.iter().enumerate() {
            if index != last {
                assert_eq!(run(db, "track", input)["released"], json!([]));
            }
        }
        let final_input = &operations[last];
        assert_eq!(
            run(db, "track", final_input)["released"],
            json!(["board:42"])
        );
        assert_eq!(run(db, "track", final_input)["released"], json!([]));
    }
}
