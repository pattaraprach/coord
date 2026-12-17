//! Staff status names each live worker's real topic and role from PR-owner claims and labels.
use std::fs;

use serde_json::{Value, json};
use sqlx::Connection as _;
use tempfile::tempdir;

struct EnvVarGuard {
    key: &'static str,
    prior: Option<String>,
}

impl EnvVarGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prior = std::env::var(key).ok();
        // SAFETY: this binary holds one test, so nothing else reads the environment concurrently.
        unsafe { std::env::set_var(key, val) };
        Self { key, prior }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(ref prev) = self.prior {
            // SAFETY: restores the variable this test overrode, with no concurrent readers.
            unsafe { std::env::set_var(self.key, prev) };
        } else {
            // SAFETY: removes the test-only override, with no concurrent readers.
            unsafe { std::env::remove_var(self.key) };
        }
    }
}

async fn admin(db: &str, payload: Value) {
    let reply = coord_intake::administer(db, &payload.to_string()).await;
    assert!(reply.succeeded(), "{}", reply.json());
}

fn task(id: &str, title: &str, state: &str) -> Value {
    json!({
        "id": id,
        "title": title,
        "who": "",
        "state": state,
        "created": "2026-12-16T03:00:00Z",
        "touched": "2026-12-17T03:50:00Z"
    })
}

fn open_pr(n: i64, task: &str, title: &str) -> Value {
    json!({
        "n": n, "task": task, "title": title, "state": "open",
        "head_sha": "30d1f45a11111111111111111111111111111111"
    })
}

#[tokio::test]
async fn live_workers_get_real_topics_and_roles_from_pr_owners_and_labels() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_797_494_400_i64;

    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": (now - 5) * 1000,
            "completed_at": now * 1000,
            "tasks": [
                task("W3026", "Show the guest arrival flight on the transfer sheet", "review"),
                task("W3023", "Bug: a same-date trip move drops the booked transfer", "building"),
                task("W3028", "Itinerary PDF lists the meals for each day", "review"),
            ],
            "prs": [
                open_pr(3026, "W3026", "Arrival flight on the transfer sheet"),
                open_pr(3023, "W3023", "Keep the transfer when a trip moves on the same date"),
                open_pr(3027, "", "Add a supplier phone field to the hotel form"),
                open_pr(3028, "W3028", "Itinerary PDF day meals"),
            ]
        }),
    )
    .await;

    // The ledger bus projected #3026's claim into SQLite; the other claims are only in the TSV.
    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .unwrap();
    sqlx::query(
        "INSERT INTO pr_owners (pr, owner, host, session_id, updated_at, note) \
         VALUES (3026, 'R3026p0', 'pat-dev-ts', '72b1a6d9-aaaa-4444-bbbb-111111111111', ?, \
                 'R3026p0 reviewer: second pass')",
    )
    .bind(now - 600)
    .execute(&mut conn)
    .await
    .unwrap();
    conn.close().await.unwrap();

    let owners_path = dir.path().join("pr-owners.tsv");
    fs::write(
        &owners_path,
        "3027\tfacc0700\tW3027p implementer pat-dev: push 1a2b3c4d\t2026-12-17T06:20:00Z\n\
         3023\t724c5d12\tWCNS1 implementer\t2026-12-17T06:31:00Z\n",
    )
    .unwrap();
    let _guard = EnvVarGuard::set("COORD_PR_OWNERS_TSV", owners_path.to_str().unwrap());

    fs::write(
        format!("{db}.monitor.json"),
        json!({
            "at": now - 5,
            "observers": {"workers": [{"host": "pat-dev-ts", "status": "ok", "agents": [
                {"id": "72b1a6d9-aaaa-4444-bbbb-111111111111", "label": "RSH", "status": "running"},
                {"id": "facc0700-aaaa-4444-bbbb-222222222222", "label": "RSH", "status": "running"},
                {"id": "724c5d12-aaaa-4444-bbbb-333333333333", "label": "WCNS1", "status": "running"},
                {"id": "d0d0d0d0-aaaa-4444-bbbb-444444444444", "label": "R3028", "status": "running"}
            ]}]}
        })
        .to_string(),
    )
    .unwrap();

    let reply = coord_intake::staff_status(db, now).await;
    assert!(reply.succeeded(), "{}", reply.json());
    let snapshot: Value = serde_json::from_str(reply.json()).unwrap();
    assert_eq!(snapshot["workers_active"], 4, "{snapshot}");

    let mut badges: Vec<(String, String)> = snapshot["workers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|w| {
            (
                w["role"].as_str().unwrap().to_owned(),
                w["activity"].as_str().unwrap().to_owned(),
            )
        })
        .collect();
    badges.sort();
    let expected: Vec<(String, String)> = [
        ("builder", "Add a supplier phone field to the hotel form"),
        ("checker", "Itinerary PDF lists the meals for each day"),
        ("checker", "Show the guest arrival flight on the transfer"),
        ("fixer", "Same-date trip move drops the booked transfer"),
    ]
    .iter()
    .map(|(role, activity)| ((*role).to_owned(), (*activity).to_owned()))
    .collect();
    assert_eq!(badges, expected, "{snapshot}");
}
