//! Owner questions keep their choices, recommendation and context through `oq add`, `oq update`
//! and `oq ls`, and migration 0019 upgrades databases that already hold questions.

use std::borrow::Cow;
use std::path::Path;

use coord_domain::{
    EXPLAINER_BLOCK_TYPES, EXPLAINER_MAX_BLOCKS, EXPLAINER_MAX_BYTES, EXPLAINER_MAX_DEPTH,
    EXPLAINER_MAX_NODES, EXPLAINER_MIN_BLOCKS, EXPLAINER_SCHEMA_VERSION,
};
use coord_intake::mockup_sync::{DEFAULT_REMOTE_DIR, MockupSyncConfig, compute_report_file_id};
use coord_intake::oq_rich::{oq_cli_rich, oq_cli_rich_with_mockups};
use serde_json::{Value, json};
use sqlx::{Connection, SqliteConnection};
use tempfile::tempdir;

fn args(items: &[&str]) -> Vec<String> {
    items.iter().map(|s| (*s).to_owned()).collect()
}

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

async fn open_items(db: &str, now: i64) -> Vec<Value> {
    let listed = oq_cli_rich(db, &args(&["ls"]), now).await;
    assert!(listed.succeeded(), "{}", listed.json());
    parse(&listed)["items"]
        .as_array()
        .cloned()
        .unwrap_or_default()
}

#[tokio::test]
async fn migration_0019_keeps_existing_questions_and_adds_empty_decisions() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    // Build the schema a live database had before 0019 and store a question in it.
    let mut conn = SqliteConnection::connect(&format!("sqlite://{db}?mode=rwc"))
        .await
        .unwrap();
    let mut before = sqlx::migrate!("./migrations");
    let kept: Vec<_> = before
        .migrations
        .iter()
        .filter(|m| m.version < 19)
        .cloned()
        .collect();
    assert!(
        kept.len() < before.migrations.len(),
        "0019 must exist to test it"
    );
    before.migrations = Cow::Owned(kept);
    before.run(&mut conn).await.unwrap();
    sqlx::query(
        "INSERT INTO owner_questions (ref, task_id, prs, title, status, created_at, updated_at) \
         VALUES ('T1217M.13', 'W1', '#88', 'Ship it to production now as a hotfix on its own?', 'open', 10, 20)",
    )
    .execute(&mut conn)
    .await
    .unwrap();
    conn.close().await.unwrap();

    // Any writer applies 0019; the old row survives with empty decision fields.
    let touch = oq_cli_rich(db, &args(&["add", "T2.1", "Second?"]), 30).await;
    assert!(touch.succeeded(), "{}", touch.json());
    let items = open_items(db, 31).await;
    let old = items
        .iter()
        .find(|q| q["ref"] == "T1217M.13")
        .expect("pre-migration row survives");
    assert_eq!(
        old["title"],
        "Ship it to production now as a hotfix on its own?"
    );
    assert_eq!(old["task_id"], "W1");
    assert_eq!(old["prs"], "#88");
    assert_eq!(old["updated_at"], 20);
    assert_eq!(old["body"], "");
    assert_eq!(old["kind"], "q");
    assert_eq!(old["choices"], json!([]));
    assert_eq!(old["rec"], "");
    assert_eq!(old["why"], "");

    // `oq update` prepares choices on the question that is already open.
    let updated = oq_cli_rich(
        db,
        &args(&[
            "update",
            "T1217M.13",
            "--choice",
            "yes:Ship the hotfix now",
            "--choice",
            "no:Wait for the train|Lands Friday with the rest",
            "--rec",
            "yes",
            "--why",
            "The fix is isolated and tested",
            "--body",
            "Bookings fail on mobile checkout.",
        ]),
        25,
    )
    .await;
    assert!(updated.succeeded(), "{}", updated.json());
    let items = open_items(db, 40).await;
    let q = items.iter().find(|q| q["ref"] == "T1217M.13").unwrap();
    assert_eq!(
        q["choices"],
        json!([
            {"key": "yes", "label": "Ship the hotfix now"},
            {"key": "no", "label": "Wait for the train", "detail": "Lands Friday with the rest"}
        ])
    );
    assert_eq!(q["rec"], "yes");
    assert_eq!(q["why"], "The fix is isolated and tested");
    assert_eq!(q["body"], "Bookings fail on mobile checkout.");
    assert_eq!(
        q["title"],
        "Ship it to production now as a hotfix on its own?"
    );
    assert_eq!(q["task_id"], "W1", "update leaves unnamed fields alone");
    assert_eq!(q["updated_at"], 25, "an edit moves the revision forward");
}

