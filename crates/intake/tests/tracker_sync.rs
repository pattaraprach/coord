//! End-to-end tests for Rust-owned tracker sync state, freshness evaluation, and placement checks.
use serde_json::{Value, json};
use tempfile::tempdir;

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

async fn admin(path: &str, payload: Value) -> Value {
    let reply = coord_intake::administer(path, &payload.to_string()).await;
    assert!(reply.succeeded(), "{}", reply.json());
    parse(&reply)
}

#[tokio::test]
async fn tracker_sync_state_transitions_between_fresh_degraded_stale_and_recovered() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().unwrap();
    let now = 1_797_474_600_000_i64;
    let project = "royalsilkholidays/rsh-erp";

    let never = admin(
        db,
        json!({"kind": "tracker_freshness", "project": project, "now_ms": now}),
    )
    .await;
    assert_eq!(never["state"], "stale");
    assert_eq!(never["status"], "never");
    assert_eq!(never["modified"], 0);

    admin(
        db,
        json!({
            "kind": "record_sync",
            "project": project,
            "outcome": "ok",
            "attempt_at": now - 65_000,
            "completed_at": now - 60_000,
            "open_pr_count": 44
        }),
    )
    .await;
    let fresh = admin(
        db,
        json!({"kind": "tracker_freshness", "project": project, "now_ms": now}),
    )
    .await;
    assert_eq!(fresh["state"], "fresh");
    assert_eq!(fresh["modified"], now - 60_000);

    admin(
        db,
        json!({
            "kind": "record_sync",
            "project": project,
            "outcome": "failed",
            "attempt_at": now,
            "error": "gh pr list: error connecting to api.github.com"
        }),
    )
    .await;
    let degraded = admin(
        db,
        json!({"kind": "tracker_freshness", "project": project, "now_ms": now + 10_000}),
    )
    .await;
    assert_eq!(degraded["state"], "degraded");
    assert_eq!(degraded["lastSuccessAt"], now - 60_000);
    assert_eq!(
        degraded["error"],
        "gh pr list: error connecting to api.github.com"
    );

    let expired = admin(
        db,
        json!({"kind": "tracker_freshness", "project": project, "now_ms": now + 31 * 60_000}),
    )
    .await;
    assert_eq!(expired["state"], "stale");

    admin(
        db,
        json!({
            "kind": "record_sync",
            "project": project,
            "outcome": "ok",
            "attempt_at": now + 32 * 60_000,
            "completed_at": now + 32 * 60_000 + 5_000,
            "open_pr_count": 45
        }),
    )
    .await;
    let recovered = admin(
        db,
        json!({"kind": "tracker_freshness", "project": project, "now_ms": now + 32 * 60_000 + 10_000}),
    )
    .await;
    assert_eq!(recovered["state"], "fresh");
    assert_eq!(recovered["error"], Value::Null);
}

#[tokio::test]
async fn tracker_sync_state_fails_closed_for_wrong_project() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().unwrap();
    let now = 1_797_474_600_000_i64;

    admin(
        db,
        json!({
            "kind": "record_sync",
            "project": "royalsilkholidays/rsh-erp",
            "outcome": "ok",
            "attempt_at": now - 10_000,
            "completed_at": now - 5_000,
            "open_pr_count": 10
        }),
    )
    .await;
    let wrong = admin(
        db,
        json!({"kind": "tracker_freshness", "project": "other/repo", "now_ms": now}),
    )
    .await;
    assert_eq!(wrong["state"], "stale");
    assert_eq!(wrong["status"], "wrong-project");
    assert_eq!(wrong["modified"], 0);
}

#[test]
fn placement_endpoint_matches_open_launch_waits_and_admit_only_blockers() {
    let blocked = coord_intake::placement(
        &json!({
            "tasks": [
                {"id": "W1385", "state": "waiting", "waits": "launch capacity: SQL gate", "lane": "main"},
                {"id": "W1024", "state": "review", "waits": "host capacity or main W1482", "lane": "pp"}
            ],
            "hosts": [
                {"host": "pat-dev-ts", "alias": "pat-dev", "status": "ok", "reasons": ["worker cap", "CI pressure or unknown"]},
                {"host": "pat-dev3-ts", "alias": "pat-dev3", "status": "ok", "reasons": ["CI pressure or unknown"]}
            ]
        })
        .to_string(),
    );
    assert!(blocked.succeeded(), "{}", blocked.json());
    let body = parse(&blocked);
    assert_eq!(body["waits"].as_array().unwrap().len(), 1);
    assert_eq!(body["waits"][0]["id"], "capacity/W1385");
    assert_eq!(body["waits"][0]["state"], "waiting for capacity");
    assert_eq!(body["checks"].as_array().unwrap().len(), 1);
    assert_eq!(body["checks"][0]["id"], "capacity/pat-dev3-ts");
    assert_eq!(body["checks"][0]["reason"], "Host blocked only by admit");

    let open = coord_intake::placement(
        &json!({
            "tasks": [
                {"id": "W1385", "state": "waiting", "waits": "launch capacity: SQL gate", "lane": "main"},
                {"id": "W1393", "state": "waiting", "waits": "Pending #2926; capacity on pat-dev3", "lane": "main"}
            ],
            "hosts": [
                {"host": "pat-dev3-ts", "alias": "pat-dev3", "status": "ok", "reasons": []}
            ]
        })
        .to_string(),
    );
    assert!(open.succeeded(), "{}", open.json());
    let open_body = parse(&open);
    assert_eq!(open_body["checks"].as_array().unwrap().len(), 2);
    assert_eq!(
        open_body["checks"][0]["reason"],
        "Launch capacity available"
    );
    assert_eq!(open_body["waits"][0]["hosts"], json!(["pat-dev3"]));
}
