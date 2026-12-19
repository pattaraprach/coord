//! Integration tests verifying all 5 `PLN-001` zero-prose handoff safety invariants,
//! deterministic `<= 2,200`-char boot packet projection, and atomic pointer cutover.

use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::sync::Mutex;

use coord_domain::{
    BOOT_PACKET_MAX_CHARS, CHECKPOINT_FOCUS_MAX_CHARS, CHECKPOINT_NEXT_MAX_CHARS,
    CHECKPOINT_ORDERS_MAX_CHARS, CHECKPOINT_WATCHING_MAX_CHARS, DEFAULT_PROFILE_COOLDOWN_SECS,
    HandoffPhase, HandoffTrigger, SessionHealth,
};
use coord_intake::{
    AcceptHandoffInput, AutoPolicyInput, CheckpointPatchInput, Coordinator, CoordinatorRuntime,
    EnqueueHandoffInput, HandoffSupervisor, SpawnCoordinatorRequest, SpawnedCoordinator,
    SupervisorConfig, accept_handoff, administer, build_boot_packet, capture, enqueue_handoff,
    read_continuity_view, set_auto_policy, set_checkpoint,
};
use serde_json::{Value, json};
use sqlx::{Connection as _, SqliteConnection};
use tempfile::TempDir;

#[derive(Default)]
struct MockRuntimeState {
    next_seq: usize,
    spawn_calls: usize,
    find_calls: usize,
    by_operation: BTreeMap<String, SpawnedCoordinator>,
    health_by_session: BTreeMap<String, SessionHealth>,
    spawn_results: VecDeque<Result<Option<SpawnedCoordinator>, String>>,
    spawn_create_then_err: bool,
    boot_prompt_results: VecDeque<Result<(), String>>,
    boot_prompts: Vec<(String, String)>,
    archived_sessions: Vec<String>,
}

struct MockRuntime {
    state: Mutex<MockRuntimeState>,
}

impl MockRuntime {
    fn new() -> Self {
        Self {
            state: Mutex::new(MockRuntimeState::default()),
        }
    }

    fn set_health(&self, session_id: &str, health: SessionHealth) {
        self.state
            .lock()
            .expect("mock lock")
            .health_by_session
            .insert(session_id.to_owned(), health);
    }

    fn seed_existing_operation(&self, op_id: &str, spawned: SpawnedCoordinator) {
        let mut st = self.state.lock().expect("mock lock");
        st.by_operation.insert(op_id.to_owned(), spawned);
    }

    fn push_spawn_err(&self, msg: &str) {
        self.state
            .lock()
            .expect("mock lock")
            .spawn_results
            .push_back(Err(msg.to_owned()));
    }

    fn enable_create_then_err(&self) {
        self.state.lock().expect("mock lock").spawn_create_then_err = true;
    }

    fn push_boot_prompt_err(&self, msg: &str) {
        self.state
            .lock()
            .expect("mock lock")
            .boot_prompt_results
            .push_back(Err(msg.to_owned()));
    }

    fn spawn_calls(&self) -> usize {
        self.state.lock().expect("mock lock").spawn_calls
    }

    fn find_calls(&self) -> usize {
        self.state.lock().expect("mock lock").find_calls
    }

    fn boot_prompts(&self) -> Vec<(String, String)> {
        self.state.lock().expect("mock lock").boot_prompts.clone()
    }

    fn archived_sessions(&self) -> Vec<String> {
        self.state
            .lock()
            .expect("mock lock")
            .archived_sessions
            .clone()
    }
}

