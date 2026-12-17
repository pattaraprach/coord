//! End-to-end DB-strict integration tests for dropped owner work and 30-min pending launch SLA.

use std::fs;

use coord_intake::LegacySyncMode;
use serde_json::{Value, json};
use tempfile::tempdir;

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

fn write_monitor_agents(path: &std::path::Path, at: i64, host: &str, agents: &Value) {
    fs::write(
        path,
        json!({
            "at": at,
            "observers": { "workers": [{ "host": host, "status": "ok", "agents": agents }] }
        })
        .to_string(),
    )
    .expect("write monitor json");
}

async fn seed_owner_work_fixture(db: &str, project: &str, now_secs: i64) {
    let now_ms = now_secs * 1_000;
    let sync = coord_intake::administer(
        db,
        &json!({
            "kind": "sync_workboard",
            "project": project,
            "attempt_at": now_ms - 5_000,
            "completed_at": now_ms,
            "tasks": [
                {
                    "id": "W1442",
                    "title": "ERP-168 debug access",
                    "state": "waiting-owner",
                    "who": "WRSH2 backend",
                    "waits": "Owner decision on 46 ID mappings",
                    "touched": "2026-12-14T19:51:07Z"
                },
                {
                    "id": "W1533",
                    "title": "Airport rep menu missing",
                    "state": "building",
                    "who": "WREP1 49b32754",
                    "touched": "2026-12-17T05:09:12Z"
                },
                {
                    "id": "W112",
                    "title": "Rotate keys",
                    "state": "waiting-owner",
                    "who": "main",
                    "waits": "T1708.1",
                    "touched": "2026-12-17T04:00:00Z"
                }
            ],
            "prs": []
        })
        .to_string(),
    )
    .await;
    assert!(sync.succeeded(), "{}", sync.json());

    let imported = coord_intake::administer(
        db,
        &json!({
            "kind": "import_owner_work",
            "project": project,
            "links": [
                {"task_id": "W1442", "source_ref": "followup/msg_1", "summary": "owner 12-11", "linked_at": now_secs - 250_000},
                {"task_id": "W1533", "source_ref": "followup/msg_2", "summary": "owner 12-17", "linked_at": now_secs - 600},
                {"task_id": "W112", "source_ref": "followup/msg_3", "summary": "owner keys", "linked_at": now_secs - 600}
            ],
            "questions": [
                {"ref": "T1708.1", "task_id": "W112", "prs": "", "title": "Rotate keys?", "status": "open", "created_at": now_secs - 10_000, "updated_at": now_secs - 5_000}
            ],
            "notes": [
                {"task_id": "W1442", "at": "2026-12-14T19:20:13Z", "text": "WRSH2 checking 46 compiler boundary rows. No migration or push."},
                {"task_id": "W1533", "at": "2026-12-17T05:09:12Z", "text": "WREP1 building fix"}
            ]
        })
        .to_string(),
    )
    .await;
    assert!(imported.succeeded(), "{}", imported.json());
}

