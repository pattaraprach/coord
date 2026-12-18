//! Ledger bus: idempotent `waiting.tsv` import, concurrent writers, atomic projections,
//! review verdicts, atomic export, train queue and owner holds.
use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::time::Duration;

use coord_domain::{FetchedClosedPr, FetchedOpenPr};
use coord_intake::ledger_bus::{
    self, LedgerAddInput, LedgerTailQuery, OwnerHoldInput, PrOwnerInput, StackInput, TrainInput,
};
use coord_intake::{
    CommitInclusion, GitHubClient, WatchConfig, WatchMode, run_watch_cycle_with_client,
};
use serde_json::Value;
use tempfile::tempdir;

fn parse(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

fn ok(reply: &coord_intake::Reply) -> Value {
    assert!(reply.succeeded(), "{}", reply.json());
    parse(reply)
}

fn add(from: &str, to: &str, status: &str, text: &str) -> LedgerAddInput {
    LedgerAddInput {
        from: from.into(),
        to: to.into(),
        status: status.into(),
        text: text.into(),
        ..LedgerAddInput::default()
    }
}

async fn tail(db: &str, query: LedgerTailQuery) -> Vec<Value> {
    ok(&ledger_bus::ledger_tail(db, &query).await)["entries"]
        .as_array()
        .expect("entries array")
        .clone()
}

const LEGACY: &str = "\
2026-12-17T03:28:00Z\tR3003->main\tVERDICT\tAPPROVE #3003 a1b2c3d4: release notes match prod\t-
2026-12-17T03:29:00Z\tW3024->main\tPR-OWNER\t#3024 owned by W3024 on pat-dev2\t3024
not a ledger line
2026-12-17T03:30:00Z\tW3024->main,pp\tSTACK-WANTED\tpat-dev2 for #3024\t/tmp/artifact.md

2026-13-45T99:99:99Z\tW1->main\tACK\tbad timestamp\t-
2026-12-17T03:31:00Z\tno-arrow\tACK\tmissing route\t-
2026-12-17T03:32:00Z\tW9->main\tACK
2026-12-17T03:33:00Z\tmain->W3024\tACK\tgo ahead\t-
";

#[tokio::test]
async fn import_is_idempotent_and_skips_malformed_lines() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let tsv = dir.path().join("waiting.tsv");
    fs::write(&tsv, LEGACY).unwrap();

    let first = ok(&ledger_bus::import_waiting_tsv(db, tsv.to_str().unwrap()).await);
    assert_eq!(first["lines"], 8);
    assert_eq!(first["parsed"], 4);
    assert_eq!(first["skipped"], 4);
    assert_eq!(first["inserted"], 4);
    assert_eq!(first["owners_seeded"], 1);

    let again = ok(&ledger_bus::import_waiting_tsv(db, tsv.to_str().unwrap()).await);
    assert_eq!(again["inserted"], 0);
    assert_eq!(again["duplicates"], 4);
    assert_eq!(again["owners_seeded"], 0);

    let rows = tail(db, LedgerTailQuery::default()).await;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0]["pr"], 3003);
    assert_eq!(rows[1]["pr"], 3024, "numeric fifth column is the PR");
    assert_eq!(rows[2]["extra"], "/tmp/artifact.md");
    assert_eq!(rows[2]["to"], "main,pp");
    assert_eq!(rows[2]["pr"], 3024, "PR read from #3024 in the text");
    assert_eq!(rows[3]["route"], "main->W3024");
    assert!(rows.iter().all(|r| r["source"] == "waiting.tsv"));

    let owners = ok(&ledger_bus::pr_owner_list(db).await);
    assert_eq!(owners["owners"][0]["pr"], 3024);
    assert_eq!(owners["owners"][0]["owner"], "W3024");

    let verdict = ok(&ledger_bus::review_verdict(db, 3003, Some("a1b2c3d4e5f6")).await);
    assert_eq!(verdict["verdict"], "APPROVE");
}

#[tokio::test]
async fn concurrent_writers_lose_no_rows() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap().to_owned();

    let writers: Vec<_> = (0..20)
        .map(|n| {
            let db = db.clone();
            tokio::spawn(async move {
                let input = add(&format!("W{n}"), "main", "STATUS", &format!("writer {n}"));
                ledger_bus::ledger_add(&db, &input).await
            })
        })
        .collect();
    for writer in writers {
        let reply = writer.await.expect("writer task");
        assert_eq!(ok(&reply)["inserted"], true);
    }

    let rows = tail(
        &db,
        LedgerTailQuery {
            limit: Some(100),
            ..LedgerTailQuery::default()
        },
    )
    .await;
    assert_eq!(rows.len(), 20);
    let mut senders: Vec<String> = rows
        .iter()
        .map(|r| r["from"].as_str().unwrap().to_owned())
        .collect();
    senders.sort();
    senders.dedup();
    assert_eq!(senders.len(), 20, "every writer's row is stored once");
}

#[tokio::test]
async fn retry_with_request_id_is_stored_once() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let input = LedgerAddInput {
        pr: Some(3024),
        request_id: Some("W3024-claim-1".into()),
        ..add("W3024", "main", "PR-OWNER", "claim")
    };

    let first = ok(&ledger_bus::ledger_add(db, &input).await);
    assert_eq!(first["inserted"], true);
    let retry = ok(&ledger_bus::ledger_add(db, &input).await);
    assert_eq!(retry["inserted"], false);
    assert_eq!(retry["id"], first["id"]);
    assert!(retry["effect"].is_null(), "projection is not re-applied");

    let reused = ledger_bus::ledger_add(
        db,
        &LedgerAddInput {
            text: "a different claim".into(),
            ..input
        },
    )
    .await;
    assert!(!reused.succeeded());
    assert_eq!(parse(&reused)["error"], "conflict");
    assert_eq!(tail(db, LedgerTailQuery::default()).await.len(), 1);
}

