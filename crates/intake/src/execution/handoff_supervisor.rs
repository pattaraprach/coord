//! Runtime-agnostic [`CoordinatorRuntime`] trait and crash-proof 6-step [`HandoffSupervisor`].
//!
//! Enforces all five `PLN-001` handoff safety invariants (no split-brain, no double-spawn on crash,
//! no quota-flap storm, trigger-aware drain, and zero-prose boot packet injection).

use std::fs;
use std::future::Future;
use std::io::Write as _;
use std::path::Path;
use std::pin::Pin;

use coord_domain::{
    ATTEMPT_WINDOW_SECS, DEFAULT_ACCEPT_TIMEOUT_SECS, DEFAULT_DRAIN_TIMEOUT_SECS,
    DEFAULT_LEASE_SECS, DEFAULT_PROFILE_COOLDOWN_SECS, HandoffPhase, HandoffTrigger,
    MAX_HANDOFF_ATTEMPTS_WINDOW, MIN_HYGIENE_ACTIVE_AGE_SECS, SessionHealth, is_quota_limit_error,
};
use uuid::Uuid;

use crate::{db, error::AppError, fault};

use super::boot_packet;
use super::handoff_store::{
    self, EnqueueHandoffInput, HandoffRecord, MarkSpawning, ProfileRecord, RequeueFailure,
};
use super::handoffs;
use super::worker_roster::resolve_project;
use super::{Coordinator, DEFAULT_EXPIRY};

/// Request passed to [`CoordinatorRuntime::spawn_coordinator`] to create a replacement session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnCoordinatorRequest {
    /// Stable per-attempt idempotency key persisted in `SQLite` before spawn.
    pub operation_id: String,
    /// Project slug owning this coordinator.
    pub project: String,
    /// Target candidate generation number.
    pub generation: i64,
    /// Selected failover ring profile identifier.
    pub profile_id: String,
    /// Provider name (for example `"claude"`).
    pub provider: String,
    /// Model identifier for the target profile.
    pub model: String,
    /// Optional thinking budget setting.
    pub thinking: String,
    /// Runtime permission mode identifier.
    pub mode_id: String,
    /// Human-readable session title.
    pub title: String,
}

/// Handle returned by [`CoordinatorRuntime::spawn_coordinator`] and
/// [`CoordinatorRuntime::find_by_operation`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpawnedCoordinator {
    /// Canonical Coord session URI (for example `paseo/<server>/<uuid>`).
    pub session_id: String,
    /// Runtime-native identifier written to `coord-id` on atomic cutover.
    pub runtime_id: String,
    /// Profile identifier used for this spawned coordinator.
    pub profile_id: String,
}

/// Runtime-agnostic abstraction over Paseo, `t3code`, or an in-memory test harness.
pub trait CoordinatorRuntime: Send + Sync {
    /// Create a fresh coordinator session using `req.operation_id` as the idempotency key.
    fn spawn_coordinator<'a>(
        &'a self,
        req: &'a SpawnCoordinatorRequest,
    ) -> Pin<Box<dyn Future<Output = Result<SpawnedCoordinator, String>> + Send + 'a>>;

    /// Look up a previously created coordinator by `operation_id` for crash-recovery deduplication.
    fn find_by_operation<'a>(
        &'a self,
        operation_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SpawnedCoordinator>, String>> + Send + 'a>>;

    /// Probe the current health of `session_id` (active, idle, quota-exhausted, errored, missing).
    fn check_health<'a>(
        &'a self,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SessionHealth, String>> + Send + 'a>>;

    /// Deliver the Turn 1 GUPP boot prompt (containing the compact boot packet) to `session_id`.
    fn send_boot_prompt<'a>(
        &'a self,
        session_id: &'a str,
        prompt: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;

    /// Archive a superseded or failed coordinator session (best-effort idempotent cleanup).
    fn archive_session<'a>(
        &'a self,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>;
}

/// Tunable timeouts and safety limits for [`HandoffSupervisor`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SupervisorConfig {
    /// Project slug managed by this supervisor instance.
    pub project: String,
    /// Maximum wait in seconds for a running session to become idle on graceful triggers.
    pub drain_timeout_secs: i64,
    /// Maximum wait in seconds for a booted candidate to call `accept`.
    pub accept_timeout_secs: i64,
    /// Crash-recovery lease duration in seconds held across runtime RPCs.
    pub lease_secs: i64,
    /// Cooldown duration in seconds stamped on a quota-exhausted profile.
    pub profile_cooldown_secs: i64,
    /// Maximum failed attempts permitted inside `attempt_window_secs` before halting.
    pub max_attempts_window: usize,
    /// Sliding window in seconds for the circuit breaker.
    pub attempt_window_secs: i64,
}

