//! Integration tests for the Scheduled Owner Summary Page store and query engine.

use coord_intake::{
    OWNER_SUMMARY_SCHEMA_VERSION, SummaryReadState, get_calendar_month, get_day_briefings,
    publish_summary, record_missed_slot, resolve_project, search_briefings, set_summary_read,
};
use serde_json::{Value, json};
use tempfile::tempdir;

/// `2026-04-17T02:30:00Z` == `2026-04-17T09:30:00+07:00` (between 06:00 and 12:00 BKK).
const NOW_2026_04_17_0930_BKK: i64 = 1_776_393_000;

fn parse_reply(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid reply json")
}

fn sample_edition(date: &str, slot: &str, takeaway: &str) -> Value {
    json!({
        "date": date,
        "slot": slot,
        "headline": {
            "takeaway": takeaway,
            "kpis": {
                "live_prod": { "value": "0.26.3", "note": "8e4c2a1 · healthy" },
                "merged_since_last": { "value": "+2", "note": "Queued for 0.26.4" },
                "needs_ok": { "value": 1, "note": "1 gates cut" },
                "at_risk": { "value": 1, "note": "1 held" }
            }
        },
        "release_pulse": {
            "live_version": "0.26.3",
            "next_version": "0.26.4",
            "candidate_status": "approvals_needed"
        },
        "decisions": [
            {
                "id": "DEC-3010",
                "task_id": "RSH-418",
                "pr": 3010,
                "question": "Approve Itinerary v5 drag-and-drop and PDF export for 0.26.4?"
            }
        ],
        "moved": {
            "shipped_to_prod": [
                {
                    "version": "0.26.3",
                    "commit": "8e4c2a1",
                    "summary": "Booking sell-price query speedup",
                    "prs": [3004, 3006]
                }
            ],
            "merged_ready": [
                {
                    "pr": 3015,
                    "task_id": "RSH-424",
                    "category": "Feature",
                    "title": "Supplier invoice CSV export with VAT breakdown"
                }
            ],
            "notable_progress": []
        },
        "risks": [
            {
                "id": "RSK-0600-1",
                "status": "held",
                "title": "Transfers language picker awaiting locale call",
                "ref": "#3011 · RSH-415",
                "impact": "Parked off 0.26.4 merge train"
            }
        ],
        "next_shift": {
            "title": "Morning shift plan",
            "items": [
                { "order": 1, "mode": "gated", "gate_ref": "DEC-3010", "title": "Cut 0.26.4 candidate" }
            ]
        }
    })
}

async fn seed_multi_day_history(db_str: &str) -> Value {
    let missed = record_missed_slot(
        db_str,
        None,
        "2026-04-14",
        "06:00",
        "Mac mini host reboot overlapped 06:00 window.",
        NOW_2026_04_17_0930_BKK - 3 * 86_400,
    )
    .await;
    assert!(missed.succeeded(), "{}", missed.json());

    let mut d14_midday = sample_edition(
        "2026-04-14",
        "12:00",
        "Catch-up midday pulse after host reboot.",
    );
    d14_midday["moved"]["shipped_to_prod"] = json!([]);
    d14_midday["decisions"] = json!([]);
    d14_midday["headline"]["kpis"]["live_prod"]["value"] = json!("0.26.2");
    assert!(
        publish_summary(
            db_str,
            &d14_midday.to_string(),
            NOW_2026_04_17_0930_BKK - 3 * 86_400 + 3600
        )
        .await
        .succeeded(),
        "publish 2026-04-14 midday summary"
    );

    let mut d16_eve = sample_edition(
        "2026-04-16",
        "21:00",
        "0.26.2 shipped cleanly at 11:45 BKK.",
    );
    d16_eve["moved"]["shipped_to_prod"] = json!([{
        "version": "0.26.2",
        "commit": "41b9e02",
        "summary": "Hotel allotment date-range edge case fix",
        "prs": [3001, 3002]
    }]);
    assert!(
        publish_summary(
            db_str,
            &d16_eve.to_string(),
            NOW_2026_04_17_0930_BKK - 45_000
        )
        .await
        .succeeded(),
        "publish 2026-04-16 evening summary"
    );

    let d17_morning = sample_edition(
        "2026-04-17",
        "06:00",
        "0.26.3 shipped overnight; two quick nods ready for coffee.",
    );
    let pub_reply =
        publish_summary(db_str, &d17_morning.to_string(), NOW_2026_04_17_0930_BKK).await;
    assert!(pub_reply.succeeded(), "{}", pub_reply.json());
    parse_reply(&pub_reply)
}

