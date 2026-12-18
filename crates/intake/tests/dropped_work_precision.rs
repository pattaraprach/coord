//! Regression tests for the dropped-work precision incident (Itinerary v5 `W1419` / `WITRD2`).
//!
//! Real dropped work must surface (unlinked `building`, unblocked waits, failed playbooks,
//! `waiting-owner` without an `oq` item); live playbooks and work blocked on open targets must not.

use std::fs;
use std::path::Path;

use coord_intake::LegacySyncMode;
use serde_json::{Value, json};
use sqlx::Connection as _;
use tempfile::tempdir;

const PROJECT: &str = "royalsilkholidays/rsh-erp";
/// 2026-12-17T09:33:20Z.
const NOW: i64 = 1_797_500_000;
const FRESH: &str = "2026-12-17T08:33:20Z";
const TWO_DAYS_AGO: &str = "2026-12-15T09:33:20Z";

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

async fn admin(db: &str, payload: &Value) {
    let reply = coord_intake::administer(db, &payload.to_string()).await;
    assert!(reply.succeeded(), "{}", reply.json());
}

async fn sync_board(db: &str, tasks: &Value, prs: &Value) {
    admin(
        db,
        &json!({
            "kind": "sync_workboard",
            "project": PROJECT,
            "attempt_at": NOW * 1_000 - 5_000,
            "completed_at": NOW * 1_000,
            "tasks": tasks,
            "prs": prs
        }),
    )
    .await;
}

async fn import_owner_work(db: &str, links: &[&str], questions: &Value, notes: &Value) {
    let links: Vec<Value> = links
        .iter()
        .enumerate()
        .map(|(n, task)| {
            json!({
                "task_id": task,
                "source_ref": format!("message/{}", 9_000 + n),
                "summary": "owner ask",
                "linked_at": NOW - 3_600
            })
        })
        .collect();
    admin(
        db,
        &json!({
            "kind": "import_owner_work",
            "project": PROJECT,
            "links": links,
            "questions": questions,
            "notes": notes
        }),
    )
    .await;
}

/// `(run_id, worker, task_id, pr_number, status, current_step, failure_class, seconds_ago)`.
type Run<'a> = (
    &'a str,
    &'a str,
    &'a str,
    Option<i64>,
    &'a str,
    &'a str,
    &'a str,
    i64,
);

async fn insert_runs(db: &str, runs: &[Run<'_>]) {
    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .expect("connect sqlite");
    for (run_id, worker, task_id, pr_number, status, step, class, ago) in runs {
        sqlx::query(
            "INSERT INTO playbook_runs \
             (run_id, host, playbook, worker, task_id, pr_number, status, current_step, \
              failure_class, evidence_path, updated_at) \
             VALUES (?, 'pat-dev-ts', 'rsh-pr', ?, ?, ?, ?, ?, ?, '/tmp/run.json', ?)",
        )
        .bind(run_id)
        .bind(worker)
        .bind(task_id)
        .bind(pr_number)
        .bind(status)
        .bind(step)
        .bind(class)
        .bind(NOW - ago)
        .execute(&mut conn)
        .await
        .expect("insert playbook run");
    }
}

/// Live fleet snapshot: playbooks run under the generic Paseo title `RSH`, never their worker label.
fn write_monitor(path: &Path, labels: &[&str]) {
    let agents: Vec<Value> = labels
        .iter()
        .enumerate()
        .map(|(n, label)| {
            json!({
                "id": format!("{n:08x}-0000-4000-8000-000000000000"),
                "label": label,
                "status": "running"
            })
        })
        .collect();
    fs::write(
        path,
        json!({
            "at": NOW,
            "observers": { "workers": [{ "host": "pat-dev-ts", "status": "ok", "agents": agents }] }
        })
        .to_string(),
    )
    .expect("write monitor json");
}

async fn findings(db: &str, monitor: &Path) -> Vec<Value> {
    let reply = coord_intake::dropped_work_check(
        db,
        Some(PROJECT),
        Some(monitor.to_str().expect("monitor path")),
        LegacySyncMode::CoordSqliteOnly,
        NOW,
    )
    .await;
    assert!(reply.succeeded(), "{}", reply.json());
    parse(&reply)["findings"]
        .as_array()
        .expect("findings array")
        .clone()
}

fn ids(found: &[Value]) -> Vec<&str> {
    found.iter().filter_map(|f| f["id"].as_str()).collect()
}

fn reason<'a>(found: &'a [Value], id: &str) -> &'a str {
    found
        .iter()
        .find(|f| f["id"] == id)
        .and_then(|f| f["reason"].as_str())
        .unwrap_or_else(|| panic!("missing finding {id}: {found:?}"))
}

