//! Ledger bus: idempotent `waiting.tsv` import, concurrent writers, atomic projections,
//! review verdicts, atomic export, train queue and owner holds.
use std::fs;

use coord_intake::ledger_bus::{
    self, LedgerAddInput, LedgerTailQuery, OwnerHoldInput, PrOwnerInput, StackInput, TrainInput,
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
    ok(&ledger_bus::export_waiting_tsv_atomic(db, out, None).await);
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
    let at_old = ok(&ledger_bus::review_verdict(db, 3024, Some(old)).await);
    assert_eq!(at_old["verdict"], "APPROVE");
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

    let empty = ledger_bus::export_waiting_tsv_atomic(db, out_str, None).await;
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

    let written = ok(&ledger_bus::export_waiting_tsv_atomic(db, out_str, None).await);
    assert_eq!(written["rows"], 5);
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

    let newest = ok(&ledger_bus::export_waiting_tsv_atomic(db, out_str, Some(2)).await);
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
    assert!(none.is_empty());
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
    assert!(tail(db, LedgerTailQuery::default()).await.is_empty());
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