#[tokio::test]
async fn add_stores_choices_recommendation_and_context() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    let added = oq_cli_rich(
        db,
        &args(&[
            "add",
            "T9.1",
            "Which cache should checkout use?",
            "--task",
            "W9",
            "--prs",
            "12",
            "--body",
            "Checkout reads prices twice.",
            "--choice",
            "Keep memory",
            "--choices-json",
            r#"[{"key": "redis", "label": "Move to Redis", "pros": "Shared across hosts", "cons": "One more service"}]"#,
            "--rec",
            "Move to Redis",
            "--why",
            "Three hosts already disagree on prices",
        ]),
        100,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());
    let stored = parse(&added);
    assert_eq!(
        stored["rec"], "redis",
        "a recommended label resolves to its key"
    );

    let listed = oq_cli_rich(db, &args(&["ls", "--all"]), 101).await;
    let items = parse(&listed)["items"].as_array().cloned().unwrap();
    assert_eq!(items.len(), 1);
    let q = &items[0];
    assert_eq!(q["status"], "open");
    assert_eq!(q["kind"], "q");
    assert_eq!(q["body"], "Checkout reads prices twice.");
    assert_eq!(
        q["choices"],
        json!([
            {"key": "keep-memory", "label": "Keep memory"},
            {"key": "redis", "label": "Move to Redis", "benefit": "Shared across hosts", "cost": "One more service"}
        ])
    );
    assert_eq!(q["why"], "Three hosts already disagree on prices");

    // A parked note keeps its kind; answering closes it out of the open list.
    let parked = oq_cli_rich(
        db,
        &args(&["add", "P3", "Revisit fonts after launch", "--kind", "later"]),
        102,
    )
    .await;
    assert!(parked.succeeded(), "{}", parked.json());
    assert_eq!(parse(&parked)["kind"], "later");
    let answered = oq_cli_rich(db, &args(&["answer", "T9.1"]), 103).await;
    assert!(answered.succeeded(), "{}", answered.json());
    let open: Vec<Value> = open_items(db, 104).await;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["ref"], "P3");

    // Clearing choices on update keeps the question but leaves it choice-less.
    let cleared = oq_cli_rich(
        db,
        &args(&["update", "T9.1", "--clear-choices", "--rec", ""]),
        105,
    )
    .await;
    assert!(cleared.succeeded(), "{}", cleared.json());
    assert_eq!(parse(&cleared)["choices"], json!([]));
    assert_eq!(parse(&cleared)["status"], "answered");
}

#[tokio::test]
async fn invalid_input_is_rejected_without_writing() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    let cases: [(&[&str], &str); 7] = [
        (
            &["add", "T1.1", "Ship?", "--choices-json", "[{\"label\": "],
            "not valid JSON",
        ),
        (
            &[
                "add",
                "T1.1",
                "Ship?",
                "--choices-json",
                "{\"label\": \"x\"}",
            ],
            "must be a JSON array",
        ),
        (
            &["add", "T1.1", "Ship?", "--choice", "Yes", "--rec", "yes"],
            "--rec needs --why",
        ),
        (
            &[
                "add", "T1.1", "Ship?", "--choice", "Yes", "--rec", "maybe", "--why", "w",
            ],
            "matches no choice",
        ),
        (
            &["add", "T1.1", "Ship?", "--kind", "look"],
            "invalid --kind",
        ),
        (&["update", "T404", "--body", "x"], "not found"),
        (&["update", "T1.1"], "at least one change"),
    ];
    for (argv, needle) in cases {
        let reply = oq_cli_rich(db, &args(argv), 10).await;
        assert!(!reply.succeeded(), "{argv:?} should fail");
        assert!(
            reply.json().contains(needle),
            "{argv:?} -> {} (wanted {needle})",
            reply.json()
        );
    }
    assert!(
        open_items(db, 11).await.is_empty(),
        "no rejected add was stored"
    );
}

