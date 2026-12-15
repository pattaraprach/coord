//! Synthetic dispatch sequences through the same entry points used by the CLI.
use coord_intake::{Reply, capture, dispatch, resolve, review, tick, track, waits};
use serde_json::{Value, json};

struct Ledger {
    _dir: tempfile::TempDir,
    path: String,
}

fn read(reply: &Reply) -> Value {
    assert!(reply.succeeded(), "{}", reply.json());
    serde_json::from_str(reply.json()).expect("JSON reply")
}

impl Ledger {
    async fn new() -> Self {
        let dir = tempfile::tempdir().expect("temporary directory");
        let path = dir
            .path()
            .join("synthetic.db")
            .to_string_lossy()
            .into_owned();
        read(&capture(&path, include_str!("../../../fixtures/1-capture.json")).await);
        read(&resolve(&path, include_str!("../../../fixtures/1-resolve.json")).await);
        Self { _dir: dir, path }
    }

    async fn send(&self, now: i64, input: Value) -> Value {
        read(&dispatch(&self.path, now, &input.to_string()).await)
    }

    async fn deny(&self, now: i64, input: Value) {
        let reply = dispatch(&self.path, now, &input.to_string()).await;
        assert!(!reply.succeeded(), "unexpected success: {}", reply.json());
    }

    async fn status(&self, now: i64) -> Value {
        self.send(now, json!({"kind":"status"})).await
    }

    async fn record(&self, input: Value) {
        read(&track(&self.path, &input.to_string()).await);
    }

    async fn import(&self, id: &str) {
        let mut item: Value = serde_json::from_str(include_str!("../../../fixtures/wait.json"))
            .expect("work fixture");
        item["id"] = json!(id);
        item["subject"] = json!(id);
        item["note"] = json!("Measure the current flow");
        self.record(item).await;
        self.record(decision(id, "approve")).await;
    }

    async fn queue(&self, id: &str, mb: i64, host: Option<&str>) {
        self.import(id).await;
        self.record(confirm(id)).await;
        self.send(
            100,
            json!({"kind":"enqueue","id":id,"memory_mb":mb,"cpu":20,"host":host}),
        )
        .await;
    }

    async fn reserve(&self) {
        self.queue("one", 1024, None).await;
        self.send(100, host(100, 1)).await;
        let value = self.send(100, claim("claim")).await;
        assert_eq!(value["assignment"]["attempt"], 1, "initial reservation");
    }
}

fn decision(id: &str, kind: &str) -> Value {
    json!({"actor":"owner","kind":kind,"id":id,"revision":1,"subject":id})
}

fn confirm(id: &str) -> Value {
    json!({"actor":"owner","kind":"confirm","id":id,"repo":"demo/design","prs":[]})
}

fn host(at: i64, slots: i64) -> Value {
    json!({"kind":"host","host":"test","observed_at":at,"slots":slots,"free_mb":1536,"cpu_idle":30})
}

fn claim(action: &str) -> Value {
    json!({"kind":"claim","worker":"w1","host":"test","action":action})
}

fn update(kind: &str, action: &str) -> Value {
    json!({"kind":kind,"action":action,"attempt":1,"generation":1,"worker":"w1"})
}

fn recovery(action: &str, outcome: &str) -> Value {
    json!({"kind":"reconcile","action":action,"attempt":1,"generation":1,"outcome":outcome,"text":"runtime inspected"})
}

fn result() -> Value {
    json!({"kind":"result","action":"result","attempt":1,"generation":1,"worker":"w1","sha256":"d".repeat(64),"environment":"test","text":"report submitted"})
}

