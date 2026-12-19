//! Integration tests for Coord Studies (`0024_studies.sql`, single-writer store, CLI, HTML export,
//! digestibility gates, and pre-v24 graceful degradation).

use coord_intake::{
    StudyDocumentError, StudyHtmlTheme, StudyListFilter, VisualMode, get_study, list_studies,
    render_study_document_html, study_cli,
};
use serde_json::{Value, json};
use sqlx::{Connection as _, SqliteConnection};
use tempfile::tempdir;

fn parse_reply(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

fn s(items: &[&str]) -> Vec<String> {
    items.iter().map(|v| (*v).to_owned()).collect()
}

fn valid_visual_payload() -> Value {
    json!({
        "schema": "coord.study_visual.v1",
        "blocks": [
            {
                "type": "MetricStrip",
                "items": [
                    { "label": "p95 PR time", "value": "18m -> 7m", "note": "-61%", "tone": "good" },
                    { "label": "Runner min", "value": "-58%", "note": "74m -> 31m", "tone": "good" }
                ]
            },
            {
                "type": "BenchmarkCompare",
                "title": "Measured CI Impact",
                "items": [
                    { "label": "p95 PR wall-clock", "before": 1120, "after": 435, "unit": "s", "beforeLabel": "18m 40s", "afterLabel": "7m 15s", "delta": "-61%", "tone": "good" }
                ]
            },
            {
                "type": "FindingCards",
                "title": "Actionable Audit Findings"
            },
            {
                "type": "EvidenceDrawer",
                "title": "Raw Profiler Output",
                "summary": "Collapsed evidence",
                "defaultOpen": false,
                "items": [
                    { "kind": "code", "title": "ci.yml", "language": "text", "content": "x".repeat(600) }
                ]
            }
        ]
    })
}

async fn seed_four_studies(db_str: &str, now: i64) -> Value {
    let usage = study_cli(db_str, &[], now).await;
    assert!(usage.succeeded(), "usage call must succeed");
    assert!(
        parse_reply(&usage)["commands"].is_array(),
        "usage must include commands array"
    );

    let a1 = study_cli(
        db_str,
        &s(&[
            "create",
            "audit",
            "--project",
            "acme/demo",
            "--domain",
            "ci",
            "--title",
            "Backend CI Footprint Audit",
            "--ask",
            "Cut PR latency under 10m",
            "--who",
            "WCI1",
        ]),
        now,
    )
    .await;
    assert!(a1.succeeded(), "{}", a1.json());
    let a1_val = parse_reply(&a1);
    assert_eq!(a1_val["id"], "AUD-001", "first audit ID");
    assert_eq!(a1_val["status"], "in_progress", "assigned audit status");
    assert_eq!(a1_val["project"], "acme/demo", "project matches explicit");
    assert_eq!(
        a1_val["html_digest"]
            .as_str()
            .expect("html_digest str")
            .len(),
        64,
        "sha256 hex digest length"
    );

    for (args, expected_id, expected_status) in [
        (
            s(&[
                "create",
                "audit",
                "--project",
                "acme/demo",
                "--domain",
                "security",
                "--title",
                "Auth Hardening Audit",
            ]),
            "AUD-002",
            "queued",
        ),
        (
            s(&[
                "create",
                "plan",
                "--project",
                "acme/demo",
                "--domain",
                "architecture",
                "--title",
                "Modular Monolith Plan",
            ]),
            "PLN-001",
            "queued",
        ),
        (
            s(&[
                "create",
                "research",
                "--project",
                "acme/demo",
                "--domain",
                "database",
                "--title",
                "SQLite WAL Concurrency Study",
            ]),
            "RES-001",
            "queued",
        ),
    ] {
        let reply = study_cli(db_str, &args, now + 10).await;
        assert!(reply.succeeded(), "{}", reply.json());
        let val = parse_reply(&reply);
        assert_eq!(val["id"], expected_id, "sequential study ID");
        assert_eq!(val["status"], expected_status, "initial study status");
    }
    a1_val
}

async fn populate_findings_and_publish(dir: &std::path::Path, db_str: &str, now: i64) -> Value {
    let blocked = study_cli(
        db_str,
        &s(&["update", "AUD-001", "--status", "ready_for_review"]),
        now + 40,
    )
    .await;
    assert!(!blocked.succeeded(), "ready_for_review gate must block");
    assert!(
        blocked.json().contains("executive_summary"),
        "missing summary error: {}",
        blocked.json()
    );

    let findings_file = dir.join("findings.json");
    let findings_batch = json!([
        {
            "code": "C1",
            "severity": "critical",
            "title": "Cold EF migrations on 6 shards",
            "evidence": "backend-ci.yml:114 adds 4m10s per shard",
            "proposed_fix": "Bootstrap from a Postgres template DB"
        },
        {
            "code": "C2",
            "severity": "high",
            "title": "Uncached NuGet restores",
            "evidence": "Every shard re-downloads 420 MB",
            "proposed_fix": "Enable lockfile-keyed NuGet cache",
            "status": "accepted"
        },
        {
            "code": "M1",
            "severity": "medium",
            "title": "Duplicate lint pass",
            "evidence": "Runs twice on PR push",
            "proposed_fix": "Collapse into single workflow job"
        }
    ]);
    std::fs::write(&findings_file, findings_batch.to_string()).expect("write findings");
    let from_json_arg = format!("@{}", findings_file.display());

    let added = study_cli(
        db_str,
        &s(&["finding", "add", "AUD-001", "--from-json", &from_json_arg]),
        now + 50,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());
    let f_val = parse_reply(&added);
    assert_eq!(
        f_val["findings"].as_array().expect("findings array").len(),
        3,
        "batch findings count"
    );
    assert_eq!(f_val["findings"][0]["code"], "C1", "critical sorted first");
    assert_eq!(
        f_val["findings_summary"]["open_critical"], 1,
        "open critical rollup"
    );
    assert_eq!(
        f_val["findings_summary"]["open_high"], 1,
        "open high rollup"
    );
    assert_eq!(
        f_val["findings_summary"]["unstaffed_accepted_p0_p1"], 1,
        "unstaffed accepted p0/p1 rollup"
    );

    let visual_file = dir.join("visual.json");
    std::fs::write(&visual_file, valid_visual_payload().to_string()).expect("write visual");
    let visual_arg = format!("@{}", visual_file.display());
    let ready = study_cli(
        db_str,
        &s(&[
            "update",
            "AUD-001",
            "--status",
            "ready_for_review",
            "--summary",
            "Backend CI spends 61% of runner minutes on cold migrations and uncached restores.",
            "--recommendation",
            "Approve C1 (Postgres template DB) and C2 (NuGet lockfile cache) for W1642.",
            "--visual-json",
            &visual_arg,
            "--artifact",
            "reports/studies/AUD-001/report.md",
            "--reviewer",
            "main",
        ]),
        now + 60,
    )
    .await;
    assert!(ready.succeeded(), "{}", ready.json());
    parse_reply(&ready)
}

#[tokio::test]
async fn sequential_ids_lifecycle_cli_findings_links_supersede_and_render() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db str");
    let now = 1_765_000_000_i64;

    let a1_val = seed_four_studies(db_str, now).await;
    let ready_val = populate_findings_and_publish(dir.path(), db_str, now).await;
    assert_eq!(ready_val["status"], "ready_for_review");
    assert_eq!(ready_val["visual_block_count"], 4);
    assert_ne!(ready_val["html_digest"], a1_val["html_digest"]);

    let tasked_no_id = study_cli(
        db_str,
        &s(&["finding", "set", "AUD-001", "C2", "--status", "tasked"]),
        now + 70,
    )
    .await;
    assert!(!tasked_no_id.succeeded());
    assert!(tasked_no_id.json().contains("--task"));

    let tasked_ok = study_cli(
        db_str,
        &s(&[
            "finding", "set", "AUD-001", "C2", "--status", "tasked", "--task", "W1642",
        ]),
        now + 75,
    )
    .await;
    assert!(tasked_ok.succeeded(), "{}", tasked_ok.json());
    let tasked_val = parse_reply(&tasked_ok);
    assert_eq!(
        tasked_val["findings_summary"]["unstaffed_accepted_p0_p1"],
        0
    );
    assert_eq!(tasked_val["linked_tasks"], json!(["W1642"]));

    let linked = study_cli(
        db_str,
        &s(&[
            "link",
            "AUD-001",
            "--task",
            "W1642",
            "--task",
            "W1643",
            "--pr",
            "#3050",
            "--issue",
            "ERP-412",
            "--adr",
            "ADR-0158",
            "--question",
            "Q-CI-1",
        ]),
        now + 80,
    )
    .await;
    assert!(linked.succeeded(), "{}", linked.json());
    let linked_val = parse_reply(&linked);
    assert_eq!(linked_val["linked_tasks"], json!(["W1642", "W1643"]));
    assert_eq!(linked_val["linked_prs"], json!([3050]));
    assert_eq!(linked_val["linked_issues"], json!(["ERP-412"]));
    assert_eq!(linked_val["linked_adrs"], json!(["ADR-0158"]));
    assert_eq!(linked_val["linked_questions"], json!(["Q-CI-1"]));

    let sup = study_cli(
        db_str,
        &s(&["supersede", "AUD-002", "--by", "AUD-001"]),
        now + 90,
    )
    .await;
    assert!(sup.succeeded(), "{}", sup.json());
    assert_eq!(parse_reply(&sup)["status"], "superseded");
    assert_eq!(parse_reply(&sup)["superseded_by"], "AUD-001");

    verify_list_show_and_render(dir.path(), db_str, now + 100).await;
}

