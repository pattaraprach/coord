//! Process-level recovery checks over a private `SQLite` file.
use serde_json::{Value, json};
use std::path::Path;
use std::process::{Command, Output, Stdio};

fn event(n: u32) -> Value {
    json!({"source":"demo", "id":format!("e{n}"), "position":n, "text":format!("Work {n}")})
}

fn cli(db: &Path, args: &[&str], input: &Value, fault: Option<&str>) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_coord"));
    cmd.arg(db)
        .args(args)
        .env_remove("COORD_CRASH")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(name) = fault {
        cmd.env("COORD_CRASH", name);
    }
    let mut child = cmd.spawn().expect("start coord");
    if !input.is_null() {
        let stdin = child.stdin.take().expect("piped input");
        serde_json::to_writer(stdin, input).expect("write CLI command");
    }
    child.wait_with_output().expect("wait for coord")
}

fn success(result: &Output) -> Value {
    assert!(
        result.status.success(),
        "command failed: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    serde_json::from_slice(&result.stdout).expect("JSON response")
}

fn rejected(result: &Output) {
    assert!(!result.status.success(), "unexpected success: {result:?}");
    let message = if result.stdout.is_empty() {
        &result.stderr
    } else {
        &result.stdout
    };
    let body: Value = serde_json::from_slice(message).expect("structured refusal");
    assert!(body.get("error").is_some(), "{body}");
    assert_ne!(body["acknowledged"], true, "failure acknowledged: {body}");
}

fn run(db: &Path, verb: &str, input: &Value) -> Value {
    success(&cli(db, &[verb], input, None))
}

fn inbox(db: &Path) -> Value {
    run(db, "inbox", &Value::Null)
}

fn fixture(db: &Path, n: u8, verb: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join(format!("fixtures/{n}-{verb}.json"));
    let input =
        serde_json::from_slice(&std::fs::read(path).expect("load fixture")).expect("valid fixture");
    run(db, verb, &input)
}

#[test]
#[cfg(debug_assertions)]
fn capture_survives_lost_ack_but_never_exposes_uncommitted_ingress() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("capture.db");
    let input = event(1);
    for point in ["before_commit", "after_commit"] {
        let interrupted = cli(db, &["capture"], &input, Some(point));
        assert_eq!(interrupted.status.code(), Some(86));
        assert_eq!(interrupted.stdout.len(), 0);
        let view = inbox(db);
        let count = usize::from(point == "after_commit");
        assert_eq!(view["receipts"].as_array().unwrap().len(), count);
        assert_eq!(view["requests"], json!([]));
    }
    for _ in 0..2 {
        assert_eq!(run(db, "capture", &input)["receipt"], 1);
    }
    let fresh = inbox(db);
    assert_eq!(fresh["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(fresh["requests"], json!([]));
}

#[test]
fn partial_dispositions_and_unauthorized_changes_leave_the_message_pending() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("pending.db");
    run(db, "capture", &event(1));
    let before = inbox(db);
    for (actor, passage) in [("worker", "Work 1"), ("source", "Work 1")] {
        let proposal = json!({"receipt":1,"actor":actor,"change_id":"c1","expected_version":0,
            "parts":[{"kind":"no_work","passage":passage,"reason":"test refusal"}]});
        rejected(&cli(db, &["resolve"], &proposal, None));
        assert_eq!(inbox(db), before);
    }
    let partial = json!({"receipt":1,"actor":"owner","change_id":"p","expected_version":0,"parts":[{"kind":"pending","passage":"Work"},{"kind":"no_work","passage":"1","reason":"test"}]});
    run(db, "resolve", &partial);
    assert_eq!(inbox(db)["receipts"][0]["pending"], json!(["Work"]));
}
#[test]
fn duplicate_and_out_of_order_capture_recover_the_source_cursor() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("gaps.db");
    run(db, "capture", &event(1));
    let third = run(db, "capture", &event(3));
    assert_eq!(run(db, "capture", &event(3))["receipt"], third["receipt"]);
    let gap = inbox(db);
    assert_eq!(gap["sources"][0]["contiguous_position"], 1);
    assert_eq!(gap["receipts"].as_array().unwrap().len(), 2);
    run(db, "capture", &event(2));
    let caught_up = inbox(db);
    assert_eq!(caught_up["sources"][0]["contiguous_position"], 3);
    assert_eq!(caught_up["receipts"].as_array().unwrap().len(), 3);
}

#[test]
fn concurrent_amendments_cannot_overwrite_one_another() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("race.db");
    fixture(db, 1, "capture");
    fixture(db, 1, "resolve");
    for n in [2, 3] {
        run(db, "capture", &event(n));
    }
    let barrier = std::sync::Barrier::new(2);
    let race = |n| {
        let input = json!({"actor":"owner","receipt":n,"expected_version":0,"change_id":format!("amend{n}"),
          "parts":[{"kind":"amend","request":1,"base_revision":1,"passage":format!("Work {n}"),
          "deliverables":["Three mockups","Comparison","Baseline benchmark","Approved implementation","Follow-up benchmark",format!("Work {n}")]}]});
        barrier.wait();
        cli(db, &["resolve"], &input, None)
    };
    let (first, second) = std::thread::scope(|scope| {
        let a = scope.spawn(|| race(2));
        let b = race(3);
        (a.join().unwrap(), b)
    });
    assert_ne!(
        first.status.success(),
        second.status.success(),
        "{first:?} {second:?}"
    );
    let (loser, success_n) = if first.status.success() {
        (second, 2)
    } else {
        (first, 3)
    };
    rejected(&loser);
    let state = inbox(db);
    assert_eq!(state["requests"].as_array().unwrap().len(), 1);
    let req = &state["requests"][0];
    assert_eq!(req["revision"], 2);
    assert!(req.to_string().contains(&format!("Work {success_n}")));
    assert!(!req.to_string().contains(&format!("Work {}", 5 - success_n)));
}