#[tokio::test]
async fn day_view_and_calendar_cover_published_missed_pending_and_empty() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();

    let default_project = resolve_project(None);
    let pub_val = seed_multi_day_history(db_str).await;
    assert_eq!(pub_val["edition_id"], "2026-04-17-0600");
    assert_eq!(pub_val["project"], default_project);
    assert_eq!(pub_val["shipped"], true);
    assert_eq!(
        pub_val["edition"]["schema_version"],
        OWNER_SUMMARY_SCHEMA_VERSION
    );

    let today = parse_reply(&get_day_briefings(db_str, None, None, NOW_2026_04_17_0930_BKK).await);
    assert_eq!(today["schema_version"], OWNER_SUMMARY_SCHEMA_VERSION);
    assert_eq!(today["project"], default_project);
    assert_eq!(today["today_date"], "2026-04-17");
    assert_eq!(today["date"], "2026-04-17");
    assert_eq!(today["latest_date"], "2026-04-17");
    assert_eq!(today["prev_date"], "2026-04-16");
    assert_eq!(today["next_date"], Value::Null);
    assert_eq!(today["unread_today"], 1);
    assert_eq!(today["slots"]["06:00"]["status"], "published");
    assert_eq!(today["slots"]["06:00"]["edition_id"], "2026-04-17-0600");
    assert_eq!(today["slots"]["06:00"]["read"], false);
    assert_eq!(today["slots"]["12:00"]["status"], "pending");
    assert_eq!(today["slots"]["21:00"]["status"], "pending");
    assert_eq!(today["editions"].as_array().unwrap().len(), 1);
    assert_eq!(today["editions"][0]["read"], false);
    assert_eq!(today["editions"][0]["read_at"], Value::Null);

    let d14 = parse_reply(
        &get_day_briefings(db_str, None, Some("2026-04-14"), NOW_2026_04_17_0930_BKK).await,
    );
    assert_eq!(d14["prev_date"], Value::Null);
    assert_eq!(d14["next_date"], "2026-04-16");
    assert_eq!(d14["slots"]["06:00"]["status"], "missed");
    assert_eq!(
        d14["slots"]["06:00"]["reason"],
        "Mac mini host reboot overlapped 06:00 window."
    );
    assert_eq!(d14["slots"]["12:00"]["status"], "published");
    assert_eq!(d14["slots"]["21:00"]["status"], "empty");

    let cal = parse_reply(
        &get_calendar_month(db_str, None, Some("2026-04"), NOW_2026_04_17_0930_BKK).await,
    );
    assert_eq!(cal["month"], "2026-04");
    assert_eq!(cal["days"]["2026-04-14"]["06:00"]["status"], "missed");
    assert_eq!(cal["days"]["2026-04-14"]["12:00"]["shipped"], false);
    assert_eq!(cal["days"]["2026-04-14"]["21:00"]["status"], "none");
    assert_eq!(cal["days"]["2026-04-17"]["06:00"]["shipped"], true);
}

#[tokio::test]
async fn search_matches_versions_prs_tasks_and_empty_query() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let _ = seed_multi_day_history(db_str).await;

    let by_ver = parse_reply(&search_briefings(db_str, None, "0.26.2", None).await);
    assert_eq!(by_ver["total"], 2);
    assert_eq!(by_ver["matches"][0]["edition_id"], "2026-04-16-2100");
    assert_eq!(by_ver["matches"][0]["shipped_version"], "0.26.2");

    let by_pr = parse_reply(&search_briefings(db_str, None, "#3015", None).await);
    assert_eq!(by_pr["total"], 3);

    let by_multi = parse_reply(&search_briefings(db_str, None, "0.26.2 allotment", None).await);
    assert_eq!(by_multi["total"], 1);
    assert_eq!(by_multi["matches"][0]["edition_id"], "2026-04-16-2100");

    let by_task = parse_reply(&search_briefings(db_str, None, "rsh-418", Some(1)).await);
    assert_eq!(by_task["total"], 2);
    assert_eq!(by_task["matches"].as_array().unwrap().len(), 1);

    let all_pub = parse_reply(&search_briefings(db_str, None, "", Some(10)).await);
    assert_eq!(all_pub["total"], 3);
    assert_eq!(all_pub["matches"][0]["edition_id"], "2026-04-17-0600");
    assert_eq!(all_pub["matches"][2]["edition_id"], "2026-04-14-1200");
}