#[tokio::test]
async fn identical_wording_stays_distinct() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let same = add("W1", "main", "ACK", "ok");
    ok(&ledger_bus::ledger_add(db, &same).await);
    ok(&ledger_bus::ledger_add(db, &same).await);
    assert_eq!(tail(db, LedgerTailQuery::default()).await.len(), 2);

    let tsv = dir.path().join("waiting.tsv");
    let line = "2026-12-17T03:28:00Z\tW2->main\tACK\tok\t-\n";
    fs::write(&tsv, line.repeat(2)).unwrap();
    let first = ok(&ledger_bus::import_waiting_tsv(db, tsv.to_str().unwrap()).await);
    assert_eq!(first["inserted"], 2, "two identical lines are two messages");
    // The legacy writer appends a third identical line; only that one is new.
    fs::write(&tsv, line.repeat(3)).unwrap();
    let grown = ok(&ledger_bus::import_waiting_tsv(db, tsv.to_str().unwrap()).await);
    assert_eq!(grown["inserted"], 1);

    let out = dir.path().join("export.tsv");
    let out = out.to_str().unwrap();
    ok(&ledger_bus::export_waiting_tsv_atomic(db, out, None, None).await);
    let again = ok(&ledger_bus::import_waiting_tsv(db, out).await);
    assert_eq!(again["inserted"], 0, "re-importing the export adds nothing");
    assert_eq!(tail(db, LedgerTailQuery::default()).await.len(), 5);
}

#[tokio::test]
async fn pr_owner_and_stack_rows_update_their_tables_atomically() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    let owner = ok(&ledger_bus::ledger_add(
        db,
        &LedgerAddInput {
            host: Some("pat-dev2".into()),
            session_id: Some("sess-1".into()),
            ..add("W3024", "main", "PR-OWNER", "#3024 mine")
        },
    )
    .await);
    assert_eq!(owner["effect"]["pr_owner"]["owner"], "W3024");
    // A re-announce without host keeps the recorded host for the same owner.
    ok(&ledger_bus::pr_owner_set(
        db,
        &PrOwnerInput {
            pr: 3024,
            owner: "W3024".into(),
            note: Some("still mine".into()),
            ..PrOwnerInput::default()
        },
    )
    .await);
    let owners = ok(&ledger_bus::pr_owner_list(db).await);
    assert_eq!(owners["owners"][0]["host"], "pat-dev2");
    assert_eq!(owners["owners"][0]["session_id"], "sess-1");
    assert_eq!(owners["owners"][0]["note"], "#3024 still mine");

    let taken = ok(&ledger_bus::ledger_add(
        db,
        &add("WA", "main", "STACK-TAKEN", "took pat-dev2 for #3024"),
    )
    .await);
    assert_eq!(taken["effect"]["stack"][0]["granted"]["worker"], "WA");
    let queued = ok(&ledger_bus::stack_take(
        db,
        &StackInput {
            host: "pat-dev2".into(),
            worker: "WB".into(),
            pr: Some(3030),
            ..StackInput::default()
        },
    )
    .await);
    assert!(
        queued["effect"]["stack"][0]["granted"].is_null(),
        "a full host queues the second taker"
    );
    let slots = ok(&ledger_bus::stack_list(db, Some("pat-dev2")).await);
    let held: Vec<&Value> = slots["slots"]["pat-dev2"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|s| s["status"] == "held")
        .collect();
    assert_eq!(held.len(), 1);
    assert_eq!(held[0]["worker"], "WA");

    let freed =
        ok(&ledger_bus::ledger_add(db, &add("WA", "main", "STACK-FREE", "pat-dev2 done")).await);
    assert_eq!(freed["effect"]["stack"][0]["next_granted"]["worker"], "WB");

    ok(&ledger_bus::pr_owner_remove(db, 3024).await);
    assert_eq!(
        ok(&ledger_bus::pr_owner_list(db).await)["owners"],
        Value::Array(vec![])
    );
}

#[tokio::test]
async fn rejected_input_stores_nothing() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    let rejected = ledger_bus::ledger_add(
        db,
        &LedgerAddInput {
            priority: Some("urgent".into()),
            ..add("WA", "main", "STACK-TAKEN", "pat-dev2")
        },
    )
    .await;
    assert!(!rejected.succeeded());
    let no_host = StackInput {
        worker: "WA".into(),
        ..StackInput::default()
    };
    assert!(!ledger_bus::stack_take(db, &no_host).await.succeeded());
    assert!(!ledger_bus::stack_free(db, &no_host).await.succeeded());
    let bad_host = LedgerAddInput {
        host: Some("pat dev2".into()),
        ..add("WA", "main", "STACK-TAKEN", "x")
    };
    assert!(!ledger_bus::ledger_add(db, &bad_host).await.succeeded());
    ok(&ledger_bus::ledger_add(db, &add("WA", "main", "ACK", "ok")).await);
    let rows = tail(db, LedgerTailQuery::default()).await;
    assert_eq!(rows.len(), 1, "the rejected row was never stored");
}