#[tokio::test]
async fn explainer_supports_inline_file_update_clear_and_revision_bumps() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    let explainer = json!({
        "schema": "coord.question_explainer.v1",
        "summary": "Hotfix #3025 is isolated and reversible.",
        "blocks": [
            {
                "type": "SummaryCallout",
                "tone": "warn",
                "title": "Release hold",
                "text": "25 PRs await staging verification."
            },
            {
                "type": "OptionMatrix",
                "criteria": [{ "id": "risk", "label": "Risk" }],
                "options": [
                    { "choiceKey": "hotfix", "label": "Hotfix", "scores": { "risk": { "text": "Low", "tone": "good" } } },
                    { "choiceKey": "cut-all", "label": "Cut all", "scores": { "risk": { "text": "High", "tone": "risk" } } }
                ]
            }
        ]
    });
    let added = oq_cli_rich(
        db,
        &args(&[
            "add",
            "T1218M.7",
            "Cut 0.26.4 now or hotfix #3025?",
            "--choice",
            "hotfix:Hotfix #3025",
            "--choice",
            "cut-all:Cut full 0.26.4",
            "--explainer-json",
            &explainer.to_string(),
        ]),
        100,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());
    let stored = parse(&added);
    assert_eq!(stored["explainer"], explainer);
    assert_eq!(stored["updated_at"], 100);

    // Update via @path file and verify updated_at moves forward even when now_secs is older.
    let updated_explainer = json!({
        "schema": "coord.question_explainer.v1",
        "blocks": [{
            "type": "FileRef",
            "fileId": "handoff:qa-shot-1.png",
            "label": "Staging screenshot"
        }]
    });
    let file_path = dir.path().join("explainer.json");
    std::fs::write(
        &file_path,
        serde_json::to_string_pretty(&updated_explainer).unwrap(),
    )
    .unwrap();
    let at_arg = format!("@{}", file_path.display());
    let updated = oq_cli_rich(
        db,
        &args(&["update", "T1218M.7", "--explainer-json", &at_arg]),
        100,
    )
    .await;
    assert!(updated.succeeded(), "{}", updated.json());
    let updated_doc = parse(&updated);
    assert_eq!(updated_doc["explainer"], updated_explainer);
    assert_eq!(updated_doc["updated_at"], 101);

    // Clearing removes explainer from JSON output and bumps updated_at again.
    let cleared = oq_cli_rich(db, &args(&["update", "T1218M.7", "--clear-explainer"]), 100).await;
    assert!(cleared.succeeded(), "{}", cleared.json());
    let cleared_doc = parse(&cleared);
    assert!(cleared_doc.get("explainer").is_none(), "{cleared_doc}");
    assert_eq!(cleared_doc["updated_at"], 102);

    // Missing @file and invalid explainer payloads fail cleanly without modifying the row.
    let missing = oq_cli_rich(
        db,
        &args(&[
            "update",
            "T1218M.7",
            "--explainer-json",
            "@/nonexistent/explainer.json",
        ]),
        110,
    )
    .await;
    assert!(!missing.succeeded());
    assert!(
        missing.json().contains("failed to read"),
        "{}",
        missing.json()
    );
}

#[tokio::test]
async fn migration_0022_preserves_existing_questions_and_pre22_reads_degrade_cleanly() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    let mut conn = SqliteConnection::connect(&format!("sqlite://{db}?mode=rwc"))
        .await
        .unwrap();
    let mut before = sqlx::migrate!("./migrations");
    let kept: Vec<_> = before
        .migrations
        .iter()
        .filter(|m| m.version < 22)
        .cloned()
        .collect();
    assert!(
        kept.len() < before.migrations.len(),
        "0022 must exist to test it"
    );
    before.migrations = Cow::Owned(kept);
    before.run(&mut conn).await.unwrap();
    sqlx::query(
        "INSERT INTO owner_questions (ref, task_id, prs, title, status, body, kind, choices_json, rec, why, created_at, updated_at) \
         VALUES ('T21.1', 'W21', '#21', 'Pre-22 question?', 'open', 'ctx', 'q', '[]', '', '', 10, 20)",
    )
    .execute(&mut conn)
    .await
    .unwrap();
    conn.close().await.unwrap();

    // Read-only `oq ls` on a v21 DB succeeds and omits explainer.
    let pre = open_items(db, 21).await;
    assert_eq!(pre.len(), 1);
    assert_eq!(pre[0]["ref"], "T21.1");
    assert!(pre[0].get("explainer").is_none());

    // Writer applies 0022; existing row survives with no explainer.
    let touch = oq_cli_rich(db, &args(&["add", "T22.1", "Post-22?"]), 30).await;
    assert!(touch.succeeded(), "{}", touch.json());
    let after = open_items(db, 31).await;
    let old = after.iter().find(|q| q["ref"] == "T21.1").unwrap();
    assert_eq!(old["title"], "Pre-22 question?");
    assert!(old.get("explainer").is_none());
}

fn seed_field_messages_mockups(dir: &std::path::Path) -> (std::path::PathBuf, MockupSyncConfig) {
    let reports = dir.join("reports");
    let slug_dir = reports.join("mockups/pat-dev/field-messages");
    std::fs::create_dir_all(&slug_dir).expect("create mockup fixture dir");
    let png_bytes = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR";
    for name in [
        "a-today.png",
        "a-new.png",
        "c-section.png",
        "dark-a-new.png",
        "dark-b-new.png",
    ] {
        std::fs::write(slug_dir.join(name), png_bytes).expect("write mockup fixture png");
    }
    let cfg = MockupSyncConfig {
        hosts: Vec::new(),
        remote_dir: DEFAULT_REMOTE_DIR.to_owned(),
        reports_root: Some(reports.clone()),
    };
    (reports, cfg)
}