#[tokio::test]
async fn explicit_no_dependencies_and_owner_approval_start_an_overdue_wait_before_any_queue() {
    let db = Ledger::new().await;
    db.import("benchmark").await;
    let view = read(&waits(&db.path, 99).await);
    assert_eq!(view["work"][0]["status"], "needs_links");
    assert_eq!(view["work"][0]["due"], false);
    db.record(confirm("benchmark")).await;
    let due = read(&tick(&db.path, 100).await);
    assert_eq!(due["opened"], json!(["benchmark"]));
    assert_eq!(due["due"][0]["status"], "eligible");
    read(&track(&db.path, include_str!("../../../fixtures/wait.json")).await);
    assert!(
        !track(&db.path, &confirm("board:42").to_string())
            .await
            .succeeded()
    );
}

#[test]
fn concurrent_claims_finish_even_on_a_single_thread_executor() {
    let (done, finished) = std::sync::mpsc::channel();
    let task = std::thread::spawn(move || {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(race());
        done.send(()).unwrap();
    });
    finished
        .recv_timeout(std::time::Duration::from_secs(20))
        .expect("file lock must not block the runtime that holds it");
    task.join().unwrap();
}

async fn race() {
    let db = Ledger::new().await;
    db.queue("large", 1025, None).await;
    db.queue("pinned", 100, Some("other")).await;
    db.queue("revoked", 100, None).await;
    db.record(decision("revoked", "revoke")).await;
    db.queue("first", 1024, None).await;
    db.queue("last", 100, None).await;
    db.send(100, host(100, 2)).await;
    let mut targeted = claim("target");
    targeted["id"] = json!("last");
    assert_eq!(
        db.send(100, targeted).await["assignment"],
        Value::Null,
        "a targeted claim must respect order"
    );
    let mut second = claim("second");
    second["worker"] = json!("w2");
    let (a, b) = tokio::join!(db.send(100, claim("first")), db.send(100, second));
    let (hit, miss) = if a["assignment"].is_null() {
        (b, a)
    } else {
        (a, b)
    };
    assert_eq!(hit["assignment"]["id"], "first", "oldest eligible job wins");
    assert_eq!(hit["assignment"]["memory_mb"], 1024, "memory pinned");
    assert_eq!(hit["assignment"]["cpu"], 20, "CPU pinned");
    assert!(miss["assignment"].is_null(), "second claim must fail");
    let view = db.status(100).await;
    assert_eq!(view["hosts"][0]["reserved"], 1, "one reservation");
    assert_eq!(view["hosts"][0]["reserved_mb"], 1024, "reserved memory");
}

#[tokio::test]
async fn invalid_stale_or_overloaded_hosts_cannot_grant_or_acknowledge() {
    let db = Ledger::new().await;
    db.queue("one", 1024, None).await;
    assert!(db.send(100, claim("no-host")).await["assignment"].is_null());
    db.deny(100, host(101, 1)).await;
    db.send(100, host(100, 1)).await;
    db.deny(100, host(99, 1)).await;
    db.deny(100, host(100, 2)).await;
    assert_eq!(db.status(220).await["hosts"][0]["fresh"], false);
    assert!(db.send(220, claim("stale")).await["assignment"].is_null());
    let mut busy = host(220, 1);
    busy["cpu_idle"] = json!(29);
    db.send(220, busy).await;
    assert!(db.send(220, claim("busy")).await["assignment"].is_null());
    db.send(221, host(221, 1)).await;
    assert_eq!(
        db.send(222, claim("reserve")).await["assignment"]["id"],
        "one"
    );
    db.send(223, host(223, 0)).await;
    db.deny(223, update("ack", "ack")).await;
    db.deny(223, claim("reserve")).await;
    assert_eq!(db.status(223).await["hosts"][0]["reserved"], 1);
}