#[tokio::test]
async fn review_verdict_follows_the_newest_matching_verdict() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let old = "1111111122222222333333334444444455555555";
    let head = "aaaaaaaabbbbbbbbccccccccddddddddeeeeeeee";

    let none = ok(&ledger_bus::review_verdict(db, 3024, None).await);
    assert_eq!(none["verdict"], "NONE");

    for (status, text) in [
        ("VERDICT", "APPROVE #3024 11111111: first pass"),
        ("ACK", "APPROVE #3024 aaaaaaaa: not a verdict row"),
        ("VERDICT", "looks fine #3024"),
        ("VERDICT", "CHANGES #3024 aaaaaaaa: missing test"),
    ] {
        ok(&ledger_bus::ledger_add(db, &add("R3024", "main", status, text)).await);
    }
    let latest = ok(&ledger_bus::review_verdict(db, 3024, None).await);
    assert_eq!(latest["verdict"], "CHANGES");
    // P0-1: newer CHANGES at another SHA still blocks even when querying an older approved SHA.
    let at_old = ok(&ledger_bus::review_verdict(db, 3024, Some(old)).await);
    assert_eq!(at_old["verdict"], "CHANGES");
    assert_eq!(at_old["latest"]["decision"], "CHANGES");

    ok(&ledger_bus::ledger_add(
        db,
        &add("R3024", "main", "VERDICT", "APPROVE #3024 aaaaaaaab: fixed"),
    )
    .await);
    let at_head = ok(&ledger_bus::review_verdict(db, 3024, Some(head)).await);
    assert_eq!(
        at_head["verdict"], "APPROVE",
        "newer verdict supersedes CHANGES"
    );
    assert_eq!(at_head["entry"]["sha"], "aaaaaaaab");
    let at_old_after = ok(&ledger_bus::review_verdict(db, 3024, Some(old)).await);
    assert_eq!(
        at_old_after["verdict"], "NONE",
        "newest APPROVE at head does not match older SHA"
    );

    let other = ok(&ledger_bus::review_verdict(db, 3024, Some("ffffffff")).await);
    assert_eq!(other["verdict"], "NONE");
    assert!(
        !ledger_bus::review_verdict(db, 3024, Some("zz"))
            .await
            .succeeded()
    );
    assert_eq!(
        ok(&ledger_bus::review_verdict(db, 9999, None).await)["verdict"],
        "NONE"
    );
}

#[tokio::test]
async fn export_writes_exact_tsv_and_round_trips() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let out = dir.path().join("waiting.tsv");
    let out_str = out.to_str().unwrap();

    let empty = ledger_bus::export_waiting_tsv_atomic(db, out_str, None, None).await;
    assert!(
        !empty.succeeded(),
        "an uninitialised ledger never writes the file"
    );
    fs::write(&out, "keep me\n").unwrap();

    let tsv = dir.path().join("legacy.tsv");
    fs::write(&tsv, LEGACY).unwrap();
    ok(&ledger_bus::import_waiting_tsv(db, tsv.to_str().unwrap()).await);
    ok(&ledger_bus::ledger_add(
        db,
        &LedgerAddInput {
            extra: Some("/tmp/r.md".into()),
            ..add("W1", "main", "done", "tab\there\nnewline")
        },
    )
    .await);

    let lock = dir.path().join("coord.lock");
    let written = ok(&ledger_bus::export_waiting_tsv_atomic(db, out_str, None, Some(&lock)).await);
    assert_eq!(written["rows"], 5);
    assert!(lock.exists(), "lock file is created when requested");
    let body = fs::read_to_string(&out).unwrap();
    let lines: Vec<&str> = body.lines().collect();
    assert_eq!(
        &lines[..4],
        &[
            "2026-12-17T03:28:00Z\tR3003->main\tVERDICT\tAPPROVE #3003 a1b2c3d4: release notes match prod\t-",
            "2026-12-17T03:29:00Z\tW3024->main\tPR-OWNER\t#3024 owned by W3024 on pat-dev2\t3024",
            "2026-12-17T03:30:00Z\tW3024->main,pp\tSTACK-WANTED\tpat-dev2 for #3024\t/tmp/artifact.md",
            "2026-12-17T03:33:00Z\tmain->W3024\tACK\tgo ahead\t-",
        ]
    );
    let last: Vec<&str> = lines[4].split('\t').collect();
    assert_eq!(last.len(), 5);
    assert_eq!(
        &last[1..],
        &["W1->main", "DONE", "tab here newline", "/tmp/r.md"]
    );
    assert!(body.ends_with('\n'));
    let leftovers: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "no temporary file is left behind");

    let again = ok(&ledger_bus::import_waiting_tsv(db, out_str).await);
    assert_eq!(again["inserted"], 0, "re-importing the export adds nothing");

    let newest =
        ok(&ledger_bus::export_waiting_tsv_atomic(db, out_str, Some(2), Some(&lock)).await);
    assert_eq!(newest["rows"], 2);
    assert!(
        fs::read_to_string(&out)
            .unwrap()
            .starts_with("2026-12-17T03:33:00Z")
    );
}

#[tokio::test]
async fn tail_filters_and_pages_forward() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    for n in 1..=5 {
        let to = if n % 2 == 0 { "main,pp" } else { "main" };
        ok(&ledger_bus::ledger_add(
            db,
            &add(&format!("W{n}"), to, "ASK", &format!("q{n} #30{n}0")),
        )
        .await);
    }

    let newest = tail(
        db,
        LedgerTailQuery {
            limit: Some(2),
            ..LedgerTailQuery::default()
        },
    )
    .await;
    assert_eq!(
        newest.iter().map(|r| r["from"].clone()).collect::<Vec<_>>(),
        ["W4", "W5"]
    );
    let page = tail(
        db,
        LedgerTailQuery {
            since_id: Some(1),
            limit: Some(2),
            ..LedgerTailQuery::default()
        },
    )
    .await;
    assert_eq!(
        page.iter().map(|r| r["from"].clone()).collect::<Vec<_>>(),
        ["W2", "W3"]
    );
    let to_pp = tail(
        db,
        LedgerTailQuery {
            to: Some("pp".into()),
            ..LedgerTailQuery::default()
        },
    )
    .await;
    assert_eq!(to_pp.len(), 2);
    let by_pr = tail(
        db,
        LedgerTailQuery {
            pr: Some(3030),
            ..LedgerTailQuery::default()
        },
    )
    .await;
    assert_eq!(by_pr[0]["from"], "W3");
    let text = tail(
        db,
        LedgerTailQuery {
            contains: Some("q5".into()),
            status: Some("ask".into()),
            ..LedgerTailQuery::default()
        },
    )
    .await;
    assert_eq!(text.len(), 1);
    let none = tail(
        db,
        LedgerTailQuery {
            from: Some("main".into()),
            ..LedgerTailQuery::default()
        },
    )
    .await;
    assert_eq!(none.len(), 0);
    assert!(
        !ledger_bus::ledger_tail(
            db,
            &LedgerTailQuery {
                limit: Some(0),
                ..LedgerTailQuery::default()
            }
        )
        .await
        .succeeded()
    );
}