#[tokio::test]
async fn oq_auto_detects_mockups_from_body_and_merges_with_caller_explainer() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let (reports, cfg) = seed_field_messages_mockups(dir.path());

    let expected_today_id =
        compute_report_file_id(&reports, "mockups/pat-dev/field-messages/a-today.png").unwrap();
    let expected_new_id =
        compute_report_file_id(&reports, "mockups/pat-dev/field-messages/a-new.png").unwrap();
    let expected_section_id =
        compute_report_file_id(&reports, "mockups/pat-dev/field-messages/c-section.png").unwrap();

    // Body prose auto-detection builds a fresh coord.question_explainer.v1 envelope.
    let added = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "add",
            "T1582.1",
            "Approve new field message layout?",
            "--body",
            "Compare mockups on pat-dev in /home/pat/mockups/field-messages/ before shipping.",
        ]),
        200,
        &cfg,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());
    let stored = parse(&added);
    assert_eq!(stored["explainer"]["schema"], "coord.question_explainer.v1");
    let blocks = stored["explainer"]["blocks"].as_array().unwrap();
    assert_eq!(blocks.len(), 3, "{blocks:?}");
    assert_eq!(blocks[0]["type"], "ScreenshotCompare");
    assert_eq!(blocks[0]["before"]["fileId"], expected_today_id);
    assert_eq!(blocks[0]["after"]["fileId"], expected_new_id);
    assert_eq!(blocks[1]["type"], "ScreenshotCompare");
    assert_eq!(blocks[1]["title"], "Dark Mode");
    assert_eq!(blocks[2]["type"], "FileRef");
    assert_eq!(blocks[2]["fileId"], expected_section_id);

    // Caller-supplied --explainer-json without visual blocks merges cleanly by appending screenshots.
    let caller_explainer = json!({
        "schema": "coord.question_explainer.v1",
        "summary": "Field layout options",
        "blocks": [
            {
                "type": "OptionMatrix",
                "criteria": [{ "id": "clarity", "label": "Clarity" }],
                "options": [
                    { "choiceKey": "new-layout", "label": "Use new layout", "scores": { "clarity": { "text": "High", "tone": "good" } } }
                ]
            },
            {
                "type": "RiskList",
                "items": [{ "title": "Long labels", "severity": "low", "detail": "Wraps cleanly" }]
            }
        ]
    });
    let merged = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "add",
            "T1582.2",
            "Pick layout option?",
            "--choice",
            "new-layout:Use new layout",
            "--body",
            "Screenshots in /home/pat/mockups/field-messages/",
            "--explainer-json",
            &caller_explainer.to_string(),
        ]),
        201,
        &cfg,
    )
    .await;
    assert!(merged.succeeded(), "{}", merged.json());
    let merged_doc = parse(&merged);
    let merged_blocks = merged_doc["explainer"]["blocks"].as_array().unwrap();
    assert_eq!(merged_blocks.len(), 5, "{merged_blocks:?}");
    assert_eq!(merged_blocks[0]["type"], "OptionMatrix");
    assert_eq!(merged_blocks[1]["type"], "RiskList");
    assert_eq!(merged_blocks[2]["type"], "ScreenshotCompare");
    assert_eq!(merged_blocks[2]["after"]["fileId"], expected_new_id);
}

#[tokio::test]
async fn oq_explicit_mockup_updates_degrades_on_missing_and_rejects_traversal() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let (reports, cfg) = seed_field_messages_mockups(dir.path());
    let expected_new_id =
        compute_report_file_id(&reports, "mockups/pat-dev/field-messages/a-new.png").unwrap();

    let plain =
        oq_cli_rich_with_mockups(db, &args(&["add", "T1582.3", "Plain question?"]), 202, &cfg)
            .await;
    assert!(plain.succeeded(), "{}", plain.json());
    assert!(parse(&plain).get("explainer").is_none());

    let updated = oq_cli_rich_with_mockups(
        db,
        &args(&["update", "T1582.3", "--mockup", "field-messages"]),
        203,
        &cfg,
    )
    .await;
    assert!(updated.succeeded(), "{}", updated.json());
    assert_eq!(
        parse(&updated)["explainer"]["blocks"][0]["after"]["fileId"],
        expected_new_id
    );

    // Missing mockup folder in body prose degrades gracefully without failing `oq add` or `oq update`.
    let missing = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "add",
            "T1582.4",
            "Missing folder?",
            "--body",
            "See /home/pat/mockups/does-not-exist/",
        ]),
        204,
        &cfg,
    )
    .await;
    assert!(missing.succeeded(), "{}", missing.json());
    assert!(parse(&missing).get("explainer").is_none());

    let missing_update = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "update",
            "T1582.4",
            "--body",
            "Still looking at /home/pat/mockups/also-missing/",
        ]),
        205,
        &cfg,
    )
    .await;
    assert!(missing_update.succeeded(), "{}", missing_update.json());
    assert!(parse(&missing_update).get("explainer").is_none());

    // Path-traversal --mockup is rejected cleanly.
    let bad = oq_cli_rich_with_mockups(
        db,
        &args(&["add", "T1582.5", "Traversal?", "--mockup", "../etc"]),
        206,
        &cfg,
    )
    .await;
    assert!(!bad.succeeded(), "traversal --mockup must fail");
    assert!(bad.json().contains("invalid --mockup"), "{}", bad.json());
}