#[test]
#[cfg(debug_assertions)]
fn mixed_message_is_atomic_and_late_retry_returns_the_original_outcome() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("mixed.db");
    for n in 1..=2 {
        fixture(db, n, "capture");
        fixture(db, n, "resolve");
    }
    fixture(db, 3, "capture");
    let before = inbox(db);
    let mut change: Value =
        serde_json::from_str(include_str!("../fixtures/3-resolve.json")).unwrap();
    let stopped = cli(db, &["resolve"], &change, Some("after_amend"));
    assert_eq!(stopped.status.code(), Some(86));
    assert_eq!(stopped.stdout.len(), 0);
    assert_eq!(inbox(db), before);
    let reply = run(db, "resolve", &change);
    fixture(db, 4, "capture");
    fixture(db, 4, "resolve");
    let latest = inbox(db);
    assert_eq!(latest["requests"].as_array().unwrap().len(), 2);
    assert_eq!(latest["requests"][0]["revision"], 3);
    assert_eq!(latest["requests"][1]["revision"], 1);
    assert_eq!(
        latest["receipts"][3]["pending"],
        json!(["and check that other thing."])
    );
    let third = success(&cli(db, &["inspect", "3"], &Value::Null, None));
    assert_eq!(third["requests"].as_array().unwrap().len(), 2);
    assert_eq!(run(db, "resolve", &change), reply);
    change["parts"][1]["title"] = json!("changed");
    rejected(&cli(db, &["resolve"], &change, None));
    assert_eq!(inbox(db), latest);
}
#[test]
fn same_words_are_distinct_but_changed_identity_is_quarantined() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("identity.db");
    let mut input = event(1);
    let original = run(db, "capture", &input);
    input["text"] = json!("A different request");
    rejected(&cli(db, &["capture"], &input, None));
    let state = inbox(db);
    assert_eq!(state["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(state["receipts"][0]["text"], "Work 1");
    assert_eq!(state["sources"][0]["contiguous_position"], 1);
    let mut copy = event(2);
    copy["text"] = json!("Work 1");
    assert_ne!(run(db, "capture", &copy)["receipt"], original["receipt"]);
    assert_eq!(inbox(db)["receipts"].as_array().unwrap().len(), 2);
}

#[test]
fn replaying_all_four_messages_after_restart_changes_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("full.db");
    let replay = || {
        for n in 1..=4 {
            fixture(db, n, "capture");
            fixture(db, n, "resolve");
        }
        inbox(db)
    };
    let first = replay();
    assert_eq!(first["sources"][0]["contiguous_position"], 4);
    assert_eq!(first["receipts"].as_array().unwrap().len(), 4);
    assert_eq!(first["requests"].as_array().unwrap().len(), 2);
    assert_eq!(first["requests"][0]["revision"], 3);
    assert_eq!(replay(), first);
}

#[test]
fn repeated_wording_can_be_resolved_in_two_passes() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("repeat.db");
    let mut input = event(1);
    input["text"] = json!("ตรวจสอบ ตรวจสอบ");
    run(db, "capture", &input);
    let first = json!({"actor":"owner","receipt":1,"expected_version":0,"change_id":"a","parts":[
        {"kind":"new","title":"First","passage":"ตรวจสอบ","deliverables":["Preview"]},
        {"kind":"pending","passage":"ตรวจสอบ"}]});
    run(db, "resolve", &first);
    assert_eq!(inbox(db)["receipts"][0]["pending"], json!(["ตรวจสอบ"]));
    let second = json!({"actor":"owner","receipt":1,"expected_version":1,"change_id":"b","parts":[
        {"kind":"new","title":"Second","passage":"ตรวจสอบ","deliverables":["Benchmark"]}]});
    run(db, "resolve", &second);
    let view = inbox(db);
    assert_eq!(view["receipts"][0]["pending"], json!([]));
    assert_eq!(view["requests"].as_array().unwrap().len(), 2);
}

#[test]
fn amendment_keeps_earlier_criteria() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("criteria.db");
    for n in 1..=3 {
        fixture(db, n, "capture");
        fixture(db, n, "resolve");
    }
    fixture(db, 4, "capture");
    let mut change: Value =
        serde_json::from_str(include_str!("../fixtures/4-resolve.json")).unwrap();
    change["parts"][0]["criteria"] = json!({"Comparison":["Mobile"]});
    run(db, "resolve", &change);
    let view = inbox(db);
    let criteria = &view["requests"][0]["deliverables"][1]["criteria"];
    assert_eq!(criteria, &json!(["Keyboard access", "Mobile"]));
}

#[test]
fn duplicate_first_delivery_commits_one_receipt() {
    let dir = tempfile::tempdir().unwrap();
    let db = &dir.path().join("start.db");
    let gate = std::sync::Barrier::new(2);
    let write = || {
        gate.wait();
        run(db, "capture", &event(1))
    };
    let (a, b) = std::thread::scope(|s| {
        let first = s.spawn(write);
        (write(), first.join().unwrap())
    });
    assert_eq!(a["receipt"], b["receipt"]);
    let view = inbox(db);
    assert_eq!(view["receipts"].as_array().unwrap().len(), 1);
    assert_eq!(view["sources"][0]["contiguous_position"], 1);
}

#[path = "recovery/waits.rs"]
mod waits;

#[path = "recovery/fulfillment.rs"]
mod fulfillment;

#[path = "recovery/monitor.rs"]
mod monitor;

#[path = "recovery/suggestions.rs"]
mod suggestions;
