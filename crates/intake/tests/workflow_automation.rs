//! Integration tests for token-reduction workflow automation & Paseo playbook integration.
use std::collections::BTreeSet;
use std::fs;

use coord_domain::{FetchedClosedPr, FetchedOpenPr};
use coord_intake::{
    CommitInclusion, GitHubClient, WatchConfig, WatchMode, run_watch_cycle_with_client,
};
use serde_json::{Value, json};
use sqlx::Connection as _;
use tempfile::tempdir;

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

fn str_args(parts: &[&str]) -> Vec<String> {
    parts.iter().map(|s| (*s).to_owned()).collect()
}

async fn fb(db: &str, args: &[&str], monitor: Option<&str>, now: i64) -> coord_intake::Reply {
    coord_intake::feedback(db, &str_args(args), monitor, now).await
}

async fn admin(db: &str, payload: Value) -> Value {
    let reply = coord_intake::administer(db, &payload.to_string()).await;
    assert!(reply.succeeded(), "{}", reply.json());
    parse(&reply)
}

#[tokio::test]
async fn seen_latest_and_partial_seen_never_race_fail() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let t0 = 1_800_000_000_000_i64;

    let v1 = admin(
        db,
        json!({
            "kind": "publish_digest",
            "target": "main",
            "observed": t0,
            "items": [{"id": "W1", "reason": "Ask", "action": "Act 1"}],
            "eligible_ids": ["W1"]
        }),
    )
    .await;
    let ver1 = v1["version"].as_str().unwrap().to_owned();

    // A newer digest arrives 65s later before Main calls `seen <ver1>`.
    let v2 = admin(
        db,
        json!({
            "kind": "publish_digest",
            "target": "main",
            "observed": t0 + 65_000,
            "items": [
                {"id": "W1", "reason": "Ask", "action": "Act 1"},
                {"id": "W2", "reason": "New ask", "action": "Act 2"}
            ],
            "eligible_ids": ["W1", "W2"]
        }),
    )
    .await;
    let ver2 = v2["version"].as_str().unwrap().to_owned();
    assert_ne!(ver1, ver2);

    // Calling `seen <ver1>` succeeds partially: older W1 is acked, newer W2 stays unread.
    let partial = fb(db, &["seen", &ver1], None, 1_800_000_070).await;
    assert!(partial.succeeded(), "{}", partial.json());
    let pjson = parse(&partial);
    assert_eq!(pjson["partial"], true);
    assert_eq!(pjson["seen"], ver1);
    assert_eq!(pjson["latest_version"], ver2);
    assert_eq!(pjson["acknowledged"], 1);
    assert_eq!(pjson["unread_newer"], 1);

    // Calling `seen latest` clears everything cleanly.
    let latest = fb(db, &["seen", "latest"], None, 1_800_000_075).await;
    assert!(latest.succeeded(), "{}", latest.json());
    let ljson = parse(&latest);
    assert_eq!(ljson["partial"], false);
    assert_eq!(ljson["seen"], ver2);
    assert_eq!(ljson["unread_newer"], 0);
}

