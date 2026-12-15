use super::{cli, fixture, inbox, rejected, run};
use serde_json::{Value, json};

fn accept(id: i64, name: &str, digit: &str) -> Value {
    json!({"kind":"accept","actor":"owner","request":id,"revision":1,"deliverable":name,
            "sha256":digit.repeat(64),"environment":"mac-test","criteria":[]})
}

#[test]
fn the_final_measurement_is_required_and_revoking_a_waiver_reopens_it() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("proof.db");
    fixture(db, 1, "capture");
    fixture(db, 1, "resolve");
    for (name, key) in [
        ("Three mockups", "a"),
        ("Comparison", "b"),
        ("Baseline benchmark", "c"),
        ("Approved implementation", "d"),
    ] {
        run(db, "review", &accept(1, name, key));
    }
    let request = &inbox(db)["requests"][0];
    assert_eq!(request["status"], "open");
    assert_eq!(request["missing"], json!(["Follow-up benchmark"]));
    let mut waiver = json!({"kind":"waive","actor":"owner","request":1,"revision":1,
        "deliverable":"Follow-up benchmark","reason":"Fixture temporarily unavailable"});
    run(db, "review", &waiver);
    assert_eq!(inbox(db)["requests"][0]["status"], "fulfilled");
    let revoke = json!({"kind":"withdraw","actor":"owner","request":1,"revision":1,
        "deliverable":"Follow-up benchmark"});
    run(db, "review", &revoke);
    assert_eq!(inbox(db)["requests"][0]["status"], "open");
    rejected(&cli(db, &["review"], &waiver, None));
    waiver["actor"] = json!("worker");
    rejected(&cli(db, &["review"], &waiver, None));
    let proof = accept(1, "Follow-up benchmark", "e");
    run(db, "review", &proof);
    run(db, "review", &proof);
    let snapshot = inbox(db);
    let request = &snapshot["requests"][0];
    assert_eq!(request["status"], "fulfilled");
    assert_eq!(request["deliverables"][4]["waiver"]["withdrawn"], true);
    assert_eq!(
        request["deliverables"][4]["evidence"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    assert_eq!(run(db, "inbox", &Value::Null), snapshot);
    for n in [2, 3] {
        fixture(db, n, "capture");
        fixture(db, n, "resolve");
    }
    rejected(&cli(db, &["review"], &proof, None));
    let mut stale = accept(1, "Comparison", "f");
    stale["revision"] = json!(2);
    rejected(&cli(db, &["review"], &stale, None));
    let new_view = inbox(db);
    assert_eq!(new_view["requests"][0]["status"], "open");
    assert_eq!(
        new_view["requests"][0]["revisions"][0]["deliverables"][4]["has_evidence"],
        true
    );
}

#[test]
fn shared_evidence_requires_matching_facts_and_cancelling_one_request_keeps_the_other() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("shared.db");
    for n in [1, 2] {
        run(db, "capture", &super::event(n));
        run(
            db,
            "resolve",
            &json!({"actor":"owner","receipt":n,"expected_version":0,
          "change_id":format!("start-{n}"),"parts":[{"kind":"new","title":"Compare","passage":format!("Work {n}"),
          "deliverables":["Baseline","Report"]}]}),
        );
    }
    run(db, "review", &accept(1, "Baseline", "a"));
    assert_eq!(inbox(db)["requests"][1]["has_evidence"], false);
    let mut incompatible = accept(2, "Baseline", "a");
    incompatible["environment"] = json!("different");
    rejected(&cli(db, &["review"], &incompatible, None));
    let mut forged = accept(2, "Baseline", "a");
    forged["actor"] = json!("worker");
    rejected(&cli(db, &["review"], &forged, None));
    run(db, "review", &accept(2, "Baseline", "a"));
    run(
        db,
        "review",
        &json!({"kind":"cancel","actor":"owner","request":1,"revision":1,"reason":"superseded"}),
    );
    rejected(&cli(db, &["review"], &accept(1, "Report", "b"), None));
    let view = inbox(db);
    assert_eq!(view["requests"][0]["status"], "cancelled");
    assert_eq!(view["requests"][0]["missing"], json!(["Report"]));
    assert_eq!(view["requests"][1]["status"], "open");
    assert_eq!(view["requests"][1]["missing"], json!(["Report"]));
    run(db, "review", &accept(2, "Report", "b"));
    assert_eq!(inbox(db)["requests"][1]["status"], "fulfilled");
}

#[test]
fn a_linked_unanswered_phrase_blocks_fulfillment_until_resolved() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("pending.db");
    run(
        db,
        "capture",
        &json!({"source":"fixture","id":"p","position":1,"text":"Benchmark. And that other thing."}),
    );
    run(
        db,
        "resolve",
        &json!({"actor":"owner","receipt":1,"expected_version":0,"change_id":"initial","parts":[
            {"kind":"new","title":"Measurement","passage":"Benchmark.","deliverables":["Baseline"]},
            {"kind":"pending","passage":"And that other thing."}
        ]}),
    );
    run(db, "review", &accept(1, "Baseline", "f"));
    let snapshot = inbox(db);
    assert_eq!(snapshot["requests"][0]["status"], "needs_clarification");
    assert_eq!(snapshot["requests"][0]["next_actor"], "owner");
    run(
        db,
        "resolve",
        &json!({"actor":"owner","receipt":1,"expected_version":1,"change_id":"clarified","parts":[
            {"kind":"no_work","passage":"And that other thing.","reason":"Duplicate phrase"}
        ]}),
    );
    assert_eq!(inbox(db)["requests"][0]["status"], "fulfilled");
}
