//! Integration tests for native `SQLite` `pr_watches` and `coord pr-watch`.

use std::fs;
use std::sync::Mutex;

use coord_domain::{DraftStatus, FetchedClosedPr, FetchedOpenPr};
use coord_intake::ledger_bus::{self, OwnerHoldInput, TrainInput};
use coord_intake::{
    ActiveTurnBehavior, AddPrWatchInput, CommitInclusion, CoordinatorTargetSource, GitHubClient,
    PR_WATCH_EXPIRY_SECS, PaseoRoutedTransport, PaseoSessionsConfig, PrWatchAction, PrWatchConfig,
    PrWatchListScope, ResolvedCoordinatorTarget, RoutedDeliveryOutcome, RoutedMessageRequest,
    RoutedMessageTransport, WatchConfig, WatchMode, add_pr_watch, administer, cancel_pr_watch,
    evaluate_pr_watches_with, list_pr_watches, pr_watch_message_id, run_watch_cycle_with_client,
};
use serde_json::{Value, json};
use tempfile::{TempDir, tempdir};

const NOW: i64 = 1_797_600_000;
const PROJECT: &str = "acme/demo";
const COORD_UUID: &str = "81a6317a-1111-4222-8333-444444444444";
const SHA_A: &str = "a1b2c3d4e5f60718293a4b5c6d7e8f9012345678";
const SHA_B: &str = "deadbeef11223344556677889900aabbccddeeff";

#[derive(Default)]
struct FakeTransport {
    fail_with: Mutex<Option<String>>,
    sent: Mutex<Vec<(String, String, String)>>,
}

impl FakeTransport {
    fn failing(msg: &str) -> Self {
        Self {
            fail_with: Mutex::new(Some(msg.to_owned())),
            sent: Mutex::default(),
        }
    }

    fn set_failure(&self, msg: Option<&str>) {
        *self.fail_with.lock().expect("lock") = msg.map(str::to_owned);
    }

    fn sent_records(&self) -> Vec<(String, String, String)> {
        self.sent.lock().expect("lock").clone()
    }
}

impl RoutedMessageTransport for FakeTransport {
    fn send(
        &self,
        request: RoutedMessageRequest<'_>,
    ) -> impl std::future::Future<Output = Result<RoutedDeliveryOutcome, String>> + Send {
        self.sent.lock().expect("lock").push((
            request.target.route_label(),
            request.text.to_owned(),
            request.message_id.to_owned(),
        ));
        let err = self.fail_with.lock().expect("lock").clone();
        let coordinator = request.target.name.clone();
        std::future::ready(match err {
            Some(e) => Err(e),
            None => Ok(RoutedDeliveryOutcome {
                coordinator,
                delivered: true,
                method: "paseo-local".to_owned(),
                error: None,
            }),
        })
    }
}

struct Fixture {
    _dir: TempDir,
    db: String,
    config: PrWatchConfig,
}

fn fixture() -> Fixture {
    let dir = tempdir().expect("tempdir");
    let db = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("db path")
        .to_owned();
    let pointer = dir.path().join("coordinator-id");
    fs::write(&pointer, format!("{COORD_UUID}\n")).expect("write coordinator pointer");
    let sessions =
        PaseoSessionsConfig::from_options(Some("srv_vps"), Some(&pointer), &[]).expect("sessions");
    Fixture {
        _dir: dir,
        db,
        config: PrWatchConfig::new(6767, Some(sessions), PROJECT),
    }
}

struct PrSeed<'a> {
    n: i64,
    state: &'a str,
    draft: bool,
    merge_state: &'a str,
    checks: &'a str,
    head_sha: &'a str,
}