#[tokio::test]
async fn stack_slots_grant_bug_first_fifo_on_free() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_800_000_000_i64;

    let r1 = parse(&fb(db, &["stack-want", "pat-dev", "WFEAT1", "W100"], None, now).await);
    assert_eq!(r1["granted"]["worker"], "WFEAT1");

    let r2 = parse(
        &fb(
            db,
            &["stack-want", "pat-dev", "WFEAT2", "W101"],
            None,
            now + 5,
        )
        .await,
    );
    assert!(r2["granted"].is_null());

    let r3 = parse(
        &fb(
            db,
            &["stack-want", "pat-dev", "WBUG1", "W102", "--bug"],
            None,
            now + 10,
        )
        .await,
    );
    assert!(r3["granted"].is_null());

    // Freeing WFEAT1 auto-grants WBUG1 ahead of earlier normal waiter WFEAT2.
    let freed = parse(&fb(db, &["stack-free", "pat-dev", "WFEAT1"], None, now + 20).await);
    assert_eq!(freed["next_granted"]["worker"], "WBUG1");
    assert_eq!(freed["next_granted"]["priority"], "bug");

    // Freeing WBUG1 auto-grants WFEAT2.
    let freed2 = parse(&fb(db, &["stack-free", "pat-dev", "WBUG1"], None, now + 30).await);
    assert_eq!(freed2["next_granted"]["worker"], "WFEAT2");

    let listed = parse(&fb(db, &["stack-ls", "pat-dev"], None, now + 35).await);
    assert_eq!(listed["slots"]["pat-dev"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn send_dry_run_resolves_label_and_uuid_prefix_and_rejects_ambiguous() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let monitor_path = dir.path().join("monitor.json");
    fs::write(
        &monitor_path,
        json!({
            "observers": {
                "workers": [
                    {
                        "host": "pat-dev-ts",
                        "agents": [
                            {"id": "1e072669-aaaa-4444-bbbb-111111111111", "label": "WDBG2", "status": "running"}
                        ]
                    },
                    {
                        "host": "pat-dev3-ts",
                        "agents": [
                            {"id": "99887766-aaaa-4444-bbbb-222222222222", "label": "DUP", "status": "running"},
                            {"id": "99887766-cccc-4444-bbbb-333333333333", "label": "DUP", "status": "idle"}
                        ]
                    }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();
    let mon = monitor_path.to_str().unwrap();

    let by_label = fb(
        db,
        &["send", "wdbg2", "hello", "worker", "--dry-run"],
        Some(mon),
        100,
    )
    .await;
    assert!(by_label.succeeded(), "{}", by_label.json());
    let j1 = parse(&by_label);
    assert_eq!(j1["host"], "pat-dev-ts");
    assert_eq!(j1["id"], "1e072669-aaaa-4444-bbbb-111111111111");
    assert_eq!(j1["message"], "hello worker");

    let by_prefix = fb(
        db,
        &["send", "1e072669", "ping", "--dry-run"],
        Some(mon),
        100,
    )
    .await;
    assert!(by_prefix.succeeded(), "{}", by_prefix.json());
    assert_eq!(parse(&by_prefix)["label"], "WDBG2");

    let ambiguous = fb(db, &["send", "DUP", "hi", "--dry-run"], Some(mon), 100).await;
    assert!(!ambiguous.succeeded());
    assert!(ambiguous.json().contains("ambiguous"));
}

#[tokio::test]
async fn enqueue_check_enforces_all_six_exact_head_gates() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let sha = "eba5dc61e524370a71996bae287262bde8c1c235";

    let ok = fb(
        db,
        &[
            "enqueue-check",
            "3004",
            sha,
            "--verdict",
            "ok",
            "--ci",
            "success",
            "--threads",
            "0",
            "--ui",
            "ok",
            "--owner",
            "ok",
        ],
        None,
        100,
    )
    .await;
    assert!(ok.succeeded(), "{}", ok.json());
    assert_eq!(parse(&ok)["decision"], "enqueue");

    let blocked = fb(
        db,
        &[
            "enqueue-check",
            "3004",
            sha,
            "--verdict",
            "missing",
            "--ci",
            "failure",
            "--threads",
            "2",
            "--ui",
            "missing",
            "--owner",
            "missing",
            "--held",
        ],
        None,
        100,
    )
    .await;
    assert!(!blocked.succeeded());
    let bjson = parse(&blocked);
    assert_eq!(bjson["decision"], "blocked");
    assert_eq!(bjson["failed_gates"].as_array().unwrap().len(), 6);
}

#[tokio::test]
async fn triage_ledger_separates_routine_from_full_text_decisions_and_auto_closes_replied() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let tsv_path = dir.path().join("waiting.tsv");
    let long_question = "A".repeat(420);
    let content = format!(
        "2026-12-17T05:00:00Z\tmain->all\tPASS\tpass 1\t-\n\
         2026-12-17T05:01:00Z\tW1->main\tSTATUS\tbuilding\t-\n\
         2026-12-17T05:02:00Z\tW2->main\tASK\tshould we rebase?\t-\n\
         2026-12-17T05:03:00Z\tmain->W2\tANSWER\tyes rebase\t-\n\
         2026-12-17T05:04:00Z\tW3->main\tASK\t{long_question}\t/tmp/proof.md\n"
    );
    fs::write(&tsv_path, content).unwrap();

    let reply = fb(
        db,
        &["triage-ledger", tsv_path.to_str().unwrap()],
        None,
        1_800_000_000,
    )
    .await;
    assert!(reply.succeeded(), "{}", reply.json());
    let j = parse(&reply);
    assert_eq!(j["routine_auto_ack_count"], 1);
    assert_eq!(j["auto_closed_followups_count"], 1);
    assert_eq!(j["decision_required_count"], 1);
    assert_eq!(j["decisions"][0]["sender"], "W3");
    assert_eq!(
        j["decisions"][0]["text"].as_str().unwrap().len(),
        420,
        "decision text must never be truncated at 250 chars"
    );
}

#[tokio::test]
async fn queue_launch_saves_retry_spec_and_pass_brief_stays_compact() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_800_000_000_i64;

    let queued = fb(
        db,
        &[
            "queue-launch",
            "WRETRY1",
            "W1500",
            "--brief",
            "/tmp/brief.md",
            "--title",
            "WRETRY1 W1500 fix",
            "--class",
            "heavy",
            "--account",
            "codex-m",
            "--thinking",
            "high",
            "--host",
            "pat-dev3",
        ],
        None,
        now,
    )
    .await;
    assert!(queued.succeeded(), "{}", queued.json());
    assert_eq!(parse(&queued)["retry_spec_saved"], true);

    let pb = fb(db, &["pass-brief"], None, now).await;
    assert!(pb.succeeded(), "{}", pb.json());
    let pjson = parse(&pb);
    assert!(pjson["bytes"].as_u64().unwrap() < 2048);
    assert_eq!(pjson["queued_launches"], 1);

    let pl = fb(db, &["playbooks"], None, now).await;
    assert!(pl.succeeded(), "{}", pl.json());
    assert_eq!(parse(&pl)["count"], 0);
}

#[tokio::test]
async fn send_refuses_waking_idle_worker_on_overcapped_host_and_surfaces_host_overcap() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_800_000_000_i64;
    let monitor_path = dir.path().join("monitor.json");
    fs::write(
        &monitor_path,
        json!({
            "at": now - 10,
            "ci": {
                "at": now - 10,
                "hosts": {
                    "pat-dev3-ts": {"at": now - 10, "state": "clear", "flags": []}
                },
                "history": []
            },
            "observers": {
                "workers": [
                    {
                        "host": "pat-dev3-ts",
                        "at": now - 10,
                        "status": "ok",
                        "placement": {
                            "name": "pat-dev3",
                            "active": 5,
                            "cap": 5,
                            "heavy": 6,
                            "slots": 5,
                            "swap_pct": 100,
                            "reasons": ["worker cap", "heavy slots busy"]
                        },
                        "agents": [
                            {"id": "11111111-aaaa-4444-bbbb-111111111111", "label": "WRUN1", "status": "running"},
                            {"id": "22222222-aaaa-4444-bbbb-222222222222", "label": "WIDLE1", "status": "idle"}
                        ]
                    }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();
    let mon = monitor_path.to_str().unwrap();

    // Waking an idle worker on a blocked/overcapped host MUST be refused.
    let refused = fb(
        db,
        &["send", "WIDLE1", "continue work", "--dry-run"],
        Some(mon),
        now,
    )
    .await;
    assert!(!refused.succeeded(), "{}", refused.json());
    let rjson = parse(&refused);
    assert_eq!(rjson["refused_wake"], true);
    assert!(
        rjson["blockers"]
            .as_array()
            .unwrap()
            .iter()
            .any(|b| b == "swap busy (100%)")
    );

    // --force allows emergency stop/cleanup messages even when blocked.
    let forced = fb(
        db,
        &["send", "WIDLE1", "stop stack", "--dry-run", "--force"],
        Some(mon),
        now,
    )
    .await;
    assert!(forced.succeeded(), "{}", forced.json());
    assert_eq!(parse(&forced)["forced"], true);

    // Already-running worker can still receive messages without --force.
    let running_ok = fb(
        db,
        &["send", "WRUN1", "status check", "--dry-run"],
        Some(mon),
        now,
    )
    .await;
    assert!(running_ok.succeeded(), "{}", running_ok.json());

    // host-overcap/pat-dev3 must surface in ci, checks, and pass-brief.
    let ci_json = parse(&fb(db, &["ci"], Some(mon), now).await);
    assert!(
        ci_json["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "host-overcap/pat-dev3")
    );
    // Initialize coord.sqlite schema before read-only pass-brief.
    let _ = fb(db, &["list"], None, now).await;
    let pb_reply = fb(db, &["pass-brief"], Some(mon), now).await;
    assert!(pb_reply.succeeded(), "{}", pb_reply.json());
    let pb_json = parse(&pb_reply);
    assert!(pb_json["brief"].as_str().unwrap().contains("host-overcap"));
    assert!(pb_json["bytes"].as_u64().unwrap() < 2048);
}

#[tokio::test]
async fn send_fails_closed_when_host_placement_is_missing() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_800_000_000_i64;
    let no_place = dir.path().join("no-placement.json");
    fs::write(
        &no_place,
        json!({
            "at": now - 10,
            "ci": {"at": now - 10, "hosts": {"pat-dev3-ts": {"at": now - 10, "state": "clear", "flags": []}}, "history": []},
            "observers": {"workers": [{"host": "pat-dev3-ts", "at": now - 10, "status": "ok", "agents": [
                {"id": "22222222-aaaa-4444-bbbb-222222222222", "label": "WIDLE1", "status": "idle"}
            ]}]}
        })
        .to_string(),
    )
    .unwrap();
    let fail_closed = fb(
        db,
        &["send", "WIDLE1", "wake attempt", "--dry-run"],
        Some(no_place.to_str().unwrap()),
        now,
    )
    .await;
    assert!(!fail_closed.succeeded(), "{}", fail_closed.json());
    assert_eq!(parse(&fail_closed)["refused_wake"], true);
}

#[tokio::test]
async fn stack_seed_replays_multi_slot_holds_and_pr_head_sha_joins_into_playbooks() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_797_490_000_i64; // 2026-12-17T06:46:40Z
    let tsv = dir.path().join("waiting.tsv");
    fs::write(
        &tsv,
        "2026-12-17T05:19:32Z\tmain->WTRR1\tSTACK-GRANT\tpat-dev3 app slot freed\t-\n\
         2026-12-17T05:39:03Z\tpp->main\tSTACK-WANTED\t#2989 pat-dev2 app slot after WSUP1\t-\n\
         2026-12-17T05:48:51Z\tWCNS1->main,pp,WTRR1\tSTACK-FREE\tpat-dev3 app slot freed\t-\n\
         2026-12-17T05:50:24Z\tmain->WDBL1\tSTACK-GRANT\tpat-dev3 app slot bug-first\t-\n\
         2026-12-17T06:07:01Z\tVPP4->main,pp\tSTACK-FREE\tpat-dev2 app slot free\t-\n\
         2026-12-17T06:08:19Z\tmain->WSUP1\tSTACK-GRANT\tpat-dev2 app slot is yours\t-\n\
         2026-12-17T06:16:42Z\tWREP1->main\tSTACK-FREE\tpat-dev dev:local slot released\t-\n\
         2026-12-17T06:17:43Z\tmain->V2837b\tSTACK-GRANT\tpat-dev app slot is yours\t-\n",
    )
    .unwrap();

    let seeded = fb(db, &["stack-seed", tsv.to_str().unwrap()], None, now).await;
    assert!(seeded.succeeded(), "{}", seeded.json());
    let sj = parse(&seeded);
    let dev3 = sj["slots"]["pat-dev3"].as_array().unwrap();
    assert_eq!(dev3.len(), 2);
    let dev2 = sj["slots"]["pat-dev2"].as_array().unwrap();
    assert_eq!(dev2.len(), 2);
    assert_eq!(dev2[0]["worker"], "WSUP1");
    assert_eq!(dev2[0]["status"], "held");
    assert_eq!(dev2[1]["worker"], "pp");
    assert_eq!(dev2[1]["status"], "queued");
    let dev1 = sj["slots"]["pat-dev"].as_array().unwrap();
    assert_eq!(dev1.len(), 1);
    assert_eq!(dev1[0]["worker"], "V2837b");

    // Sync PR #2926 with its real GitHub headRefOid so tracker_prs holds head_sha.
    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": now * 1000,
            "completed_at": now * 1000,
            "prs": [{
                "n": 2926,
                "task": "W1499",
                "title": "Mail compose",
                "state": "open",
                "head_sha": "2201ef9d11111111111111111111111111111111"
            }],
            "tasks": []
        }),
    )
    .await;
    let pb = parse(&fb(db, &["pass-brief"], None, now).await);
    assert!(pb["brief"].as_str().unwrap().contains("STACK SLOTS:"));
    assert!(pb["brief"].as_str().unwrap().contains("pat-dev3:"));
}

#[tokio::test]
async fn stack_seed_avoids_predecessor_pr_and_dedups_multi_host_waiter_and_clears_idle_and_boat_false_positives()
 {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_797_490_000_i64; // 2026-12-17T06:46:40Z

    // Seed tasks: WSUP1 -> W1530, WREP1 (idle Paseo) -> W1533, Boat -> W1513, external -> W1599.
    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": now * 1000,
            "completed_at": now * 1000,
            "prs": [],
            "tasks": [
                {"id": "W1530", "title": "Transfer supplier bug", "who": "WSUP1", "state": "building", "touched": "2026-12-17T06:00:00Z"},
                {"id": "W1533", "title": "Airport rep menu", "who": "WREP1 49b32754 pat-dev", "state": "review", "touched": "2026-12-17T06:00:00Z"},
                {"id": "W1513", "title": "Sell/cost/qty main fix", "who": "BW1513 Boat bx_ssvpvnea", "state": "building", "touched": "2026-12-17T06:00:00Z"},
                {"id": "W1599", "title": "External registered worker", "who": "ext", "state": "building", "touched": "2026-12-17T06:00:00Z"}
            ]
        }),
    )
    .await;
    for task_id in ["W1533", "W1513", "W1599"] {
        let _ = fb(
            db,
            &["link-owner", task_id, "message/9001", "owner bug"],
            None,
            now,
        )
        .await;
    }
    // Register W1599 via `--host boat --started`.
    let reg = fb(
        db,
        &[
            "queue-launch",
            "bx_aeek6msh",
            "W1599",
            "--host",
            "boat",
            "--started",
        ],
        None,
        now,
    )
    .await;
    assert!(reg.succeeded(), "{}", reg.json());
    assert_eq!(parse(&reg)["status"], "started");
    assert_eq!(parse(&reg)["host"], "boat");

    // Monitor snapshot with WREP1 idle (NOT closed).
    let mon = dir.path().join("monitor.json");
    fs::write(
        &mon,
        json!({
            "observers": {"workers": [{"host": "pat-dev-ts", "agents": [
                {"id": "49b32754-1111-4444-bbbb-111111111111", "label": "WREP1", "status": "idle"}
            ]}]}
        })
        .to_string(),
    )
    .unwrap();

    // None of W1533 (idle Paseo), W1513 (Boat in who), or W1599 (started on boat) may false-positive.
    let dw = parse(
        &fb(
            db,
            &["dropped-work", "--no-sync"],
            Some(mon.to_str().unwrap()),
            now,
        )
        .await,
    );
    // W1530 is unlinked but claims `building` with no live worker, so it is real dropped work.
    let dw_ids: Vec<&str> = dw["findings"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|f| f["id"].as_str())
        .collect();
    assert_eq!(
        dw_ids,
        ["dropped-owner-work/W1530"],
        "unexpected dropped-work findings: {dw}"
    );

    // Stack seed: WSUP1 must NOT grab `#2989` from "after pp #2989"; pp must merge into ONE `pat-dev2|pat-dev3` row.
    let tsv = dir.path().join("stack.tsv");
    fs::write(
        &tsv,
        "2026-12-17T05:14:55Z\tWSUP1->main\tSTACK-WANTED\tpat-dev2 app slot after pp #2989, about 30 min\t-\n\
         2026-12-17T05:39:03Z\tpp->main\tSTACK-WANTED\t#2989 pat-dev2 app slot AFTER WSUP1 (prod bug first)\t-\n\
         2026-12-17T05:50:14Z\tpp->main\tSTACK-WANTED\tpat-dev3 app slot for #2989 final /verify\t-\n\
         2026-12-17T06:08:19Z\tmain->WSUP1\tSTACK-GRANT\tpat-dev2 app slot is yours. pp #2989 is next on this slot.\t-\n",
    )
    .unwrap();
    let seeded = parse(&fb(db, &["stack-seed", tsv.to_str().unwrap()], None, now).await);
    let dev2 = seeded["slots"]["pat-dev2"].as_array().unwrap();
    assert_eq!(dev2[0]["worker"], "WSUP1");
    assert_eq!(dev2[0]["task_id"], "W1530");
    let either = seeded["slots"]["pat-dev2|pat-dev3"].as_array().unwrap();
    assert_eq!(either.len(), 1);
    assert_eq!(either[0]["worker"], "pp");
    assert_eq!(either[0]["task_id"], "#2989");
    assert_eq!(either[0]["priority"], "normal");
}

