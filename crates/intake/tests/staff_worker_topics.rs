//! Staff status names each live worker's real topic and role from PR-owner claims, labels,
//! and recent `waiting.tsv` claims.
use std::collections::BTreeSet;
use std::fs;

use serde_json::{Value, json};
use sqlx::Connection as _;
use tempfile::tempdir;
use tokio::sync::Mutex;

static ENV_LOCK: Mutex<()> = Mutex::const_new(());

struct EnvVarGuard {
    key: &'static str,
    prior: Option<String>,
}

impl EnvVarGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prior = std::env::var(key).ok();
        // SAFETY: ENV_LOCK serializes every env-mutating test in this binary.
        unsafe { std::env::set_var(key, val) };
        Self { key, prior }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(ref prev) = self.prior {
            // SAFETY: ENV_LOCK is still held while restoring the overridden variable.
            unsafe { std::env::set_var(self.key, prev) };
        } else {
            // SAFETY: ENV_LOCK is still held while removing the test-only override.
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
    let _env_lock = ENV_LOCK.lock().await;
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
    let waiting_path = dir.path().join("waiting.tsv");
    fs::write(&waiting_path, "").unwrap();
    let _owners_guard = EnvVarGuard::set("COORD_PR_OWNERS_TSV", owners_path.to_str().unwrap());
    let _waiting_guard = EnvVarGuard::set("COORD_WAITING_TSV", waiting_path.to_str().unwrap());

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

async fn seed_live_vps_workboard(db: &str, now: i64) {
    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": (now - 5) * 1000,
            "completed_at": now * 1000,
            "tasks": [
                task(
                    "W1269",
                    "Staff can add a free place on a booking line; supplier cost and voucher follow it",
                    "building",
                ),
                task(
                    "W1451",
                    "Staff select and add Extras on a saved booking line, including package components (W1451)",
                    "building",
                ),
                task(
                    "W1514",
                    "Saving only a sell price re-reads the whole booking and its checks (service edit...",
                    "review",
                ),
                task(
                    "W1552",
                    "Booking line edit runs too many SQL statements: 2 main tests red since #2971",
                    "building",
                ),
                task(
                    "W1554",
                    "perf(bookings): booking item edit stays under its SQL statement budget (WMF6)",
                    "building",
                ),
                task(
                    "W1568",
                    "W1479 PR-4: Extra protection checks only its own lines",
                    "building",
                ),
                task(
                    "W1553",
                    "Itinerary v5 S5: Print from the Days view and Day text to write",
                    "building",
                ),
            ],
            "prs": [
                open_pr(
                    2813,
                    "W1269",
                    "Staff can add a free place on a booking line",
                ),
                open_pr(
                    2968,
                    "W1451",
                    "Staff select and add Extras on a saved booking line (W1451)",
                ),
                open_pr(
                    3028,
                    "W1514",
                    "fix(bookings): a sell-only save checks for unsettled changes once (WSELL1)",
                ),
                open_pr(
                    3022,
                    "W1552",
                    "perf(bookings): booking item edit stays under its SQL statement budget (WMF6)",
                ),
                open_pr(
                    3026,
                    "W1568",
                    "Buttons follow the density, one height per place (W1567, resume of #2560)",
                ),
                open_pr(
                    2847,
                    "",
                    "Manual service description and service type picker",
                ),
            ]
        }),
    )
    .await;
}

fn assert_clean_worker_badge(role: &str, activity: &str) {
    let generic_placeholders = [
        "Improving the app",
        "Preparing updates",
        "Checking quality",
        "Keeping things fast",
        "Checking recent updates",
        "Reviewing changes",
        "Fixing an app issue",
        "Tracking down a bug",
        "Verifying a fix",
    ];
    let forbidden_tokens = [
        "W1269",
        "W1451",
        "W1514",
        "W1552",
        "W1554",
        "W1568",
        "W1567",
        "W1553",
        "W1479",
        "#2813",
        "#2968",
        "#3028",
        "#3022",
        "#3026",
        "#2847",
        "#2560",
        "#2971",
        "SQL",
        "sql",
        "OOM",
        "GiB",
        "PR-4",
        "Paseo",
        "WSELL1",
        "WMF6",
        "WMIG2813b",
        "W2968M",
        "R3028",
        "WITFX1",
        "WMAN9",
        "9f8e7d6c",
    ];
    assert!(
        !generic_placeholders.contains(&activity),
        "worker fell back to generic placeholder: ({role}, {activity})"
    );
    for token in forbidden_tokens {
        assert!(
            !activity.contains(token),
            "forbidden token `{token}` leaked in worker activity `{activity}`"
        );
    }
    assert!(
        !activity.split_whitespace().any(|word| matches!(
            word.trim_matches(|ch: char| !ch.is_ascii_alphanumeric())
                .to_ascii_uppercase()
                .as_str(),
            "PR" | "CI" | "EF"
        )),
        "forbidden acronym leaked in worker activity `{activity}`"
    );
}