async fn seed_prs(db: &str, prs: &[PrSeed<'_>]) {
    let pr_json: Vec<Value> = prs
        .iter()
        .map(|pr| {
            json!({
                "n": pr.n,
                "title": format!("PR #{}", pr.n),
                "state": pr.state,
                "draft": pr.draft,
                "merge_state": pr.merge_state,
                "checks": pr.checks,
                "head_sha": pr.head_sha,
            })
        })
        .collect();
    let cmd = json!({
        "kind": "sync_workboard",
        "project": PROJECT,
        "attempt_at": NOW * 1_000,
        "completed_at": NOW * 1_000,
        "tasks": [],
        "prs": pr_json,
    });
    let reply = administer(db, &cmd.to_string()).await;
    assert!(reply.succeeded(), "sync_workboard failed: {}", reply.json());
}

async fn list_json(db: &str, scope: PrWatchListScope) -> Value {
    let reply = list_pr_watches(db, Some(PROJECT), scope).await;
    assert!(
        reply.succeeded(),
        "list_pr_watches failed: {}",
        reply.json()
    );
    serde_json::from_str(reply.json()).expect("parse list json")
}

async fn train_json(db: &str) -> Value {
    let reply = ledger_bus::train_list(db).await;
    assert!(reply.succeeded(), "train_list failed: {}", reply.json());
    serde_json::from_str(reply.json()).expect("parse train json")
}

#[tokio::test]
async fn add_rearm_idempotency_snapshot_and_cancel() {
    let fx = fixture();
    seed_prs(
        &fx.db,
        &[PrSeed {
            n: 3062,
            state: "open",
            draft: false,
            merge_state: "BLOCKED",
            checks: "pending",
            head_sha: SHA_A,
        }],
    )
    .await;

    // First add with omitted SHA snapshots tracker_prs.head_sha.
    let first = add_pr_watch(
        &fx.db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3062,
            expected_head_sha: None,
            on_green: PrWatchAction::Notify,
            require_clean: false,
            note: Some("first note".to_owned()),
        },
        NOW,
    )
    .await;
    assert!(first.succeeded(), "add failed: {}", first.json());
    let first_json: Value = serde_json::from_str(first.json()).expect("json");
    assert_eq!(first_json["rearmed"], false);
    assert_eq!(first_json["watch"]["expected_head_sha"], SHA_A);
    assert_eq!(first_json["watch"]["on_green"], "notify");
    assert_eq!(first_json["watch"]["require_clean"], false);
    assert_eq!(first_json["watch"]["note"], "first note");
    let watch_id = first_json["watch"]["id"].as_i64().expect("id");

    // Re-arming the same active PR updates the existing row atomically.
    let rearmed = add_pr_watch(
        &fx.db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3062,
            expected_head_sha: Some("deadbee".to_owned()),
            on_green: PrWatchAction::Enqueue,
            require_clean: true,
            note: Some("updated note".to_owned()),
        },
        NOW + 30,
    )
    .await;
    assert!(rearmed.succeeded(), "rearm failed: {}", rearmed.json());
    let rearmed_json: Value = serde_json::from_str(rearmed.json()).expect("json");
    assert_eq!(rearmed_json["rearmed"], true);
    assert_eq!(rearmed_json["watch"]["id"], watch_id);
    assert_eq!(rearmed_json["watch"]["expected_head_sha"], "deadbee");
    assert_eq!(rearmed_json["watch"]["on_green"], "enqueue");
    assert_eq!(rearmed_json["watch"]["require_clean"], true);
    assert_eq!(rearmed_json["watch"]["note"], "updated note");
    assert_eq!(rearmed_json["watch"]["updated_at"], NOW + 30);

    let active = list_json(&fx.db, PrWatchListScope::ActiveOnly).await;
    assert_eq!(active["count"], 1);

    // Operator cancel marks cancelled and must NOT send a coordinator notice.
    let cancelled = cancel_pr_watch(&fx.db, Some(PROJECT), 3062, NOW + 60).await;
    assert!(cancelled.succeeded(), "cancel failed: {}", cancelled.json());

    let transport = FakeTransport::default();
    let eval = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 90, &transport)
        .await
        .expect("eval");
    assert_eq!(eval.watching, 0);
    assert_eq!(eval.notified, 0);
    assert!(
        transport.sent_records().is_empty(),
        "operator cancel must not notify coordinator"
    );

    let active_after = list_json(&fx.db, PrWatchListScope::ActiveOnly).await;
    assert_eq!(active_after["count"], 0);
    let all_after = list_json(&fx.db, PrWatchListScope::IncludeDone).await;
    assert_eq!(all_after["count"], 1);
    assert_eq!(all_after["watches"][0]["status"], "cancelled");
}

