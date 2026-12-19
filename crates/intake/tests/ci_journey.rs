//! Integration tests for CI Journey SQLite storage, idempotent import, pre-v23 graceful reads,
//! and multi-project isolation.

use std::fs;

use coord_intake::{
    BudgetReadingInput, ImportSources, JourneyEntryInput, LedgerImportMode, add_journey_entry,
    get_ci_journey_entry, import_from_sources, ledger_bus, list_ci_journey, read_ci_journey_view,
    record_budget_reading,
};
use serde_json::Value;
use sqlx::{Connection as _, SqliteConnection};
use tempfile::tempdir;

const NOW: i64 = 1_797_600_000;

fn parse_ok(reply: &coord_intake::Reply) -> Value {
    assert!(
        reply.succeeded(),
        "expected ok reply, got: {}",
        reply.json()
    );
    serde_json::from_str(reply.json()).expect("valid json reply")
}

fn parse_err(reply: &coord_intake::Reply) -> Value {
    assert!(
        !reply.succeeded(),
        "expected refusal reply, got: {}",
        reply.json()
    );
    serde_json::from_str(reply.json()).expect("valid json error")
}

fn sample_reading(project: &str, ended_at: &str) -> BudgetReadingInput {
    BudgetReadingInput {
        project: Some(project.to_owned()),
        ended_at: ended_at.to_owned(),
        runner_min: 10,
        merged_prs: 1,
        min_per_merged: None,
        cancel_pct: 1.0,
        backend_queue_p90: 1.0,
        status: None,
        source: None,
    }
}

fn sample_entry(project: &str, title: &str, body: &str) -> JourneyEntryInput {
    JourneyEntryInput {
        project: Some(project.to_owned()),
        entry_date: None,
        title: title.to_owned(),
        body: body.to_owned(),
        category: None,
        prs: None,
        task_id: None,
        author: None,
        dedup_key: None,
    }
}

#[tokio::test]
async fn reading_upsert_and_daily_other_split() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db path");

    let r1 = parse_ok(
        &record_budget_reading(
            db_str,
            &BudgetReadingInput {
                runner_min: 3014,
                merged_prs: 25,
                cancel_pct: 2.8,
                backend_queue_p90: 20.9,
                status: Some("RED".into()),
                source: Some("cli".into()),
                ..sample_reading("team/app", "2026-12-15T00:30:00Z")
            },
            NOW,
        )
        .await,
    );
    assert_eq!(r1["perMerge"], 121);
    assert_eq!(r1["status"], "RED");

    // Upsert same (project, ended_at) replaces metrics cleanly.
    let r1_updated = parse_ok(
        &record_budget_reading(
            db_str,
            &BudgetReadingInput {
                runner_min: 900,
                merged_prs: 30,
                min_per_merged: Some(30),
                cancel_pct: 1.5,
                backend_queue_p90: 8.2,
                status: Some("ok".into()),
                ..sample_reading("team/app", "2026-12-15T00:30:00Z")
            },
            NOW + 60,
        )
        .await,
    );
    assert_eq!(r1_updated["minutes"], 900);
    assert_eq!(r1_updated["perMerge"], 30);
    assert_eq!(r1_updated["status"], "OK");

    // Zero merged PRs forces min_per_merged to NULL; non-daily cutoff goes into `other`.
    let zero_merged = parse_ok(
        &record_budget_reading(
            db_str,
            &BudgetReadingInput {
                runner_min: 42,
                merged_prs: 0,
                min_per_merged: Some(99),
                cancel_pct: 0.0,
                ..sample_reading("team/app", "2026-12-14T00:30:00Z")
            },
            NOW,
        )
        .await,
    );
    assert!(zero_merged["perMerge"].is_null());

    parse_ok(
        &record_budget_reading(
            db_str,
            &BudgetReadingInput {
                runner_min: 500,
                merged_prs: 10,
                min_per_merged: Some(50),
                cancel_pct: 12.4,
                backend_queue_p90: 19.0,
                status: Some("RED".into()),
                source: Some("mcp".into()),
                ..sample_reading("team/app", "2026-12-14T04:15:00Z")
            },
            NOW,
        )
        .await,
    );

    let view = read_ci_journey_view(db_str, Some("team/app"))
        .await
        .expect("non-empty view");
    let days = view["budget"]["days"].as_array().expect("days");
    assert_eq!(days.len(), 2);
    assert_eq!(days[0]["end"], "2026-12-14T00:30:00Z");
    assert!(days[0]["perMerge"].is_null());
    assert_eq!(days[1]["end"], "2026-12-15T00:30:00Z");
    assert_eq!(days[1]["minutes"], 900);
    assert_eq!(days[1]["status"], "OK");

    let other = view["budget"]["other"].as_array().expect("other");
    assert_eq!(other.len(), 1);
    assert_eq!(other[0]["end"], "2026-12-14T04:15:00Z");
    assert_eq!(other[0]["status"], "RED");
    assert_eq!(view["budget"]["invalid"], 0);

    let mut conn = SqliteConnection::connect(&format!("sqlite://{db_str}"))
        .await
        .expect("connect");
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(&mut conn)
        .await
        .expect("user_version");
    assert!(version >= 23, "expected user_version >= 23, got {version}");
}