struct EnvVarGuard {
    key: &'static str,
    prior: Option<String>,
}

impl EnvVarGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prior = std::env::var(key).ok();
        // SAFETY: only this test in this binary sets COORD_PR_OWNERS_TSV, and Drop restores it.
        unsafe { std::env::set_var(key, val) };
        Self { key, prior }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(ref prev) = self.prior {
            // SAFETY: restores COORD_PR_OWNERS_TSV to its previous value after the test ends.
            unsafe { std::env::set_var(self.key, prev) };
        } else {
            // SAFETY: removes the test-only COORD_PR_OWNERS_TSV override after the test ends.
            unsafe { std::env::remove_var(self.key) };
        }
    }
}

async fn insert_failed_playbook_run(db: &str, run_id: &str, pr_number: i64, now: i64) {
    let mut conn = sqlx::SqliteConnection::connect(&format!("sqlite://{db}"))
        .await
        .expect("connect sqlite");
    sqlx::query(
        "INSERT INTO playbook_runs \
         (run_id, host, playbook, worker, task_id, pr_number, status, current_step, \
          head_sha, provider, model, waiting_question, failure_class, evidence_path, updated_at) \
         VALUES (?, 'pat-dev-ts', 'rsh-pr', 'WMAIL2', '', ?, 'failed', 'push_draft', \
                 '30d1f45a11111111111111111111111111111111', 'codex-m', 'gpt-5', '', \
                 'infra_timeout', '/tmp/run.json', ?)",
    )
    .bind(run_id)
    .bind(pr_number)
    .bind(now)
    .execute(&mut conn)
    .await
    .expect("insert playbook run");
}