#[tokio::test]
async fn ci_green_notify_waits_for_non_draft_and_notifies_once() {
    let fx = fixture();
    seed_prs(
        &fx.db,
        &[PrSeed {
            n: 3062,
            state: "open",
            draft: true,
            merge_state: "CLEAN",
            checks: "success",
            head_sha: SHA_A,
        }],
    )
    .await;

    let added = add_pr_watch(
        &fx.db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3062,
            expected_head_sha: None,
            on_green: PrWatchAction::Notify,
            require_clean: false,
            note: Some("wait for ready".to_owned()),
        },
        NOW,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());
    let added_json: Value = serde_json::from_str(added.json()).expect("json");
    let watch_id = added_json["watch"]["id"].as_i64().expect("watch id");

    // Draft PR must stay watching even when checks == "success".
    let transport = FakeTransport::default();
    let pass1 = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 10, &transport)
        .await
        .expect("pass1");
    assert_eq!(pass1.watching, 1);
    assert_eq!(pass1.transitioned, 0);
    assert_eq!(transport.sent_records().len(), 0);

    // Mark non-draft -> triggers notify immediately.
    seed_prs(
        &fx.db,
        &[PrSeed {
            n: 3062,
            state: "open",
            draft: false,
            merge_state: "BLOCKED",
            checks: "success",
            head_sha: SHA_A,
        }],
    )
    .await;
    let pass2 = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 20, &transport)
        .await
        .expect("pass2");
    assert_eq!(pass2.transitioned, 1);
    assert_eq!(pass2.notified, 1);
    assert_eq!(pass2.enqueued, 0);

    let sent = transport.sent_records();
    assert_eq!(sent.len(), 1);
    assert_eq!(sent[0].0, format!("paseo/srv_vps/{COORD_UUID}"));
    assert!(
        sent[0]
            .1
            .contains("CI GREEN #3062 at a1b2c3d (merge=BLOCKED)"),
        "unexpected notice: {}",
        sent[0].1
    );
    assert_eq!(
        sent[0].2,
        pr_watch_message_id(PROJECT, watch_id, "triggered", SHA_A)
    );

    // Next cycle is a no-op (no duplicate notice).
    let pass3 = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 30, &transport)
        .await
        .expect("pass3");
    assert_eq!(pass3.watching, 0);
    assert_eq!(pass3.notified, 0);
    assert_eq!(transport.sent_records().len(), 1);
}

#[tokio::test]
async fn ci_green_auto_enqueue_succeeds_and_honors_owner_hold() {
    let fx = fixture();
    seed_prs(
        &fx.db,
        &[
            PrSeed {
                n: 3061,
                state: "open",
                draft: false,
                merge_state: "CLEAN",
                checks: "success",
                head_sha: SHA_A,
            },
            PrSeed {
                n: 3063,
                state: "open",
                draft: false,
                merge_state: "CLEAN",
                checks: "success",
                head_sha: SHA_B,
            },
        ],
    )
    .await;

    // Place an owner hold on #3063 before watching.
    let hold_reply = ledger_bus::owner_hold_set(
        &fx.db,
        &OwnerHoldInput {
            pr: 3063,
            reason: Some("wait for release window".to_owned()),
            held_by: Some("owner".to_owned()),
        },
    )
    .await;
    assert!(hold_reply.succeeded(), "{}", hold_reply.json());

    for pr in [3061, 3063] {
        let added = add_pr_watch(
            &fx.db,
            &AddPrWatchInput {
                project: Some(PROJECT.to_owned()),
                pr,
                expected_head_sha: None,
                on_green: PrWatchAction::Enqueue,
                require_clean: true,
                note: Some("auto train".to_owned()),
            },
            NOW,
        )
        .await;
        assert!(added.succeeded(), "{}", added.json());
    }

    let transport = FakeTransport::default();
    let eval = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 60, &transport)
        .await
        .expect("eval");
    assert_eq!(eval.watching, 2);
    assert_eq!(eval.transitioned, 2);
    assert_eq!(eval.enqueued, 1);
    assert_eq!(eval.notified, 2);

    // #3061 is on the merge train added_by="pr-watch"; #3063 is NOT.
    let train = train_json(&fx.db).await;
    let queue = train["queue"].as_array().expect("queue array");
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0]["pr"], 3061);
    assert_eq!(queue[0]["state"], "queued");
    assert_eq!(queue[0]["added_by"], "pr-watch");

    let all = list_json(&fx.db, PrWatchListScope::IncludeDone).await;
    let watches = all["watches"].as_array().expect("watches");
    let w3061 = watches
        .iter()
        .find(|w| w["pr"] == 3061)
        .expect("watch 3061");
    let w3063 = watches
        .iter()
        .find(|w| w["pr"] == 3063)
        .expect("watch 3063");
    assert_eq!(w3061["status"], "enqueued");
    assert!(
        w3061["outcome_message"]
            .as_str()
            .expect("msg")
            .contains("auto-enqueued on merge train")
    );
    assert_eq!(w3063["status"], "triggered");
    assert!(
        w3063["outcome_message"]
            .as_str()
            .expect("msg")
            .contains("enqueue blocked (PR #3063 is on owner hold: wait for release window)")
    );
}