#[tokio::test]
async fn oq_explicit_mockup_fails_without_reports_root_and_does_not_write() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let cfg_no_root = MockupSyncConfig {
        hosts: Vec::new(),
        remote_dir: DEFAULT_REMOTE_DIR.to_owned(),
        reports_root: None,
    };

    let base = oq_cli_rich_with_mockups(
        db,
        &args(&["add", "T1582.BASE", "Original title?"]),
        300,
        &cfg_no_root,
    )
    .await;
    assert!(base.succeeded(), "{}", base.json());

    for argv in [
        &[
            "add",
            "T1582.10",
            "Should fail?",
            "--mockup",
            "field-messages",
        ][..],
        &[
            "update",
            "T1582.BASE",
            "--title",
            "Should not commit",
            "--mockup",
            "field-messages",
        ][..],
    ] {
        let reply = oq_cli_rich_with_mockups(db, &args(argv), 301, &cfg_no_root).await;
        assert!(
            !reply.succeeded(),
            "{argv:?} must fail without reports_root"
        );
        let msg = parse(&reply)["message"].as_str().unwrap().to_owned();
        assert!(
            msg.contains("COORD_REPORTS")
                && msg.contains("$HOME/coord/reports")
                && msg.contains("--mockup field-messages"),
            "{argv:?} -> {msg}"
        );
    }

    let items = open_items(db, 302).await;
    assert_eq!(items.len(), 1, "rejected add must not be stored: {items:?}");
    assert_eq!(items[0]["ref"], "T1582.BASE");
    assert_eq!(items[0]["title"], "Original title?");
    assert_eq!(items[0]["updated_at"], 300);
}

#[tokio::test]
async fn oq_explicit_mockup_fails_when_slug_resolves_zero_images() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let (reports, cfg_with_root) = seed_field_messages_mockups(dir.path());
    let expected_mockups_dir = format!("{}/", reports.join("mockups").display());

    let base = oq_cli_rich_with_mockups(
        db,
        &args(&["add", "T1582.BASE", "Original title?"]),
        300,
        &cfg_with_root,
    )
    .await;
    assert!(base.succeeded(), "{}", base.json());

    for argv in [
        &[
            "add",
            "T1582.11",
            "Missing slug?",
            "--mockup",
            "does-not-exist",
        ][..],
        &[
            "update",
            "T1582.BASE",
            "--title",
            "Should not commit either",
            "--mockup",
            "does-not-exist",
        ][..],
    ] {
        let reply = oq_cli_rich_with_mockups(db, &args(argv), 303, &cfg_with_root).await;
        assert!(
            !reply.succeeded(),
            "{argv:?} must fail when 0 images resolve"
        );
        let msg = parse(&reply)["message"].as_str().unwrap().to_owned();
        assert!(
            msg.contains("--mockup does-not-exist")
                && msg.contains("resolved 0 images/artifacts under")
                && msg.contains(&expected_mockups_dir),
            "{argv:?} -> {msg}"
        );
    }

    let items = open_items(db, 305).await;
    assert_eq!(items.len(), 1, "rejected add must not be stored: {items:?}");
    assert_eq!(items[0]["ref"], "T1582.BASE");
    assert_eq!(items[0]["title"], "Original title?");
    assert_eq!(items[0]["updated_at"], 300);

    // Explicit `--mockup` succeeds on `oq add` when images are present.
    let add_ok = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "add",
            "T1582.12",
            "With mockup?",
            "--mockup",
            "field-messages",
        ]),
        306,
        &cfg_with_root,
    )
    .await;
    assert!(add_ok.succeeded(), "{}", add_ok.json());
    assert_ne!(
        parse(&add_ok)["explainer"]["blocks"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

fn minimal_explainer_json() -> String {
    json!({
        "schema": "coord.question_explainer.v1",
        "blocks": [{
            "type": "SummaryCallout",
            "tone": "info",
            "title": "Decision context",
            "text": "Structured breakdown for the owner."
        }]
    })
    .to_string()
}

#[tokio::test]
async fn oq_add_enforces_explainer_on_long_decide_body() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let (_reports, cfg) = seed_field_messages_mockups(dir.path());
    let body_350 = "a".repeat(350);
    let body_351 = "a".repeat(351);

    // >350 chars without explainer or mockup fails before opening/writing SQLite.
    let rejected = oq_cli_rich_with_mockups(
        db,
        &args(&["add", "LONG.1", "Too long?", "--body", &body_351]),
        400,
        &cfg,
    )
    .await;
    assert!(!rejected.succeeded(), "{}", rejected.json());
    assert_eq!(
        parse(&rejected)["message"],
        "oq body is 351 chars (max 350 without --explainer-json). Shorten --body to 1-2 lead sentences or attach --explainer-json / --mockup"
    );
    assert!(
        !std::path::Path::new(db).exists(),
        "rejected add must not create or write to the database"
    );

    // Exactly 350 chars is allowed without an explainer.
    let boundary = oq_cli_rich_with_mockups(
        db,
        &args(&["add", "LONG.2", "At limit?", "--body", &body_350]),
        402,
        &cfg,
    )
    .await;
    assert!(boundary.succeeded(), "{}", boundary.json());

    // Rejected >350 add against an initialized DB writes 0 rows.
    let rejected_existing_db = oq_cli_rich_with_mockups(
        db,
        &args(&["add", "LONG.1B", "Still too long?", "--body", &body_351]),
        402,
        &cfg,
    )
    .await;
    assert!(
        !rejected_existing_db.succeeded(),
        "{}",
        rejected_existing_db.json()
    );
    let stored_after_reject = open_items(db, 402).await;
    assert_eq!(stored_after_reject.len(), 1);
    assert_eq!(stored_after_reject[0]["ref"], "LONG.2");

    // >350 chars with --explainer-json succeeds.
    let with_explainer = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "add",
            "LONG.3",
            "With explainer?",
            "--body",
            &body_351,
            "--explainer-json",
            &minimal_explainer_json(),
        ]),
        403,
        &cfg,
    )
    .await;
    assert!(with_explainer.succeeded(), "{}", with_explainer.json());

    // >350 chars with --mockup (resolving blocks) succeeds.
    let with_mockup = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "add",
            "LONG.4",
            "With mockup?",
            "--body",
            &body_351,
            "--mockup",
            "field-messages",
        ]),
        404,
        &cfg,
    )
    .await;
    assert!(with_mockup.succeeded(), "{}", with_mockup.json());

    // >350 chars with --kind later is exempt.
    let parked = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "add",
            "LONG.5",
            "Parked note",
            "--body",
            &body_351,
            "--kind",
            "later",
        ]),
        405,
        &cfg,
    )
    .await;
    assert!(parked.succeeded(), "{}", parked.json());
}