fn task(id: &str, title: &str, state: &str, who: &str, waits: &str, touched: &str) -> Value {
    json!({ "id": id, "title": title, "state": state, "who": who, "waits": waits, "touched": touched })
}

fn pr(n: i64, task: &str, state: &str) -> Value {
    json!({ "n": n, "task": task, "title": format!("PR {n}"), "state": state })
}

#[tokio::test]
async fn unlinked_building_task_without_worker_is_caught_w1543() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db path");
    let monitor = dir.path().join("monitor.json");
    sync_board(
        db,
        &json!([
            task(
                "W1543",
                "Packages: staff set pickup and drop-off",
                "building",
                "WPKG3",
                "",
                FRESH
            ),
            task(
                "W1544",
                "Staffed unlinked build",
                "building",
                "WPKG4",
                "",
                FRESH
            ),
            task("W1545", "Ordinary backlog", "planned", "", "", TWO_DAYS_AGO),
        ]),
        &json!([]),
    )
    .await;
    write_monitor(&monitor, &["WPKG4"]);

    let found = findings(db, &monitor).await;
    let found_ids = ids(&found);
    assert!(
        found_ids.contains(&"dropped-owner-work/W1543"),
        "{found_ids:?}"
    );
    assert!(
        reason(&found, "dropped-owner-work/W1543").contains("no live worker"),
        "{found:?}"
    );
    assert!(
        !found_ids.contains(&"dropped-owner-work/W1544"),
        "{found_ids:?}"
    );
    assert!(
        !found_ids.contains(&"dropped-owner-work/W1545"),
        "{found_ids:?}"
    );
}

#[tokio::test]
async fn unlinked_waiting_task_is_caught_only_once_every_wait_target_closed_w1514() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db path");
    let monitor = dir.path().join("monitor.json");
    sync_board(
        db,
        &json!([
            task(
                "W1514",
                "Saving only a sell price reloads the whole booking",
                "waiting",
                "",
                "W1526 W1513",
                FRESH
            ),
            task("W1526", "Sell price service", "live", "", "", FRESH),
            task("W1513", "Sell/cost/qty main fix", "merged", "", "", FRESH),
            task(
                "W1515",
                "Planned after W1513",
                "planned",
                "",
                "start after W1513",
                FRESH
            ),
            task(
                "W1516",
                "Waits on an open PR",
                "waiting",
                "",
                "#3010",
                TWO_DAYS_AGO
            ),
            task(
                "W1517",
                "Waits on one open and one closed",
                "waiting",
                "",
                "W1513 then #3010",
                FRESH
            ),
            task(
                "W1518",
                "Waits on an unknown ref",
                "planned",
                "",
                "W9999",
                FRESH
            ),
        ]),
        &json!([pr(3010, "W1600", "open")]),
    )
    .await;
    write_monitor(&monitor, &[]);

    let found = findings(db, &monitor).await;
    let found_ids = ids(&found);
    assert!(
        found_ids.contains(&"dropped-owner-work/W1514"),
        "{found_ids:?}"
    );
    assert!(
        reason(&found, "dropped-owner-work/W1514")
            .starts_with("UNBLOCKED: waits W1513 W1526 all closed"),
        "{found:?}"
    );
    assert!(
        found_ids.contains(&"dropped-owner-work/W1515"),
        "{found_ids:?}"
    );
    for quiet in ["W1516", "W1517", "W1518"] {
        let id = format!("dropped-owner-work/{quiet}");
        assert!(!found_ids.contains(&id.as_str()), "{quiet}: {found_ids:?}");
    }
}