#[tokio::test]
async fn require_clean_waits_for_clean_merge_state() {
    let fx = fixture();
    seed_prs(
        &fx.db,
        &[PrSeed {
            n: 3070,
            state: "open",
            draft: false,
            merge_state: "BEHIND",
            checks: "success",
            head_sha: SHA_A,
        }],
    )
    .await;

    let added = add_pr_watch(
        &fx.db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3070,
            expected_head_sha: None,
            on_green: PrWatchAction::Notify,
            require_clean: true,
            note: None,
        },
        NOW,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());

    let transport = FakeTransport::default();
    let pass1 = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 30, &transport)
        .await
        .expect("pass1");
    assert_eq!(pass1.watching, 1);
    assert_eq!(pass1.transitioned, 0);
    assert_eq!(transport.sent_records().len(), 0);

    // Now merge_state becomes CLEAN -> triggers!
    seed_prs(
        &fx.db,
        &[PrSeed {
            n: 3070,
            state: "open",
            draft: false,
            merge_state: "CLEAN",
            checks: "success",
            head_sha: SHA_A,
        }],
    )
    .await;
    let pass2 = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 60, &transport)
        .await
        .expect("pass2");
    assert_eq!(pass2.transitioned, 1);
    assert_eq!(pass2.notified, 1);
    assert!(
        transport.sent_records()[0]
            .1
            .contains("CI GREEN #3070 at a1b2c3d (merge=CLEAN)")
    );
}

#[tokio::test]
async fn ci_failure_transitions_using_domain_helper() {
    let fx = fixture();
    seed_prs(
        &fx.db,
        &[
            PrSeed {
                n: 3080,
                state: "open",
                draft: false,
                merge_state: "BLOCKED",
                checks: "failure",
                head_sha: SHA_A,
            },
            PrSeed {
                n: 3081,
                state: "open",
                draft: false,
                merge_state: "BLOCKED",
                checks: "timed_out",
                head_sha: SHA_B,
            },
        ],
    )
    .await;

    for pr in [3080, 3081] {
        let reply = add_pr_watch(
            &fx.db,
            &AddPrWatchInput {
                project: Some(PROJECT.to_owned()),
                pr,
                expected_head_sha: None,
                on_green: PrWatchAction::Enqueue,
                require_clean: false,
                note: None,
            },
            NOW,
        )
        .await;
        assert!(reply.succeeded(), "{}", reply.json());
    }

    let transport = FakeTransport::default();
    let eval = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 30, &transport)
        .await
        .expect("eval");
    assert_eq!(eval.transitioned, 2);
    assert_eq!(eval.enqueued, 0);
    assert_eq!(eval.notified, 2);

    let sent = transport.sent_records();
    assert!(
        sent[0].1.contains("CI failure #3080 at a1b2c3d"),
        "{}",
        sent[0].1
    );
    assert!(
        sent[1].1.contains("CI timed_out #3081 at deadbee"),
        "{}",
        sent[1].1
    );
}