#[tokio::test]
async fn expired_pickup_holds_capacity_until_absence_and_generation_fences_late_writes() {
    let db = Ledger::new().await;
    db.reserve().await;
    assert_eq!(db.send(101, claim("claim")).await["replayed"], true);
    db.deny(101, update("ack", "claim")).await;
    db.deny(220, claim("claim")).await;
    db.deny(220, update("ack", "ack")).await;
    let view = db.status(220).await;
    assert_eq!(view["queue"][0]["state"], "held");
    assert_eq!(view["queue"][0]["due"], true);
    db.send(220, host(220, 1)).await;
    db.send(220, recovery("inspect", "unknown")).await;
    assert!(db.send(220, claim("blocked")).await["assignment"].is_null());
    assert_eq!(db.status(220).await["hosts"][0]["reserved"], 1);
    db.send(221, recovery("clear", "absent")).await;
    let next = db.send(222, claim("retry")).await;
    assert_eq!(next["assignment"]["generation"], 2);
    assert_eq!(next["assignment"]["attempt"], 2);
    db.deny(222, recovery("late", "absent")).await;
    let mut stale = update("ack", "old");
    stale["attempt"] = json!(2);
    db.deny(222, stale).await;
    db.deny(222, result()).await;
    assert_eq!(db.status(222).await["hosts"][0]["reserved"], 1);
}

#[tokio::test]
async fn result_submission_needs_current_authority_and_independent_proof() {
    let db = Ledger::new().await;
    db.reserve().await;
    db.deny(100, result()).await;
    let mut wrong = update("ack", "ack");
    wrong["worker"] = json!("other");
    db.deny(101, wrong).await;
    let ack = db.send(101, update("ack", "ack")).await;
    assert_eq!(ack["deadline"], 1001);
    db.deny(102, claim("claim")).await;
    let mut progress = update("progress", "milestone");
    progress["text"] = json!("baseline measured");
    let original = db.send(500, progress.clone()).await;
    assert_eq!(original["deadline"], 1400);
    assert_eq!(db.send(501, progress.clone()).await, original);
    progress["text"] = json!("unrelated text");
    db.deny(502, progress.clone()).await;
    progress["text"] = json!("Baseline  MEASURED");
    progress["action"] = json!("duplicate");
    db.deny(503, progress).await;
    let mut invalid = result();
    invalid["sha256"] = json!("not-a-hash");
    db.deny(504, invalid).await;
    let submitted = db.send(505, result()).await;
    assert_eq!(submitted["state"], "result");
    assert_eq!(db.send(506, result()).await, submitted);
    db.deny(507, recovery("undo", "absent")).await;
    let mut changed = result();
    changed["action"] = json!("overwrite");
    changed["text"] = json!("changed result");
    db.deny(508, changed).await;
    let before = read(&tick(&db.path, 1404).await);
    assert_eq!(before["due"], json!([]));
    let overdue = read(&tick(&db.path, 1405).await);
    assert_eq!(overdue["due"][0]["next_actor"], "owner");
    assert_eq!(overdue["due"][0]["check_at"], 1405);
    let view = db.status(1404).await;
    assert_eq!(view["hosts"][0]["reserved"], 0);
    assert_eq!(view["queue"][0]["sha256"], "d".repeat(64));
    assert_eq!(view["queue"][0]["environment"], "test");
    assert_eq!(view["queue"][0]["due"], false);
    assert_eq!(db.status(1405).await["queue"][0]["due"], true);
    let accept = json!({"kind":"accept","actor":"owner","request":1,"revision":1,
        "deliverable":"Approved implementation","criteria":[],"sha256":"d".repeat(64),"environment":"test",
        "submission":{"attempt":1,"generation":1}});
    for (field, value) in [
        ("sha256", json!("e".repeat(64))),
        ("environment", json!("production")),
        ("deliverable", json!("Three mockups")),
        ("submission", json!({"attempt":1,"generation":2})),
    ] {
        let mut mismatch = accept.clone();
        mismatch[field] = value;
        assert!(!review(&db.path, &mismatch.to_string()).await.succeeded());
    }
    read(&review(&db.path, &accept.to_string()).await);
    let checked = db.status(1500).await;
    assert_eq!(checked["queue"][0]["state"], "satisfied");
    assert_eq!(checked["queue"][0]["due"], false);
}