#[tokio::test]
async fn train_queue_respects_owner_holds() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let train = |pr| TrainInput {
        pr,
        by: Some("main".into()),
        ..TrainInput::default()
    };

    assert_eq!(
        ok(&ledger_bus::train_enqueue(db, &train(3001)).await)["position"],
        1
    );
    assert_eq!(
        ok(&ledger_bus::train_enqueue(db, &train(3002)).await)["position"],
        2
    );
    let repeat = ok(&ledger_bus::train_enqueue(db, &train(3001)).await);
    assert_eq!(repeat["enqueued"], false);
    assert_eq!(repeat["position"], 1);

    ok(&ledger_bus::owner_hold_set(
        db,
        &OwnerHoldInput {
            pr: 3003,
            reason: Some("owner wants a look".into()),
            ..OwnerHoldInput::default()
        },
    )
    .await);
    let held = ledger_bus::train_enqueue(db, &train(3003)).await;
    assert!(!held.succeeded());
    assert_eq!(parse(&held)["error"], "conflict");
    let holds = ok(&ledger_bus::owner_hold_list(db).await);
    assert_eq!(holds["holds"][0]["held_by"], "owner");

    // A hold placed on a queued PR shows on the train listing.
    ok(&ledger_bus::owner_hold_set(
        db,
        &OwnerHoldInput {
            pr: 3002,
            ..OwnerHoldInput::default()
        },
    )
    .await);
    let queue = ok(&ledger_bus::train_list(db).await);
    assert_eq!(queue["queue"][1]["pr"], 3002);
    assert_eq!(queue["queue"][1]["held"], true);

    assert_eq!(
        ok(&ledger_bus::owner_hold_clear(db, 3003).await)["cleared"],
        true
    );
    assert_eq!(
        ok(&ledger_bus::owner_hold_clear(db, 3003).await)["cleared"],
        false
    );
    assert_eq!(
        ok(&ledger_bus::train_enqueue(db, &train(3003)).await)["position"],
        3
    );

    ok(&ledger_bus::train_drop(db, &train(3001)).await);
    let dropped_again = ledger_bus::train_drop(db, &train(3001)).await;
    assert_eq!(parse(&dropped_again)["error"], "not_found");
    let queue = ok(&ledger_bus::train_list(db).await);
    let prs: Vec<i64> = queue["queue"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["pr"].as_i64().unwrap())
        .collect();
    assert_eq!(prs, [3002, 3003]);
    let requeued = ok(&ledger_bus::train_enqueue(db, &train(3001)).await);
    assert_eq!(requeued["position"], 4, "a dropped PR rejoins at the end");
}

#[tokio::test]
async fn reads_before_any_write_are_empty() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("missing.sqlite");
    let db = db.to_str().unwrap();
    assert_eq!(tail(db, LedgerTailQuery::default()).await.len(), 0);
    assert_eq!(
        ok(&ledger_bus::train_list(db).await)["queue"],
        Value::Array(vec![])
    );
    assert_eq!(
        ok(&ledger_bus::owner_hold_list(db).await)["holds"],
        Value::Array(vec![])
    );
    assert_eq!(
        ok(&ledger_bus::stack_list(db, None).await)["slots"],
        serde_json::json!({})
    );
    assert!(
        !dir.path().join("missing.sqlite").exists(),
        "reads never create the database"
    );
}

#[tokio::test]
async fn review_verdict_matches_review_verdict_py_formats() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    // 1. REVIEW from R3024 counts; REVIEW from W3024 is ignored.
    ok(&ledger_bus::ledger_add(
        db,
        &add(
            "R3024",
            "main",
            "REVIEW",
            "APPROVE #3024 at 394ad4c4: looks good",
        ),
    )
    .await);
    ok(&ledger_bus::ledger_add(
        db,
        &add(
            "W3024",
            "main",
            "REVIEW",
            "CHANGES #3024 at 394ad4c4: not a reviewer",
        ),
    )
    .await);
    let r = ok(&ledger_bus::review_verdict(db, 3024, Some("394ad4c4deadbeef")).await);
    assert_eq!(r["verdict"], "APPROVE");
    assert_eq!(r["sha"], "394ad4c4");
    assert_eq!(r["from_agent"], "R3024");
    assert!(r["ts"].as_str().is_some());
    assert_eq!(r["text"], "APPROVE #3024 at 394ad4c4: looks good");

    // 2. CHANGES supersedes older APPROVE (and @sha format works).
    ok(&ledger_bus::ledger_add(
        db,
        &add(
            "R3024b",
            "main",
            "VERDICT",
            "CHANGES #3024 @394ad4c4: fix edge case",
        ),
    )
    .await);
    let superseded = ok(&ledger_bus::review_verdict(db, 3024, Some("394ad4c4")).await);
    assert_eq!(superseded["verdict"], "CHANGES");
    assert_eq!(superseded["sha"], "394ad4c4");
    assert_eq!(superseded["from_agent"], "R3024b");

    // 3. Multi-PR semicolon-separated short "#<pr> A <sha>" format:
    // leading #3001 matches PR 3001, and rejects PR 3002 before splitting on ';' (review_verdict.py parity).
    ok(&ledger_bus::ledger_add(
        db,
        &add(
            "R-batch",
            "main",
            "VERDICT",
            "#3001 A abc12345; #3002 A def67890: both clean",
        ),
    )
    .await);
    let p1 = ok(&ledger_bus::review_verdict(db, 3001, Some("abc123450000")).await);
    assert_eq!(p1["verdict"], "APPROVE");
    assert_eq!(p1["sha"], "abc12345");
    let p2 = ok(&ledger_bus::review_verdict(db, 3002, Some("def678901111")).await);
    assert_eq!(p2["verdict"], "NONE");
    let p3 = ok(&ledger_bus::review_verdict(db, 3003, None).await);
    assert_eq!(p3["verdict"], "NONE");

    // 4. Sender R3050 matches body without #3050, but skips when body names a different leading PR.
    ok(&ledger_bus::ledger_add(
        db,
        &add(
            "R3050",
            "main",
            "VERDICT",
            "APPROVE 1234abcd: sender-matched",
        ),
    )
    .await);
    ok(&ledger_bus::ledger_add(
        db,
        &add(
            "R3050",
            "main",
            "VERDICT",
            "CHANGES #3099 1234abcd: actually for 3099",
        ),
    )
    .await);
    let v3050 = ok(&ledger_bus::review_verdict(db, 3050, Some("1234abcd")).await);
    assert_eq!(v3050["verdict"], "APPROVE");
    assert_eq!(v3050["sha"], "1234abcd");
    let v3099 = ok(&ledger_bus::review_verdict(db, 3099, Some("1234abcd")).await);
    assert_eq!(v3099["verdict"], "CHANGES");

    // 5. head_sha mismatch returns NONE while `latest` still shows newest for any SHA.
    let mismatch = ok(&ledger_bus::review_verdict(db, 3050, Some("9999aaaa")).await);
    assert_eq!(mismatch["verdict"], "NONE");
    assert!(mismatch["sha"].is_null());
    assert_eq!(mismatch["latest"]["verdict"], "APPROVE");
    assert_eq!(mismatch["latest"]["sha"], "1234abcd");
}