#[tokio::test]
async fn head_moved_supports_full_sha_and_seven_char_prefix() {
    let fx = fixture();
    seed_prs(
        &fx.db,
        &[
            PrSeed {
                n: 3090,
                state: "open",
                draft: false,
                merge_state: "CLEAN",
                checks: "success",
                head_sha: SHA_A,
            },
            PrSeed {
                n: 3091,
                state: "open",
                draft: false,
                merge_state: "CLEAN",
                checks: "success",
                head_sha: SHA_B,
            },
            PrSeed {
                n: 3092,
                state: "open",
                draft: false,
                merge_state: "CLEAN",
                checks: "success",
                head_sha: SHA_B,
            },
        ],
    )
    .await;

    // #3090 pinned to 7-char prefix matching SHA_A -> should trigger green, NOT head_moved!
    let r1 = add_pr_watch(
        &fx.db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3090,
            expected_head_sha: Some("a1b2c3d".to_owned()),
            on_green: PrWatchAction::Notify,
            require_clean: false,
            note: None,
        },
        NOW,
    )
    .await;
    assert!(r1.succeeded(), "{}", r1.json());

    // #3091 pinned to full SHA_A, actual is SHA_B -> head_moved!
    let r2 = add_pr_watch(
        &fx.db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3091,
            expected_head_sha: Some(SHA_A.to_owned()),
            on_green: PrWatchAction::Enqueue,
            require_clean: false,
            note: None,
        },
        NOW,
    )
    .await;
    assert!(r2.succeeded(), "{}", r2.json());

    // #3092 pinned to 7-char prefix of SHA_A, actual is SHA_B -> head_moved!
    let r3 = add_pr_watch(
        &fx.db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3092,
            expected_head_sha: Some("a1b2c3d".to_owned()),
            on_green: PrWatchAction::Enqueue,
            require_clean: false,
            note: None,
        },
        NOW,
    )
    .await;
    assert!(r3.succeeded(), "{}", r3.json());

    let transport = FakeTransport::default();
    let eval = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 15, &transport)
        .await
        .expect("eval");
    assert_eq!(eval.transitioned, 3);
    assert_eq!(eval.enqueued, 0);
    assert_eq!(eval.notified, 3);

    let all = list_json(&fx.db, PrWatchListScope::IncludeDone).await;
    let watches = all["watches"].as_array().expect("watches");
    let status_of = |pr: i64| {
        watches
            .iter()
            .find(|w| w["pr"] == pr)
            .expect("watch")
            .clone()
    };
    assert_eq!(status_of(3090)["status"], "triggered");
    assert_eq!(status_of(3091)["status"], "head_moved");
    assert_eq!(
        status_of(3091)["outcome_message"],
        "HEAD MOVED #3091: expected a1b2c3d, now deadbee"
    );
    assert_eq!(status_of(3092)["status"], "head_moved");
    assert_eq!(
        status_of(3092)["outcome_message"],
        "HEAD MOVED #3092: expected a1b2c3d, now deadbee"
    );
}

#[tokio::test]
async fn closed_and_merged_prs_transition_to_closed() {
    let fx = fixture();
    seed_prs(
        &fx.db,
        &[
            PrSeed {
                n: 3100,
                state: "merged",
                draft: false,
                merge_state: "UNKNOWN",
                checks: "success",
                head_sha: SHA_A,
            },
            PrSeed {
                n: 3101,
                state: "closed",
                draft: false,
                merge_state: "UNKNOWN",
                checks: "pending",
                head_sha: SHA_B,
            },
        ],
    )
    .await;

    for pr in [3100, 3101] {
        let reply = add_pr_watch(
            &fx.db,
            &AddPrWatchInput {
                project: Some(PROJECT.to_owned()),
                pr,
                expected_head_sha: None,
                on_green: PrWatchAction::Enqueue,
                require_clean: false,
                note: None,
            },
            NOW,
        )
        .await;
        assert!(reply.succeeded(), "{}", reply.json());
    }

    let transport = FakeTransport::default();
    let eval = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 15, &transport)
        .await
        .expect("eval");
    assert_eq!(eval.transitioned, 2);
    assert_eq!(eval.enqueued, 0);
    assert_eq!(eval.notified, 2);

    let sent = transport.sent_records();
    assert!(
        sent[0].1.contains("PR #3100 is now merged"),
        "{}",
        sent[0].1
    );
    assert!(
        sent[1].1.contains("PR #3101 is now closed"),
        "{}",
        sent[1].1
    );
}