#[tokio::test]
async fn read_state_and_idempotent_republish_rules() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let pub_val = seed_multi_day_history(db_str).await;

    // Mark read -> unread_today drops to 0.
    let mark = set_summary_read(
        db_str,
        "2026-04-17-0600",
        SummaryReadState::Read,
        NOW_2026_04_17_0930_BKK + 60,
    )
    .await;
    assert!(mark.succeeded(), "{}", mark.json());
    let after_read =
        parse_reply(&get_day_briefings(db_str, None, None, NOW_2026_04_17_0930_BKK + 60).await);
    assert_eq!(after_read["unread_today"], 0);
    assert_eq!(after_read["slots"]["06:00"]["read"], true);
    assert_eq!(
        after_read["editions"][0]["read_at"],
        NOW_2026_04_17_0930_BKK + 60
    );

    // Re-publish exact stored edition -> read_at preserved.
    let stored_edition = pub_val["edition"].to_string();
    assert!(
        publish_summary(db_str, &stored_edition, NOW_2026_04_17_0930_BKK + 120)
            .await
            .succeeded()
    );
    let after_same =
        parse_reply(&get_day_briefings(db_str, None, None, NOW_2026_04_17_0930_BKK + 120).await);
    assert_eq!(after_same["unread_today"], 0);
    assert_eq!(after_same["editions"][0]["read"], true);

    // Re-publish updated takeaway -> read_at resets to NULL.
    let updated = sample_edition("2026-04-17", "06:00", "Updated morning takeaway.");
    assert!(
        publish_summary(db_str, &updated.to_string(), NOW_2026_04_17_0930_BKK + 180)
            .await
            .succeeded()
    );
    let after_change =
        parse_reply(&get_day_briefings(db_str, None, None, NOW_2026_04_17_0930_BKK + 180).await);
    assert_eq!(after_change["unread_today"], 1);
    assert_eq!(after_change["editions"][0]["read"], false);
    assert_eq!(after_change["editions"][0]["read_at"], Value::Null);

    // Missing edition returns not_found.
    let missing = set_summary_read(
        db_str,
        "2099-01-01-0600",
        SummaryReadState::Read,
        NOW_2026_04_17_0930_BKK,
    )
    .await;
    assert!(!missing.succeeded());
    assert_eq!(parse_reply(&missing)["error"], "not_found");
}

#[tokio::test]
async fn validation_rejects_bad_inputs_and_over_three_decisions() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();

    let mut too_many = sample_edition("2026-04-17", "06:00", "Too many decisions");
    too_many["decisions"] = json!([
        { "id": "D1", "question": "Q1" },
        { "id": "D2", "question": "Q2" },
        { "id": "D3", "question": "Q3" },
        { "id": "D4", "question": "Q4" }
    ]);
    let reply = publish_summary(db_str, &too_many.to_string(), NOW_2026_04_17_0930_BKK).await;
    assert!(!reply.succeeded());
    let err = parse_reply(&reply);
    assert_eq!(err["error"], "invalid_input");
    assert!(err["message"].as_str().unwrap().contains("at most 3"));

    let bad_slot = sample_edition("2026-04-17", "15:00", "Bad slot");
    assert!(
        !publish_summary(db_str, &bad_slot.to_string(), NOW_2026_04_17_0930_BKK)
            .await
            .succeeded()
    );

    let bad_date = sample_edition("2026-02-29", "06:00", "Not a leap year");
    assert!(
        !publish_summary(db_str, &bad_date.to_string(), NOW_2026_04_17_0930_BKK)
            .await
            .succeeded()
    );

    let empty_takeaway = sample_edition("2026-04-17", "06:00", "   ");
    assert!(
        !publish_summary(db_str, &empty_takeaway.to_string(), NOW_2026_04_17_0930_BKK)
            .await
            .succeeded()
    );

    assert!(
        !record_missed_slot(
            db_str,
            None,
            "2026-04-17",
            "06:00",
            "  ",
            NOW_2026_04_17_0930_BKK
        )
        .await
        .succeeded()
    );

    // Read-only queries against a non-existent DB succeed without creating the file.
    let day = get_day_briefings(db_str, None, None, NOW_2026_04_17_0930_BKK).await;
    assert!(day.succeeded());
    assert_eq!(parse_reply(&day)["unread_today"], 0);
    let cal = get_calendar_month(db_str, None, Some("2026-04"), NOW_2026_04_17_0930_BKK).await;
    assert!(cal.succeeded());
    let search = search_briefings(db_str, None, "0.26", None).await;
    assert!(search.succeeded());
    assert!(!db.exists(), "read-only queries must not create database");
}