#[tokio::test]
async fn db_strict_dropped_owner_work_and_wdbg2_launch_sla_work_without_markdown_or_tsv() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db path");
    let monitor_path = dir.path().join("coord.sqlite.monitor.json");
    let monitor_str = monitor_path.to_str().expect("monitor path");
    let project = "royalsilkholidays/rsh-erp";
    let now_secs = 1_797_484_200_i64;
    seed_owner_work_fixture(db, project, now_secs).await;

    write_monitor_agents(
        &monitor_path,
        now_secs,
        "pat-dev-ts",
        &json!([{"id": "49b32754-0000-0000-0000-000000000000", "label": "WREP1", "status": "running"}]),
    );

    let queued = coord_intake::feedback(
        db,
        &[
            "queue-launch".to_owned(),
            "WDBG2".to_owned(),
            "W1442".to_owned(),
            "--brief".to_owned(),
            "~/coord/briefs/main/wdbg2-debug-access-finish.md".to_owned(),
            "--queued-at".to_owned(),
            (now_secs - 2_100).to_string(),
        ],
        Some(monitor_str),
        now_secs,
    )
    .await;
    assert!(queued.succeeded(), "{}", queued.json());

    let reply = coord_intake::dropped_work_check(
        db,
        Some(project),
        Some(monitor_str),
        LegacySyncMode::CoordSqliteOnly,
        now_secs,
    )
    .await;
    assert!(reply.succeeded(), "{}", reply.json());
    let body = parse(&reply);
    assert_eq!(body["source"], "sqlite");
    let ids: Vec<&str> = body["findings"]
        .as_array()
        .expect("findings array")
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    assert!(ids.contains(&"dropped-owner-work/W1442"), "got {ids:?}");
    assert!(
        ids.contains(&"owner-work-not-picked/W1442/WDBG2"),
        "got {ids:?}"
    );
    assert!(
        !ids.contains(&"dropped-owner-work/W1533"),
        "active task must not fire"
    );

    write_monitor_agents(
        &monitor_path,
        now_secs + 60,
        "pat-dev3-ts",
        &json!([
            {"id": "49b32754-0000-0000-0000-000000000000", "label": "WREP1", "status": "running"},
            {"id": "aaaaaaaa-0000-0000-0000-000000000000", "label": "WDBG2", "status": "running"}
        ]),
    );

    let after_start = coord_intake::dropped_work_check(
        db,
        Some(project),
        Some(monitor_str),
        LegacySyncMode::CoordSqliteOnly,
        now_secs + 60,
    )
    .await;
    assert!(after_start.succeeded(), "{}", after_start.json());
    let after_body = parse(&after_start);
    assert_eq!(after_body["auto_started_launches"], 1);
    let after_ids: Vec<&str> = after_body["findings"]
        .as_array()
        .expect("findings")
        .iter()
        .filter_map(|row| row["id"].as_str())
        .collect();
    assert!(!after_ids.contains(&"owner-work-not-picked/W1442/WDBG2"));
}

#[tokio::test]
async fn native_work_oq_and_followup_writers_work_and_allow_ci_workflow_approval_gates() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db path");
    let now = 1_797_485_000_i64;

    let created = coord_intake::work_cli(
        db,
        &[
            "new",
            "W1531",
            "CI speedup",
            "--state",
            "building",
            "--who",
            "WCI9",
        ]
        .map(str::to_owned),
        now,
    )
    .await;
    assert!(created.succeeded(), "{}", created.json());

    let updated = coord_intake::work_cli(
        db,
        &[
            "set",
            "W1531",
            "--state",
            "waiting-owner",
            "--waits",
            "T1217.2",
        ]
        .map(str::to_owned),
        now + 10,
    )
    .await;
    assert!(updated.succeeded(), "{}", updated.json());

    let noted = coord_intake::work_cli(
        db,
        &["note", "W1531", "#3004", "ready", "at", "eba5dc61"].map(str::to_owned),
        now + 20,
    )
    .await;
    assert!(noted.succeeded(), "{}", noted.json());

    // #3004 CI workflow approval ask must be ACCEPTED (fixing legacy oq_gate.py refusal).
    let oq_ok = coord_intake::oq_cli(
        db,
        &[
            "add",
            "T1217.2",
            "Approve #3004 at eba5dc61",
            "--task",
            "W1531",
            "--prs",
            "3004",
            "--owned-path",
            ".github/workflows/backend-ci.yml",
        ]
        .map(str::to_owned),
        now + 30,
    )
    .await;
    assert!(oq_ok.succeeded(), "{}", oq_ok.json());

    // Non-protected code path approval ask must still be REFUSED.
    let oq_bad = coord_intake::oq_cli(
        db,
        &[
            "add",
            "T1217.3",
            "Approve #3099",
            "--prs",
            "3099",
            "--owned-path",
            "src/features/bookings/foo.ts",
        ]
        .map(str::to_owned),
        now + 31,
    )
    .await;
    assert!(!oq_bad.succeeded());

    let linked = coord_intake::followup_cli(
        db,
        &["link", "W1531", "owner/12-17", "CI speedup ask"].map(str::to_owned),
        now + 40,
    )
    .await;
    assert!(linked.succeeded(), "{}", linked.json());

    let listed = coord_intake::oq_cli(db, &["ls".to_owned()], now + 50).await;
    assert!(listed.succeeded(), "{}", listed.json());
    assert_eq!(parse(&listed)["count"], 1);
}