#[tokio::test]
async fn failed_playbook_run_yields_to_live_pr_owner_in_playbooks_and_pass_brief() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_797_491_000_i64;

    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": now * 1000,
            "completed_at": now * 1000,
            "prs": [{
                "n": 2926, "task": "W1499", "title": "Mail compose", "state": "open",
                "head_sha": "30d1f45a11111111111111111111111111111111"
            }],
            "tasks": []
        }),
    )
    .await;
    insert_failed_playbook_run(db, "run_584e98", 2926, now - 120).await;
    insert_failed_playbook_run(db, "run_hold99", 2999, now - 120).await;

    let owners_path = dir.path().join("pr-owners.tsv");
    fs::write(
        &owners_path,
        "2926\tHOLD\told hold\t2026-12-17T06:50:00Z\n\
         2926\t1fad9be7\tWMAIL3 implementer pat-dev: push 30d1f45a\t2026-12-17T07:00:24Z\n\
         2999\tHOLD\towner hold\t2026-12-17T07:01:00Z\n",
    )
    .unwrap();
    let _guard = EnvVarGuard::set("COORD_PR_OWNERS_TSV", owners_path.to_str().unwrap());

    let mon = dir.path().join("monitor.json");
    fs::write(
        &mon,
        json!({
            "at": now - 5,
            "observers": {"workers": [{"host": "pat-dev-ts", "status": "ok", "agents": [
                {"id": "1fad9be7-aaaa-4444-bbbb-111111111111", "label": "WMAIL3", "status": "running"}
            ]}]}
        })
        .to_string(),
    )
    .unwrap();
    let mon_str = mon.to_str().unwrap();

    let pl = parse(&fb(db, &["playbooks"], Some(mon_str), now).await);
    let runs = pl["runs"].as_array().unwrap();
    let r2926 = runs.iter().find(|r| r["run_id"] == "run_584e98").unwrap();
    assert_eq!(r2926["status"], "running");
    assert_eq!(r2926["current_step"], "implement");
    assert_eq!(r2926["failure_class"], "");
    assert_eq!(r2926["worker"], "WMAIL3 (1fad9be7)");

    let findings = pl["findings"].as_array().unwrap();
    assert!(
        !findings
            .iter()
            .any(|f| f["id"].as_str().unwrap_or("").contains("run_584e98"))
    );
    assert!(
        findings
            .iter()
            .any(|f| f["id"].as_str().unwrap_or("").contains("run_hold99"))
    );

    let pb = parse(&fb(db, &["pass-brief"], Some(mon_str), now).await);
    let brief = pb["brief"].as_str().unwrap();
    assert!(brief.contains("WMAIL3 (1fad9be7)"));
    assert!(brief.contains("#2926"));
    assert!(pb["bytes"].as_u64().unwrap() < 2048);
}