async fn verify_list_show_and_render(dir: &std::path::Path, db_str: &str, now: i64) {
    let listed = study_cli(
        db_str,
        &s(&["list", "--project", "acme/demo", "--open-only"]),
        now,
    )
    .await;
    assert!(listed.succeeded(), "{}", listed.json());
    let listed_val = parse_reply(&listed);
    assert_eq!(
        listed_val["items"].as_array().expect("items array").len(),
        3,
        "open-only excludes superseded"
    );
    assert_eq!(listed_val["counts"]["total"], 4, "total studies count");
    assert_eq!(
        listed_val["counts"]["ready_for_review"], 1,
        "ready_for_review count"
    );
    assert_eq!(
        listed_val["counts"]["open_critical_high"], 2,
        "open critical/high count"
    );
    assert_eq!(
        listed_val["counts"]["by_kind"]["audit"], 2,
        "audit kind count"
    );

    let show_compact = study_cli(db_str, &s(&["show", "AUD-001"]), now).await;
    assert!(show_compact.succeeded(), "compact show must succeed");
    assert!(
        parse_reply(&show_compact).get("visual").is_none(),
        "compact show omits visual"
    );

    let show_full = study_cli(db_str, &s(&["show", "AUD-001", "--include-visual"]), now).await;
    assert!(show_full.succeeded(), "full show must succeed");
    assert!(
        parse_reply(&show_full)["visual"].is_object(),
        "full show includes visual object"
    );

    let out_html = dir.join("aud-001.html");
    let rendered = study_cli(
        db_str,
        &s(&[
            "render",
            "AUD-001",
            "--theme",
            "midnight",
            "--out",
            out_html.to_str().expect("out_html path"),
        ]),
        now,
    )
    .await;
    assert!(rendered.succeeded(), "{}", rendered.json());
    let html_bytes = std::fs::read_to_string(&out_html).expect("read rendered html");
    assert!(
        html_bytes.contains("data-theme=\"midnight\""),
        "midnight theme attribute"
    );
    assert!(
        !html_bytes.contains("<script"),
        "rendered HTML must contain zero script tags"
    );
    assert!(
        html_bytes.contains("Cold EF migrations on 6 shards"),
        "rendered HTML includes findings"
    );
}