impl CoordinatorRuntime for MockRuntime {
    fn spawn_coordinator<'a>(
        &'a self,
        req: &'a SpawnCoordinatorRequest,
    ) -> Pin<Box<dyn Future<Output = Result<SpawnedCoordinator, String>> + Send + 'a>> {
        let result = {
            let mut st = self.state.lock().expect("mock lock");
            st.spawn_calls += 1;
            if let Some(scripted) = st.spawn_results.pop_front() {
                scripted.map(|opt| {
                    opt.unwrap_or_else(|| {
                        st.next_seq += 1;
                        let seq = st.next_seq;
                        let runtime_id = format!("rt-{seq}");
                        let spawned = SpawnedCoordinator {
                            session_id: format!("paseo/srv/{runtime_id}"),
                            runtime_id,
                            profile_id: req.profile_id.clone(),
                        };
                        st.by_operation
                            .insert(req.operation_id.clone(), spawned.clone());
                        spawned
                    })
                })
            } else {
                st.next_seq += 1;
                let seq = st.next_seq;
                let runtime_id = format!("rt-{seq}");
                let spawned = SpawnedCoordinator {
                    session_id: format!("paseo/srv/{runtime_id}"),
                    runtime_id,
                    profile_id: req.profile_id.clone(),
                };
                st.by_operation
                    .insert(req.operation_id.clone(), spawned.clone());
                st.health_by_session
                    .entry(spawned.session_id.clone())
                    .or_insert(SessionHealth::Idle);
                if st.spawn_create_then_err {
                    st.spawn_create_then_err = false;
                    Err("socket reset after remote spawn".to_owned())
                } else {
                    Ok(spawned)
                }
            }
        };
        Box::pin(async move { result })
    }

    fn find_by_operation<'a>(
        &'a self,
        operation_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SpawnedCoordinator>, String>> + Send + 'a>> {
        let found = {
            let mut st = self.state.lock().expect("mock lock");
            st.find_calls += 1;
            st.by_operation.get(operation_id).cloned()
        };
        Box::pin(async move { Ok(found) })
    }

    fn check_health<'a>(
        &'a self,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SessionHealth, String>> + Send + 'a>> {
        let health = {
            let st = self.state.lock().expect("mock lock");
            st.health_by_session
                .get(session_id)
                .cloned()
                .unwrap_or(SessionHealth::Idle)
        };
        Box::pin(async move { Ok(health) })
    }

    fn send_boot_prompt<'a>(
        &'a self,
        session_id: &'a str,
        prompt: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        let res = {
            let mut st = self.state.lock().expect("mock lock");
            st.boot_prompts
                .push((session_id.to_owned(), prompt.to_owned()));
            st.boot_prompt_results.pop_front().unwrap_or(Ok(()))
        };
        Box::pin(async move { res })
    }

    fn archive_session<'a>(
        &'a self,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        self.state
            .lock()
            .expect("mock lock")
            .archived_sessions
            .push(session_id.to_owned());
        Box::pin(async move { Ok(()) })
    }
}

fn parse_ok(reply: &coord_intake::Reply) -> Value {
    assert!(
        reply.succeeded(),
        "expected ok reply, got: {}",
        reply.json()
    );
    serde_json::from_str(reply.json()).expect("valid reply json")
}

async fn seed_active_coordinator(db_path: &str, session: &str) -> i64 {
    let nominated = administer(
        db_path,
        &json!({"kind": "nominate", "session": session, "expected": 0}).to_string(),
    )
    .await;
    parse_ok(&nominated);
    let coord = Coordinator::bind(session.to_owned(), 1);
    let resumed = parse_ok(&coord.resume(db_path, None, 0).await);
    let cp = resumed["checkpoint"]
        .as_str()
        .expect("checkpoint")
        .to_owned();
    let activated = coord.ready(db_path, &cp).await;
    parse_ok(&activated);
    1
}

fn current_unix_secs() -> i64 {
    i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("clock after epoch")
            .as_secs(),
    )
    .expect("unix secs fit i64")
}

async fn enqueue_forced(
    db_path: &str,
    trigger: HandoffTrigger,
    expected_gen: i64,
    from_session: &str,
    from_profile: &str,
    now_secs: i64,
) -> Value {
    parse_ok(
        &enqueue_handoff(
            db_path,
            &EnqueueHandoffInput {
                project: Some("rsh".into()),
                trigger,
                target_profile: None,
                force: true,
                expected_generation: Some(expected_gen),
                from_session: Some(from_session.into()),
                from_profile: Some(from_profile.into()),
            },
            now_secs,
        )
        .await,
    )
}

#[tokio::test]
async fn split_brain_rejected_before_and_after_flip() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("coord.sqlite");
    let db_str = db.to_str().expect("utf8 path");
    let pointer = tmp.path().join("coord-id");
    let now = current_unix_secs();

    let old_session = "paseo/srv/coord-1";
    let gen1 = seed_active_coordinator(db_str, old_session).await;
    let runtime = MockRuntime::new();
    runtime.set_health(old_session, SessionHealth::Idle);

    let enq = enqueue_forced(
        db_str,
        HandoffTrigger::Owner,
        gen1,
        old_session,
        "claude-m",
        now,
    )
    .await;
    let op_id = enq["operation_id"].as_str().expect("op id").to_owned();
    let sup = HandoffSupervisor::with_project(Some("rsh"));

    let step1 = sup
        .step_once(db_str, &runtime, &pointer, now + 1)
        .await
        .expect("queued -> booting");
    assert_eq!(step1.phase, HandoffPhase::Booting);
    let step2 = sup
        .step_once(db_str, &runtime, &pointer, now + 2)
        .await
        .expect("booting -> awaiting_accept");
    assert_eq!(step2.phase, HandoffPhase::AwaitingAccept);

    let new_session = "paseo/srv/rt-1";
    let old_coord = Coordinator::bind(old_session.to_owned(), 1);
    let cand_coord = Coordinator::bind(new_session.to_owned(), 2);

    // Before flip: old coordinator is sole active writer; candidate is read-only.
    assert!(
        old_coord
            .note(db_str, "note-before-flip", "decision", "old still active")
            .await
            .succeeded()
    );
    let cand_write_before = cand_coord
        .note(db_str, "cand-before-flip", "decision", "should fail")
        .await;
    assert!(!cand_write_before.succeeded());
    assert!(cand_write_before.json().contains("read-only candidate"));

    // Wrong operation_id cannot accept; valid accept moves to `flipping`.
    assert!(
        !accept_handoff(
            db_str,
            &AcceptHandoffInput {
                project: Some("rsh".into()),
                session: new_session.into(),
                generation: 2,
                operation_id: "wrong-op-id".into(),
            },
            now + 3,
        )
        .await
        .succeeded()
    );
    let accepted = parse_ok(
        &accept_handoff(
            db_str,
            &AcceptHandoffInput {
                project: Some("rsh".into()),
                session: new_session.into(),
                generation: 2,
                operation_id: op_id,
            },
            now + 3,
        )
        .await,
    );
    assert_eq!(accepted["phase"], "flipping");

    // Atomic cutover flips `coordinator_terms` + `coordinator_handoffs` + `coord-id`.
    let flipped = sup
        .step_once(db_str, &runtime, &pointer, now + 4)
        .await
        .expect("flipping -> active");
    assert_eq!(flipped.phase, HandoffPhase::Active);
    assert_eq!(flipped.generation, Some(2));

    // After flip: new coordinator is sole active writer; old coordinator is retired/denied.
    assert!(
        cand_coord
            .note(db_str, "cand-after-flip", "decision", "now active")
            .await
            .succeeded()
    );
    let old_write_after = old_coord
        .note(db_str, "old-after-flip", "decision", "should fail")
        .await;
    assert!(!old_write_after.succeeded());
    assert!(old_write_after.json().contains("expired or superseded"));
}