struct EmptyGitHub;

impl GitHubClient for EmptyGitHub {
    fn list_open_prs(&self, _repo: &str, _limit: usize) -> Result<Vec<FetchedOpenPr>, String> {
        Ok(Vec::new())
    }

    fn view_pr(&self, _repo: &str, number: i64) -> Result<FetchedClosedPr, String> {
        Err(format!("unexpected view_pr({number})"))
    }

    fn compare_commit_included(
        &self,
        _repo: &str,
        _merged_sha: &str,
        _deploy_sha: &str,
    ) -> Result<CommitInclusion, String> {
        Ok(CommitInclusion::NotIncluded)
    }
}

#[tokio::test]
async fn watch_cycle_publishes_digest_and_feedback_checks_dedups_before_seen_latest() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let now = 1_797_492_000_i64;

    admin(
        db,
        json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": now * 1000,
            "completed_at": now * 1000,
            "prs": [],
            "tasks": [{
                "id": "W1590", "title": "Unpicked owner task", "who": "WGONE1",
                "state": "building", "touched": "2026-12-17T06:00:00Z"
            }]
        }),
    )
    .await;
    let _ = fb(
        db,
        &["link-owner", "W1590", "message/9900", "owner bug"],
        None,
        now,
    )
    .await;

    let mon = dir.path().join("monitor.json");
    fs::write(
        &mon,
        json!({
            "at": now - 10,
            "ci": {"at": now - 10, "hosts": {"pat-dev3-ts": {"at": now - 10, "state": "clear", "flags": []}}, "history": []},
            "observers": {"workers": [{
                "host": "pat-dev3-ts", "at": now - 10, "status": "ok",
                "placement": {"name": "pat-dev3", "active": 5, "cap": 5, "heavy": 6, "slots": 5, "swap_pct": 100, "reasons": ["worker cap"]},
                "agents": []
            }]}
        })
        .to_string(),
    )
    .unwrap();
    let tsv = dir.path().join("waiting.tsv");
    fs::write(
        &tsv,
        "2026-12-17T06:55:00Z\tR3003->main\tVERDICT APPROVE\t#3003 a1b2c3d4: ok\t-\n",
    )
    .unwrap();

    let mut config = WatchConfig::new(
        db.to_owned(),
        "royalsilkholidays/rsh-erp".to_owned(),
        WatchMode::Once,
    );
    config.monitor_json_path = Some(mon.to_str().unwrap().to_owned());
    config.waiting_tsv_path = Some(tsv.to_str().unwrap().to_owned());

    let cycle = run_watch_cycle_with_client(&config, 1, now, &EmptyGitHub)
        .await
        .expect("watch cycle");
    assert_eq!(cycle["digest"]["published"], true);

    let checks = parse(&fb(db, &["checks"], Some(mon.to_str().unwrap()), now).await);
    let items = checks["items"].as_array().unwrap();
    let ids: Vec<&str> = items.iter().filter_map(|i| i["id"].as_str()).collect();
    let unique: BTreeSet<&str> = ids.iter().copied().collect();
    assert_eq!(ids.len(), unique.len(), "duplicate ids in checks: {ids:?}");
    assert_eq!(
        ids.iter()
            .filter(|&&id| id == "host-overcap/pat-dev3")
            .count(),
        1
    );
    assert_eq!(
        ids.iter()
            .filter(|&&id| id == "dropped-owner-work/W1590")
            .count(),
        1
    );
    assert!(items.iter().any(|i| i["category"] == "verdict-format"));

    let seen = fb(
        db,
        &["seen", "latest"],
        Some(mon.to_str().unwrap()),
        now + 5,
    )
    .await;
    assert!(seen.succeeded(), "{}", seen.json());
    let seen_json = parse(&seen);
    assert_eq!(seen_json["partial"], false);
    assert_eq!(seen_json["unread_newer"], 0);
}