#[tokio::test]
async fn reading_rejects_invalid_timestamps_percentages_and_statuses() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db path");

    for bad in [
        sample_reading("team/app", "2026-02-30T00:30:00Z"),
        sample_reading("team/app", "2026-12-15T00:30:00+00:00"),
        BudgetReadingInput {
            cancel_pct: 100.1,
            ..sample_reading("team/app", "2026-12-15T00:30:00Z")
        },
        BudgetReadingInput {
            status: Some("YELLOW".into()),
            ..sample_reading("team/app", "2026-12-15T00:30:00Z")
        },
    ] {
        let err = parse_err(&record_budget_reading(db_str, &bad, NOW).await);
        assert_eq!(err["error"], "invalid_input", "{err}");
    }
}

#[tokio::test]
async fn note_add_dedup_validation_and_show() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db path");

    let added = parse_ok(
        &add_journey_entry(
            db_str,
            &JourneyEntryInput {
                entry_date: Some("2026-12-15".into()),
                category: Some("change".into()),
                prs: Some("#2957, 2960, #2957".into()),
                task_id: Some("WCOH1".into()),
                author: Some("ci-bot".into()),
                ..sample_entry(
                    "team/app",
                    "Split Rust cargo cache",
                    "Separated test artifacts from build cache in PR #2957.",
                )
            },
            NOW,
        )
        .await,
    );
    let entry_id = added["id"].as_i64().expect("entry id");
    assert_eq!(added["prs"], "2957,2960");
    assert_eq!(added["taskId"], "WCOH1");
    assert_eq!(added["category"], "change");

    // Re-adding same (project, date, title) updates in place via deterministic dedup_key.
    let updated = parse_ok(
        &add_journey_entry(
            db_str,
            &JourneyEntryInput {
                entry_date: Some("2026-12-15".into()),
                category: Some("benchmark".into()),
                prs: Some("2957".into()),
                task_id: Some("WCOH1".into()),
                ..sample_entry(
                    "team/app",
                    "Split   Rust cargo cache",
                    "Updated measurement: saved 14 min per merged PR.",
                )
            },
            NOW + 300,
        )
        .await,
    );
    assert_eq!(updated["id"], entry_id);
    assert_eq!(updated["category"], "benchmark");
    assert_eq!(updated["author"], "main");
    assert_eq!(updated["updatedAt"], NOW + 300);

    let shown = parse_ok(&get_ci_journey_entry(db_str, Some("team/app"), entry_id).await);
    assert_eq!(shown["title"], "Split   Rust cargo cache");
    let missing = parse_err(&get_ci_journey_entry(db_str, Some("team/app"), 9999).await);
    assert_eq!(missing["error"], "not_found");

    for bad in [
        sample_entry("team/app", "   ", "valid"),
        JourneyEntryInput {
            body: String::new(),
            ..sample_entry("team/app", "valid", "valid")
        },
        JourneyEntryInput {
            category: Some("bogus".into()),
            ..sample_entry("team/app", "valid", "valid")
        },
        JourneyEntryInput {
            entry_date: Some("2026-02-30".into()),
            ..sample_entry("team/app", "valid", "valid")
        },
    ] {
        let err = parse_err(&add_journey_entry(db_str, &bad, NOW).await);
        assert_eq!(err["error"], "invalid_input", "{err}");
    }
}