#[tokio::test]
async fn age_expiry_cancels_after_24h_and_notifies_once() {
    let fx = fixture();
    let added = add_pr_watch(
        &fx.db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3110,
            expected_head_sha: Some(SHA_A.to_owned()),
            on_green: PrWatchAction::Enqueue,
            require_clean: false,
            note: Some("long wait".to_owned()),
        },
        NOW,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());

    let transport = FakeTransport::default();
    // 1 second before 24h -> still watching.
    let before = evaluate_pr_watches_with(
        &fx.db,
        &fx.config,
        NOW + PR_WATCH_EXPIRY_SECS - 1,
        &transport,
    )
    .await
    .expect("before");
    assert_eq!(before.watching, 1);
    assert_eq!(before.expired, 0);
    assert_eq!(before.notified, 0);

    // At 24h -> expires to cancelled with outcome_message and notifies once.
    let at_expiry =
        evaluate_pr_watches_with(&fx.db, &fx.config, NOW + PR_WATCH_EXPIRY_SECS, &transport)
            .await
            .expect("at_expiry");
    assert_eq!(at_expiry.expired, 1);
    assert_eq!(at_expiry.transitioned, 1);
    assert_eq!(at_expiry.notified, 1);
    assert_eq!(transport.sent_records().len(), 1);
    assert!(
        transport.sent_records()[0]
            .1
            .contains("Watch expired after 24h")
    );

    // Next cycle does not re-notify.
    let after = evaluate_pr_watches_with(
        &fx.db,
        &fx.config,
        NOW + PR_WATCH_EXPIRY_SECS + 60,
        &transport,
    )
    .await
    .expect("after");
    assert_eq!(after.notified, 0);
    assert_eq!(transport.sent_records().len(), 1);
}

#[tokio::test]
async fn failed_transport_retries_notice_without_double_enqueue() {
    let fx = fixture();
    seed_prs(
        &fx.db,
        &[PrSeed {
            n: 3120,
            state: "open",
            draft: false,
            merge_state: "CLEAN",
            checks: "success",
            head_sha: SHA_A,
        }],
    )
    .await;

    let added = add_pr_watch(
        &fx.db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3120,
            expected_head_sha: None,
            on_green: PrWatchAction::Enqueue,
            require_clean: true,
            note: None,
        },
        NOW,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());

    // Pass 1: transport fails, but enqueue & status transition already committed.
    let transport = FakeTransport::failing("paseo offline");
    let pass1 = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 10, &transport)
        .await
        .expect("pass1");
    assert_eq!(pass1.transitioned, 1);
    assert_eq!(pass1.enqueued, 1);
    assert_eq!(pass1.notified, 0);
    assert_eq!(pass1.notify_failed, 1);

    let all1 = list_json(&fx.db, PrWatchListScope::IncludeDone).await;
    assert_eq!(all1["watches"][0]["status"], "enqueued");
    assert_eq!(all1["watches"][0]["notified_at"], 0);
    assert_eq!(
        train_json(&fx.db).await["queue"]
            .as_array()
            .expect("q")
            .len(),
        1
    );

    // Drop the PR from the train so any accidental second enqueue on retry would be immediately visible.
    let dropped = ledger_bus::train_drop(
        &fx.db,
        &TrainInput {
            pr: 3120,
            by: Some("test".to_owned()),
            note: None,
        },
    )
    .await;
    assert!(dropped.succeeded(), "{}", dropped.json());
    assert_eq!(
        train_json(&fx.db).await["queue"]
            .as_array()
            .expect("q")
            .len(),
        0
    );

    // Pass 2: transport recovers -> retries ONLY the notification with same deterministic message_id,
    // without re-enqueuing!
    transport.set_failure(None);
    let pass2 = evaluate_pr_watches_with(&fx.db, &fx.config, NOW + 70, &transport)
        .await
        .expect("pass2");
    assert_eq!(pass2.watching, 0);
    assert_eq!(pass2.transitioned, 0);
    assert_eq!(pass2.enqueued, 0);
    assert_eq!(pass2.notified, 1);
    assert_eq!(pass2.notify_failed, 0);

    // Train stays empty -> proves zero duplicate enqueue!
    assert_eq!(
        train_json(&fx.db).await["queue"]
            .as_array()
            .expect("q")
            .len(),
        0
    );

    let records = transport.sent_records();
    assert_eq!(records.len(), 2);
    assert_eq!(
        records[0].2, records[1].2,
        "retry must reuse the exact deterministic UUIDv5 message_id"
    );

    let all2 = list_json(&fx.db, PrWatchListScope::IncludeDone).await;
    assert_eq!(all2["watches"][0]["notified_at"], NOW + 70);
}