#[tokio::test]
async fn crash_mid_spawn_reuses_operation_id_and_never_double_spawns() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("coord.sqlite");
    let db_str = db.to_str().expect("utf8 path");
    let pointer = tmp.path().join("coord-id");

    seed_active_coordinator(db_str, "paseo/srv/coord-1").await;
    let sup = HandoffSupervisor::with_project(Some("rsh"));

    // Scenario A: Crash left DB in `phase = 'spawning'` with active lease and remote session already created.
    let enq = parse_ok(
        &enqueue_handoff(
            db_str,
            &EnqueueHandoffInput {
                project: Some("rsh".into()),
                trigger: HandoffTrigger::QuotaLimit,
                target_profile: Some("claude-p".into()),
                force: true,
                expected_generation: Some(1),
                from_session: Some("paseo/srv/coord-1".into()),
                from_profile: Some("claude-m".into()),
            },
            2_000,
        )
        .await,
    );
    let op_id = enq["operation_id"].as_str().expect("op id").to_owned();
    let row_id = enq["id"].as_i64().expect("row id");

    // Simulate supervisor crashing right after persisting `spawning` + lease and creating remote agent.
    let mut conn = SqliteConnection::connect(&format!("sqlite:{db_str}"))
        .await
        .expect("connect");
    sqlx::query(
        "UPDATE coordinator_handoffs \
         SET phase = 'spawning', generation = 2, to_profile = 'claude-p', \
             lease_owner = 'crashed-proc', lease_until = 2090 \
         WHERE id = ?1",
    )
    .bind(row_id)
    .execute(&mut conn)
    .await
    .expect("simulate crash state");
    drop(conn);

    let runtime = MockRuntime::new();
    runtime.seed_existing_operation(
        &op_id,
        SpawnedCoordinator {
            session_id: "paseo/srv/adopted-1".into(),
            runtime_id: "adopted-1".into(),
            profile_id: "claude-p".into(),
        },
    );

    // While lease is active (t = 2030 < 2090), restarted supervisor does NOT touch or spawn.
    let held = sup
        .step_once(db_str, &runtime, &pointer, 2_030)
        .await
        .expect("leased step");
    assert_eq!(held.phase, HandoffPhase::Spawning);
    assert!(!held.changed);
    assert_eq!(runtime.spawn_calls(), 0);

    // Once lease expires (t = 2091 >= 2090), supervisor calls find_by_operation and adopts without spawning!
    let recovered = sup
        .step_once(db_str, &runtime, &pointer, 2_091)
        .await
        .expect("recovered step");
    assert_eq!(recovered.phase, HandoffPhase::Booting);
    assert!(recovered.changed);
    assert_eq!(
        runtime.spawn_calls(),
        0,
        "must adopt existing operation without double-spawning"
    );
    assert!(runtime.find_calls() >= 1);

    // Scenario B: Socket drops after remote create inside `spawn_coordinator` -> immediate adoption, spawn_calls == 1.
    let tmp_b = TempDir::new().expect("tempdir b");
    let db_b = tmp_b.path().join("coord.sqlite");
    let db_b_str = db_b.to_str().expect("utf8 path b");
    let pointer_b = tmp_b.path().join("coord-id");
    seed_active_coordinator(db_b_str, "paseo/srv/coord-1").await;
    parse_ok(
        &enqueue_handoff(
            db_b_str,
            &EnqueueHandoffInput {
                project: Some("rsh".into()),
                trigger: HandoffTrigger::QuotaLimit,
                target_profile: None,
                force: true,
                expected_generation: Some(1),
                from_session: Some("paseo/srv/coord-1".into()),
                from_profile: Some("claude-m".into()),
            },
            3_000,
        )
        .await,
    );
    let runtime_b = MockRuntime::new();
    runtime_b.enable_create_then_err();
    let step_b = sup
        .step_once(db_b_str, &runtime_b, &pointer_b, 3_005)
        .await
        .expect("recover dropped socket");
    assert_eq!(step_b.phase, HandoffPhase::Booting);
    assert_eq!(
        runtime_b.spawn_calls(),
        1,
        "dropped-response recovery must reuse created session without re-spawning"
    );
}