#[tokio::test]
async fn only_the_bound_worker_can_decline_before_pickup() {
    let db = Ledger::new().await;
    db.reserve().await;
    let mut decline = update("decline", "refusal");
    decline["text"] = json!("no local capacity");
    decline["worker"] = json!("foreign");
    db.deny(100, decline.clone()).await;
    decline["worker"] = json!("w1");
    let refusal = db.send(101, decline.clone()).await;
    assert_eq!(refusal["state"], "absent");
    assert_eq!(db.status(101).await["hosts"][0]["reserved"], 0);
    db.send(102, claim("retry")).await;
    let mut ack = update("ack", "second");
    ack["attempt"] = json!(2);
    ack["generation"] = json!(2);
    db.send(103, ack).await;
    decline["attempt"] = json!(2);
    decline["generation"] = json!(2);
    decline["action"] = json!("late");
    db.deny(104, decline).await;
    assert_eq!(db.status(104).await["hosts"][0]["reserved"], 1);
}

#[tokio::test]
async fn revocation_and_expired_progress_do_not_free_an_uncertain_reservation() {
    for now in [101, 1000] {
        let db = Ledger::new().await;
        db.reserve().await;
        db.send(100, update("ack", "ack")).await;
        if now == 101 {
            db.record(decision("one", "revoke")).await;
        }
        db.deny(now, result()).await;
        let mut progress = update("progress", "progress");
        progress["text"] = json!("finished work");
        db.deny(now, progress).await;
        let view = db.status(now).await;
        assert_eq!(view["queue"][0]["state"], "held");
        assert_eq!(view["hosts"][0]["reserved"], 1);
        db.send(now, recovery("inspect", "running")).await;
        db.deny(now, result()).await;
        assert_eq!(db.status(now).await["hosts"][0]["reserved"], 1);
    }
}

#[tokio::test]
async fn restored_copy_is_fenced_until_every_live_attempt_has_a_known_outcome() {
    let db = Ledger::new().await;
    db.reserve().await;
    db.send(101, update("ack", "ack")).await;
    db.send(102, json!({"kind":"freeze"})).await;
    let frozen = db.status(102).await;
    assert_eq!(frozen["paused"], true);
    assert_eq!(frozen["hosts"][0]["slots"], 0);
    assert_eq!(frozen["queue"][0]["state"], "held");
    db.deny(103, update("ack", "ack")).await;
    db.deny(103, result()).await;
    db.deny(103, json!({"kind":"resume"})).await;
    db.send(103, host(103, 1)).await;
    db.send(104, recovery("reconcile", "absent")).await;
    assert!(db.send(104, claim("blocked")).await["assignment"].is_null());
    db.send(105, json!({"kind":"resume"})).await;
    assert_eq!(db.status(105).await["paused"], false);
    assert_eq!(
        db.send(105, claim("blocked")).await["assignment"]["generation"],
        2
    );
    db.deny(104, host(104, 1)).await;
}

#[tokio::test]
async fn scope_amendment_fences_a_live_attempt_and_holds_its_budget() {
    let db = Ledger::new().await;
    db.reserve().await;
    db.send(101, update("ack", "ack")).await;
    read(&capture(&db.path, include_str!("../../../fixtures/2-capture.json")).await);
    read(&resolve(&db.path, include_str!("../../../fixtures/2-resolve.json")).await);
    read(&capture(&db.path, include_str!("../../../fixtures/3-capture.json")).await);
    read(&resolve(&db.path, include_str!("../../../fixtures/3-resolve.json")).await);
    db.deny(102, result()).await;
    db.deny(102, update("ack", "ack")).await;
    let view = db.status(102).await;
    assert_eq!(view["hosts"][0]["reserved"], 1);
    assert_eq!(view["queue"][0]["state"], "held");
    assert_eq!(view["queue"][0]["eligibility"], "scope_changed");
    assert_eq!(view["queue"][0]["revision"], 1);
    db.send(103, recovery("clear", "absent")).await;
    assert!(db.send(104, claim("retry")).await["assignment"].is_null());
}