#[tokio::test]
async fn idempotent_import_from_markdown_tsv_and_ledger_entries() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db path");

    let waiting_path = dir.path().join("waiting.tsv");
    let waiting_body = [
        "2026-12-14T00:31:22Z\tci-budget->main\tCI-BUDGET RED\t24h to 2026-12-14T00:30:00Z: 3014 runner-min, 25 merged, 121 min/merged PR (target 40), cancelled 2.8% (target <10), backend queue p90 20.9 min. RED: queue spike\t-",
        "2026-12-15T00:30:31Z\tci-budget->main\tCI-BUDGET OK\t24h to 2026-12-15T00:30:00Z: 900 runner-min, 30 merged, 30 min/merged PR (target 40), cancelled 1.2% (target <10), backend queue p90 8.2 min.\t-",
        "2026-12-15T00:35:00Z\tci-budget->main\tCI-BUDGET RED\t24h to 2026-12-15T00:30:00Z: malformed payload\t-",
    ]
    .join("\n");
    fs::write(&waiting_path, waiting_body).expect("write waiting.tsv");
    parse_ok(
        &ledger_bus::import_waiting_tsv(db_str, waiting_path.to_str().expect("waiting path")).await,
    );

    let tsv_path = dir.path().join("ci-budget.tsv");
    let tsv_body = [
        "2026-12-13T00:30:00Z\t640\t16\t40\t4.5\t11.0",
        "2026-12-14T00:30:00Z\t3014\t25\t121\t2.8\t20.9",
        "2026-12-14T06:00:00Z\t120\t0\t0\t0\t2.5",
        "bad-date\t10\t1\t10\t1.0\t1.0",
    ]
    .join("\n");
    fs::write(&tsv_path, tsv_body).expect("write budget tsv");

    let md_path = dir.path().join("ci-journey.md");
    let md_body = "\
# CI Journey Overview

Baseline target is 40 min/merged PR and <10% cancelled time.

## 2026-12-14 Queue incident on backend runners

Investigated spike in WCOH1 after #2957 and #2958.

### Root cause
```markdown
## Not a section heading
```
Concurrency groups cancelled stale runs too late.

## 2026-12-15 Cache benchmark results

Measured p90 queue drop to 8.2 min in PR #2962 (W1591).
";
    fs::write(&md_path, md_body).expect("write journal md");

    let sources = ImportSources {
        project: Some("team/app"),
        journal_md_path: Some(&md_path),
        budget_tsv_path: Some(&tsv_path),
        ledger: LedgerImportMode::Include,
    };

    let first_import = parse_ok(&import_from_sources(db_str, &sources, NOW).await);
    assert_eq!(first_import["tsvReadings"], 3);
    assert_eq!(first_import["tsvInvalid"], 1);
    assert_eq!(first_import["ledgerReadings"], 2);
    assert_eq!(first_import["ledgerInvalid"], 1);
    assert_eq!(first_import["journalEntries"], 3);

    // Re-running import must be 100% idempotent (zero duplicate rows).
    parse_ok(&import_from_sources(db_str, &sources, NOW + 120).await);

    let view = read_ci_journey_view(db_str, Some("team/app"))
        .await
        .expect("populated view");
    let days = view["budget"]["days"].as_array().expect("days");
    assert_eq!(days.len(), 3, "deduped daily readings: {view}");
    assert_eq!(days[0]["end"], "2026-12-13T00:30:00Z");
    assert_eq!(days[0]["status"], "OK");
    assert_eq!(days[1]["end"], "2026-12-14T00:30:00Z");
    assert_eq!(days[1]["status"], "RED");
    assert_eq!(days[2]["end"], "2026-12-15T00:30:00Z");
    assert_eq!(days[2]["status"], "OK");

    let other = view["budget"]["other"].as_array().expect("other");
    assert_eq!(other.len(), 1);
    assert!(other[0]["perMerge"].is_null());

    let entries = view["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 3, "idempotent journal entries: {view}");
    assert_eq!(entries[0]["title"], "CI Journey Overview");
    assert_eq!(entries[0]["date"], "");
    assert_eq!(entries[1]["date"], "2026-12-14");
    assert_eq!(entries[1]["category"], "incident");
    assert_eq!(entries[1]["prs"], "2957,2958");
    assert_eq!(entries[1]["taskId"], "WCOH1");
    let incident_body = entries[1]["body"].as_str().expect("body");
    assert!(incident_body.contains("### Root cause"));
    assert!(incident_body.contains("## Not a section heading"));
    assert_eq!(entries[2]["date"], "2026-12-15");
    assert_eq!(entries[2]["category"], "benchmark");
    assert_eq!(entries[2]["prs"], "2962");
    assert_eq!(entries[2]["taskId"], "W1591");
    assert!(
        view["journal"]
            .as_str()
            .expect("journal")
            .contains("## 2026-12-15 Cache benchmark results")
    );
}