/// Playbook rows from the live incident, ages relative to [`NOW`].
const INCIDENT_RUNS: [Run<'static>; 8] = [
    // Live playbooks matched by worker token, by task id, and by open PR.
    (
        "run_trlang1",
        "WTRLANG1",
        "",
        None,
        "running",
        "implement",
        "",
        300,
    ),
    (
        "run_req1", "WREQ1", "W1502", None, "running", "review", "", 300,
    ),
    ("run_mf6", "WMF6", "", Some(3030), "running", "ci", "", 300),
    // Itinerary v5: failed at self_check, nothing picked it up.
    (
        "run_itrd2",
        "WITRD2",
        "W1419",
        Some(3020),
        "failed",
        "self_check",
        "test_failure",
        3 * 3_600,
    ),
    // Failed, then a newer run of the same worker started.
    (
        "run_card1a",
        "WCARD1",
        "W1600",
        None,
        "failed",
        "enqueue",
        "infra",
        7_200,
    ),
    (
        "run_card1b",
        "WCARD1",
        "W1600",
        None,
        "running",
        "implement",
        "",
        600,
    ),
    // Failed, but its worker is live again in the fleet.
    (
        "run_arch1c",
        "WARCH1c",
        "W1601",
        None,
        "failed",
        "implement",
        "agent",
        3_600,
    ),
    // Failed four days ago: outside the 72 h window.
    (
        "run_old",
        "WOLD1",
        "",
        None,
        "failed",
        "push",
        "",
        96 * 3_600,
    ),
];

#[tokio::test]
async fn running_playbooks_are_live_and_failed_playbooks_are_flagged() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db path");
    let monitor = dir.path().join("monitor.json");
    sync_board(
        db,
        &json!([
            task(
                "W1501",
                "Translate languages",
                "building",
                "WTRLANG1 backend",
                "",
                TWO_DAYS_AGO
            ),
            task(
                "W1502",
                "Requests page",
                "review",
                "codex lane",
                "",
                TWO_DAYS_AGO
            ),
            task(
                "W1503",
                "Manifest fix",
                "building",
                "main",
                "",
                TWO_DAYS_AGO
            ),
            task("W1419", "Itinerary v5 S5", "building", "WITRD2", "", FRESH),
            task("W1600", "Cards", "building", "WCARD1", "", FRESH),
            task("W1601", "Architecture", "building", "WARCH1c", "", FRESH),
        ]),
        &json!([pr(3020, "W1419", "open"), pr(3030, "W1503", "open")]),
    )
    .await;
    import_owner_work(
        db,
        &["W1501", "W1502", "W1503", "W1419"],
        &json!([]),
        &json!([]),
    )
    .await;
    insert_runs(db, &INCIDENT_RUNS).await;
    write_monitor(&monitor, &["RSH", "WARCH1c"]);

    let found = findings(db, &monitor).await;
    let found_ids = ids(&found);
    for live in ["W1501", "W1502", "W1503", "W1600", "W1601"] {
        let id = format!("dropped-owner-work/{live}");
        assert!(!found_ids.contains(&id.as_str()), "{live}: {found_ids:?}");
    }
    let failed = reason(&found, "playbook-failed/run_itrd2/self_check");
    for part in ["WITRD2", "self_check", "test_failure", "W1419", "#3020"] {
        assert!(failed.contains(part), "{part} missing: {failed}");
    }
    assert_eq!(
        found_ids[0], "playbook-failed/run_itrd2/self_check",
        "{found_ids:?}"
    );
    assert!(
        reason(&found, "dropped-owner-work/W1419")
            .starts_with("latest playbook WITRD2 FAILED at self_check"),
        "{found:?}"
    );
    for quiet in ["run_card1a", "run_arch1c", "run_old"] {
        assert!(
            !found_ids.iter().any(|id| id.contains(quiet)),
            "{quiet}: {found_ids:?}"
        );
    }
}