impl SupervisorConfig {
    /// Build a default configuration scoped to `project` (or [`resolve_project`] default).
    #[must_use]
    pub fn for_project(project: Option<&str>) -> Self {
        Self {
            project: resolve_project(project),
            drain_timeout_secs: DEFAULT_DRAIN_TIMEOUT_SECS,
            accept_timeout_secs: DEFAULT_ACCEPT_TIMEOUT_SECS,
            lease_secs: DEFAULT_LEASE_SECS,
            profile_cooldown_secs: DEFAULT_PROFILE_COOLDOWN_SECS,
            max_attempts_window: MAX_HANDOFF_ATTEMPTS_WINDOW,
            attempt_window_secs: ATTEMPT_WINDOW_SECS,
        }
    }
}

impl Default for SupervisorConfig {
    fn default() -> Self {
        Self::for_project(None)
    }
}

/// Summary of one [`HandoffSupervisor::step_once`] invocation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StepOutcome {
    /// Phase observed after the step completed.
    pub phase: HandoffPhase,
    /// Whether this step mutated handoff state or transitioned phases.
    pub changed: bool,
    /// Active handoff row identifier, if a row exists.
    pub handoff_id: Option<i64>,
    /// Current operation identifier, if a row exists.
    pub operation_id: Option<String>,
    /// Generation associated with the handoff row, if any.
    pub generation: Option<i64>,
    /// Active profile after the step, if known.
    pub active_profile: Option<String>,
    /// Target profile while in flight, if any.
    pub target_profile: Option<String>,
    /// Current status note or failure reason, if any.
    pub problem: Option<String>,
    /// Outgoing session archived after an atomic flip, if any.
    pub archived_session: Option<String>,
}

/// Crash-proof 6-step coordinator handoff state machine supervisor.
#[derive(Debug, Clone)]
pub struct HandoffSupervisor {
    config: SupervisorConfig,
}

impl HandoffSupervisor {
    /// Construct a supervisor with explicit [`SupervisorConfig`].
    #[must_use]
    pub fn new(config: SupervisorConfig) -> Self {
        Self { config }
    }

    /// Construct a supervisor with default limits for `project`.
    #[must_use]
    pub fn with_project(project: Option<&str>) -> Self {
        Self::new(SupervisorConfig::for_project(project))
    }

    /// Execute one deterministic state-machine tick for the configured project.
    ///
    /// # Errors
    ///
    /// Returns an error string if `now_secs` is negative, `SQLite` access fails, or atomic
    /// pointer cutover fails due to filesystem/symlink validation.
    pub async fn step_once(
        &self,
        db_path: &str,
        runtime: &dyn CoordinatorRuntime,
        pointer_path: &Path,
        now_secs: i64,
    ) -> Result<StepOutcome, String> {
        self.step_once_inner(db_path, runtime, pointer_path, now_secs)
            .await
            .map_err(|err| err.message())
    }

    async fn step_once_inner(
        &self,
        db_path: &str,
        runtime: &dyn CoordinatorRuntime,
        pointer_path: &Path,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        if now_secs < 0 {
            return Err(AppError::Invalid(
                "expected nonnegative Unix seconds".into(),
            ));
        }
        let mut conn = db::open_writer(db_path).await?;
        let latest = handoff_store::latest_handoff_on_conn(&mut conn, &self.config.project).await?;
        drop(conn);

        match latest {
            None => self.step_steady(db_path, None, runtime, now_secs).await,
            Some(row) if row.phase == HandoffPhase::Active => {
                self.step_steady(db_path, Some(row), runtime, now_secs)
                    .await
            }
            Some(row) if row.phase == HandoffPhase::Failed => Ok(unchanged_outcome(&row)),
            Some(row) if row.phase == HandoffPhase::Queued => {
                self.step_queued(db_path, row, runtime, now_secs).await
            }
            Some(row) if row.phase == HandoffPhase::Spawning => {
                self.step_spawning_recovery(db_path, row, runtime, now_secs)
                    .await
            }
            Some(row) if row.phase == HandoffPhase::Booting => {
                self.step_booting(db_path, row, runtime, now_secs).await
            }
            Some(row) if row.phase == HandoffPhase::AwaitingAccept => {
                self.step_awaiting_accept(db_path, row, runtime, now_secs)
                    .await
            }
            Some(row) if row.phase == HandoffPhase::Flipping => {
                self.step_flipping(db_path, row, runtime, pointer_path, now_secs)
                    .await
            }
            Some(row) => Ok(unchanged_outcome(&row)),
        }
    }