#[tokio::test]
async fn pre_v23_database_and_missing_database_read_gracefully() {
    let dir = tempdir().expect("tempdir");
    let missing = dir.path().join("missing.sqlite");
    let missing_str = missing.to_str().expect("missing");
    assert!(
        read_ci_journey_view(missing_str, Some("team/app"))
            .await
            .is_none()
    );
    let empty_list = parse_ok(&list_ci_journey(missing_str, Some("team/app")).await);
    assert_eq!(empty_list["budget"]["days"].as_array().unwrap().len(), 0);
    assert_eq!(empty_list["entries"].as_array().unwrap().len(), 0);
    assert!(!missing.exists(), "read-only calls must not create DB");

    let legacy = dir.path().join("legacy.sqlite");
    let legacy_str = legacy.to_str().expect("legacy");
    let mut conn = SqliteConnection::connect(&format!("sqlite://{legacy_str}?mode=rwc"))
        .await
        .expect("create legacy db");
    sqlx::query("PRAGMA user_version = 22")
        .execute(&mut conn)
        .await
        .expect("set version 22");
    drop(conn);

    assert!(
        read_ci_journey_view(legacy_str, Some("team/app"))
            .await
            .is_none()
    );
    let pre_list = parse_ok(&list_ci_journey(legacy_str, Some("team/app")).await);
    assert_eq!(pre_list["entries"].as_array().unwrap().len(), 0);
    let pre_show = parse_err(&get_ci_journey_entry(legacy_str, Some("team/app"), 1).await);
    assert_eq!(pre_show["error"], "not_found");
}

#[tokio::test]
async fn multi_repo_isolation_keeps_projects_strictly_separate() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db path");

    for (project, minutes, body) in [
        ("acme/alpha", 200, "Alpha cache note"),
        ("acme/beta", 800, "Beta cache note"),
    ] {
        parse_ok(
            &record_budget_reading(
                db_str,
                &BudgetReadingInput {
                    runner_min: minutes,
                    merged_prs: 10,
                    cancel_pct: 2.0,
                    backend_queue_p90: 6.0,
                    status: Some("OK".into()),
                    source: Some("cli".into()),
                    ..sample_reading(project, "2026-12-15T00:30:00Z")
                },
                NOW,
            )
            .await,
        );
        parse_ok(
            &add_journey_entry(
                db_str,
                &JourneyEntryInput {
                    entry_date: Some("2026-12-15".into()),
                    category: Some("change".into()),
                    ..sample_entry(project, "Cache note", body)
                },
                NOW,
            )
            .await,
        );
    }

    let alpha = read_ci_journey_view(db_str, Some("acme/alpha"))
        .await
        .expect("alpha");
    let beta = read_ci_journey_view(db_str, Some("acme/beta"))
        .await
        .expect("beta");
    let gamma = read_ci_journey_view(db_str, Some("acme/gamma")).await;

    assert_eq!(alpha["budget"]["days"].as_array().unwrap().len(), 1);
    assert_eq!(alpha["budget"]["days"][0]["minutes"], 200);
    assert_eq!(alpha["entries"][0]["body"], "Alpha cache note");

    assert_eq!(beta["budget"]["days"].as_array().unwrap().len(), 1);
    assert_eq!(beta["budget"]["days"][0]["minutes"], 800);
    assert_eq!(beta["entries"][0]["body"], "Beta cache note");

    assert!(gamma.is_none());
}