#[tokio::test]
async fn oq_update_checks_merged_state_for_long_body_explainer_rule() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let (_reports, cfg) = seed_field_messages_mockups(dir.path());
    let body_351 = "b".repeat(351);

    let plain = oq_cli_rich_with_mockups(
        db,
        &args(&["add", "UPD.1", "Plain?", "--body", "Short lead."]),
        500,
        &cfg,
    )
    .await;
    assert!(plain.succeeded(), "{}", plain.json());

    // Updating body >350 without explainer fails and leaves DB untouched.
    let rejected = oq_cli_rich_with_mockups(
        db,
        &args(&["update", "UPD.1", "--body", &body_351]),
        501,
        &cfg,
    )
    .await;
    assert!(!rejected.succeeded(), "{}", rejected.json());
    assert!(
        parse(&rejected)["message"]
            .as_str()
            .unwrap()
            .contains("max 350 without --explainer-json"),
        "{}",
        rejected.json()
    );
    let after_reject = open_items(db, 502).await;
    assert_eq!(after_reject[0]["body"], "Short lead.");
    assert_eq!(after_reject[0]["updated_at"], 500);

    // Updating body >350 together with --mockup succeeds.
    let with_mockup = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "update",
            "UPD.1",
            "--body",
            &body_351,
            "--mockup",
            "field-messages",
        ]),
        503,
        &cfg,
    )
    .await;
    assert!(with_mockup.succeeded(), "{}", with_mockup.json());

    // Updating body >350 on a question that ALREADY has a stored explainer succeeds.
    let body_400 = "c".repeat(400);
    let keep_explainer = oq_cli_rich_with_mockups(
        db,
        &args(&["update", "UPD.1", "--body", &body_400]),
        504,
        &cfg,
    )
    .await;
    assert!(keep_explainer.succeeded(), "{}", keep_explainer.json());
    assert_eq!(parse(&keep_explainer)["body"], body_400);

    // Passing --clear-explainer on a question whose body is >350 fails loudly and leaves DB untouched.
    let clear_rejected = oq_cli_rich_with_mockups(
        db,
        &args(&["update", "UPD.1", "--clear-explainer"]),
        505,
        &cfg,
    )
    .await;
    assert!(!clear_rejected.succeeded(), "{}", clear_rejected.json());
    assert!(
        parse(&clear_rejected)["message"]
            .as_str()
            .unwrap()
            .contains("oq body is 400 chars (max 350 without --explainer-json)"),
        "{}",
        clear_rejected.json()
    );
    let preserved = open_items(db, 506).await;
    assert!(preserved[0].get("explainer").is_some());
    assert_eq!(preserved[0]["updated_at"], 504);

    // Promoting a long --kind later note to --kind q without an explainer fails loudly.
    let parked = oq_cli_rich_with_mockups(
        db,
        &args(&[
            "add", "UPD.2", "Parked", "--body", &body_351, "--kind", "later",
        ]),
        507,
        &cfg,
    )
    .await;
    assert!(parked.succeeded(), "{}", parked.json());
    let promote_rejected =
        oq_cli_rich_with_mockups(db, &args(&["update", "UPD.2", "--kind", "q"]), 508, &cfg).await;
    assert!(!promote_rejected.succeeded(), "{}", promote_rejected.json());
}

struct EnvVarGuard {
    key: &'static str,
    prior: Option<String>,
}

impl EnvVarGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prior = std::env::var(key).ok();
        // SAFETY: integration tests run with `--test-threads=1` and serialized via ENV_LOCK.
        unsafe { std::env::set_var(key, val) };
        Self { key, prior }
    }
}