#[tokio::test]
async fn locked_exports_respect_flock_and_export_pr_owners_format() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap().to_owned();
    let lock_path = dir.path().join("coord.lock");
    let waiting_out = dir.path().join("waiting.tsv");
    let owners_out = dir.path().join("pr-owners.tsv");

    ok(&ledger_bus::pr_owner_set(
        &db_str,
        &PrOwnerInput {
            pr: 3024,
            owner: "W3024".into(),
            host: Some("pat-dev2".into()),
            session_id: Some("sess-3024".into()),
            note: Some("fixing race".into()),
        },
    )
    .await);
    ok(&ledger_bus::pr_owner_set(
        &db_str,
        &PrOwnerInput {
            pr: 3025,
            owner: "W3025".into(),
            note: Some("no session".into()),
            ..PrOwnerInput::default()
        },
    )
    .await);

    let one = ok(&ledger_bus::pr_owner_get(&db_str, 3024).await);
    assert_eq!(one["owner"], "W3024");
    assert_eq!(one["session_id"], "sess-3024");
    assert_eq!(
        parse(&ledger_bus::pr_owner_get(&db_str, 9999).await)["error"],
        "not_found"
    );

    // Hold exclusive flock on coord.lock and verify export blocks until lock is released.
    let holder = File::options()
        .create(true)
        .append(true)
        .open(&lock_path)
        .unwrap();
    holder.lock().unwrap();

    let db_for_task = db_str.clone();
    let out_for_task = waiting_out.to_str().unwrap().to_owned();
    let lock_for_task = lock_path.clone();
    let mut handle = tokio::spawn(async move {
        ledger_bus::export_waiting_tsv_atomic(
            &db_for_task,
            &out_for_task,
            None,
            Some(&lock_for_task),
        )
        .await
    });
    assert!(
        tokio::time::timeout(Duration::from_millis(80), &mut handle)
            .await
            .is_err(),
        "export must wait while coord.lock is exclusively held"
    );
    drop(holder);
    let reply = tokio::time::timeout(Duration::from_secs(5), handle)
        .await
        .expect("export finishes after lock release")
        .expect("task join");
    assert_eq!(ok(&reply)["rows"], 2);
    assert!(waiting_out.exists());

    // Export pr-owners.tsv and verify exact 4-column VPS format.
    let owners_export = ok(&ledger_bus::export_pr_owners_tsv_atomic(
        &db_str,
        owners_out.to_str().unwrap(),
        Some(&lock_path),
    )
    .await);
    assert_eq!(owners_export["rows"], 2);
    let body = fs::read_to_string(&owners_out).unwrap();
    let lines: Vec<Vec<&str>> = body.lines().map(|l| l.split('\t').collect()).collect();
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0].len(), 4);
    assert_eq!(lines[0][0], "3024");
    assert_eq!(lines[0][1], "sess-3024");
    assert_eq!(lines[0][2], "#3024 fixing race");
    assert!(lines[0][3].ends_with('Z'));
    assert_eq!(lines[1][0], "3025");
    assert_eq!(lines[1][1], "W3025");
    assert_eq!(lines[1][2], "#3025 no session");
}

#[tokio::test]
async fn incremental_import_seeks_on_append_skips_unchanged_and_rescans_on_replace() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let tsv = dir.path().join("waiting.tsv");
    let tsv_str = tsv.to_str().unwrap();

    let l1 = "2026-12-17T03:28:00Z\tW1->main\tACK\tfirst\t-\n";
    let l2 = "2026-12-17T03:29:00Z\tW2->main\tACK\tsecond\t-\n";
    fs::write(&tsv, format!("{l1}{l2}")).unwrap();

    let first = ok(&ledger_bus::import_waiting_tsv_incremental(db, tsv_str, "waiting.tsv").await);
    assert_eq!(first["mode"], "full");
    assert_eq!(first["skipped_unchanged"], false);
    assert_eq!(first["inserted"], 2);

    let unchanged =
        ok(&ledger_bus::import_waiting_tsv_incremental(db, tsv_str, "waiting.tsv").await);
    assert_eq!(unchanged["mode"], "unchanged");
    assert_eq!(unchanged["skipped_unchanged"], true);
    assert_eq!(unchanged["inserted"], 0);

    // Append two lines (including one identical to l2) -> seeks directly to previous offset.
    let l3 = "2026-12-17T03:30:00Z\tW3->main\tACK\tthird\t-\n";
    let mut f = OpenOptions::new().append(true).open(&tsv).unwrap();
    f.write_all(format!("{l2}{l3}").as_bytes()).unwrap();
    drop(f);

    let appended =
        ok(&ledger_bus::import_waiting_tsv_incremental(db, tsv_str, "waiting.tsv").await);
    assert_eq!(appended["mode"], "incremental");
    assert_eq!(appended["skipped_unchanged"], false);
    assert_eq!(appended["inserted"], 2);
    assert_eq!(tail(db, LedgerTailQuery::default()).await.len(), 4);

    // Replace inode (simulating git rebase) with one additional row -> triggers full idempotent scan.
    let l4 = "2026-12-17T03:31:00Z\tW4->main\tACK\tfourth\t-\n";
    let tmp = dir.path().join("waiting.tsv.rebased");
    fs::write(&tmp, format!("{l1}{l2}{l2}{l3}{l4}")).unwrap();
    fs::rename(&tmp, &tsv).unwrap();

    let rebased = ok(&ledger_bus::import_waiting_tsv_incremental(db, tsv_str, "waiting.tsv").await);
    assert_eq!(rebased["mode"], "full");
    assert_eq!(rebased["inserted"], 1);
    assert_eq!(rebased["duplicates"], 4);
    assert_eq!(tail(db, LedgerTailQuery::default()).await.len(), 5);
}