#[tokio::test]
async fn a_lost_completion_can_be_recovered_only_with_owner_observed_evidence() {
    let db = Ledger::new().await;
    db.reserve().await;
    db.send(101, update("ack", "ack")).await;
    db.deny(1001, result()).await;
    let mut report = recovery("observed", "finished");
    db.deny(1002, report.clone()).await;
    report["sha256"] = json!("b".repeat(64));
    report["environment"] = json!("bench");
    let receipt = db.send(1003, report.clone()).await;
    assert_eq!(db.send(1004, report).await, receipt);
    let view = db.status(1903).await;
    assert_eq!(view["hosts"][0]["reserved"], 0);
    assert_eq!(view["queue"][0]["state"], "result");
    assert_eq!(view["queue"][0]["due"], true);
    assert_eq!(view["queue"][0]["note"], "Measure the current flow");
}

#[cfg(debug_assertions)]
#[tokio::test]
async fn crash_at_claim_commit_preserves_exactly_one_reservation_and_action_receipt() {
    const NAME: &str = "crash_at_claim_commit_preserves_exactly_one_reservation_and_action_receipt";
    if std::env::var("COORD_DISPATCH_TEST_CHILD").is_ok_and(|value| value == NAME) {
        let reply = dispatch("synthetic.db", 101, &claim("once").to_string()).await;
        assert!(
            reply.succeeded(),
            "claim failed before crash hook: {}",
            reply.json()
        );
        return;
    }
    for (point, reserved) in [("before_dispatch_commit", 0), ("after_dispatch_commit", 1)] {
        let db = Ledger::new().await;
        db.queue("one", 1024, None).await;
        db.send(100, host(100, 1)).await;
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", NAME])
            .current_dir(std::path::Path::new(&db.path).parent().unwrap())
            .env("COORD_DISPATCH_TEST_CHILD", NAME)
            .env("COORD_CRASH", point)
            .output()
            .unwrap();
        assert_eq!(
            output.status.code(),
            Some(86),
            "crash hook {point} did not fire"
        );
        assert_eq!(db.status(102).await["hosts"][0]["reserved"], reserved);
        let retry = db.send(102, claim("once")).await;
        assert_eq!(retry["replayed"], reserved == 1);
        assert_eq!(retry["assignment"]["attempt"], 1);
        assert_eq!(retry["assignment"]["generation"], 1);
        assert_eq!(db.status(102).await["hosts"][0]["reserved"], 1);
    }
}

#[tokio::test]
async fn gateway_binding_rejects_another_host_and_expired_replays_cannot_renew() {
    let db = Ledger::new().await;
    db.reserve().await;
    let mut ack = update("ack", "start");
    ack["host"] = json!("another");
    db.deny(101, ack.clone()).await;
    ack["host"] = json!("test");
    db.send(102, ack.clone()).await;
    let mut progress = update("progress", "measured");
    progress["text"] = json!("comparison measured");
    progress["host"] = json!("another");
    db.deny(103, progress.clone()).await;
    progress["host"] = json!("test");
    db.send(104, progress.clone()).await;
    let mut other = result();
    other["host"] = json!("another");
    db.deny(105, other).await;
    db.deny(1004, ack).await;
    db.deny(1004, progress).await;
    let view = db.status(1004).await;
    assert_eq!(view["queue"][0]["state"], "held");
    assert_eq!(view["queue"][0]["deadline"], 1004);
    assert_eq!(view["hosts"][0]["reserved"], 1);
}

#[tokio::test]
async fn a_worker_gets_the_oldest_job_it_can_run_in_one_claim() {
    let db = Ledger::new().await;
    for id in ["elsewhere", "old", "new"] {
        db.queue(id, 128, None).await;
    }
    db.send(100, host(100, 1)).await;
    let mut list = claim("capable");
    list["supported"] = json!([]);
    db.deny(100, list.clone()).await;
    list["supported"] = json!(["new", "old"]);
    let result = db.send(100, list).await;
    assert_eq!(result["assignment"]["id"], "old");
    assert_eq!(db.status(100).await["queue"][0]["state"], "queued");
}