#[tokio::test]
async fn explicit_project_overrides_default_and_stays_isolated() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();

    let default_project = resolve_project(None);
    let explicit_project = "acme/explicit-override";
    assert_ne!(default_project, explicit_project);

    let default_ed = sample_edition("2026-04-17", "06:00", "Default project takeaway.");
    let default_reply =
        publish_summary(db_str, &default_ed.to_string(), NOW_2026_04_17_0930_BKK).await;
    assert!(default_reply.succeeded(), "{}", default_reply.json());
    let default_pub = parse_reply(&default_reply);
    assert_eq!(default_pub["project"], default_project);

    let mut explicit_ed = sample_edition("2026-04-17", "12:00", "Explicit project takeaway.");
    explicit_ed["project"] = json!(explicit_project);
    let explicit_reply =
        publish_summary(db_str, &explicit_ed.to_string(), NOW_2026_04_17_0930_BKK).await;
    assert!(explicit_reply.succeeded(), "{}", explicit_reply.json());
    let explicit_pub = parse_reply(&explicit_reply);
    assert_eq!(explicit_pub["project"], explicit_project);

    let explicit_day = parse_reply(
        &get_day_briefings(
            db_str,
            Some(explicit_project),
            None,
            NOW_2026_04_17_0930_BKK,
        )
        .await,
    );
    assert_eq!(explicit_day["project"], explicit_project);
    assert_eq!(
        explicit_day["editions"][0]["headline"]["takeaway"],
        "Explicit project takeaway."
    );

    let default_day =
        parse_reply(&get_day_briefings(db_str, None, None, NOW_2026_04_17_0930_BKK).await);
    assert_eq!(default_day["project"], default_project);
    assert_eq!(
        default_day["editions"][0]["headline"]["takeaway"],
        "Default project takeaway."
    );
}

const CUSTOM_REPO_PROBE_ENV: &str = "COORD_TEST_OWNER_SUMMARY_CUSTOM_REPO";

#[tokio::test]
async fn custom_tracker_repo_env_drives_default_and_short_name_normalization() {
    if std::env::var(CUSTOM_REPO_PROBE_ENV).is_ok() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("coord.sqlite");
        let db_str = db.to_str().unwrap();
        assert_eq!(resolve_project(None), "acme/custom-repo");

        let omitted = sample_edition("2026-04-17", "06:00", "Omitted project uses custom env.");
        let omitted_pub = parse_reply(
            &publish_summary(db_str, &omitted.to_string(), NOW_2026_04_17_0930_BKK).await,
        );
        assert_eq!(omitted_pub["project"], "acme/custom-repo");

        let mut short_ed = sample_edition("2026-04-17", "12:00", "Short name normalizes.");
        short_ed["project"] = json!("custom-repo");
        let short_pub = parse_reply(
            &publish_summary(db_str, &short_ed.to_string(), NOW_2026_04_17_0930_BKK).await,
        );
        assert_eq!(short_pub["project"], "acme/custom-repo");

        let mut explicit_ed = sample_edition("2026-04-17", "21:00", "Explicit wins over env.");
        explicit_ed["project"] = json!("other/override");
        let explicit_pub = parse_reply(
            &publish_summary(db_str, &explicit_ed.to_string(), NOW_2026_04_17_0930_BKK).await,
        );
        assert_eq!(explicit_pub["project"], "other/override");
        return;
    }

    let exe = std::env::current_exe().expect("current test exe");
    let output = std::process::Command::new(&exe)
        .args([
            "--exact",
            "custom_tracker_repo_env_drives_default_and_short_name_normalization",
            "--nocapture",
        ])
        .env(CUSTOM_REPO_PROBE_ENV, "1")
        .env("COORD_TRACKER_REPO", "acme/custom-repo")
        .env_remove("COORD_REPO")
        .output()
        .expect("spawn custom repo probe");
    assert!(
        output.status.success(),
        "custom repo probe failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}