#[tokio::test]
async fn quota_429_rotates_ring_and_halts_circuit_breaker_when_exhausted() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("coord.sqlite");
    let db_str = db.to_str().expect("utf8 path");
    let pointer = tmp.path().join("coord-id");

    seed_active_coordinator(db_str, "paseo/srv/coord-1").await;
    let sup = HandoffSupervisor::with_project(Some("rsh"));
    let runtime = MockRuntime::new();
    runtime.set_health(
        "paseo/srv/coord-1",
        SessionHealth::QuotaExhausted("HTTP 429 usage limit reached".into()),
    );

    // Fail-closed: before owner enables automatic failover, supervisor must stay idle.
    let paused = sup
        .step_once(db_str, &runtime, &pointer, 9_995)
        .await
        .expect("paused check");
    assert_eq!(paused.phase, HandoffPhase::Active);
    assert!(!paused.changed);

    // Owner enables automatic failover.
    assert!(
        coord_intake::set_auto_policy(
            db_str,
            &coord_intake::AutoPolicyInput {
                project: Some("rsh".to_owned()),
                automatic: true,
                hygiene_interval_secs: None,
            },
            9_996,
        )
        .await
        .succeeded()
    );

    // Tick 1: Auto-detects quota exhaustion on claude-m -> cooldown + enqueue.
    let t1 = sup
        .step_once(db_str, &runtime, &pointer, 10_000)
        .await
        .expect("auto detect");
    assert_eq!(t1.phase, HandoffPhase::Queued);

    // Tick 2: Skips cooled claude-m, spawns candidate on claude-p (prio 2).
    let t2 = sup
        .step_once(db_str, &runtime, &pointer, 10_005)
        .await
        .expect("spawn claude-p");
    assert_eq!(t2.phase, HandoffPhase::Booting);
    assert_eq!(t2.target_profile.as_deref(), Some("claude-p"));

    // Tick 3: Sends boot prompt -> awaiting_accept.
    let t3 = sup
        .step_once(db_str, &runtime, &pointer, 10_010)
        .await
        .expect("boot claude-p");
    assert_eq!(t3.phase, HandoffPhase::AwaitingAccept);

    // Candidate on claude-p hits 429 while awaiting accept -> cooldown claude-p, requeue.
    runtime.set_health(
        "paseo/srv/rt-1",
        SessionHealth::QuotaExhausted("429 hit your limit".into()),
    );
    let t4 = sup
        .step_once(db_str, &runtime, &pointer, 10_015)
        .await
        .expect("failover claude-p");
    assert_eq!(t4.phase, HandoffPhase::Queued);

    // Tick 5: Skips claude-m & claude-p, spawns candidate on claude (prio 3).
    let t5 = sup
        .step_once(db_str, &runtime, &pointer, 10_020)
        .await
        .expect("spawn claude");
    assert_eq!(t5.phase, HandoffPhase::Booting);
    assert_eq!(t5.target_profile.as_deref(), Some("claude"));

    // Boot prompt on claude hits 429 out of credits -> cooldown claude, requeue.
    runtime.push_boot_prompt_err("429 out of credits");
    let t6 = sup
        .step_once(db_str, &runtime, &pointer, 10_025)
        .await
        .expect("failover claude");
    assert_eq!(t6.phase, HandoffPhase::Queued);

    // Tick 7: All 3 profiles in cooldown -> halts at Failed!
    let t7 = sup
        .step_once(db_str, &runtime, &pointer, 10_030)
        .await
        .expect("halt exhausted");
    assert_eq!(t7.phase, HandoffPhase::Failed);
    assert!(
        t7.problem
            .as_deref()
            .unwrap_or("")
            .contains("All coordinator profiles in cooldown")
    );
    let spawns_at_halt = runtime.spawn_calls();
    assert_eq!(spawns_at_halt, 2);

    // Subsequent tick while halted does zero work and zero extra spawns.
    let t8 = sup
        .step_once(db_str, &runtime, &pointer, 10_040)
        .await
        .expect("halted noop");
    assert_eq!(t8.phase, HandoffPhase::Failed);
    assert!(!t8.changed);
    assert_eq!(runtime.spawn_calls(), spawns_at_halt);

    // Continuity view exposes all 3 profiles in cooldown with ~3600s deadline.
    let view = parse_ok(&read_continuity_view(db_str, Some("rsh"), 10_040).await);
    assert_eq!(view["phase"], "failed");
    let profiles = view["profiles"].as_array().expect("profiles array");
    assert_eq!(profiles.len(), 3);
    for prof in profiles {
        assert_eq!(prof["status"], "cooldown");
        let until = prof["cooldownUntil"].as_i64().expect("cooldownUntil");
        assert!(until >= 10_000 + DEFAULT_PROFILE_COOLDOWN_SECS);
    }

    // Part B: Circuit breaker halts after 3 non-quota failed attempts within 30m.
    assert_three_failures_trip_circuit_breaker(&sup).await;
}