impl Drop for EnvVarGuard {
    fn drop(&mut self) {
        if let Some(ref prev) = self.prior {
            // SAFETY: restoring previous value while test holds ENV_LOCK.
            unsafe { std::env::set_var(self.key, prev) };
        } else {
            // SAFETY: removing test-only override while test holds ENV_LOCK.
            unsafe { std::env::remove_var(self.key) };
        }
    }
}

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

#[tokio::test]
async fn oq_add_accepts_codeowners_owned_paths_and_rejects_unowned_paths() {
    let _lock = ENV_LOCK.lock().await;
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    let codeowners_path = dir.path().join("CODEOWNERS");
    std::fs::write(
        &codeowners_path,
        "/scripts/guards/ @pat\n/tests/architecture/ @pat\n/**/tsconfig*.json @pat\n",
    )
    .unwrap();
    let _env = EnvVarGuard::set("COORD_CODEOWNERS", codeowners_path.to_str().unwrap());

    let added = oq_cli_rich(
        db,
        &args(&[
            "add",
            "T1218M.19",
            "Approve CODEOWNERS guard update for PR #3090?",
            "--task",
            "W1590",
            "--prs",
            "#3090",
            "--owned-path",
            "scripts/guards/run-ci.ts",
            "--owned-path",
            "tests/architecture/ui-look-overrides.test.ts",
            "--owned-path",
            "packages/web/tsconfig.app.json",
            "--choice",
            "approve:Approve PR #3090",
            "--choice",
            "changes:Request changes",
            "--rec",
            "approve",
            "--why",
            "Guard check passed CI and matches policy.",
        ]),
        600,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());
    let stored = parse(&added);
    assert_eq!(stored["ref"], "T1218M.19");
    assert_eq!(stored["task_id"], "W1590");
    assert_eq!(stored["prs"], "#3090");

    let items = open_items(db, 601).await;
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["ref"], "T1218M.19");

    // Unowned application path is rejected cleanly without writing a second row.
    let rejected = oq_cli_rich(
        db,
        &args(&[
            "add",
            "T1218M.99",
            "Approve app page change?",
            "--prs",
            "3091",
            "--owned-path",
            "app/admin/bookings/page.tsx",
        ]),
        602,
    )
    .await;
    assert!(!rejected.succeeded(), "{}", rejected.json());
    assert!(
        rejected.json().contains("app/admin/bookings/page.tsx"),
        "{}",
        rejected.json()
    );
    assert_eq!(open_items(db, 603).await.len(), 1);
}

#[tokio::test]
async fn oq_show_reads_full_question_and_fails_cleanly_on_unknown_or_missing_db() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();

    // Read-only `oq show` must not create a missing database.
    let missing_db = oq_cli_rich(db_str, &args(&["show", "T1218M.20"]), 700).await;
    assert!(!missing_db.succeeded(), "{}", missing_db.json());
    assert!(
        !db.exists(),
        "read-only `oq show` must not create a missing database"
    );

    let explainer = minimal_explainer_json();
    let added = oq_cli_rich(
        db_str,
        &args(&[
            "add",
            "T1218M.20",
            "Approve guard baseline update?",
            "--task",
            "W1591",
            "--prs",
            "#3092",
            "--body",
            "Updates guard baseline and adds test coverage.",
            "--choice",
            "approve:Approve",
            "--choice",
            "hold:Hold",
            "--rec",
            "approve",
            "--why",
            "Green on CI.",
            "--explainer-json",
            &explainer,
        ]),
        701,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());

    let shown = oq_cli_rich(db_str, &args(&["show", "T1218M.20"]), 702).await;
    assert!(shown.succeeded(), "{}", shown.json());
    let doc = parse(&shown);
    assert_eq!(doc["ref"], "T1218M.20");
    assert_eq!(doc["task_id"], "W1591");
    assert_eq!(doc["prs"], "#3092");
    assert_eq!(doc["status"], "open");
    assert_eq!(
        doc["body"],
        "Updates guard baseline and adds test coverage."
    );
    assert_eq!(doc["rec"], "approve");
    assert_eq!(doc["why"], "Green on CI.");
    assert_eq!(doc["choices"].as_array().unwrap().len(), 2);
    assert_eq!(doc["explainer"]["schema"], "coord.question_explainer.v1");

    // Unknown ref fails cleanly with `unknown oq ref: ...`.
    let unknown = oq_cli_rich(db_str, &args(&["show", "T1218M.404"]), 703).await;
    assert!(!unknown.succeeded(), "{}", unknown.json());
    assert_eq!(
        parse(&unknown)["message"],
        "unknown oq ref: T1218M.404",
        "{}",
        unknown.json()
    );

    // Missing REF argument returns usage error.
    let no_arg = oq_cli_rich(db_str, &args(&["show"]), 704).await;
    assert!(!no_arg.succeeded(), "{}", no_arg.json());
    assert!(
        no_arg.json().contains("Use oq show REF"),
        "{}",
        no_arg.json()
    );
}