#[test]
fn paseo_transport_uses_queue_mode_never_steer() {
    let target = ResolvedCoordinatorTarget {
        name: "main".to_owned(),
        session_id: COORD_UUID.to_owned(),
        server_id: Some("srv_vps".to_owned()),
        source: CoordinatorTargetSource::PointerFile,
    };
    let msg_id = pr_watch_message_id(PROJECT, 42, "enqueued", SHA_A);
    let request = RoutedMessageRequest::queued(
        &target,
        "[pr-watch #3062 · enqueued] CI GREEN #3062 at a1b2c3d — auto-enqueued on merge train",
        &msg_id,
    );
    let params = PaseoRoutedTransport::build_message_params(&request);
    assert_eq!(params.active_turn_behavior, Some(ActiveTurnBehavior::Queue));
    assert_eq!(params.message_id.as_deref(), Some(msg_id.as_str()));
    assert_eq!(params.agent_id, COORD_UUID);
}

struct StubGitHubClient;

impl GitHubClient for StubGitHubClient {
    fn list_open_prs(&self, _repo: &str, _limit: usize) -> Result<Vec<FetchedOpenPr>, String> {
        Ok(vec![FetchedOpenPr {
            number: 3150,
            title: "Watch cycle PR".to_owned(),
            draft: DraftStatus::Ready,
            merge_state: "CLEAN".to_owned(),
            checks: "success".to_owned(),
            branch: "feat/watch-cycle".to_owned(),
            base: "main".to_owned(),
            head_sha: SHA_A.to_owned(),
            updated_at: "2026-12-19T12:00:00Z".to_owned(),
        }])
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
        Ok(CommitInclusion::Included)
    }
}

#[tokio::test]
async fn monitor_watch_cycle_evaluates_pr_watches_after_github_sync() {
    let dir = tempdir().expect("tempdir");
    let db = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("db path")
        .to_owned();

    let added = add_pr_watch(
        &db,
        &AddPrWatchInput {
            project: Some(PROJECT.to_owned()),
            pr: 3150,
            expected_head_sha: Some("a1b2c3d".to_owned()),
            on_green: PrWatchAction::Enqueue,
            require_clean: true,
            note: Some("cycle integration".to_owned()),
        },
        NOW,
    )
    .await;
    assert!(added.succeeded(), "{}", added.json());

    let cfg = WatchConfig::new(db.clone(), PROJECT.to_owned(), WatchMode::Once);
    let report = run_watch_cycle_with_client(&cfg, 0, NOW + 60, &StubGitHubClient)
        .await
        .expect("watch cycle");
    assert_eq!(report["github_sync"]["ok"], true);
    assert_eq!(report["pr_watch"]["watching"], 1);
    assert_eq!(report["pr_watch"]["transitioned"], 1);
    assert_eq!(report["pr_watch"]["enqueued"], 1);

    let train = train_json(&db).await;
    let queue = train["queue"].as_array().expect("queue");
    assert_eq!(queue.len(), 1);
    assert_eq!(queue[0]["pr"], 3150);
}