async fn assert_three_failures_trip_circuit_breaker(sup: &HandoffSupervisor) {
    let tmp_b = TempDir::new().expect("tempdir b");
    let db_b = tmp_b.path().join("coord.sqlite");
    let db_b_str = db_b.to_str().expect("utf8 path b");
    let pointer_b = tmp_b.path().join("coord-id");
    seed_active_coordinator(db_b_str, "paseo/srv/coord-1").await;
    enqueue_forced(
        db_b_str,
        HandoffTrigger::Error,
        1,
        "paseo/srv/coord-1",
        "claude-m",
        20_000,
    )
    .await;
    let rt_b = MockRuntime::new();
    rt_b.push_spawn_err("daemon timeout 1");
    rt_b.push_spawn_err("daemon timeout 2");
    rt_b.push_spawn_err("daemon timeout 3");

    for offset in [1, 2, 3] {
        let out = sup
            .step_once(db_b_str, &rt_b, &pointer_b, 20_000 + offset)
            .await
            .expect("failed attempt");
        assert_eq!(
            out.phase,
            HandoffPhase::Queued,
            "attempt {offset} must requeue before tripping breaker"
        );
    }
    let halted = sup
        .step_once(db_b_str, &rt_b, &pointer_b, 20_004)
        .await
        .expect("circuit breaker halt");
    assert_eq!(
        halted.phase,
        HandoffPhase::Failed,
        "4th step after 3 failures must halt"
    );
    assert!(
        halted
            .problem
            .as_deref()
            .unwrap_or("")
            .contains("3 failed attempts"),
        "expected circuit breaker problem, got {:?}",
        halted.problem
    );
    assert_eq!(
        rt_b.spawn_calls(),
        3,
        "halted circuit breaker must stop spawning"
    );
}

#[tokio::test]
async fn age_hygiene_drains_running_session_while_quota_fails_over_immediately() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("coord.sqlite");
    let db_str = db.to_str().expect("utf8 path");
    let pointer = tmp.path().join("coord-id");

    seed_active_coordinator(db_str, "paseo/srv/coord-1").await;
    let sup = HandoffSupervisor::with_project(Some("rsh"));
    let runtime = MockRuntime::new();
    runtime.set_health("paseo/srv/coord-1", SessionHealth::Running);

    // Enqueue routine age-hygiene rotation while active coordinator is mid-turn (Running).
    parse_ok(
        &enqueue_handoff(
            db_str,
            &EnqueueHandoffInput {
                project: Some("rsh".into()),
                trigger: HandoffTrigger::AgeHygiene,
                target_profile: None,
                force: false,
                expected_generation: Some(1),
                from_session: Some("paseo/srv/coord-1".into()),
                from_profile: Some("claude-m".into()),
            },
            50_000,
        )
        .await,
    );

    // At +10s and +119s: still draining, zero spawns.
    let wait1 = sup
        .step_once(db_str, &runtime, &pointer, 50_010)
        .await
        .expect("drain wait 1");
    assert_eq!(wait1.phase, HandoffPhase::Queued);
    assert!(!wait1.changed);
    assert_eq!(runtime.spawn_calls(), 0);

    let wait2 = sup
        .step_once(db_str, &runtime, &pointer, 50_119)
        .await
        .expect("drain wait 2");
    assert_eq!(wait2.phase, HandoffPhase::Queued);
    assert_eq!(runtime.spawn_calls(), 0);

    // Once active session goes Idle, age_hygiene immediately proceeds to spawn.
    runtime.set_health("paseo/srv/coord-1", SessionHealth::Idle);
    let spawned = sup
        .step_once(db_str, &runtime, &pointer, 50_119)
        .await
        .expect("spawn after idle");
    assert_eq!(spawned.phase, HandoffPhase::Booting);
    assert_eq!(runtime.spawn_calls(), 1);

    // Contrast: QuotaLimit skips drain immediately even when session reports Running.
    let tmp_q = TempDir::new().expect("tempdir q");
    let db_q = tmp_q.path().join("coord.sqlite");
    let db_q_str = db_q.to_str().expect("utf8 path q");
    let pointer_q = tmp_q.path().join("coord-id");
    seed_active_coordinator(db_q_str, "paseo/srv/coord-1").await;
    let rt_q = MockRuntime::new();
    rt_q.set_health("paseo/srv/coord-1", SessionHealth::Running);
    parse_ok(
        &enqueue_handoff(
            db_q_str,
            &EnqueueHandoffInput {
                project: Some("rsh".into()),
                trigger: HandoffTrigger::QuotaLimit,
                target_profile: None,
                force: false,
                expected_generation: Some(1),
                from_session: Some("paseo/srv/coord-1".into()),
                from_profile: Some("claude-m".into()),
            },
            60_000,
        )
        .await,
    );
    let immediate = sup
        .step_once(db_q_str, &rt_q, &pointer_q, 60_000)
        .await
        .expect("immediate quota failover");
    assert_eq!(immediate.phase, HandoffPhase::Booting);
    assert_eq!(rt_q.spawn_calls(), 1);
    assert!(
        rt_q.boot_prompts().is_empty(),
        "old session must never be prompted to write HANDOFF.md"
    );
}