#[tokio::test]
async fn waiting_owner_without_oq_or_after_failed_playbook_is_always_flagged() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db path");
    let monitor = dir.path().join("monitor.json");
    sync_board(
        db,
        &json!([
            task(
                "W1700",
                "Parked by Main, no question",
                "waiting-owner",
                "WOWN1",
                "",
                FRESH
            ),
            task(
                "W1701",
                "Parked after failure",
                "waiting-owner",
                "WOWN2",
                "",
                FRESH
            ),
            task(
                "W1702",
                "Waits on open PR but parked",
                "waiting-owner",
                "WOWN3",
                "#3040",
                FRESH
            ),
        ]),
        &json!([pr(3040, "W1800", "open")]),
    )
    .await;
    import_owner_work(
        db,
        &[],
        &json!([
            {"ref": "T1701.1", "task_id": "W1701", "prs": "", "title": "Pick a layout?", "status": "open", "created_at": NOW - 600, "updated_at": NOW - 600}
        ]),
        &json!([]),
    )
    .await;
    insert_runs(
        db,
        &[(
            "run_own2",
            "WOWN2",
            "W1701",
            None,
            "failed",
            "self_check",
            "test_failure",
            1_800,
        )],
    )
    .await;
    // Even a live worker label must not hide a waiting-owner task without an oq item.
    write_monitor(&monitor, &["WOWN1"]);

    let found = findings(db, &monitor).await;
    assert!(
        reason(&found, "dropped-owner-work/W1700").starts_with("WAITING-OWNER WITHOUT OPEN OQ"),
        "{found:?}"
    );
    assert!(
        reason(&found, "dropped-owner-work/W1701")
            .starts_with("WAITING-OWNER WITH FAILED PLAYBOOK WOWN2 at self_check (oq open)"),
        "{found:?}"
    );
    assert!(
        reason(&found, "dropped-owner-work/W1702").starts_with("WAITING-OWNER WITHOUT OPEN OQ"),
        "{found:?}"
    );
}

#[tokio::test]
async fn work_blocked_on_open_targets_is_quiet_but_resolved_blockers_still_fire() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db path");
    let monitor = dir.path().join("monitor.json");
    sync_board(
        db,
        &json!([
            task("W1479", "Epic PR stack", "building", "WEPIC1", "", FRESH),
            task(
                "W1451",
                "PR-2c follow-up",
                "waiting",
                "",
                "Waits W1479 PR-2c",
                TWO_DAYS_AGO
            ),
            task("W1483", "PR-4", "waiting", "", "", TWO_DAYS_AGO),
            task("W1448", "Inner PR", "review", "WIN1", "", TWO_DAYS_AGO),
            task(
                "W885",
                "Accounting slice",
                "building",
                "WACC1",
                "",
                TWO_DAYS_AGO
            ),
            task(
                "W52",
                "Later slice",
                "planned",
                "",
                "start after #2950",
                TWO_DAYS_AGO
            ),
            task(
                "W1417",
                "Staging check",
                "review",
                "WSTG1",
                "",
                TWO_DAYS_AGO
            ),
            task(
                "W1900",
                "Blocker already merged",
                "building",
                "WGONE9",
                "after #2777",
                TWO_DAYS_AGO
            ),
        ]),
        &json!([
            pr(2950, "W884", "open"),
            pr(2988, "W1448", "open"),
            pr(2989, "W1447", "open"),
            pr(3001, "W1482", "open"),
            pr(2777, "W1899", "merged"),
        ]),
    )
    .await;
    import_owner_work(
        db,
        &["W1451", "W1483", "W1448", "W885", "W52", "W1417", "W1900"],
        &json!([]),
        &json!([
            {"task_id": "W1483", "at": TWO_DAYS_AGO, "text": "still waits W1479 PR-4 (after #3001 lands)"},
            {"task_id": "W1448", "at": TWO_DAYS_AGO, "text": "#2988 lands inside #2989"},
            {"task_id": "W885", "at": TWO_DAYS_AGO, "text": "acct lane owns #2950"},
            {"task_id": "W1417", "at": TWO_DAYS_AGO, "text": "On staging"}
        ]),
    )
    .await;
    write_monitor(&monitor, &["WEPIC1"]);

    let found = findings(db, &monitor).await;
    let found_ids = ids(&found);
    for quiet in ["W1479", "W1451", "W1483", "W1448", "W885", "W52", "W1417"] {
        let id = format!("dropped-owner-work/{quiet}");
        assert!(!found_ids.contains(&id.as_str()), "{quiet}: {found_ids:?}");
    }
    assert!(
        found_ids.contains(&"dropped-owner-work/W1900"),
        "{found_ids:?}"
    );
}

