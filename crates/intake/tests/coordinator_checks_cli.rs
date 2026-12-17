//! Integration tests for CI health, brief handoff validation, and deterministic coordinator rules.

use serde_json::{Value, json};

#[test]
fn ci_health_reports_named_block_signals_and_single_monitor_stopped_check() {
    let monitor_json = json!({
        "at": 1_797_479_459_i64,
        "ci": {
            "at": 1_797_479_459_i64,
            "hosts": {
                "pat-dev-ts": {
                    "at": 1_797_479_459_i64,
                    "state": "clear",
                    "flags": [],
                    "total": 62_965,
                    "free": 51_591,
                    "suites": []
                },
                "pat-dev3-ts": {
                    "at": 1_797_479_459_i64,
                    "state": "defer-heavy",
                    "flags": [],
                    "total": 64_219,
                    "free": 21_288,
                    "suites": [
                        {
                            "name": "Rsh.Erp.Architecture.Tests",
                            "count": 1,
                            "anon": 7_806,
                            "locations": 1
                        }
                    ]
                }
            },
            "history": []
        }
    })
    .to_string();

    let live_reply = coord_intake::ci_health(&monitor_json, 1_797_479_500);
    assert!(live_reply.succeeded());
    let live: Value = serde_json::from_str(live_reply.json()).expect("valid json");
    assert_eq!(live["liveness"], "live");
    assert_eq!(live["admissible_hosts"], json!(["pat-dev-ts"]));
    assert_eq!(
        live["hosts"]["pat-dev3-ts"]["block_signal"],
        "CI pressure: defer-heavy (7806 MiB tests, Rsh.Erp.Architecture.Tests 7806 MiB)"
    );

    let stopped_reply = coord_intake::ci_health(&monitor_json, 1_797_479_459 + 600);
    assert!(stopped_reply.succeeded());
    let stopped: Value = serde_json::from_str(stopped_reply.json()).expect("valid json");
    assert_eq!(stopped["liveness"], "stopped");
    assert_eq!(stopped["admissible_hosts"], json!([]));
    let checks = stopped["checks"].as_array().expect("checks array");
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0]["id"], "monitor/stopped");
    assert!(
        checks[0]["action"]
            .as_str()
            .expect("action")
            .contains("restart the coord watch service")
    );
}

#[test]
fn check_brief_rejects_missing_handoff_files_with_non_zero_reply_and_allows_present() {
    let refuse_input = json!({
        "picked_host": "pat-dev3",
        "brief_text": "Inspect ~/handoff/wci9/plan.md before editing.",
        "host_files": {
            "pat-dev": ["~/handoff/wci9/plan.md"],
            "pat-dev3": []
        }
    })
    .to_string();

    let refused = coord_intake::check_brief(&refuse_input);
    assert!(!refused.succeeded());
    let parsed: Value = serde_json::from_str(refused.json()).expect("valid json");
    assert_eq!(parsed["decision"], "refuse");
    assert_eq!(parsed["missing"][0]["path"], "~/handoff/wci9/plan.md");
    assert_eq!(parsed["missing"][0]["found_on_hosts"], json!(["pat-dev"]));

    let allow_input = json!({
        "picked_host": "pat-dev",
        "brief_text": "Inspect ~/handoff/wci9/plan.md before editing.",
        "host_files": {
            "pat-dev": ["~/handoff/wci9/plan.md"],
            "pat-dev3": []
        }
    })
    .to_string();
    let allowed = coord_intake::check_brief(&allow_input);
    assert!(allowed.succeeded());
    let ok: Value = serde_json::from_str(allowed.json()).expect("valid json");
    assert_eq!(ok["decision"], "allow");
}