async fn seed_heavy_boot_packet_fixture(db_str: &str) {
    let mut conn = SqliteConnection::connect(&format!("sqlite:{db_str}"))
        .await
        .expect("connect");
    for i in 1..=50_i64 {
        sqlx::query(
            "INSERT INTO owner_questions(ref, task_id, prs, title, status, created_at, updated_at, kind) \
             VALUES(?1, '', '', ?2, 'open', 100, ?3, 'q')",
        )
        .bind(format!("Q{i}"))
        .bind(format!(
            "Long actionable owner decision title number {i} requiring review"
        ))
        .bind(1_000 + i)
        .execute(&mut conn)
        .await
        .expect("insert oq");
    }
    for i in 1..=5_i64 {
        sqlx::query(
            "INSERT INTO owner_questions(ref, task_id, prs, title, status, created_at, updated_at, kind) \
             VALUES(?1, '', '', 'Parked item', 'open', 100, 100, 'later')",
        )
        .bind(format!("P{i}"))
        .execute(&mut conn)
        .await
        .expect("insert parked oq");
    }
    for i in 1..=30_i64 {
        let state = if i % 2 == 0 { "building" } else { "active" };
        sqlx::query(
            "INSERT INTO tracker_tasks(project, id, title, state, who) VALUES('rsh', ?1, ?2, ?3, '')",
        )
        .bind(format!("W{i:04}"))
        .bind(format!("Task {i}"))
        .bind(state)
        .execute(&mut conn)
        .await
        .expect("insert task");
    }
    drop(conn);
    for i in 1..=25_i64 {
        let text = if i <= 20 {
            format!(
                "Owner message {i}: prioritize zero-prose handoff stability across all hosts and profiles right now"
            )
        } else {
            "[ledger] automated noise should be excluded".to_owned()
        };
        parse_ok(
            &capture(
                db_str,
                &json!({
                    "source": "owner-chat",
                    "id": format!("ev-{i}"),
                    "position": i,
                    "text": text,
                })
                .to_string(),
            )
            .await,
        );
    }
    let mut conn = SqliteConnection::connect(&format!("sqlite:{db_str}"))
        .await
        .expect("reconnect");
    sqlx::query(
        "INSERT INTO studies(id, project, kind, domain, status, title, created_at, updated_at) \
         VALUES('PLN-001', 'rsh', 'plan', 'architecture', 'ready_for_review', 'Zero-prose handoff', 100, 200)",
    )
    .execute(&mut conn)
    .await
    .expect("insert study");
    sqlx::query(
        "INSERT INTO study_findings(study_id, code, severity, title, status, linked_task_id, updated_at) \
         VALUES('PLN-001', 'C1', 'critical', 'Prevent split brain', 'accepted', '', 200)",
    )
    .execute(&mut conn)
    .await
    .expect("insert finding");
    sqlx::query(
        "INSERT INTO train_queue(pr, position, state, added_at, updated_at) VALUES(1842, 1, 'running', 100, 100)",
    )
    .execute(&mut conn)
    .await
    .expect("insert train");
    sqlx::query(
        "INSERT INTO owner_holds(pr, reason, held_by, created_at) VALUES(1900, 'hold prod deploy', 'owner', 100)",
    )
    .execute(&mut conn)
    .await
    .expect("insert hold");
    sqlx::query(
        "INSERT INTO owner_summaries(edition_id, project, date, slot, status, body, published_at) \
         VALUES('2025-10-09-0600', 'rsh', '2025-10-09', '06:00', 'published', '{}', 100)",
    )
    .execute(&mut conn)
    .await
    .expect("insert summary");
}