    async fn step_steady(
        &self,
        db_path: &str,
        latest: Option<HandoffRecord>,
        runtime: &dyn CoordinatorRuntime,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        let auto_enabled = latest.as_ref().is_some_and(|h| h.auto_enabled);
        let hygiene_secs = latest
            .as_ref()
            .map_or(coord_domain::DEFAULT_HYGIENE_INTERVAL_SECS, |h| {
                h.hygiene_interval_secs
            });
        if !auto_enabled {
            return Ok(latest
                .as_ref()
                .map_or_else(empty_active_outcome, unchanged_outcome));
        }

        let mut conn = db::open_writer(db_path).await?;
        let (active_term, _) = handoffs::load_active_and_candidate(&mut conn).await?;
        let profiles = handoff_store::list_profiles_on_conn(&mut conn).await?;
        drop(conn);

        let Some(term) = active_term else {
            return Ok(latest
                .as_ref()
                .map_or_else(empty_active_outcome, unchanged_outcome));
        };
        let active_profile = latest
            .as_ref()
            .map(|h| h.from_profile.clone())
            .filter(|p| !p.is_empty())
            .or_else(|| profiles.first().map(|p| p.id.clone()))
            .unwrap_or_default();

        let health = runtime
            .check_health(&term.session)
            .await
            .unwrap_or(SessionHealth::Running);
        let maybe_trigger = match health {
            SessionHealth::QuotaExhausted(msg) => {
                self.mark_profile_cooldown_best_effort(db_path, &active_profile, &msg, now_secs)
                    .await?;
                Some((HandoffTrigger::QuotaLimit, true))
            }
            SessionHealth::Errored(_) | SessionHealth::Missing => {
                Some((HandoffTrigger::Error, true))
            }
            SessionHealth::Idle | SessionHealth::Running => {
                let started = term.activated.unwrap_or(term.nominated);
                let min_age = hygiene_secs.max(MIN_HYGIENE_ACTIVE_AGE_SECS);
                if now_secs.saturating_sub(started) >= min_age {
                    Some((HandoffTrigger::AgeHygiene, false))
                } else {
                    None
                }
            }
            _ => None,
        };

        let Some((trigger, force)) = maybe_trigger else {
            return Ok(latest
                .as_ref()
                .map_or_else(empty_active_outcome, unchanged_outcome));
        };

        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let queued = handoff_store::enqueue_handoff_on_conn(
            &mut conn,
            &EnqueueHandoffInput {
                project: Some(self.config.project.clone()),
                trigger,
                target_profile: None,
                force,
                expected_generation: Some(term.generation),
                from_session: Some(term.session),
                from_profile: (!active_profile.is_empty()).then_some(active_profile),
            },
            now_secs,
        )
        .await;
        match queued {
            Ok(row) => {
                db::commit(&mut conn).await?;
                Ok(changed_outcome(&row))
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }

    async fn step_queued(
        &self,
        db_path: &str,
        row: HandoffRecord,
        runtime: &dyn CoordinatorRuntime,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        let lease_owner = Uuid::new_v4().to_string();
        if !self
            .try_claim_lease(db_path, row.id, &lease_owner, now_secs)
            .await?
        {
            return Ok(unchanged_outcome(&row));
        }

        let mut effective_trigger = row.trigger;
        if !row.force_immediate
            && effective_trigger.requires_drain()
            && !row.from_session.is_empty()
        {
            match runtime.check_health(&row.from_session).await {
                Ok(SessionHealth::Running)
                    if now_secs.saturating_sub(row.created_at) < self.config.drain_timeout_secs =>
                {
                    self.release_lease(
                        db_path,
                        row.id,
                        &lease_owner,
                        Some("Waiting for current turn to finish"),
                        now_secs,
                    )
                    .await?;
                    let mut updated = row;
                    "Waiting for current turn to finish".clone_into(&mut updated.problem);
                    return Ok(unchanged_outcome(&updated));
                }
                Ok(SessionHealth::QuotaExhausted(msg)) => {
                    self.mark_profile_cooldown_best_effort(
                        db_path,
                        &row.from_profile,
                        &msg,
                        now_secs,
                    )
                    .await?;
                    effective_trigger = HandoffTrigger::QuotaLimit;
                }
                _ => {}
            }
        }

        let Some((profile, next_gen)) = self
            .prepare_spawning(db_path, &row, effective_trigger, &lease_owner, now_secs)
            .await?
        else {
            let refreshed = self.load_latest(db_path).await?;
            return Ok(refreshed
                .as_ref()
                .map_or_else(empty_active_outcome, changed_outcome));
        };

        let mut spawning_row = row;
        spawning_row.phase = HandoffPhase::Spawning;
        spawning_row.generation = next_gen;
        spawning_row.to_profile.clone_from(&profile.id);
        spawning_row.trigger = effective_trigger;
        self.execute_spawning(
            db_path,
            &spawning_row,
            &profile,
            &lease_owner,
            runtime,
            now_secs,
        )
        .await
    }

    async fn prepare_spawning(
        &self,
        db_path: &str,
        row: &HandoffRecord,
        trigger: HandoffTrigger,
        lease_owner: &str,
        now_secs: i64,
    ) -> Result<Option<(ProfileRecord, i64)>, AppError> {
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let decision = async {
            if trigger == HandoffTrigger::QuotaLimit
                && !row.from_profile.is_empty()
                && let Some(from_prof) =
                    handoff_store::get_profile_on_conn(&mut conn, &row.from_profile).await?
                && from_prof.cooldown_until <= now_secs
            {
                let until = now_secs.saturating_add(self.config.profile_cooldown_secs);
                handoff_store::set_profile_cooldown_on_conn(
                    &mut conn,
                    &row.from_profile,
                    until,
                    "quota limit reached",
                    now_secs,
                )
                .await?;
            }

            let window_start = now_secs.saturating_sub(self.config.attempt_window_secs);
            let prior_failed_rows = handoff_store::count_recent_failed_attempts_on_conn(
                &mut conn,
                &row.project,
                window_start,
            )
            .await?;
            let current_prior_attempts =
                usize::try_from(row.attempt.saturating_sub(1)).unwrap_or(usize::MAX);
            if prior_failed_rows.saturating_add(current_prior_attempts)
                >= self.config.max_attempts_window
            {
                let msg = format!(
                    "Handoff halted: {} failed attempts in {}m",
                    self.config.max_attempts_window,
                    self.config.attempt_window_secs / 60
                );
                handoff_store::mark_failed(&mut conn, row.id, &msg, now_secs).await?;
                return Ok(None);
            }

            let requested = if row.attempt <= 1 && !row.to_profile.is_empty() {
                Some(row.to_profile.as_str())
            } else {
                None
            };
            let Some(profile) = handoff_store::pick_next_healthy_profile(
                &mut conn,
                &row.from_profile,
                requested,
                trigger,
                now_secs,
            )
            .await?
            else {
                handoff_store::mark_failed(
                    &mut conn,
                    row.id,
                    "All coordinator profiles in cooldown",
                    now_secs,
                )
                .await?;
                return Ok(None);
            };

            let (active_term, pending_term) =
                handoffs::load_active_and_candidate(&mut conn).await?;
            let latest_gen = pending_term
                .as_ref()
                .or(active_term.as_ref())
                .map_or(0, |t| t.generation);
            let next_gen = latest_gen.saturating_add(1);

            handoff_store::mark_spawning(
                &mut conn,
                MarkSpawning {
                    id: row.id,
                    lease_owner,
                    generation: next_gen,
                    to_profile: &profile.id,
                    operation_id: &row.operation_id,
                    trigger,
                    now_secs,
                    lease_secs: self.config.lease_secs,
                },
            )
            .await?;
            Ok::<_, AppError>(Some((profile, next_gen)))
        }
        .await;

        match decision {
            Ok(selected) => {
                fault::crash_if("handoff_before_spawning_commit");
                db::commit(&mut conn).await?;
                fault::crash_if("handoff_after_spawning_commit");
                Ok(selected)
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }

    async fn step_spawning_recovery(
        &self,
        db_path: &str,
        row: HandoffRecord,
        runtime: &dyn CoordinatorRuntime,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        let lease_owner = Uuid::new_v4().to_string();
        if !self
            .try_claim_lease(db_path, row.id, &lease_owner, now_secs)
            .await?
        {
            return Ok(unchanged_outcome(&row));
        }

        let mut conn = db::open_writer(db_path).await?;
        let profile = handoff_store::get_profile_on_conn(&mut conn, &row.to_profile).await?;
        drop(conn);

        let Some(profile) = profile else {
            self.requeue_attempt(
                db_path,
                row.id,
                HandoffTrigger::Error,
                "target profile missing during spawn recovery",
                now_secs,
            )
            .await?;
            let refreshed = self.load_latest(db_path).await?;
            return Ok(refreshed
                .as_ref()
                .map_or_else(empty_active_outcome, changed_outcome));
        };

        self.execute_spawning(db_path, &row, &profile, &lease_owner, runtime, now_secs)
            .await
    }

    async fn execute_spawning(
        &self,
        db_path: &str,
        row: &HandoffRecord,
        profile: &ProfileRecord,
        lease_owner: &str,
        runtime: &dyn CoordinatorRuntime,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        // Invariant I2: Always check `find_by_operation` before spawning so crash recovery
        // adopts any already-created session and never double-spawns.
        let adopted = runtime
            .find_by_operation(&row.operation_id)
            .await
            .ok()
            .flatten();

        let spawned = if let Some(existing) = adopted {
            existing
        } else {
            let req = SpawnCoordinatorRequest {
                operation_id: row.operation_id.clone(),
                project: row.project.clone(),
                generation: row.generation,
                profile_id: profile.id.clone(),
                provider: profile.provider.clone(),
                model: profile.model.clone(),
                thinking: profile.thinking.clone(),
                mode_id: profile.mode_id.clone(),
                title: format!("Coord #{} ({})", row.generation, profile.id),
            };
            match runtime.spawn_coordinator(&req).await {
                Ok(created) => created,
                Err(err) => {
                    return self
                        .handle_spawn_error(
                            SpawnErrorContext {
                                db_path,
                                row,
                                profile_id: &profile.id,
                                lease_owner,
                                err: &err,
                                now_secs,
                            },
                            runtime,
                        )
                        .await;
                }
            }
        };

        self.commit_booting(db_path, row, &spawned, lease_owner, now_secs)
            .await
    }

    async fn handle_spawn_error(
        &self,
        ctx: SpawnErrorContext<'_>,
        runtime: &dyn CoordinatorRuntime,
    ) -> Result<StepOutcome, AppError> {
        if is_quota_limit_error(ctx.err) {
            self.mark_profile_cooldown_best_effort(
                ctx.db_path,
                ctx.profile_id,
                ctx.err,
                ctx.now_secs,
            )
            .await?;
            self.requeue_attempt(
                ctx.db_path,
                ctx.row.id,
                HandoffTrigger::QuotaLimit,
                ctx.err,
                ctx.now_secs,
            )
            .await?;
        } else if let Ok(Some(existing)) = runtime.find_by_operation(&ctx.row.operation_id).await {
            return self
                .commit_booting(
                    ctx.db_path,
                    ctx.row,
                    &existing,
                    ctx.lease_owner,
                    ctx.now_secs,
                )
                .await;
        } else {
            self.requeue_attempt(
                ctx.db_path,
                ctx.row.id,
                HandoffTrigger::Error,
                ctx.err,
                ctx.now_secs,
            )
            .await?;
        }
        let refreshed = self.load_latest(ctx.db_path).await?;
        Ok(refreshed
            .as_ref()
            .map_or_else(empty_active_outcome, changed_outcome))
    }

    async fn commit_booting(
        &self,
        db_path: &str,
        row: &HandoffRecord,
        spawned: &SpawnedCoordinator,
        lease_owner: &str,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let res = async {
            let expected = row.generation.saturating_sub(1);
            let rotate_after = row.hygiene_interval_secs.max(1);
            let expires_after = rotate_after
                .saturating_mul(2)
                .clamp(DEFAULT_EXPIRY, 2_592_000);
            handoffs::nominate_candidate_on_conn(
                &mut conn,
                &spawned.session_id,
                expected,
                now_secs,
                rotate_after,
                expires_after,
            )
            .await?;
            handoff_store::mark_booting(
                &mut conn,
                row.id,
                lease_owner,
                &spawned.session_id,
                &spawned.runtime_id,
                now_secs,
            )
            .await?;
            handoff_store::latest_handoff_on_conn(&mut conn, &row.project)
                .await?
                .ok_or_else(|| AppError::NotFound("handoff row missing after booting".into()))
        }
        .await;
        match res {
            Ok(updated) => {
                db::commit(&mut conn).await?;
                Ok(changed_outcome(&updated))
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }

    async fn step_booting(
        &self,
        db_path: &str,
        row: HandoffRecord,
        runtime: &dyn CoordinatorRuntime,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        let lease_owner = Uuid::new_v4().to_string();
        if !self
            .try_claim_lease(db_path, row.id, &lease_owner, now_secs)
            .await?
        {
            return Ok(unchanged_outcome(&row));
        }

        // Invariant I5: Zero prose — inject deterministic <= 2,200-char boot packet directly.
        let packet = boot_packet::build_boot_packet(db_path, Some(&row.project), now_secs)
            .await
            .map_err(AppError::Invalid)?;
        let prompt = format_gupp_turn_one_prompt(&row, &packet.compact_markdown);

        match runtime.send_boot_prompt(&row.to_session, &prompt).await {
            Ok(()) => {
                let mut conn = db::open_writer(db_path).await?;
                db::begin_immediate(&mut conn).await?;
                let res =
                    handoff_store::mark_awaiting_accept(&mut conn, row.id, &lease_owner, now_secs)
                        .await;
                match res {
                    Ok(()) => {
                        db::commit(&mut conn).await?;
                        let refreshed = self.load_latest(db_path).await?;
                        Ok(refreshed
                            .as_ref()
                            .map_or_else(empty_active_outcome, changed_outcome))
                    }
                    Err(err) => {
                        db::rollback(&mut conn).await?;
                        Err(err)
                    }
                }
            }
            Err(err) => {
                self.abort_candidate_and_requeue(
                    db_path,
                    &row,
                    runtime,
                    if is_quota_limit_error(&err) {
                        HandoffTrigger::QuotaLimit
                    } else {
                        HandoffTrigger::Error
                    },
                    &err,
                    now_secs,
                )
                .await
            }
        }
    }

    async fn step_awaiting_accept(
        &self,
        db_path: &str,
        row: HandoffRecord,
        runtime: &dyn CoordinatorRuntime,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        let lease_owner = Uuid::new_v4().to_string();
        if !self
            .try_claim_lease(db_path, row.id, &lease_owner, now_secs)
            .await?
        {
            return Ok(unchanged_outcome(&row));
        }

        match runtime.check_health(&row.to_session).await {
            Ok(SessionHealth::QuotaExhausted(msg)) => {
                self.abort_candidate_and_requeue(
                    db_path,
                    &row,
                    runtime,
                    HandoffTrigger::QuotaLimit,
                    &msg,
                    now_secs,
                )
                .await
            }
            Ok(SessionHealth::Errored(msg)) => {
                let trigger = if is_quota_limit_error(&msg) {
                    HandoffTrigger::QuotaLimit
                } else {
                    HandoffTrigger::Error
                };
                self.abort_candidate_and_requeue(db_path, &row, runtime, trigger, &msg, now_secs)
                    .await
            }
            Ok(SessionHealth::Missing) => {
                self.abort_candidate_and_requeue(
                    db_path,
                    &row,
                    runtime,
                    HandoffTrigger::Error,
                    "candidate session missing while awaiting accept",
                    now_secs,
                )
                .await
            }
            _ => {
                if now_secs.saturating_sub(row.updated_at) >= self.config.accept_timeout_secs {
                    self.abort_candidate_and_requeue(
                        db_path,
                        &row,
                        runtime,
                        HandoffTrigger::Error,
                        "candidate timed out waiting to accept",
                        now_secs,
                    )
                    .await
                } else {
                    self.release_lease(db_path, row.id, &lease_owner, None, now_secs)
                        .await?;
                    Ok(unchanged_outcome(&row))
                }
            }
        }
    }

    async fn step_flipping(
        &self,
        db_path: &str,
        row: HandoffRecord,
        runtime: &dyn CoordinatorRuntime,
        pointer_path: &Path,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        let lease_owner = Uuid::new_v4().to_string();
        if !self
            .try_claim_lease(db_path, row.id, &lease_owner, now_secs)
            .await?
        {
            return Ok(unchanged_outcome(&row));
        }

        validate_pointer_target(pointer_path)?;

        let old_session = row.from_session.clone();
        let new_session = row.to_session.clone();
        let runtime_id = if row.to_runtime_id.is_empty() {
            new_session
                .rsplit('/')
                .next()
                .unwrap_or(&new_session)
                .to_owned()
        } else {
            row.to_runtime_id.clone()
        };

        // Invariant I1: Single `BEGIN IMMEDIATE` transaction activates candidate, retires all
        // prior generations, and flips `coordinator_handoffs` to `active`.
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let flip_res = async {
            let binding = Coordinator::bind(new_session.clone(), row.generation);
            handoffs::activate_candidate_on_conn(&mut conn, &binding, now_secs).await?;
            handoffs::retire_prior_on_conn(&mut conn, row.generation).await?;
            handoff_store::mark_active(
                &mut conn,
                row.id,
                row.generation,
                &new_session,
                &row.to_profile,
                now_secs,
            )
            .await?;
            handoff_store::latest_handoff_on_conn(&mut conn, &row.project)
                .await?
                .ok_or_else(|| AppError::NotFound("handoff row missing after flip".into()))
        }
        .await;
        let updated = match flip_res {
            Ok(active_row) => {
                db::commit(&mut conn).await?;
                active_row
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                return Err(err);
            }
        };
        drop(conn);

        // Atomic temp + chmod 0600 + fsync + rename pointer cutover.
        write_pointer_atomic(pointer_path, &runtime_id)?;

        // Best-effort post-flip archive of the superseded session.
        let archived_session = if !old_session.is_empty() && old_session != new_session {
            let _ = runtime.archive_session(&old_session).await;
            Some(old_session)
        } else {
            None
        };

        let mut outcome = changed_outcome(&updated);
        outcome.archived_session = archived_session;
        Ok(outcome)
    }

    async fn abort_candidate_and_requeue(
        &self,
        db_path: &str,
        row: &HandoffRecord,
        runtime: &dyn CoordinatorRuntime,
        trigger: HandoffTrigger,
        problem: &str,
        now_secs: i64,
    ) -> Result<StepOutcome, AppError> {
        if trigger == HandoffTrigger::QuotaLimit && !row.to_profile.is_empty() {
            self.mark_profile_cooldown_best_effort(db_path, &row.to_profile, problem, now_secs)
                .await?;
        }
        if !row.to_session.is_empty() {
            let _ = runtime.archive_session(&row.to_session).await;
        }
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let next_op = Uuid::new_v4().to_string();
        let res = async {
            handoffs::retire_candidate_on_conn(&mut conn, row.generation).await?;
            handoff_store::requeue_after_failure(
                &mut conn,
                RequeueFailure {
                    id: row.id,
                    trigger,
                    next_operation_id: &next_op,
                    problem,
                    now_secs,
                },
            )
            .await?;
            handoff_store::latest_handoff_on_conn(&mut conn, &row.project)
                .await?
                .ok_or_else(|| AppError::NotFound("handoff row missing after requeue".into()))
        }
        .await;
        match res {
            Ok(updated) => {
                db::commit(&mut conn).await?;
                Ok(changed_outcome(&updated))
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }

    async fn requeue_attempt(
        &self,
        db_path: &str,
        id: i64,
        trigger: HandoffTrigger,
        problem: &str,
        now_secs: i64,
    ) -> Result<(), AppError> {
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let next_op = Uuid::new_v4().to_string();
        let res = handoff_store::requeue_after_failure(
            &mut conn,
            RequeueFailure {
                id,
                trigger,
                next_operation_id: &next_op,
                problem,
                now_secs,
            },
        )
        .await;
        match res {
            Ok(()) => db::commit(&mut conn).await,
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }

    async fn mark_profile_cooldown_best_effort(
        &self,
        db_path: &str,
        profile_id: &str,
        reason: &str,
        now_secs: i64,
    ) -> Result<(), AppError> {
        if profile_id.trim().is_empty() {
            return Ok(());
        }
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let until = now_secs.saturating_add(self.config.profile_cooldown_secs);
        let res = handoff_store::set_profile_cooldown_on_conn(
            &mut conn, profile_id, until, reason, now_secs,
        )
        .await;
        match res {
            Ok(()) => db::commit(&mut conn).await,
            Err(AppError::NotFound(_)) => {
                db::rollback(&mut conn).await?;
                Ok(())
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }

    async fn try_claim_lease(
        &self,
        db_path: &str,
        id: i64,
        lease_owner: &str,
        now_secs: i64,
    ) -> Result<bool, AppError> {
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let res = handoff_store::claim_lease_on_conn(
            &mut conn,
            id,
            lease_owner,
            now_secs,
            self.config.lease_secs,
        )
        .await;
        match res {
            Ok(claimed) => {
                db::commit(&mut conn).await?;
                Ok(claimed)
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }

    async fn release_lease(
        &self,
        db_path: &str,
        id: i64,
        lease_owner: &str,
        problem: Option<&str>,
        now_secs: i64,
    ) -> Result<(), AppError> {
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let res =
            handoff_store::release_lease_on_conn(&mut conn, id, lease_owner, problem, now_secs)
                .await;
        match res {
            Ok(()) => db::commit(&mut conn).await,
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }

    async fn load_latest(&self, db_path: &str) -> Result<Option<HandoffRecord>, AppError> {
        let mut conn = db::open_reader(db_path).await?;
        handoff_store::latest_handoff_on_conn(&mut conn, &self.config.project).await
    }
}

/// Convenience helper invoking [`HandoffSupervisor::step_once`] with default project settings.
///
/// # Errors
///
/// Returns an error string if the underlying supervisor step fails.
pub async fn step_once(
    db_path: &str,
    runtime: &dyn CoordinatorRuntime,
    pointer_path: &Path,
    now_secs: i64,
) -> Result<StepOutcome, String> {
    HandoffSupervisor::with_project(None)
        .step_once(db_path, runtime, pointer_path, now_secs)
        .await
}

fn format_gupp_turn_one_prompt(row: &HandoffRecord, compact_boot_packet: &str) -> String {
    format!(
        "[Coord handoff #{} profile={}]\n\
         You are the nominated coordinator candidate (read-only until accepted).\n\
         Do NOT message workers or mutate board state yet.\n\
         1. Review the deterministic boot packet below.\n\
         2. Call `coord accept --generation {} --operation {}` (or MCP `coord_write` workflow=\"accept\") to prove liveness and activate your term.\n\
         3. Wait for activation confirmation, then resume normal supervision.\n\n\
         {compact_boot_packet}",
        row.generation, row.to_profile, row.generation, row.operation_id
    )
}

fn validate_pointer_target(pointer_path: &Path) -> Result<(), AppError> {
    if let Ok(meta) = fs::symlink_metadata(pointer_path)
        && meta.file_type().is_symlink()
    {
        return Err(AppError::Denied(format!(
            "refusing to write symlink pointer path {}",
            pointer_path.display()
        )));
    }
    if let Some(parent) = pointer_path.parent()
        && !parent.as_os_str().is_empty()
        && let Ok(meta) = fs::symlink_metadata(parent)
        && meta.file_type().is_symlink()
    {
        return Err(AppError::Denied(format!(
            "refusing to write under symlink parent {}",
            parent.display()
        )));
    }
    Ok(())
}

fn write_pointer_atomic(pointer_path: &Path, runtime_id: &str) -> Result<(), AppError> {
    validate_pointer_target(pointer_path)?;
    let parent = pointer_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let tmp_name = format!(".coord-id.tmp.{}", Uuid::new_v4());
    let tmp_path = parent.join(tmp_name);

    let write_res = (|| -> Result<(), AppError> {
        let mut file = fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&tmp_path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            file.set_permissions(fs::Permissions::from_mode(0o600))?;
        }
        writeln!(file, "{runtime_id}")?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, pointer_path)?;
        Ok(())
    })();

    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

fn empty_active_outcome() -> StepOutcome {
    StepOutcome {
        phase: HandoffPhase::Active,
        changed: false,
        handoff_id: None,
        operation_id: None,
        generation: None,
        active_profile: None,
        target_profile: None,
        problem: None,
        archived_session: None,
    }
}

struct SpawnErrorContext<'a> {
    db_path: &'a str,
    row: &'a HandoffRecord,
    profile_id: &'a str,
    lease_owner: &'a str,
    err: &'a str,
    now_secs: i64,
}

fn unchanged_outcome(row: &HandoffRecord) -> StepOutcome {
    StepOutcome {
        phase: row.phase,
        changed: false,
        handoff_id: Some(row.id),
        operation_id: Some(row.operation_id.clone()),
        generation: Some(row.generation),
        active_profile: (!row.from_profile.is_empty()).then(|| row.from_profile.clone()),
        target_profile: (!row.to_profile.is_empty()).then(|| row.to_profile.clone()),
        problem: (!row.problem.is_empty()).then(|| row.problem.clone()),
        archived_session: None,
    }
}

fn changed_outcome(row: &HandoffRecord) -> StepOutcome {
    let mut out = unchanged_outcome(row);
    out.changed = true;
    out
}