#[tokio::test]
async fn send_dry_run_preserves_shell_metacharacters_and_rejects_non_uuid_agent_ids() {
    let dir = tempdir().unwrap();
    let db_path = dir.path().join("coord.sqlite");
    let db = db_path.to_str().unwrap();
    let monitor_path = dir.path().join("monitor.json");
    fs::write(
        &monitor_path,
        json!({
            "observers": {
                "workers": [
                    {
                        "host": "pat-dev-ts",
                        "agents": [
                            {"id": "1e072669-aaaa-4444-bbbb-111111111111", "label": "WREP1", "status": "running"},
                            {"id": "not-a-uuid;id", "label": "WBAD1", "status": "running"}
                        ]
                    }
                ]
            }
        })
        .to_string(),
    )
    .unwrap();
    let mon = monitor_path.to_str().unwrap();

    let hostile = "FINDING: (foo) $(rm -rf /) 'single' \"double\" ; | &";
    let reply = fb(db, &["send", "WREP1", hostile, "--dry-run"], Some(mon), 100).await;
    assert!(reply.succeeded(), "{}", reply.json());
    let body = parse(&reply);
    assert_eq!(body["dry_run"], true);
    assert_eq!(body["id"], "1e072669-aaaa-4444-bbbb-111111111111");
    assert_eq!(body["message"], hostile);

    // Non-UUID agent IDs must be rejected before SSH (both dry-run and live).
    let bad_dry = fb(db, &["send", "WBAD1", "hello", "--dry-run"], Some(mon), 100).await;
    assert!(!bad_dry.succeeded(), "{}", bad_dry.json());
    assert_eq!(parse(&bad_dry)["error"], "invalid_input");

    let bad_live = fb(db, &["send", "WBAD1", "hello"], Some(mon), 100).await;
    assert!(!bad_live.succeeded(), "{}", bad_live.json());
    let bad_live_json = parse(&bad_live);
    assert_eq!(bad_live_json["error"], "invalid_input");
    assert!(
        bad_live_json["message"]
            .as_str()
            .unwrap()
            .contains("invalid worker UUID")
    );
}