#[tokio::test]
async fn train_state_transitions_and_hold_guards_work() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    // Waiting is allowed even while held; queued/running are blocked by owner hold.
    ok(&ledger_bus::owner_hold_set(
        db,
        &OwnerHoldInput {
            pr: 3100,
            reason: Some("owner review".into()),
            held_by: Some("owner".into()),
        },
    )
    .await);
    let waiting =
        ok(
            &ledger_bus::train_set_state(db, 3100, "waiting", Some("main"), Some("parked"), 100)
                .await,
        );
    assert_eq!(waiting["state"], "waiting");
    assert_eq!(waiting["position"], 1);

    let blocked_go = ledger_bus::train_set_state(db, 3100, "go", Some("main"), None, 101).await;
    assert_eq!(parse(&blocked_go)["error"], "conflict");
    let blocked_run =
        ledger_bus::train_set_state(db, 3100, "running", Some("main"), None, 102).await;
    assert_eq!(parse(&blocked_run)["error"], "conflict");

    // Clear hold -> go keeps position 1, then running -> failed -> go -> merged.
    ok(&ledger_bus::owner_hold_clear(db, 3100).await);
    let queued = ok(&ledger_bus::train_set_state(db, 3100, "go", Some("main"), None, 103).await);
    assert_eq!(queued["state"], "queued");
    assert_eq!(queued["position"], 1);

    let running =
        ok(&ledger_bus::train_set_state(db, 3100, "running", Some("runner"), None, 104).await);
    assert_eq!(running["state"], "running");
    assert_eq!(running["position"], 1);

    let failed =
        ok(
            &ledger_bus::train_set_state(db, 3100, "failed", Some("runner"), Some("ci red"), 105)
                .await,
        );
    assert_eq!(failed["state"], "failed");
    assert!(
        ok(&ledger_bus::train_list(db).await)["queue"]
            .as_array()
            .unwrap()
            .is_empty(),
        "failed PR leaves active train listing"
    );

    let requeued = ok(&ledger_bus::train_set_state(db, 3100, "go", Some("main"), None, 106).await);
    assert_eq!(requeued["state"], "queued");
    let merged =
        ok(
            &ledger_bus::train_set_state(db, 3100, "merged", Some("runner"), Some("done"), 107)
                .await,
        );
    assert_eq!(merged["state"], "merged");
    assert!(
        !ledger_bus::train_set_state(db, 3100, "bogus", None, None, 108)
            .await
            .succeeded()
    );
}

#[tokio::test]
async fn p0_1_verdict_is_fail_closed_on_newest_row() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();
    let head = "abcdef0123456789abcdef0123456789abcdef01";

    // (a) APPROVE <head> followed by CHANGES with no SHA -> CHANGES.
    ok(&ledger_bus::ledger_add(
        db,
        &add("R3024", "main", "VERDICT", "APPROVE #3024 abcdef01: ok"),
    )
    .await);
    ok(&ledger_bus::ledger_add(
        db,
        &add("R3024", "main", "VERDICT", "CHANGES #3024: tests fail"),
    )
    .await);
    let a = ok(&ledger_bus::review_verdict(db, 3024, Some(head)).await);
    assert_eq!(a["verdict"], "CHANGES");
    assert!(a["sha"].is_null());

    // (b) APPROVE <head> followed by CHANGES <other_sha> -> CHANGES.
    ok(&ledger_bus::ledger_add(
        db,
        &add("R3025", "main", "VERDICT", "APPROVE #3025 abcdef01: ok"),
    )
    .await);
    ok(&ledger_bus::ledger_add(
        db,
        &add(
            "R3025",
            "main",
            "VERDICT",
            "CHANGES #3025 99998888: regress",
        ),
    )
    .await);
    let b = ok(&ledger_bus::review_verdict(db, 3025, Some(head)).await);
    assert_eq!(b["verdict"], "CHANGES");
    assert_eq!(b["sha"], "99998888");

    // (c) CHANGES <old> followed by APPROVE <head> -> APPROVE.
    ok(&ledger_bus::ledger_add(
        db,
        &add("R3026", "main", "VERDICT", "CHANGES #3026 11112222: fix"),
    )
    .await);
    ok(&ledger_bus::ledger_add(
        db,
        &add("R3026", "main", "VERDICT", "APPROVE #3026 abcdef01: fixed"),
    )
    .await);
    let c = ok(&ledger_bus::review_verdict(db, 3026, Some(head)).await);
    assert_eq!(c["verdict"], "APPROVE");
    assert_eq!(c["sha"], "abcdef01");
}