fn parse_ts_const_expr(ts: &str, name: &str) -> String {
    let prefix = format!("export const {name} = ");
    let line = ts
        .lines()
        .map(str::trim)
        .find(|line| line.starts_with(&prefix))
        .unwrap_or_else(|| {
            panic!("missing `{prefix}` in mockup/src/generated/domain-constants.ts")
        });
    line.strip_prefix(&prefix)
        .expect("matched prefix")
        .trim_end_matches(';')
        .trim()
        .strip_suffix("as const")
        .unwrap_or_else(|| {
            line.strip_prefix(&prefix)
                .expect("matched prefix")
                .trim_end_matches(';')
                .trim()
        })
        .trim()
        .to_owned()
}

fn eval_ts_usize_expr(expr: &str) -> usize {
    let mut product = 1_usize;
    for factor in expr.split('*') {
        let value = factor
            .trim()
            .replace('_', "")
            .parse::<usize>()
            .unwrap_or_else(|err| panic!("failed to parse TS usize factor `{factor}`: {err}"));
        product = product
            .checked_mul(value)
            .expect("TS usize expression overflowed");
    }
    product
}

fn parse_ts_block_schema_keys(ts: &str) -> Vec<String> {
    let start = ts
        .find("const BLOCK_SCHEMAS:")
        .expect("BLOCK_SCHEMAS declaration in explainer.ts");
    let after_eq = &ts[start..];
    let open = after_eq.find('{').expect("opening brace for BLOCK_SCHEMAS");
    let body = &after_eq[open + 1..];
    let close = body.find("};").expect("closing brace for BLOCK_SCHEMAS");
    body[..close]
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty() && !line.starts_with("//"))
        .map(|line| {
            line.split_once(':')
                .unwrap_or_else(|| panic!("expected `Key: Schema,` in BLOCK_SCHEMAS, got `{line}`"))
                .0
                .trim()
                .to_owned()
        })
        .collect()
}

#[test]
fn explainer_constants_match_typescript_frontend_schema() {
    let constants_path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../mockup/src/generated/domain-constants.ts");
    let constants_ts = std::fs::read_to_string(&constants_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", constants_path.display()));
    let ts_path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../mockup/src/questions/explainer.ts");
    let ts = std::fs::read_to_string(&ts_path)
        .unwrap_or_else(|err| panic!("failed to read {}: {err}", ts_path.display()));
    assert!(
        ts.contains("../generated/domain-constants"),
        "mockup/src/questions/explainer.ts must import explainer constants from ../generated/domain-constants"
    );

    let ts_schema = parse_ts_const_expr(&constants_ts, "EXPLAINER_SCHEMA_VERSION");
    let ts_schema_unquoted = ts_schema.trim_matches('"');
    assert_eq!(
        ts_schema_unquoted, EXPLAINER_SCHEMA_VERSION,
        "EXPLAINER_SCHEMA_VERSION drifted from mockup/src/generated/domain-constants.ts"
    );

    assert_eq!(
        eval_ts_usize_expr(&parse_ts_const_expr(&constants_ts, "MAX_EXPLAINER_BYTES")),
        EXPLAINER_MAX_BYTES,
        "EXPLAINER_MAX_BYTES drifted from mockup/src/generated/domain-constants.ts"
    );
    assert_eq!(
        eval_ts_usize_expr(&parse_ts_const_expr(&constants_ts, "MAX_EXPLAINER_BLOCKS")),
        EXPLAINER_MAX_BLOCKS,
        "EXPLAINER_MAX_BLOCKS drifted from mockup/src/generated/domain-constants.ts"
    );
    assert_eq!(
        eval_ts_usize_expr(&parse_ts_const_expr(&constants_ts, "MAX_EXPLAINER_NODES")),
        EXPLAINER_MAX_NODES,
        "EXPLAINER_MAX_NODES drifted from mockup/src/generated/domain-constants.ts"
    );
    assert_eq!(
        eval_ts_usize_expr(&parse_ts_const_expr(
            &constants_ts,
            "MAX_EXPLAINER_RAW_DEPTH"
        )),
        EXPLAINER_MAX_DEPTH,
        "EXPLAINER_MAX_DEPTH drifted from mockup/src/generated/domain-constants.ts"
    );
    assert_eq!(EXPLAINER_MIN_BLOCKS, 1);
    assert!(
        ts.contains("raw.blocks.length === 0"),
        "expected non-empty blocks check in mockup/src/questions/explainer.ts"
    );

    let ts_block_types = parse_ts_block_schema_keys(&ts);
    let rust_block_types: Vec<String> = EXPLAINER_BLOCK_TYPES
        .iter()
        .map(|kind| (*kind).to_owned())
        .collect();
    assert_eq!(
        ts_block_types, rust_block_types,
        "EXPLAINER_BLOCK_TYPES drifted from BLOCK_SCHEMAS in mockup/src/questions/explainer.ts"
    );
}