#[tokio::test]
async fn boot_packet_hard_cap_and_reground_hook_json_parity() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("coord.sqlite");
    let db_str = db.to_str().expect("utf8 path");

    seed_active_coordinator(db_str, "paseo/srv/coord-1").await;
    parse_ok(
        &set_checkpoint(
            db_str,
            &CheckpointPatchInput {
                project: Some("rsh".into()),
                focus_now: Some("F".repeat(CHECKPOINT_FOCUS_MAX_CHARS)),
                watching_for: Some("W".repeat(CHECKPOINT_WATCHING_MAX_CHARS)),
                standing_orders: Some("O".repeat(CHECKPOINT_ORDERS_MAX_CHARS)),
                next_action: Some("N".repeat(CHECKPOINT_NEXT_MAX_CHARS)),
                updated_by: Some("main".into()),
            },
            1_760_000_000,
        )
        .await,
    );
    seed_heavy_boot_packet_fixture(db_str).await;

    // 1_760_000_000 UTC is 2025-10-09T08:53:20Z -> 15:53:20 UTC+07:00 (06:00 published, 12:00 missed, 21:00 next).
    let packet = build_boot_packet(db_str, Some("rsh"), 1_760_000_000)
        .await
        .expect("build boot packet");

    assert!(packet.compact_markdown.chars().count() <= BOOT_PACKET_MAX_CHARS);
    assert_eq!(packet.char_count, packet.compact_markdown.chars().count());
    assert_eq!(packet.open_questions_total, 50);
    assert_eq!(packet.unstaffed_tasks_total, 30);
    assert_eq!(packet.ready_studies_total, 1);
    assert_eq!(packet.unstaffed_findings_total, 1);
    assert_eq!(packet.recent_owner_messages.len(), 5);
    assert!(
        packet
            .recent_owner_messages
            .iter()
            .all(|m| !m.text.contains("[ledger]"))
    );
    assert_eq!(packet.briefing.missed_today, vec!["12:00".to_owned()]);
    assert_eq!(packet.briefing.next_slot.as_deref(), Some("21:00"));

    // Hook JSON parity with Claude Code SessionStart format.
    let hook = packet.hook_json(None);
    assert_eq!(hook["hookSpecificOutput"]["hookEventName"], "SessionStart");
    assert_eq!(
        hook["hookSpecificOutput"]["additionalContext"],
        packet.compact_markdown
    );

    // Pre-v25 degradation check: user_version = 24 degrades gracefully on boot_packet & continuity view.
    let mut db_conn = SqliteConnection::connect(&format!("sqlite:{db_str}"))
        .await
        .expect("connect");
    sqlx::query("PRAGMA user_version = 24")
        .execute(&mut db_conn)
        .await
        .expect("downgrade version");
    drop(db_conn);

    let pre_v25 = build_boot_packet(db_str, Some("rsh"), 1_760_000_000)
        .await
        .expect("pre-v25 boot packet must degrade gracefully");
    assert!(pre_v25.checkpoint.is_none());
    assert!(pre_v25.compact_markdown.chars().count() <= BOOT_PACKET_MAX_CHARS);
    let view = parse_ok(&read_continuity_view(db_str, Some("rsh"), 1_760_000_000).await);
    assert!(view.is_null(), "pre-v25 continuity view must be null");
}

#[tokio::test]
async fn atomic_pointer_flip_and_old_session_archive() {
    let tmp = TempDir::new().expect("tempdir");
    let db = tmp.path().join("coord.sqlite");
    let db_str = db.to_str().expect("utf8 path");
    let pointer = tmp.path().join("run").join("coord-id");

    let old_session = "paseo/srv/coord-1";
    seed_active_coordinator(db_str, old_session).await;
    parse_ok(
        &set_auto_policy(
            db_str,
            &AutoPolicyInput {
                project: Some("rsh".into()),
                automatic: true,
                hygiene_interval_secs: Some(28_800),
            },
            70_000,
        )
        .await,
    );
    parse_ok(
        &set_checkpoint(
            db_str,
            &CheckpointPatchInput {
                project: Some("rsh".into()),
                focus_now: Some("Finish zero-prose handoff core".into()),
                watching_for: Some("CI green on Slice 1".into()),
                standing_orders: None,
                next_action: Some("Verify pointer flip".into()),
                updated_by: Some("coord-1".into()),
            },
            70_005,
        )
        .await,
    );

    let enq = parse_ok(
        &enqueue_handoff(
            db_str,
            &EnqueueHandoffInput {
                project: Some("rsh".into()),
                trigger: HandoffTrigger::Owner,
                target_profile: None,
                force: false,
                expected_generation: Some(1),
                from_session: Some(old_session.into()),
                from_profile: Some("claude-m".into()),
            },
            70_010,
        )
        .await,
    );
    let op_id = enq["operation_id"].as_str().expect("op id").to_owned();

    let sup = HandoffSupervisor::new(SupervisorConfig::for_project(Some("rsh")));
    let runtime = MockRuntime::new();
    runtime.set_health(old_session, SessionHealth::Idle);

    // 1. queued -> booting (spawns candidate on claude-p).
    let s1 = sup
        .step_once(db_str, &runtime, &pointer, 70_015)
        .await
        .expect("step 1");
    assert_eq!(s1.phase, HandoffPhase::Booting);
    assert_eq!(s1.target_profile.as_deref(), Some("claude-p"));

    // 2. booting -> awaiting_accept (sends GUPP Turn 1 with boot packet ONLY to new candidate).
    let s2 = sup
        .step_once(db_str, &runtime, &pointer, 70_020)
        .await
        .expect("step 2");
    assert_eq!(s2.phase, HandoffPhase::AwaitingAccept);
    let prompts = runtime.boot_prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].0, "paseo/srv/rt-1");
    assert!(
        prompts[0].1.contains("Finish zero-prose handoff core"),
        "Turn 1 prompt must embed rolling checkpoint"
    );
    assert!(
        prompts[0].1.contains(&format!("--operation {op_id}")),
        "Turn 1 prompt must carry operation_id for accept"
    );

    // 3. Candidate accepts -> flipping.
    parse_ok(
        &accept_handoff(
            db_str,
            &AcceptHandoffInput {
                project: Some("rsh".into()),
                session: "paseo/srv/rt-1".into(),
                generation: 2,
                operation_id: op_id,
            },
            70_025,
        )
        .await,
    );

    // 4. flipping -> active: atomic DB flip + atomic 0600 pointer rename + archive old session.
    let s3 = sup
        .step_once(db_str, &runtime, &pointer, 70_030)
        .await
        .expect("step 3");
    assert_eq!(s3.phase, HandoffPhase::Active);
    assert_eq!(s3.active_profile.as_deref(), Some("claude-p"));
    assert_eq!(s3.archived_session.as_deref(), Some(old_session));

    assert_pointer_and_continuity_after_flip(&pointer, db_str, old_session, &runtime).await;

    #[cfg(unix)]
    assert_symlink_pointer_rejected(tmp.path(), db_str, &sup, &runtime).await;
}