#[tokio::test]
async fn p0_3_leading_verdict_and_review_prefix_stripped() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db = db.to_str().unwrap();

    ok(&ledger_bus::ledger_add(
        db,
        &add("R3024", "main", "VERDICT", "APPROVE #3024 abc12345: ok"),
    )
    .await);
    ok(&ledger_bus::ledger_add(
        db,
        &add(
            "W9",
            "main",
            "VERDICT",
            "VERDICT CHANGES #3024 at abc12345: found bug",
        ),
    )
    .await);
    let v = ok(&ledger_bus::review_verdict(db, 3024, Some("abc12345")).await);
    assert_eq!(v["verdict"], "CHANGES");
    assert_eq!(v["from_agent"], "W9");
    assert_eq!(v["sha"], "abc12345");
}

#[tokio::test]
async fn p0_4_locked_export_imports_concurrent_appends_and_advances_cursor() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let lock = dir.path().join("coord.lock");
    let tsv = dir.path().join("waiting.tsv");
    let tsv_str = tsv.to_str().unwrap();

    ok(&ledger_bus::ledger_add(db_str, &add("W1", "main", "ACK", "from bus")).await);
    ok(&ledger_bus::export_waiting_tsv_atomic(db_str, tsv_str, None, Some(&lock)).await);

    // Simulate a legacy worker appending directly to waiting.tsv between watch cycles.
    let worker_line = "2026-12-17T04:00:00Z\tW99->main\tDONE\tappended outside sqlite\t-\n";
    let mut f = OpenOptions::new().append(true).open(&tsv).unwrap();
    f.write_all(worker_line.as_bytes()).unwrap();
    drop(f);

    // Locked export must import the appended line BEFORE reading SQLite and renaming.
    let exported =
        ok(&ledger_bus::export_waiting_tsv_atomic(db_str, tsv_str, None, Some(&lock)).await);
    assert_eq!(exported["rows"], 2);
    let body = fs::read_to_string(&tsv).unwrap();
    assert!(
        body.contains("appended outside sqlite"),
        "worker line must survive locked export"
    );
    let rows = tail(db_str, LedgerTailQuery::default()).await;
    assert_eq!(rows.len(), 2);

    // Next incremental watch cycle must see the exported file as unchanged (no 28k rescan).
    let next =
        ok(&ledger_bus::import_waiting_tsv_incremental(db_str, tsv_str, "waiting.tsv").await);
    assert_eq!(next["mode"], "unchanged");
    assert_eq!(next["skipped_unchanged"], true);
    assert_eq!(next["inserted"], 0);
}

#[tokio::test]
async fn p1_1_incremental_import_waits_for_newline_on_partial_trailing_line() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let tsv = dir.path().join("waiting.tsv");
    let tsv_str = tsv.to_str().unwrap();

    let complete = "2026-12-17T03:28:00Z\tW1->main\tACK\tcomplete\t-\n";
    let partial = "2026-12-17T03:30:00Z\tR3001->main\tVERDICT\t#3001 APPR";
    fs::write(&tsv, format!("{complete}{partial}")).unwrap();

    let first =
        ok(&ledger_bus::import_waiting_tsv_incremental(db_str, tsv_str, "waiting.tsv").await);
    assert_eq!(first["inserted"], 1);
    assert_eq!(first["lines"], 1);
    assert_eq!(
        ok(&ledger_bus::review_verdict(db_str, 3001, None).await)["verdict"],
        "NONE",
        "partial trailing line without newline must not be parsed"
    );

    // Writer completes the trailing line with newline.
    let mut f = OpenOptions::new().append(true).open(&tsv).unwrap();
    f.write_all(b"OVE abc12345: clean\t-\n").unwrap();
    drop(f);

    let second =
        ok(&ledger_bus::import_waiting_tsv_incremental(db_str, tsv_str, "waiting.tsv").await);
    assert_eq!(second["mode"], "incremental");
    assert_eq!(second["inserted"], 1);
    let v = ok(&ledger_bus::review_verdict(db_str, 3001, Some("abc12345")).await);
    assert_eq!(v["verdict"], "APPROVE");
    assert_eq!(v["sha"], "abc12345");
}

#[tokio::test]
async fn p1_2_empty_head_sha_is_rejected() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    ok(&ledger_bus::ledger_add(
        db_str,
        &add("R3024", "main", "VERDICT", "APPROVE #3024 abc12345: ok"),
    )
    .await);

    for empty in ["", "   ", "\t"] {
        let reply = ledger_bus::review_verdict(db_str, 3024, Some(empty)).await;
        assert!(!reply.succeeded(), "empty head_sha {empty:?} must fail");
        assert_eq!(parse(&reply)["error"], "invalid_input");
    }
}

#[tokio::test]
async fn p1_3_locked_export_times_out_when_lock_is_held() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let lock = dir.path().join("coord.lock");
    let out = dir.path().join("waiting.tsv");

    ok(&ledger_bus::ledger_add(db_str, &add("W1", "main", "ACK", "ok")).await);
    let holder = File::options()
        .create(true)
        .append(true)
        .open(&lock)
        .unwrap();
    holder.lock().unwrap();

    let reply = ledger_bus::export_waiting_tsv_atomic_with_timeout(
        db_str,
        out.to_str().unwrap(),
        None,
        Some(&lock),
        Duration::from_millis(120),
    )
    .await;
    drop(holder);
    assert!(!reply.succeeded(), "export must fail when lock times out");
    assert_eq!(parse(&reply)["error"], "io_error");
    assert!(
        parse(&reply)["message"]
            .as_str()
            .unwrap_or_default()
            .contains("timed out")
    );
}