#[tokio::test]
async fn failed_playbook_matching_shipped_worker_task_or_pr_is_suppressed() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db path");
    let monitor = dir.path().join("monitor.json");
    sync_board(
        db,
        &json!([
            task(
                "W1501",
                "Translate languages",
                "live",
                "WTRLANG1 backend",
                "",
                FRESH
            ),
            task("W1610", "Open failure", "building", "WOPEN1", "", FRESH),
        ]),
        &json!([
            {
                "n": 3025,
                "task": "W1501",
                "title": "Translate languages",
                "branch": "feat/wtrlang1-i18n",
                "state": "merged",
                "live": "0.26.4"
            },
            {
                "n": 3024,
                "task": "",
                "title": "WCARD1 card polish",
                "branch": "feat/cards",
                "state": "merged",
                "live": "0.26.3"
            },
            {
                "n": 3060,
                "task": "W1610",
                "title": "Open failure PR",
                "branch": "feat/wopen1-fix",
                "state": "open"
            }
        ]),
    )
    .await;
    insert_runs(
        db,
        &[
            (
                "run_trlang1",
                "WTRLANG1",
                "",
                None,
                "failed",
                "ci",
                "ci",
                600,
            ),
            (
                "run_card1",
                "WCARD1",
                "",
                None,
                "failed",
                "enqueue",
                "infra",
                600,
            ),
            ("run_open1", "WOPEN1", "", None, "failed", "ci", "test", 600),
        ],
    )
    .await;
    write_monitor(&monitor, &[]);

    let found = findings(db, &monitor).await;
    let found_ids = ids(&found);
    assert!(
        !found_ids.iter().any(|id| id.contains("run_trlang1")),
        "shipped WTRLANG1 must be suppressed: {found_ids:?}"
    );
    assert!(
        !found_ids.iter().any(|id| id.contains("run_card1")),
        "shipped WCARD1 must be suppressed: {found_ids:?}"
    );
    let open_reason = reason(&found, "playbook-failed/run_open1/ci");
    assert!(open_reason.contains("W1610"), "{open_reason}");
    assert!(open_reason.contains("#3060"), "{open_reason}");
}

#[tokio::test]
async fn task_with_open_owner_question_later_is_suppressed_from_dropped_owner_work() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().expect("db path");
    let monitor = dir.path().join("monitor.json");
    sync_board(
        db,
        &json!([
            task(
                "W112",
                "Rotate keys later",
                "waiting-owner",
                "main",
                "",
                TWO_DAYS_AGO
            ),
            task(
                "W113",
                "Closed question control",
                "waiting-owner",
                "main",
                "",
                TWO_DAYS_AGO
            ),
        ]),
        &json!([]),
    )
    .await;
    import_owner_work(db, &["W112", "W113"], &json!([]), &json!([])).await;

    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .expect("connect sqlite");
    sqlx::query(
        "INSERT INTO owner_questions \
         (ref, task_id, prs, title, status, kind, created_at, updated_at) \
         VALUES ('T1217M.15', 'W112', '', 'Park W112 for later?', 'open', 'later', ?, ?), \
                ('T1217M.16', 'W113', '', 'Already closed?', 'closed', 'later', ?, ?)",
    )
    .bind(NOW - 3_600)
    .bind(NOW - 3_600)
    .bind(NOW - 3_600)
    .bind(NOW - 3_600)
    .execute(&mut conn)
    .await
    .expect("insert owner_questions");
    write_monitor(&monitor, &[]);

    let found = findings(db, &monitor).await;
    let found_ids = ids(&found);
    assert!(
        !found_ids.contains(&"dropped-owner-work/W112"),
        "task parked on open oq item must not fire: {found_ids:?}"
    );
    assert!(
        found_ids.contains(&"dropped-owner-work/W113"),
        "closed oq item must not suppress dropped-owner-work: {found_ids:?}"
    );
}