#[tokio::test]
async fn digestibility_and_path_safety_rejections_fail_closed() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db str");
    let now = 1_765_000_000_i64;

    let big_title = "t".repeat(161);
    let r = study_cli(
        db_str,
        &s(&[
            "create", "plan", "--domain", "product", "--title", &big_title,
        ]),
        now,
    )
    .await;
    assert!(!r.succeeded());

    let ok = study_cli(
        db_str,
        &s(&[
            "create",
            "plan",
            "--domain",
            "product",
            "--title",
            "Valid Plan",
        ]),
        now,
    )
    .await;
    assert!(ok.succeeded());

    let big_summary = "s".repeat(281);
    assert!(
        !study_cli(
            db_str,
            &s(&["update", "PLN-001", "--summary", &big_summary]),
            now + 1
        )
        .await
        .succeeded()
    );

    let big_rec = "r".repeat(221);
    assert!(
        !study_cli(
            db_str,
            &s(&["update", "PLN-001", "--recommendation", &big_rec]),
            now + 2
        )
        .await
        .succeeded()
    );

    for bad_path in [
        "/home/pat/report.md",
        "/Users/boon/report.md",
        "/Volumes/pat-dev-disk/report.md",
        "reports/../etc/passwd",
    ] {
        let r = study_cli(
            db_str,
            &s(&["update", "PLN-001", "--artifact", bad_path]),
            now + 3,
        )
        .await;
        assert!(!r.succeeded(), "expected rejection for {bad_path}");
    }

    let wall = json!({
        "schema": "coord.study_visual.v1",
        "blocks": [
            { "type": "SummaryCallout", "tone": "info", "title": "Wall", "text": "w".repeat(421) },
            { "type": "FindingCards" }
        ]
    });
    let r = study_cli(
        db_str,
        &s(&["update", "PLN-001", "--visual-json", &wall.to_string()]),
        now + 4,
    )
    .await;
    assert!(!r.succeeded());
    assert!(r.json().contains("420"));
}

#[tokio::test]
async fn pre_v24_database_degrades_gracefully_on_reads() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("legacy.sqlite");
    let db_str = db.to_str().expect("db str");
    {
        let opts = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(&db)
            .create_if_missing(true);
        let mut conn = SqliteConnection::connect_with(&opts)
            .await
            .expect("connect");
        sqlx::query("PRAGMA user_version = 23;")
            .execute(&mut conn)
            .await
            .expect("set v23");
    }

    let listed = list_studies(
        db_str,
        &StudyListFilter {
            project: Some("acme/legacy".to_owned()),
            ..StudyListFilter::default()
        },
    )
    .await;
    assert!(listed.succeeded(), "{}", listed.json());
    let body = parse_reply(&listed);
    assert_eq!(body["items"], json!([]));
    assert_eq!(body["counts"]["total"], 0);

    let shown = get_study(db_str, "AUD-001", VisualMode::Include).await;
    assert!(!shown.succeeded());
    assert_eq!(parse_reply(&shown)["error"], "not_found");

    let doc_err = render_study_document_html(db_str, "AUD-001", StudyHtmlTheme::Studio)
        .await
        .unwrap_err();
    assert!(matches!(doc_err, StudyDocumentError::NotFound(_)));
}