#[test]
fn check_rules_combines_all_deterministic_coordinator_checks() {
    let waiting_tsv = "\
2026-12-17T03:28:00Z\tR3003->main\tVERDICT APPROVE\t#3003 a1b2c3d4: release notes ok\t-
2026-12-17T03:00:00Z\tWSTALL->main\tREADY\t#3010 READY at 0123abcd\t-
";
    let payload = json!({
        "waiting_tsv": waiting_tsv,
        "release_runs": [{
            "run_id": "rel-26",
            "name": "Main backend full 0.26.0",
            "runner_labels": ["ci-full"],
            "status": "in_progress"
        }],
        "pr_runs": [{
            "run_id": "pr-88",
            "name": "PR backend",
            "pr_number": 3001,
            "runner_labels": ["ci-backend"],
            "status": "queued"
        }],
        "posted_etas": [{
            "id": "eta-1",
            "quoted_secs": 9600,
            "empty_queue_secs": 3000,
            "prior_queue_wait_secs": 6600
        }],
        "ready_prs": [{
            "pr_number": 3010,
            "task_id": "W1510",
            "sender": "WSTALL",
            "ready_text": "#3010 READY at 0123abcd: tests green",
            "covered_tests": ["BookingEditStatementBudgetTests"]
        }],
        "verify_passes": [{
            "pr_number": 2818,
            "sender": "VITV5",
            "surface": "ui",
            "verdict_text": "VERDICT PASS: geometry audit clean, without mockup"
        }],
        "release_approvals": [{
            "task_id": "WREL5",
            "release_tag": "0.26.0",
            "candidate_built_at_secs": 1_797_470_000_i64,
            "approval_requested_at_secs": 1_797_473_600_i64
        }],
        "review_launches": [],
        "workers": [{
            "worker_id": "WDEAD",
            "host": "pat-dev2",
            "launched_at_secs": 1_797_479_000_i64,
            "first_tool_call_at_secs": null
        }]
    })
    .to_string();

    let reply = coord_intake::check_rules(&payload, 1_797_479_500);
    assert!(reply.succeeded());
    let parsed: Value = serde_json::from_str(reply.json()).expect("valid json");
    assert_eq!(parsed["parsed_ledger_rows"], 2);
    let categories: Vec<&str> = parsed["findings"]
        .as_array()
        .expect("findings array")
        .iter()
        .filter_map(|row| row["category"].as_str())
        .collect();
    for expected in [
        "verdict-format",
        "ci-starvation",
        "eta-queue-wait",
        "sql-budget",
        "ui-verify",
        "late-approval",
        "sla-reply",
        "sla-review-launch",
        "sla-first-tool",
    ] {
        assert!(
            categories.contains(&expected),
            "missing expected finding category {expected} in {categories:?}"
        );
    }
}

#[test]
fn ci_health_unified_admissible_hosts_matches_admit_and_check_rules_defaults_to_active() {
    let snapshot = json!({
        "at": 1_797_479_459_i64,
        "ci": {
            "at": 1_797_479_459_i64,
            "hosts": {
                "pat-ci": { "at": 1_797_479_459_i64, "state": "clear", "flags": [], "suites": [] },
                "pat-dev-ts": { "at": 1_797_479_459_i64, "state": "clear", "flags": [], "suites": [] },
                "pat-dev3-ts": { "at": 1_797_479_459_i64, "state": "clear", "flags": [], "suites": [] },
                "pat-dev4": { "at": 1_797_479_459_i64, "state": "clear", "flags": [], "suites": [] }
            },
            "history": []
        },
        "observers": {
            "workers": [
                {
                    "host": "pat-dev-ts",
                    "at": 1_797_479_459_i64,
                    "status": "ok",
                    "placement": { "name": "pat-dev", "reasons": [] }
                },
                {
                    "host": "pat-dev3-ts",
                    "at": 1_797_479_459_i64,
                    "status": "ok",
                    "placement": { "name": "pat-dev3", "reasons": ["worker cap 7/5"] }
                },
                {
                    "host": "pat-dev4",
                    "at": 1_797_479_459_i64,
                    "status": "no-cli",
                    "placement": null
                }
            ]
        }
    })
    .to_string();

    let reply = coord_intake::ci_health(&snapshot, 1_797_479_500);
    assert!(reply.succeeded());
    let parsed: Value = serde_json::from_str(reply.json()).expect("valid json");
    assert_eq!(parsed["admissible_hosts"], json!(["pat-dev"]));

    let ledger = "\
2026-11-15T10:00:00Z\tR2477->main\tVERDICT APPROVE\t#2477 old november noise\t-
2026-12-17T03:52:29Z\tmain->all\tPASS\tmain pass\t-
2026-12-17T04:00:00Z\tWNEW->main\tQUESTION\tneed reply\t-
";
    let active_reply = coord_intake::check_rules(
        &json!({ "waiting_tsv": ledger, "open_prs": [3001] }).to_string(),
        1_797_481_200,
    );
    assert!(active_reply.succeeded());
    let active: Value = serde_json::from_str(active_reply.json()).expect("valid json");
    assert_eq!(active["scope"], "active");
    assert_eq!(active["count"], 1);
    assert_eq!(active["findings"][0]["category"], "sla-reply");

    let full_reply = coord_intake::check_rules(
        &json!({ "waiting_tsv": ledger, "scope": "full" }).to_string(),
        1_797_481_200,
    );
    assert!(full_reply.succeeded());
    let full: Value = serde_json::from_str(full_reply.json()).expect("valid json");
    assert_eq!(full["scope"], "full");
    assert_eq!(full["count"], 2);
}