#[tokio::test]
async fn p1_5_train_state_transitions_enforce_terminal_rules() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();

    // Terminal state on unknown PR returns 404 not_found and inserts nothing.
    for terminal in ["merged", "dropped", "failed"] {
        let reply = ledger_bus::train_set_state(db_str, 4001, terminal, None, None, 100).await;
        assert!(!reply.succeeded());
        assert_eq!(parse(&reply)["error"], "not_found");
    }

    // Waiting PR keeps its position when promoted via train_enqueue.
    ok(&ledger_bus::train_set_state(db_str, 4001, "waiting", Some("main"), None, 101).await);
    ok(&ledger_bus::train_enqueue(
        db_str,
        &TrainInput {
            pr: 4002,
            ..TrainInput::default()
        },
    )
    .await);
    let promoted = ok(&ledger_bus::train_enqueue(
        db_str,
        &TrainInput {
            pr: 4001,
            ..TrainInput::default()
        },
    )
    .await);
    assert_eq!(promoted["position"], 1);
    assert_eq!(promoted["state"], "queued");

    // From terminal state (merged), only queued is allowed; running/waiting/failed are rejected.
    ok(&ledger_bus::train_set_state(db_str, 4001, "merged", None, None, 102).await);
    for forbidden in ["running", "waiting", "failed", "dropped"] {
        let bad = ledger_bus::train_set_state(db_str, 4001, forbidden, None, None, 103).await;
        assert!(!bad.succeeded(), "merged -> {forbidden} must fail");
        assert_eq!(parse(&bad)["error"], "conflict");
    }
    let requeued = ok(&ledger_bus::train_set_state(db_str, 4001, "queued", None, None, 104).await);
    assert_eq!(
        requeued["position"], 3,
        "re-queued PR moves to end of queue"
    );
}

#[tokio::test]
async fn p2_1_incremental_import_detects_in_place_overwrite_via_tail_fingerprint() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let tsv = dir.path().join("waiting.tsv");
    let tsv_str = tsv.to_str().unwrap();

    fs::write(
        &tsv,
        "2026-12-17T03:28:00Z\tW1->main\tACK\told one\t-\n\
         2026-12-17T03:29:00Z\tW2->main\tACK\told two\t-\n",
    )
    .unwrap();
    let first =
        ok(&ledger_bus::import_waiting_tsv_incremental(db_str, tsv_str, "waiting.tsv").await);
    assert_eq!(first["inserted"], 2);

    // Truncate and overwrite the SAME inode in-place with longer completely different content.
    let mut f = OpenOptions::new()
        .write(true)
        .truncate(true)
        .open(&tsv)
        .unwrap();
    f.write_all(
        b"2026-12-17T03:30:00Z\tW3->main\tACK\tnew one\t-\n\
          2026-12-17T03:31:00Z\tW4->main\tACK\tnew two\t-\n\
          2026-12-17T03:32:00Z\tW5->main\tACK\tnew three\t-\n",
    )
    .unwrap();
    drop(f);

    let after =
        ok(&ledger_bus::import_waiting_tsv_incremental(db_str, tsv_str, "waiting.tsv").await);
    assert_eq!(
        after["mode"], "full",
        "tail-bytes mismatch must force a full rescan even when inode is unchanged and len grew"
    );
    assert_eq!(after["inserted"], 3);
    assert_eq!(tail(db_str, LedgerTailQuery::default()).await.len(), 5);
}

struct EmptyGh;

impl GitHubClient for EmptyGh {
    fn list_open_prs(&self, _repo: &str, _limit: usize) -> Result<Vec<FetchedOpenPr>, String> {
        Ok(Vec::new())
    }

    fn view_pr(&self, _repo: &str, pr_number: i64) -> Result<FetchedClosedPr, String> {
        Err(format!("missing #{pr_number}"))
    }

    fn compare_commit_included(
        &self,
        _repo: &str,
        _base: &str,
        _head: &str,
    ) -> Result<CommitInclusion, String> {
        Ok(CommitInclusion::NotIncluded)
    }
}

#[tokio::test]
async fn watch_cycle_imports_waiting_tsv_and_accounting_incrementally() {
    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap().to_owned();
    let coord_dir = dir.path().join("coord");
    let acct_dir = coord_dir.join("accounting");
    fs::create_dir_all(&acct_dir).unwrap();
    let main_tsv = coord_dir.join("waiting.tsv");
    let acct_tsv = acct_dir.join("waiting.tsv");
    fs::write(
        &main_tsv,
        "2026-12-17T03:28:00Z\tW1->main\tACK\tmain row\t-\n",
    )
    .unwrap();
    fs::write(
        &acct_tsv,
        "2026-12-17T03:29:00Z\tA1->main\tACK\tacct row\t-\n",
    )
    .unwrap();

    let mut cfg = WatchConfig::new(db_str.clone(), "org/repo".into(), WatchMode::Once);
    cfg.waiting_tsv_path = Some(main_tsv.to_str().unwrap().to_owned());

    let c1 = run_watch_cycle_with_client(&cfg, 1, 1_800_000_000, &EmptyGh)
        .await
        .expect("cycle 1");
    assert_eq!(c1["ledger_import"]["inserted"], 2);
    assert_eq!(c1["ledger_import"]["skipped_unchanged"], false);
    assert_eq!(c1["ledger_import"]["waiting_tsv"]["inserted"], 1);
    assert_eq!(c1["ledger_import"]["accounting"]["inserted"], 1);

    let c2 = run_watch_cycle_with_client(&cfg, 2, 1_800_000_060, &EmptyGh)
        .await
        .expect("cycle 2");
    assert_eq!(c2["ledger_import"]["inserted"], 0);
    assert_eq!(c2["ledger_import"]["skipped_unchanged"], true);

    let mut f = OpenOptions::new().append(true).open(&main_tsv).unwrap();
    f.write_all(b"2026-12-17T03:30:00Z\tW2->main\tACK\tappended\t-\n")
        .unwrap();
    drop(f);

    let c3 = run_watch_cycle_with_client(&cfg, 3, 1_800_000_120, &EmptyGh)
        .await
        .expect("cycle 3");
    assert_eq!(c3["ledger_import"]["inserted"], 1);
    assert_eq!(c3["ledger_import"]["waiting_tsv"]["mode"], "incremental");
    assert_eq!(c3["ledger_import"]["accounting"]["skipped_unchanged"], true);

    let rows = tail(&db_str, LedgerTailQuery::default()).await;
    assert_eq!(rows.len(), 3);
    assert!(rows.iter().any(|r| r["source"] == "accounting/waiting.tsv"));
}