#[tokio::test]
async fn all_seven_live_vps_workers_get_specific_distinct_plain_english_topics() {
    let _env_lock = ENV_LOCK.lock().await;
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_797_494_400_i64;

    seed_live_vps_workboard(db, now).await;

    let owners_path = dir.path().join("pr-owners.tsv");
    fs::write(
        &owners_path,
        "2813\t5afd75be\tWMIG2813b implementer\t2026-12-17T06:20:00Z\n\
         2968\t9d84de6e\tW2968M implementer\t2026-12-17T06:21:00Z\n\
         3028\tb4b84c08\tR3028 reviewer\t2026-12-17T06:22:00Z\n\
         3022\te78e104c\tWMF6b implementer\t2026-12-17T06:23:00Z\n\
         3026\ta8dcd41c\tWBTN2 implementer\t2026-12-17T06:24:00Z\n",
    )
    .unwrap();

    let waiting_path = dir.path().join("waiting.tsv");
    fs::write(
        &waiting_path,
        "2026-12-17T06:30:00Z\tWITFX1->main\tSTATUS\tW1553 working on Days view print and Day text\t-\n\
         2026-12-17T06:32:00Z\tWMAN9->main\tREADY\t#2847 manual service description ready at 9f8e7d6c\t-\n",
    )
    .unwrap();

    let _owners_guard = EnvVarGuard::set("COORD_PR_OWNERS_TSV", owners_path.to_str().unwrap());
    let _waiting_guard = EnvVarGuard::set("COORD_WAITING_TSV", waiting_path.to_str().unwrap());

    fs::write(
        format!("{db}.monitor.json"),
        json!({
            "at": now - 5,
            "observers": {"workers": [{"host": "pat-dev-ts", "status": "ok", "agents": [
                {"id": "5afd75be-aaaa-4444-bbbb-111111111111", "label": "WMIG2813b", "status": "running"},
                {"id": "9d84de6e-aaaa-4444-bbbb-222222222222", "label": "W2968M", "status": "running"},
                {"id": "b4b84c08-aaaa-4444-bbbb-333333333333", "label": "R3028", "status": "running"},
                {"id": "e78e104c-aaaa-4444-bbbb-444444444444", "label": "WMF6b", "status": "running"},
                {"id": "a8dcd41c-aaaa-4444-bbbb-555555555555", "label": "RSH", "status": "running"},
                {"id": "ad616cb5-aaaa-4444-bbbb-666666666666", "label": "WITFX1", "status": "running"},
                {"id": "747014a9-aaaa-4444-bbbb-777777777777", "label": "WMAN9", "status": "running"}
            ]}]}
        })
        .to_string(),
    )
    .unwrap();

    let reply = coord_intake::staff_status(db, now).await;
    assert!(reply.succeeded(), "{}", reply.json());
    let snapshot: Value = serde_json::from_str(reply.json()).unwrap();
    assert_eq!(snapshot["workers_active"], 7, "{snapshot}");

    let workers = snapshot["workers"].as_array().unwrap();
    assert_eq!(workers.len(), 7, "{snapshot}");

    let mut distinct_activities = BTreeSet::new();
    let mut badges: Vec<(String, String)> = Vec::with_capacity(workers.len());
    for worker in workers {
        let role = worker["role"].as_str().unwrap().to_owned();
        let activity = worker["activity"].as_str().unwrap().to_owned();
        assert_clean_worker_badge(&role, &activity);
        assert!(
            distinct_activities.insert(activity.clone()),
            "duplicate worker activity `{activity}` across {workers:?}"
        );
        badges.push((role, activity));
    }
    badges.sort();

    let expected: Vec<(String, String)> = [
        (
            "builder",
            "Buttons follow the density, one height per place",
        ),
        ("builder", "Itinerary printing and day text"),
        ("builder", "Manual service description"),
        ("builder", "Staff can add a free place on a booking line"),
        ("builder", "Staff select and add Extras on a saved booking"),
        ("checker", "Faster sell-price saves on bookings"),
        ("fixer", "Speeding up booking line edits"),
    ]
    .iter()
    .map(|(role, activity)| ((*role).to_owned(), (*activity).to_owned()))
    .collect();
    assert_eq!(badges, expected, "{snapshot}");
}