async fn assert_pointer_and_continuity_after_flip(
    pointer: &Path,
    db_str: &str,
    old_session: &str,
    runtime: &MockRuntime,
) {
    let pointer_body = std::fs::read_to_string(pointer).expect("read coord-id");
    assert_eq!(pointer_body, "rt-1\n", "pointer must hold new runtime_id");

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(pointer)
            .expect("pointer metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "coord-id pointer must be chmod 0600");
    }

    let entries: Vec<String> = std::fs::read_dir(pointer.parent().expect("parent"))
        .expect("read_dir")
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(
        entries,
        vec!["coord-id".to_owned()],
        "no leftover temp files beside coord-id"
    );
    assert_eq!(
        runtime.archived_sessions(),
        vec![old_session.to_owned()],
        "old coordinator must be archived once"
    );

    let view = parse_ok(&read_continuity_view(db_str, Some("rsh"), 70_035).await);
    assert_eq!(view["phase"], "active", "continuity phase must be active");
    assert_eq!(view["generation"], 2, "continuity generation must be 2");
    assert_eq!(view["automatic"], true, "automatic policy must persist");
    assert_eq!(
        view["hygieneIntervalSecs"], 28_800,
        "hygiene interval must persist"
    );
    assert_eq!(
        view["activeProfile"], "claude-p",
        "active profile must flip to claude-p"
    );
    assert!(
        view["targetProfile"].is_null(),
        "targetProfile must clear after flip"
    );
    assert!(
        view["next"].as_i64().is_some(),
        "next hygiene timestamp must be computed when automatic is enabled"
    );
    assert!(
        view["policy"]
            .as_str()
            .is_some_and(|p| p.starts_with("ring:v1:")),
        "policy digest must use ring:v1 prefix"
    );
}

#[cfg(unix)]
async fn assert_symlink_pointer_rejected(
    dir: &Path,
    db_str: &str,
    sup: &HandoffSupervisor,
    runtime: &MockRuntime,
) {
    let symlink_pointer = dir.join("symlink-coord-id");
    std::os::unix::fs::symlink(Path::new("/tmp/does-not-matter"), &symlink_pointer)
        .expect("create symlink");
    let enq2 = enqueue_forced(
        db_str,
        HandoffTrigger::Owner,
        2,
        "paseo/srv/rt-1",
        "claude-p",
        70_100,
    )
    .await;
    let op2 = enq2["operation_id"].as_str().expect("op2").to_owned();
    sup.step_once(db_str, runtime, &symlink_pointer, 70_105)
        .await
        .expect("booting 2");
    sup.step_once(db_str, runtime, &symlink_pointer, 70_110)
        .await
        .expect("awaiting 2");
    parse_ok(
        &accept_handoff(
            db_str,
            &AcceptHandoffInput {
                project: Some("rsh".into()),
                session: "paseo/srv/rt-2".into(),
                generation: 3,
                operation_id: op2,
            },
            70_115,
        )
        .await,
    );
    let err = sup
        .step_once(db_str, runtime, &symlink_pointer, 70_120)
        .await
        .expect_err("symlink pointer must be rejected");
    assert!(err.contains("symlink"), "expected symlink refusal: {err}");
}