async fn seed_stage_regression_workboard(db: &str, now_ms: i64, w1577_touched: &str) {
    let tasks = vec![
        json!({
            "id": "W85",
            "title": "Ancient hotel room label alignment from November",
            "who": "",
            "state": "merged",
            "created": "2026-11-10T03:00:00Z",
            "touched": "2026-12-17T03:00:00Z"
        }),
        json!({
            "id": "W1570",
            "title": "Older hotel room allotment fix awaiting deploy",
            "who": "",
            "state": "merged",
            "created": "2026-11-10T03:00:00Z",
            "touched": "2026-12-17T03:00:00Z"
        }),
        json!({
            "id": "W1575",
            "title": "Transfer pickup note missing guest phone on voucher",
            "who": "",
            "state": "waiting",
            "created": "2026-12-17T02:00:00Z",
            "touched": "2026-12-17T03:10:00Z"
        }),
        json!({
            "id": "W1577",
            "title": "Guide roster filter keeps selected language",
            "who": "main",
            "state": "planned",
            "created": "2026-12-17T02:00:00Z",
            "touched": w1577_touched
        }),
        json!({
            "id": "W1452",
            "title": "Invoice export preserves zero-tax line items",
            "who": "PPC3 (pp), after W1429 + W1448",
            "state": "waiting",
            "created": "2026-12-16T02:00:00Z",
            "touched": "2026-12-17T03:25:00Z"
        }),
        json!({
            "id": "W1576",
            "title": "Bug: Package transfer vehicle picker resets selection",
            "who": "WERP2134",
            "state": "building",
            "created": "2026-12-17T01:00:00Z",
            "touched": "2026-12-17T03:30:00Z"
        }),
    ];
    let prs = vec![json!({
        "n": 2950,
        "task": "W1570",
        "title": "Hotel room allotment deploy",
        "state": "merged",
        "draft": false,
        "live": ""
    })];
    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": now_ms - 5_000,
            "completed_at": now_ms,
            "tasks": tasks,
            "prs": prs
        }),
    )
    .await;
}

#[tokio::test]
async fn staff_status_keeps_received_visible_preserves_copy_and_hides_stale_prless_merged() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("coord.sqlite");
    let db = path.to_str().unwrap();
    let now_secs = 1_797_480_000_i64;
    let now_ms = now_secs * 1_000;

    seed_stage_regression_workboard(db, now_ms, "2026-12-17T03:20:00Z").await;

    let saved = coord_intake::staff_copy_set(
        db,
        "W1577",
        "Guide roster keeps selected language",
        "We logged this guide roster request and queued it for the team.",
        now_secs,
    )
    .await;
    assert!(saved.succeeded(), "{}", saved.json());

    // Updating only `touched` must not drop curated staff_copy.
    seed_stage_regression_workboard(db, now_ms + 1_000, "2026-12-17T03:55:00Z").await;

    let reply = coord_intake::staff_status(db, now_secs).await;
    assert!(reply.succeeded(), "{}", reply.json());
    let snapshot: Value = serde_json::from_str(reply.json()).unwrap();
    let items = snapshot["items"].as_array().unwrap();
    let by_title: std::collections::BTreeMap<&str, &str> = items
        .iter()
        .map(|i| {
            (
                i["title"].as_str().unwrap(),
                i["stage_key"].as_str().unwrap(),
            )
        })
        .collect();

    assert!(!by_title.contains_key("Ancient hotel room label alignment from November"));
    assert_eq!(
        by_title.get("Older hotel room allotment fix awaiting deploy"),
        Some(&"almost_ready")
    );
    assert_eq!(
        by_title.get("Guide roster keeps selected language"),
        Some(&"received")
    );
    assert_eq!(
        by_title.get("Transfer pickup note missing guest phone on voucher"),
        Some(&"received")
    );
    assert_eq!(
        by_title.get("Invoice export preserves zero-tax line items"),
        Some(&"received")
    );
    assert_eq!(
        by_title.get("Package transfer vehicle picker resets selection"),
        Some(&"working")
    );
    assert_eq!(snapshot["summary"]["received"], 3);
    assert_eq!(snapshot["summary"]["working"], 1);
    assert_eq!(snapshot["summary"]["almost_ready"], 1);
}
