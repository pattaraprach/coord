use std::collections::BTreeSet;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use coord_domain::{
    DEFAULT_OPEN_PR_LIMIT, HandoffPhase, MAX_WATCH_INTERVAL_SECS, MIN_WATCH_INTERVAL_SECS,
    PlaybookRunSnapshot, check_playbook_runs, validate_github_repo,
};
use serde_json::{Value, json};
use sqlx::{Connection as _, sqlite::SqliteConnectOptions};

use crate::paseo::{
    LivePresenceStore, PaseoCoordinatorRuntime, PaseoRuntimeConfig, PaseoSessionsConfig,
    PaseoSyncConfig, SyncPagePayload, resolve_sessions, run_live_presence_subscriber,
    sync_paseo_session,
};
use crate::{Reply, db, error::AppError, error::CommandReply};

use super::{
    answer_store, checks_cli,
    digest_store::{self, PublishDigestInput},
    feedback::dropped_work_check,
    github_transport::{GhCliClient, GitHubClient, sync_github_workboard_inner},
    handoff_store::{self, MIN_HANDOFF_SCHEMA_VERSION},
    handoff_supervisor::{CoordinatorRuntime, HandoffSupervisor},
    handoffs,
    host_observer::{FleetObserverConfig, parse_observed_playbooks, run_observe_fleet},
    ledger_bus, ledger_relay,
    legacy_import::{self, LegacySyncMode, LiveFleetAgents},
    mockup_sync::{MockupSyncConfig, sync_all_configured_mockups},
    pr_owners_sync::{PrOwnersSyncConfig, sync_all_configured_pr_owners},
    pr_watch, tracker, workflow_cli, workflow_store,
};

/// Execution mode for the native Rust monitor loop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WatchMode {
    /// Run exactly one monitor cycle and exit.
    Once,
    /// Run continuously at the configured cadence, optionally stopping after `max_cycles`.
    Continuous {
        /// Optional cycle cap used for deterministic tests or bounded dry runs.
        max_cycles: Option<usize>,
    },
}

/// Configuration for the native Rust monitor daemon (`coord <db> watch`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WatchConfig {
    /// Path to `coord.sqlite`.
    pub db_path: String,
    /// GitHub `owner/repo` slug to synchronize.
    pub repo: String,
    /// Target interval between cycles in seconds (`10..=120`).
    pub interval_secs: u64,
    /// Open PR fetch limit (defaults to `500`, refusing partial syncs at the limit).
    pub open_pr_limit: usize,
    /// Optional path to `coord.sqlite.monitor.json` for CI-health and monitor-stopped checks.
    pub monitor_json_path: Option<String>,
    /// Optional explicit output path for atomic `0600` monitor JSON snapshots.
    pub monitor_output_path: Option<String>,
    /// Optional path to `waiting.tsv` for ledger verdict and SLA checks.
    pub waiting_tsv_path: Option<String>,
    /// Local Paseo daemon WebSocket port used when `paseo_sessions` is configured (defaults to `6767`).
    pub paseo_port: u16,
    /// Optional Paseo session targets synchronized via native WebSocket each cycle.
    pub paseo_sessions: Option<PaseoSessionsConfig>,
    /// Optional output path for publishing the sanitized `0640` staff status snapshot each cycle.
    pub staff_snapshot_path: Option<String>,
    /// Single-shot or continuous supervision mode.
    pub mode: WatchMode,
}

impl WatchConfig {
    /// Default local Paseo daemon WebSocket port (`6767`).
    pub const DEFAULT_PASEO_PORT: u16 = 6767;

    /// Create a default 60-second configuration for `db_path` and `repo`.
    pub fn new(db_path: String, repo: String, mode: WatchMode) -> Self {
        Self {
            db_path,
            repo,
            interval_secs: 60,
            open_pr_limit: DEFAULT_OPEN_PR_LIMIT,
            monitor_json_path: None,
            monitor_output_path: None,
            waiting_tsv_path: None,
            paseo_port: Self::DEFAULT_PASEO_PORT,
            paseo_sessions: None,
            staff_snapshot_path: None,
            mode,
        }
    }

    /// Create a default 60-second configuration for `db_path` and `repo`, populating optional
    /// Paseo session sync fields from `COORD_PASEO_PORT`, `COORD_PASEO_AGENTS`,
    /// `COORD_COORDINATOR_SERVER`, `COORD_COORDINATOR_FILE`, and `COORD_STAFF_SNAPSHOT`
    /// when present in the environment.
    ///
    /// # Errors
    ///
    /// Returns an error message when any configured Paseo environment variable is malformed.
    pub fn from_env_for_db(db_path: String, repo: String, mode: WatchMode) -> Result<Self, String> {
        let get_env = |key: &str| std::env::var(key).ok();
        let (paseo_port, paseo_sessions) = parse_paseo_env_with(get_env)?;
        let staff_snapshot_path = read_non_empty_env(&get_env, "COORD_STAFF_SNAPSHOT");
        let mut config = Self::new(db_path, repo, mode);
        config.paseo_port = paseo_port;
        config.paseo_sessions = paseo_sessions;
        config.staff_snapshot_path = staff_snapshot_path;
        Ok(config)
    }

    fn validate(&self) -> Result<String, AppError> {
        let repo =
            validate_github_repo(&self.repo).map_err(|err| AppError::Invalid(err.to_string()))?;
        if !(MIN_WATCH_INTERVAL_SECS..=MAX_WATCH_INTERVAL_SECS).contains(&self.interval_secs) {
            return Err(AppError::Invalid(format!(
                "interval must be {MIN_WATCH_INTERVAL_SECS}..={MAX_WATCH_INTERVAL_SECS} seconds"
            )));
        }
        if self.open_pr_limit == 0 {
            return Err(AppError::Invalid("open_pr_limit must be positive".into()));
        }
        if self.paseo_sessions.is_some() && self.paseo_port == 0 {
            return Err(AppError::Invalid("paseo_port must be positive".into()));
        }
        Ok(repo)
    }

    /// Run the background coordinator handoff supervisor loop for `coord run`.
    ///
    /// Polls every 10 seconds and wakes immediately when `wakeup` is notified (for example by
    /// `POST /api/rotate`). Invokes `on_change` whenever a handoff transitions phases so callers
    /// can invalidate board caches and broadcast SSE updates.
    ///
    /// If `COORD_COORDINATOR_FILE` is not configured in `self.paseo_sessions`, idles cleanly
    /// without probing or spawning any coordinator sessions.
    pub async fn run_handoff_supervisor<OnChange>(
        &self,
        live_presence: Option<Arc<LivePresenceStore>>,
        wakeup: Arc<tokio::sync::Notify>,
        mut on_change: OnChange,
    ) where
        OnChange: FnMut(),
    {
        let Some(pointer_path) = self
            .paseo_sessions
            .as_ref()
            .and_then(|sessions| sessions.coordinator_file.as_deref())
        else {
            std::future::pending::<()>().await;
            return;
        };
        if self.paseo_port == 0 {
            std::future::pending::<()>().await;
            return;
        }
        let server_id = self
            .paseo_sessions
            .as_ref()
            .and_then(|sessions| sessions.coordinator_server.clone());
        let runtime = PaseoCoordinatorRuntime::with_live_presence(
            PaseoRuntimeConfig::from_env(self.paseo_port, server_id),
            live_presence,
        );
        let project = super::worker_roster::resolve_project(None);
        let supervisor = HandoffSupervisor::with_project(Some(&project));
        run_handoff_supervisor_loop(
            &self.db_path,
            &project,
            &supervisor,
            &runtime,
            pointer_path,
            Duration::from_secs(HANDOFF_SUPERVISOR_POLL_SECS),
            wakeup,
            crate::unix_seconds,
            &mut on_change,
        )
        .await;
    }

    /// Run the background `ledger_entries` -> Main push relay loop for `coord run`.
    ///
    /// Wakes immediately when `wakeup` is notified (for example by `POST /api/bus/ledger`) and
    /// otherwise performs a lightweight read-only `SQLite` cursor check every 5 seconds with zero
    /// Paseo connections when caught up.
    pub async fn run_ledger_relay_loop(&self, wakeup: Arc<tokio::sync::Notify>) {
        if self.paseo_port == 0 {
            std::future::pending::<()>().await;
            return;
        }
        let relay_cfg = ledger_relay::LedgerRelayConfig::new(
            self.paseo_port,
            self.paseo_sessions.clone(),
            &self.repo,
        );
        run_ledger_relay_driver(
            &self.db_path,
            &relay_cfg,
            Duration::from_secs(LEDGER_RELAY_POLL_SECS),
            wakeup,
            crate::unix_seconds,
        )
        .await;
    }
}

/// Polling interval in seconds for the background ledger push relay loop.
const LEDGER_RELAY_POLL_SECS: u64 = 5;

/// Maximum consecutive ledger batches drained on one wakeup burst before yielding.
const MAX_CONSECUTIVE_RELAY_BATCHES: usize = 4;

async fn run_ledger_relay_driver<Clock>(
    db_path: &str,
    config: &ledger_relay::LedgerRelayConfig,
    interval: Duration,
    wakeup: Arc<tokio::sync::Notify>,
    mut now_clock: Clock,
) where
    Clock: FnMut() -> Result<i64, AppError>,
{
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            () = wakeup.notified() => {}
        }
        drain_pending_ledger_once(db_path, config, &mut now_clock).await;
    }
}

async fn drain_pending_ledger_once<Clock>(
    db_path: &str,
    config: &ledger_relay::LedgerRelayConfig,
    now_clock: &mut Clock,
) where
    Clock: FnMut() -> Result<i64, AppError>,
{
    for _ in 0..MAX_CONSECUTIVE_RELAY_BATCHES {
        if !ledger_relay::has_pending_or_needs_bootstrap(db_path, &config.project).await {
            break;
        }
        let Ok(now_secs) = now_clock() else {
            break;
        };
        match ledger_relay::deliver_pending_ledger(db_path, config, now_secs).await {
            Ok(ledger_relay::LedgerRelayOutcome::Sent { .. }) => {}
            Ok(_) | Err(_) => break,
        }
    }
}

/// Polling interval in seconds for the background coordinator handoff supervisor loop.
const HANDOFF_SUPERVISOR_POLL_SECS: u64 = 10;

/// Maximum consecutive in-flight phase transitions executed per wakeup before yielding.
const MAX_CONSECUTIVE_HANDOFF_STEPS: usize = 4;

#[expect(
    clippy::too_many_arguments,
    reason = "internal loop driver keeps injectable runtime, clock, interval, and hook explicit for unit testing"
)]
async fn run_handoff_supervisor_loop<Clock, OnChange>(
    db_path: &str,
    project: &str,
    supervisor: &HandoffSupervisor,
    runtime: &dyn CoordinatorRuntime,
    pointer_path: &Path,
    interval: Duration,
    wakeup: Arc<tokio::sync::Notify>,
    mut now_clock: Clock,
    on_change: &mut OnChange,
) where
    Clock: FnMut() -> Result<i64, AppError>,
    OnChange: FnMut(),
{
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

    loop {
        tokio::select! {
            _ = ticker.tick() => {}
            () = wakeup.notified() => {}
        }
        if let Ok(now_secs) = now_clock() {
            let _ = step_handoff_guarded(
                db_path,
                project,
                supervisor,
                runtime,
                pointer_path,
                now_secs,
                on_change,
            )
            .await;
        }
    }
}

/// Execute one deploy-safe handoff supervisor pass.
///
/// Only invokes [`HandoffSupervisor::step_once`] when either:
/// (a) an explicit in-flight `coordinator_handoffs` row exists, or
/// (b) `auto_enabled == true` AND the active coordinator is unhealthy
///     (`QuotaExhausted`/`Errored`/`Missing`) or `coordinator_terms.rotate_at` has passed.
/// Never triggers rotation when the runtime health probe fails (e.g. Paseo restarting).
async fn step_handoff_guarded<OnChange>(
    db_path: &str,
    project: &str,
    supervisor: &HandoffSupervisor,
    runtime: &dyn CoordinatorRuntime,
    pointer_path: &Path,
    now_secs: i64,
    on_change: &mut OnChange,
) -> bool
where
    OnChange: FnMut(),
{
    if !Path::new(db_path).try_exists().unwrap_or(false) {
        return false;
    }
    let Ok(mut conn) = db::open_reader(db_path).await else {
        return false;
    };
    let Ok(version) = db::version(&mut conn).await else {
        return false;
    };
    if version < MIN_HANDOFF_SCHEMA_VERSION {
        return false;
    }
    let Ok(latest) = handoff_store::latest_handoff_on_conn(&mut conn, project).await else {
        return false;
    };
    let Ok((active_term, _)) = handoffs::load_active_and_candidate(&mut conn).await else {
        return false;
    };
    drop(conn);

    let should_step = match latest.as_ref() {
        Some(row) if row.phase.is_in_flight() => true,
        Some(row) if row.phase == HandoffPhase::Failed => false,
        steady => {
            let auto_enabled = steady.is_some_and(|row| row.auto_enabled);
            if !auto_enabled {
                false
            } else if let Some(term) = active_term {
                match runtime.check_health(&term.session).await {
                    Ok(health) if health.requires_immediate_failover() => true,
                    Ok(_) => {
                        let rotate_at = term
                            .activated
                            .unwrap_or(term.nominated)
                            .saturating_add(term.rotate_after);
                        now_secs >= rotate_at
                    }
                    Err(_) => false,
                }
            } else {
                false
            }
        }
    };
    if !should_step {
        return false;
    }

    let mut any_changed = false;
    for _ in 0..MAX_CONSECUTIVE_HANDOFF_STEPS {
        match supervisor
            .step_once(db_path, runtime, pointer_path, now_secs)
            .await
        {
            Ok(outcome) if outcome.changed => {
                any_changed = true;
                on_change();
                if !matches!(
                    outcome.phase,
                    HandoffPhase::Queued
                        | HandoffPhase::Spawning
                        | HandoffPhase::Booting
                        | HandoffPhase::Flipping
                ) {
                    break;
                }
            }
            Ok(_) | Err(_) => break,
        }
    }
    any_changed
}

fn read_non_empty_env<F>(get_env: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    get_env(key)
        .map(|val| val.trim().to_owned())
        .filter(|val| !val.is_empty())
}

fn parse_paseo_env_with<F>(get_env: F) -> Result<(u16, Option<PaseoSessionsConfig>), String>
where
    F: Fn(&str) -> Option<String>,
{
    let port = match read_non_empty_env(&get_env, "COORD_PASEO_PORT") {
        Some(raw) => {
            let parsed = raw
                .parse::<u16>()
                .map_err(|err| format!("invalid COORD_PASEO_PORT '{raw}': {err}"))?;
            if parsed == 0 {
                return Err("COORD_PASEO_PORT must be positive".to_owned());
            }
            parsed
        }
        None => WatchConfig::DEFAULT_PASEO_PORT,
    };

    let coordinator_server = read_non_empty_env(&get_env, "COORD_COORDINATOR_SERVER");
    let coordinator_file =
        read_non_empty_env(&get_env, "COORD_COORDINATOR_FILE").map(PathBuf::from);
    let agents: Vec<String> = get_env("COORD_PASEO_AGENTS")
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|entry| !entry.is_empty())
        .map(str::to_owned)
        .collect();

    if coordinator_server.is_none() && coordinator_file.is_none() && agents.is_empty() {
        return Ok((port, None));
    }

    let sessions = PaseoSessionsConfig::from_options(
        coordinator_server.as_deref(),
        coordinator_file.as_deref(),
        &agents,
    )
    .map_err(|err| err.to_string())?;
    Ok((port, Some(sessions)))
}

/// Where queued owner answers go: the coordinator the monitor resolves from its session pointer.
fn answer_delivery_config(config: &WatchConfig) -> answer_store::AnswerDeliveryConfig {
    let sessions = config.paseo_sessions.as_ref();
    let coordinator = sessions
        .map(resolve_sessions)
        .filter(|resolved| resolved.coordinator.is_some())
        .and_then(|resolved| resolved.targets.into_iter().next());
    let server = coordinator
        .as_ref()
        .map(|target| target.server.clone())
        .or_else(|| sessions.and_then(|s| s.coordinator_server.clone()));
    answer_store::AnswerDeliveryConfig::new(
        config.paseo_port,
        server,
        coordinator.map(|target| target.agent),
    )
}

/// Send owner answers the board queued, retrying any stuck or unconfirmed batch after its cooldown.
async fn deliver_watch_answers(config: &WatchConfig, now_secs: i64) -> Value {
    let delivery = answer_delivery_config(config);
    let reply = answer_store::deliver_pending_answers(&config.db_path, &delivery, now_secs).await;
    serde_json::from_str(reply.json())
        .unwrap_or_else(|_| json!({ "error": "invalid answer delivery response" }))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PaseoSyncOutcome {
    Synced,
    Failed,
}

fn classify_paseo_sync_reply(reply: &Reply) -> PaseoSyncOutcome {
    if !reply.succeeded() {
        return PaseoSyncOutcome::Failed;
    }
    let Ok(parsed) = serde_json::from_str::<Value>(reply.json()) else {
        return PaseoSyncOutcome::Failed;
    };
    match parsed
        .get("feed")
        .and_then(|feed| feed.get("state"))
        .and_then(Value::as_str)
    {
        Some("unavailable" | "gap") | None => PaseoSyncOutcome::Failed,
        Some(_) => PaseoSyncOutcome::Synced,
    }
}

/// Maximum number of consecutive timeline pages drained in one watch cycle when catching up.
const MAX_PASEO_CATCHUP_PAGES: usize = 25;

fn paseo_reply_has_backlog(reply: &Reply) -> bool {
    reply.succeeded()
        && serde_json::from_str::<Value>(reply.json())
            .ok()
            .and_then(|parsed| parsed.get("feed")?.get("backlog")?.as_bool())
            .unwrap_or(false)
}

async fn sync_paseo_until_caught_up(
    db_path: &str,
    config: &PaseoSyncConfig,
    now_secs: i64,
) -> Reply {
    let mut last = sync_paseo_session(db_path, config, now_secs).await;
    for _ in 1..MAX_PASEO_CATCHUP_PAGES {
        if classify_paseo_sync_reply(&last) != PaseoSyncOutcome::Synced
            || !paseo_reply_has_backlog(&last)
        {
            break;
        }
        last = sync_paseo_session(db_path, config, now_secs).await;
    }
    last
}

fn paseo_session_timeout(interval_secs: u64) -> Duration {
    Duration::from_secs(interval_secs.clamp(5, 30))
}

async fn sync_optional_paseo(
    db_path: &str,
    port: u16,
    sessions: Option<&PaseoSessionsConfig>,
    session_timeout: Duration,
    now_secs: i64,
) -> Option<Value> {
    let sessions = sessions?;
    let resolved = resolve_sessions(sessions);
    let configured = resolved.targets.len();
    let mut synced = 0_usize;
    let mut failed = 0_usize;

    for target in resolved.targets {
        let source = target.source.clone();
        let sync_cfg = PaseoSyncConfig::for_port(port, target);
        if let Ok(reply) = tokio::time::timeout(
            session_timeout,
            sync_paseo_until_caught_up(db_path, &sync_cfg, now_secs),
        )
        .await
        {
            match classify_paseo_sync_reply(&reply) {
                PaseoSyncOutcome::Synced => synced = synced.saturating_add(1),
                PaseoSyncOutcome::Failed => failed = failed.saturating_add(1),
            }
        } else {
            if let Ok(payload) =
                serde_json::to_string(&SyncPagePayload::unavailable(&source, now_secs))
            {
                let _ = crate::sync(db_path, &payload).await;
            }
            failed = failed.saturating_add(1);
        }
    }

    Some(json!({
        "configured": configured,
        "synced": synced,
        "failed": failed,
        "missing": resolved.missing
    }))
}

async fn publish_optional_staff_snapshot(
    db_path: &str,
    snapshot_path: Option<&str>,
    now_secs: i64,
    live_presence: Option<&LivePresenceStore>,
) -> Option<Value> {
    let path = snapshot_path.map(str::trim).filter(|p| !p.is_empty())?;
    let presence_snapshot = live_presence.map(|store| {
        let _ = store.expire_stale(now_secs);
        store.snapshot_at(now_secs)
    });
    let reply = super::staff_status_store::publish_staff_snapshot_with_presence(
        db_path,
        path,
        now_secs,
        presence_snapshot.as_ref(),
    )
    .await;
    Some(
        serde_json::from_str::<Value>(reply.json()).unwrap_or_else(|_| {
            json!({
                "ok": false,
                "error": "invalid staff snapshot response"
            })
        }),
    )
}

/// Execute one complete monitor cycle (native tick, GitHub batch sync, freshness, CI health,
/// and ledger rule checks) using a caller-supplied [`GitHubClient`].
///
/// # Errors
///
/// Returns an error message when configuration validation or database opening fails.
pub async fn run_watch_cycle_with_client<C: GitHubClient>(
    config: &WatchConfig,
    cycle_index: usize,
    now_secs: i64,
    client: &C,
) -> Result<Value, String> {
    run_watch_cycle_inner(config, cycle_index, now_secs, client, None)
        .await
        .map_err(|err| err.message())
}

async fn run_watch_cycle_inner<C: GitHubClient>(
    config: &WatchConfig,
    cycle_index: usize,
    now_secs: i64,
    client: &C,
    live_presence: Option<&LivePresenceStore>,
) -> Result<Value, AppError> {
    let repo = config.validate()?;
    let started = Instant::now();

    let tick_reply = crate::tick(&config.db_path, now_secs).await;
    let tick_json: Value = serde_json::from_str(tick_reply.json())
        .unwrap_or_else(|_| json!({"error": "invalid tick response"}));

    let paseo = sync_optional_paseo(
        &config.db_path,
        config.paseo_port,
        config.paseo_sessions.as_ref(),
        paseo_session_timeout(config.interval_secs),
        now_secs,
    )
    .await;

    let github_sync = sync_watch_github(
        &config.db_path,
        &repo,
        config.open_pr_limit,
        now_secs,
        client,
    )
    .await;
    let pr_watch = evaluate_watch_pr_watches(config, &repo, now_secs).await;

    let freshness = read_watch_freshness(&config.db_path, &repo, now_secs).await?;

    let output_targets = resolve_monitor_output_targets(config);
    let prior_monitor_path = config
        .monitor_json_path
        .as_deref()
        .or(output_targets.primary.as_deref())
        .or(output_targets.shadow.as_deref());

    let rust_fleet = observe_optional_fleet(
        &config.db_path,
        prior_monitor_path,
        &output_targets,
        now_secs,
    )
    .await;

    let effective_monitor_path = config.monitor_json_path.as_deref().or_else(|| {
        rust_fleet
            .as_ref()
            .filter(|summary| summary.get("error").is_none())
            .and(output_targets.primary.as_deref())
    });

    let ci_health = effective_monitor_path
        .map(|path| evaluate_optional_ci_health(&config.db_path, path, now_secs));

    let pr_owners_sync = sync_optional_pr_owners(&config.db_path).await;

    let dropped_work =
        evaluate_watch_dropped_work(&config.db_path, &repo, effective_monitor_path, now_secs).await;

    let (ledger_import, ledger_checks, ledger_findings) = evaluate_watch_ledger(
        &config.db_path,
        &repo,
        config.waiting_tsv_path.as_deref(),
        now_secs,
    )
    .await;

    let ledger_relay = deliver_watch_ledger_relay(config, &repo, now_secs).await;

    let digest = publish_watch_digest(
        &config.db_path,
        effective_monitor_path,
        ci_health.as_ref(),
        &dropped_work,
        &ledger_findings,
        now_secs,
    )
    .await;

    let digest_delivery = deliver_watch_digest(config, now_secs).await;

    let answer_delivery = deliver_watch_answers(config, now_secs).await;

    let staff_snapshot = publish_optional_staff_snapshot(
        &config.db_path,
        config.staff_snapshot_path.as_deref(),
        now_secs,
        live_presence,
    )
    .await;

    let mockup_sync = sync_optional_mockups().await;

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(json!({
        "cycle": cycle_index,
        "at": now_secs,
        "repo": repo,
        "duration_ms": elapsed_ms,
        "tick": tick_json,
        "paseo": paseo,
        "github_sync": github_sync,
        "pr_watch": pr_watch,
        "freshness": freshness,
        "ci_health": ci_health,
        "rust_fleet": rust_fleet,
        "dropped_work": dropped_work,
        "ledger_import": ledger_import,
        "ledger_relay": ledger_relay,
        "ledger_checks": ledger_checks,
        "digest": digest,
        "digest_delivery": digest_delivery,
        "answer_delivery": answer_delivery,
        "staff_snapshot": staff_snapshot,
        "mockup_sync": mockup_sync,
        "pr_owners_sync": pr_owners_sync
    }))
}

async fn sync_optional_mockups() -> Option<Value> {
    let config = MockupSyncConfig::from_env();
    sync_all_configured_mockups(&config).await
}

async fn sync_optional_pr_owners(db_path: &str) -> Option<Value> {
    if super::legacy_import::sqlite_only_mode() {
        return None;
    }
    let config = PrOwnersSyncConfig::from_env();
    if config.hosts.is_empty() {
        return None;
    }
    Some(sync_all_configured_pr_owners(db_path, &config).await)
}

async fn deliver_watch_digest(config: &WatchConfig, now_secs: i64) -> Value {
    let delivery_cfg = digest_store::delivery::DigestDeliveryConfig::new(
        config.paseo_port,
        config.paseo_sessions.clone(),
    );
    digest_store::delivery::deliver_pending_digest(&config.db_path, &delivery_cfg, now_secs)
        .await
        .map_or_else(|e| json!({ "error": e.message() }), |o| o.to_json())
}

async fn deliver_watch_ledger_relay(config: &WatchConfig, repo: &str, now_secs: i64) -> Value {
    let relay_cfg = ledger_relay::LedgerRelayConfig::new(
        config.paseo_port,
        config.paseo_sessions.clone(),
        repo,
    );
    ledger_relay::deliver_pending_ledger(&config.db_path, &relay_cfg, now_secs)
        .await
        .map_or_else(|err| json!({ "error": err }), |outcome| outcome.to_json())
}

async fn sync_watch_github<C: GitHubClient>(
    db_path: &str,
    repo: &str,
    open_pr_limit: usize,
    now_secs: i64,
    client: &C,
) -> Value {
    match sync_github_workboard_inner(db_path, repo, open_pr_limit, now_secs, client).await {
        Ok(summary) => json!({ "ok": true, "summary": summary }),
        Err(err) => json!({ "ok": false, "error": err.message() }),
    }
}

async fn evaluate_watch_pr_watches(config: &WatchConfig, repo: &str, now_secs: i64) -> Value {
    let watch_cfg =
        pr_watch::PrWatchConfig::new(config.paseo_port, config.paseo_sessions.clone(), repo);
    pr_watch::evaluate_pr_watches(&config.db_path, &watch_cfg, now_secs)
        .await
        .map_or_else(|err| json!({ "error": err }), |summary| json!(summary))
}

async fn read_watch_freshness(db_path: &str, repo: &str, now_secs: i64) -> Result<Value, AppError> {
    match now_secs.checked_mul(1_000) {
        Some(now_ms) if now_ms > 0 => {
            let mut conn = db::open_writer(db_path).await?;
            Ok(tracker::freshness(&mut conn, Some(repo), now_ms, None)
                .await
                .unwrap_or_else(|err| json!({ "error": err.message() })))
        }
        _ => Ok(json!({ "error": "invalid clock" })),
    }
}

async fn evaluate_watch_dropped_work(
    db_path: &str,
    repo: &str,
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Value {
    let sync_mode = legacy_import::legacy_sync_mode_for_db(db_path);
    let reply =
        dropped_work_check(db_path, Some(repo), monitor_json_path, sync_mode, now_secs).await;
    serde_json::from_str::<Value>(reply.json())
        .unwrap_or_else(|_| json!({ "error": "invalid dropped-work response" }))
}

static MONITOR_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

struct MonitorOutputTargets {
    primary: Option<String>,
    shadow: Option<String>,
}

impl MonitorOutputTargets {
    fn paths(&self) -> Vec<&str> {
        let mut out = Vec::new();
        if let Some(p) = self.primary.as_deref() {
            out.push(p);
        }
        if let Some(s) = self.shadow.as_deref()
            && self.primary.as_deref() != Some(s)
        {
            out.push(s);
        }
        out
    }
}

fn resolve_monitor_output_targets(config: &WatchConfig) -> MonitorOutputTargets {
    let explicit = config
        .monitor_output_path
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let write_primary_env =
        std::env::var("COORD_RUST_MONITOR_WRITE_PRIMARY").is_ok_and(|v| v.trim() == "1");
    let primary =
        explicit.or_else(|| write_primary_env.then(|| format!("{}.monitor.json", config.db_path)));
    let shadow = std::env::var("COORD_RUST_MONITOR_OUT")
        .ok()
        .map(|s| s.trim().to_owned())
        .filter(|s| !s.is_empty() && primary.as_deref() != Some(s.as_str()));
    MonitorOutputTargets { primary, shadow }
}

fn write_atomic_private_file(target: &Path, content: &[u8]) -> std::io::Result<()> {
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "invalid monitor output path",
            )
        })?;
    let seq = MONITOR_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    let temp_name = format!(".{file_name}.{pid}.{nanos}.{seq}.tmp");
    let temp_path = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(temp_name),
        _ => PathBuf::from(temp_name),
    };

    let write_result = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o600);
        let mut file = opts.open(&temp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o600))?;
        fs::rename(&temp_path, target)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_result
}

async fn observe_optional_fleet(
    db_path: &str,
    prior_monitor_json: Option<&str>,
    output_targets: &MonitorOutputTargets,
    now_secs: i64,
) -> Option<Value> {
    let config = match FleetObserverConfig::from_env() {
        Ok(cfg) => cfg,
        Err(err) => {
            return Some(json!({
                "ok": false,
                "error": format!("invalid fleet observer config: {err}")
            }));
        }
    };
    if config.observe_hosts.is_empty() && config.ci_hosts.is_empty() {
        return None;
    }
    let reply = match run_observe_fleet(&config, prior_monitor_json, now_secs).await {
        Ok(reply) => reply,
        Err(err) => {
            return Some(json!({
                "ok": false,
                "error": err.message()
            }));
        }
    };
    let parsed: Value = match serde_json::from_str(&reply.json) {
        Ok(parsed) => parsed,
        Err(err) => {
            return Some(json!({
                "ok": false,
                "error": format!("invalid fleet observer output: {err}")
            }));
        }
    };
    let mut written_paths = Vec::new();
    let mut write_errors = Vec::new();
    for out_path in output_targets.paths() {
        match write_atomic_private_file(Path::new(out_path), reply.json.as_bytes()) {
            Ok(()) => written_paths.push(out_path.to_owned()),
            Err(err) => write_errors.push(format!("{out_path}: {err}")),
        }
    }
    let playbooks = parse_observed_playbooks(&parsed);
    let playbooks_saved = if playbooks.is_empty() {
        0
    } else if let Ok(mut conn) = db::open_writer(db_path).await {
        if db::begin_immediate(&mut conn).await.is_ok() {
            match workflow_store::upsert_playbook_runs(&mut conn, &playbooks, now_secs).await {
                Ok(n) if db::commit(&mut conn).await.is_ok() => n,
                _ => {
                    let _ = db::rollback(&mut conn).await;
                    0
                }
            }
        } else {
            0
        }
    } else {
        0
    };
    let failed = parsed["observers"]["failed"].clone();
    let configured = parsed["observers"]["configured"].clone();
    let mut summary = json!({
        "ok": write_errors.is_empty(),
        "configured": configured,
        "failed": failed,
        "playbooks_saved": playbooks_saved,
        "written_paths": written_paths
    });
    if !write_errors.is_empty() {
        summary["write_errors"] = json!(write_errors);
    }
    if parsed.get("placementFailed") == Some(&Value::Bool(true)) {
        summary["placement_failed"] = json!(true);
    }
    Some(summary)
}

/// Run the native Rust monitor loop using injected client, clock, sleeper, and cycle sink.
///
/// # Errors
///
/// Returns an error message if the configuration is invalid or the clock fails.
pub async fn run_watch_loop_with_client<C, Clock, Sleep, Sink>(
    config: &WatchConfig,
    client: &C,
    mut now_clock: Clock,
    mut sleeper: Sleep,
    on_cycle: Sink,
) -> Result<Value, String>
where
    C: GitHubClient,
    Clock: FnMut() -> Result<i64, String>,
    Sleep: FnMut(Duration),
    Sink: FnMut(&Value),
{
    run_watch_loop_inner(
        config,
        client,
        None,
        || now_clock().map_err(AppError::Invalid),
        |duration| {
            sleeper(duration);
            std::future::ready(())
        },
        on_cycle,
    )
    .await
    .map_err(|err| err.message())
}

async fn run_watch_loop_inner<C, Clock, Sleep, SleepFut, Sink>(
    config: &WatchConfig,
    client: &C,
    live_presence: Option<&LivePresenceStore>,
    mut now_clock: Clock,
    mut sleeper: Sleep,
    mut on_cycle: Sink,
) -> Result<Value, AppError>
where
    C: GitHubClient,
    Clock: FnMut() -> Result<i64, AppError>,
    Sleep: FnMut(Duration) -> SleepFut,
    SleepFut: std::future::Future<Output = ()>,
    Sink: FnMut(&Value),
{
    let repo = config.validate()?;
    let target_cycles = match config.mode {
        WatchMode::Once => Some(1),
        WatchMode::Continuous { max_cycles } => max_cycles,
    };
    let interval = Duration::from_secs(config.interval_secs);
    let mut completed = 0_usize;
    let mut last_report = Value::Null;

    loop {
        if let Some(limit) = target_cycles
            && completed >= limit
        {
            break;
        }
        let started = Instant::now();
        let now_secs = now_clock()?;
        completed = completed.saturating_add(1);
        let report =
            run_watch_cycle_inner(config, completed, now_secs, client, live_presence).await?;
        on_cycle(&report);
        last_report = report;

        if let Some(limit) = target_cycles
            && completed >= limit
        {
            break;
        }
        let elapsed = started.elapsed();
        if let Some(remaining) = interval.checked_sub(elapsed)
            && !remaining.is_zero()
        {
            sleeper(remaining).await;
        }
    }

    Ok(json!({
        "repo": repo,
        "cycles_completed": completed,
        "last_cycle": last_report
    }))
}

/// Lightweight SQLite-only staff snapshot refresh cadence during continuous `watch` / `run`.
const STAFF_SNAPSHOT_REFRESH_SECS: u64 = 10;

/// Minimum debounce window coalescing live Paseo presence bursts into at most one write per second.
const STAFF_LIVE_PRESENCE_DEBOUNCE_SECS: u64 = 1;

/// Run the production native Rust monitor (`coord <db> watch`), emitting each cycle JSON via `on_cycle`.
pub async fn watch<Sink>(config: WatchConfig, on_cycle: Sink) -> Reply
where
    Sink: FnMut(&Value),
{
    watch_with_presence(config, None, on_cycle).await
}

/// Run the production native Rust monitor sharing a caller-owned [`LivePresenceStore`], so
/// `coord run` feeds the exact same live Paseo WebSocket presence to both `staff-status.json`
/// and the Owner Board HTTP server (`/api/board`).
pub async fn watch_with_presence<Sink>(
    config: WatchConfig,
    shared_presence: Option<Arc<LivePresenceStore>>,
    on_cycle: Sink,
) -> Reply
where
    Sink: FnMut(&Value),
{
    let client = GhCliClient;
    let snapshot_path = config
        .staff_snapshot_path
        .as_deref()
        .map(str::trim)
        .filter(|p| !p.is_empty());
    let continuous = matches!(config.mode, WatchMode::Continuous { .. });
    let live_presence = match (continuous, shared_presence, snapshot_path) {
        (true, Some(store), _) if config.paseo_port > 0 => Some(store),
        (true, None, Some(_)) if config.paseo_port > 0 => Some(Arc::new(LivePresenceStore::new())),
        _ => None,
    };
    let loop_fut = run_watch_loop_inner(
        &config,
        &client,
        live_presence.as_deref(),
        crate::unix_seconds,
        tokio::time::sleep,
        on_cycle,
    );
    let result = match (continuous, snapshot_path, live_presence.as_ref()) {
        (true, Some(path), Some(store)) => {
            let refresh_fut = run_staff_snapshot_refresh_loop(
                &config.db_path,
                path,
                Duration::from_secs(STAFF_SNAPSHOT_REFRESH_SECS),
                Duration::from_secs(STAFF_LIVE_PRESENCE_DEBOUNCE_SECS),
                Some(Arc::clone(store)),
                crate::unix_seconds,
            );
            let subscriber_fut = run_live_presence_subscriber(config.paseo_port, Arc::clone(store));
            tokio::select! {
                res = loop_fut => res,
                () = refresh_fut => unreachable!("staff snapshot refresh loop never terminates on its own"),
                () = subscriber_fut => unreachable!("live presence subscriber never terminates on its own"),
            }
        }
        (true, Some(path), None) => {
            let refresh_fut = run_staff_snapshot_refresh_loop(
                &config.db_path,
                path,
                Duration::from_secs(STAFF_SNAPSHOT_REFRESH_SECS),
                Duration::from_secs(STAFF_LIVE_PRESENCE_DEBOUNCE_SECS),
                None,
                crate::unix_seconds,
            );
            tokio::select! {
                res = loop_fut => res,
                () = refresh_fut => unreachable!("staff snapshot refresh loop never terminates on its own"),
            }
        }
        (true, None, Some(store)) => {
            let subscriber_fut = run_live_presence_subscriber(config.paseo_port, Arc::clone(store));
            tokio::select! {
                res = loop_fut => res,
                () = subscriber_fut => unreachable!("live presence subscriber never terminates on its own"),
            }
        }
        _ => loop_fut.await,
    };
    match result {
        Ok(summary) => CommandReply::ok(&summary).into(),
        Err(err) => Err(err).into(),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct DbFileStamp {
    db: Option<(u64, SystemTime)>,
    wal: Option<(u64, SystemTime)>,
}

fn stat_len_mtime(path: &str) -> Option<(u64, SystemTime)> {
    let meta = fs::metadata(path).ok()?;
    let modified = meta.modified().ok()?;
    Some((meta.len(), modified))
}

fn read_db_file_stamp(db_path: &str) -> DbFileStamp {
    let wal_path = format!("{db_path}-wal");
    DbFileStamp {
        db: stat_len_mtime(db_path),
        wal: stat_len_mtime(&wal_path),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StaffRefreshOutcome {
    Published,
    Unchanged,
    Failed,
}

/// Polls `SQLite` `PRAGMA data_version`, DB/WAL metadata, and optional in-memory live Paseo
/// presence to republish `staff-status.json` without waiting for a full network watch cycle.
struct StaffSnapshotRefresher {
    db_path: String,
    snapshot_path: String,
    conn: Option<sqlx::SqliteConnection>,
    last_data_version: Option<i64>,
    last_file_stamp: Option<DbFileStamp>,
    last_presence_version: Option<u64>,
}

impl StaffSnapshotRefresher {
    fn new(db_path: &str, snapshot_path: &str, initial_presence_version: Option<u64>) -> Self {
        Self {
            db_path: db_path.to_owned(),
            snapshot_path: snapshot_path.to_owned(),
            conn: None,
            last_data_version: None,
            last_file_stamp: None,
            last_presence_version: initial_presence_version,
        }
    }

    fn presence_dirty(&self, store: &LivePresenceStore) -> bool {
        self.last_presence_version != Some(store.version())
    }

    async fn read_data_version(&mut self) -> Option<i64> {
        if let Some(conn) = self.conn.as_mut() {
            if let Ok(ver) = sqlx::query_scalar::<_, i64>("PRAGMA data_version")
                .fetch_one(&mut *conn)
                .await
            {
                return Some(ver);
            }
            self.conn = None;
        }
        let opts = SqliteConnectOptions::new()
            .filename(&self.db_path)
            .read_only(true)
            .busy_timeout(Duration::from_secs(5));
        let mut conn = sqlx::SqliteConnection::connect_with(&opts).await.ok()?;
        let ver = sqlx::query_scalar::<_, i64>("PRAGMA data_version")
            .fetch_one(&mut conn)
            .await
            .ok()?;
        self.conn = Some(conn);
        Some(ver)
    }

    async fn refresh_if_changed(
        &mut self,
        now_secs: i64,
        presence: Option<&LivePresenceStore>,
    ) -> StaffRefreshOutcome {
        let file_stamp = read_db_file_stamp(&self.db_path);
        if file_stamp.db.is_none() {
            self.conn = None;
            return StaffRefreshOutcome::Unchanged;
        }
        let (presence_ver, presence_snapshot) = match presence {
            Some(store) => {
                let _ = store.expire_stale(now_secs);
                let (ver, snap) = store.snapshot_with_version(now_secs);
                (Some(ver), Some(snap))
            }
            None => (None, None),
        };
        let data_version = self.read_data_version().await;
        let snapshot_missing = !Path::new(&self.snapshot_path).exists();
        let version_changed = data_version.is_some() && self.last_data_version != data_version;
        let file_changed = self.last_file_stamp != Some(file_stamp);
        let presence_changed = presence_ver.is_some() && self.last_presence_version != presence_ver;
        if !snapshot_missing && !version_changed && !file_changed && !presence_changed {
            return StaffRefreshOutcome::Unchanged;
        }
        let reply = super::staff_status_store::publish_staff_snapshot_with_presence(
            &self.db_path,
            &self.snapshot_path,
            now_secs,
            presence_snapshot.as_ref(),
        )
        .await;
        if reply.succeeded() {
            self.last_data_version = self.read_data_version().await.or(data_version);
            self.last_file_stamp = Some(read_db_file_stamp(&self.db_path));
            self.last_presence_version = presence_ver;
            StaffRefreshOutcome::Published
        } else {
            StaffRefreshOutcome::Failed
        }
    }
}

async fn wait_optional_deadline(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending::<()>().await,
    }
}

async fn wait_optional_notified(store: Option<&LivePresenceStore>) {
    match store {
        Some(presence) => presence.notified().await,
        None => std::future::pending::<()>().await,
    }
}

fn next_expiry_deadline(
    store: Option<&LivePresenceStore>,
    now_secs: i64,
) -> Option<tokio::time::Instant> {
    let expiry_at = store?.next_expiry_at()?;
    let wait_secs = u64::try_from(expiry_at.saturating_sub(now_secs).max(0)).unwrap_or(0);
    Some(tokio::time::Instant::now() + Duration::from_secs(wait_secs))
}

async fn run_staff_snapshot_refresh_loop<Clock>(
    db_path: &str,
    snapshot_path: &str,
    interval: Duration,
    debounce: Duration,
    presence: Option<Arc<LivePresenceStore>>,
    now_clock: Clock,
) where
    Clock: FnMut() -> Result<i64, AppError>,
{
    run_staff_snapshot_refresh_loop_with_hook(
        db_path,
        snapshot_path,
        interval,
        debounce,
        presence,
        now_clock,
        || {},
    )
    .await;
}

async fn run_staff_snapshot_refresh_loop_with_hook<Clock, Hook>(
    db_path: &str,
    snapshot_path: &str,
    interval: Duration,
    debounce: Duration,
    presence: Option<Arc<LivePresenceStore>>,
    mut now_clock: Clock,
    mut on_published: Hook,
) where
    Clock: FnMut() -> Result<i64, AppError>,
    Hook: FnMut(),
{
    let initial_presence_ver = presence.as_deref().map(LivePresenceStore::version);
    let mut refresher = StaffSnapshotRefresher::new(db_path, snapshot_path, initial_presence_ver);
    let mut ticker = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
    ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut debounce_deadline: Option<tokio::time::Instant> = None;
    let mut last_publish_at: Option<tokio::time::Instant> = None;

    loop {
        if debounce_deadline.is_none()
            && presence
                .as_deref()
                .is_some_and(|store| refresher.presence_dirty(store))
        {
            let now = tokio::time::Instant::now();
            debounce_deadline =
                Some(last_publish_at.map_or(now + debounce, |t| (t + debounce).max(now)));
        }

        let expiry_deadline = if debounce_deadline.is_none() {
            now_clock()
                .ok()
                .and_then(|secs| next_expiry_deadline(presence.as_deref(), secs))
        } else {
            None
        };
        let listen_store = if debounce_deadline.is_none() {
            presence.as_deref()
        } else {
            None
        };

        tokio::select! {
            _ = ticker.tick() => {
                if let Ok(now_secs) = now_clock()
                    && refresher.refresh_if_changed(now_secs, presence.as_deref()).await
                        == StaffRefreshOutcome::Published
                {
                    on_published();
                    last_publish_at = Some(tokio::time::Instant::now());
                    debounce_deadline = None;
                }
            }
            () = wait_optional_deadline(debounce_deadline) => {
                debounce_deadline = None;
                if let Ok(now_secs) = now_clock()
                    && refresher.refresh_if_changed(now_secs, presence.as_deref()).await
                        == StaffRefreshOutcome::Published
                {
                    on_published();
                    last_publish_at = Some(tokio::time::Instant::now());
                }
            }
            () = wait_optional_deadline(expiry_deadline) => {
                if let (Some(store), Ok(now_secs)) = (presence.as_deref(), now_clock()) {
                    let _ = store.expire_stale(now_secs);
                    if refresher.presence_dirty(store) {
                        let now = tokio::time::Instant::now();
                        debounce_deadline = Some(last_publish_at.map_or(now, |t| (t + debounce).max(now)));
                    }
                }
            }
            () = wait_optional_notified(listen_store) => {
                if let Some(store) = presence.as_deref() {
                    if let Ok(now_secs) = now_clock() {
                        let _ = store.expire_stale(now_secs);
                    }
                    if refresher.presence_dirty(store) {
                        debounce_deadline = Some(tokio::time::Instant::now() + debounce);
                    }
                }
            }
        }
    }
}

fn evaluate_optional_ci_health(db_path: &str, path: &str, now_secs: i64) -> Value {
    match checks_cli::load_monitor_and_ci_health(Some(db_path), Some(path), now_secs) {
        Ok((_, health)) => health,
        Err(err) => json!({
            "liveness": "stopped",
            "error": format!("cannot read monitor snapshot: {}", err.message())
        }),
    }
}

async fn evaluate_watch_ledger(
    db_path: &str,
    repo: &str,
    waiting_tsv_path: Option<&str>,
    now_secs: i64,
) -> (Option<Value>, Option<Value>, Vec<Value>) {
    let effective_waiting_tsv = (!super::legacy_import::sqlite_only_mode())
        .then_some(waiting_tsv_path)
        .flatten();
    let ledger_import = import_optional_ledgers(db_path, effective_waiting_tsv).await;
    let rows = load_sqlite_ledger_rows(db_path).await;
    if rows.is_empty() && effective_waiting_tsv.is_none() {
        return (ledger_import, None, Vec::new());
    }
    let closed_prs = load_closed_pr_numbers(db_path, repo).await;
    let (summary, findings) = evaluate_sqlite_ledger_checks(&rows, &closed_prs, now_secs);
    (ledger_import, Some(summary), findings)
}

async fn load_sqlite_ledger_rows(db_path: &str) -> Vec<coord_domain::LedgerRow> {
    let Ok(mut conn) = db::open_reader(db_path).await else {
        return Vec::new();
    };
    workflow_cli::load_ledger_rows_from_sqlite(&mut conn)
        .await
        .unwrap_or_default()
}

async fn load_closed_pr_numbers(db_path: &str, project: &str) -> BTreeSet<u64> {
    let Ok(mut conn) = db::open_reader(db_path).await else {
        return BTreeSet::new();
    };
    let Ok(rows) = sqlx::query_scalar::<_, i64>(
        "SELECT n FROM tracker_prs WHERE project = ? AND lower(state) IN ('merged', 'closed')",
    )
    .bind(project)
    .fetch_all(&mut conn)
    .await
    else {
        return BTreeSet::new();
    };
    rows.into_iter()
        .filter_map(|n| u64::try_from(n).ok().filter(|&v| v > 0))
        .collect()
}

async fn import_optional_ledgers(db_path: &str, waiting_tsv_path: Option<&str>) -> Option<Value> {
    if super::legacy_import::sqlite_only_mode() {
        return None;
    }
    let primary_path = waiting_tsv_path.map(str::trim).filter(|p| !p.is_empty())?;
    let primary_reply =
        ledger_bus::import_waiting_tsv_incremental(db_path, primary_path, "waiting.tsv").await;
    let primary_val = serde_json::from_str::<Value>(primary_reply.json())
        .unwrap_or_else(|_| json!({ "error": "invalid ledger import response" }));
    let mut total_inserted = primary_val["inserted"].as_u64().unwrap_or(0);
    let mut all_unchanged =
        primary_reply.succeeded() && primary_val["skipped_unchanged"].as_bool().unwrap_or(false);

    let sibling = Path::new(primary_path)
        .parent()
        .map(|dir| dir.join("accounting").join("waiting.tsv"))
        .filter(|p| p.is_file());
    let accounting_val = if let Some(sibling_path) = sibling {
        let sibling_str = sibling_path.to_string_lossy();
        let reply = ledger_bus::import_waiting_tsv_incremental(
            db_path,
            &sibling_str,
            "accounting/waiting.tsv",
        )
        .await;
        let parsed = serde_json::from_str::<Value>(reply.json())
            .unwrap_or_else(|_| json!({ "error": "invalid accounting ledger import response" }));
        total_inserted = total_inserted.saturating_add(parsed["inserted"].as_u64().unwrap_or(0));
        all_unchanged = all_unchanged
            && reply.succeeded()
            && parsed["skipped_unchanged"].as_bool().unwrap_or(false);
        Some(parsed)
    } else {
        None
    };

    let mut summary = json!({
        "waiting_tsv": primary_val,
        "inserted": total_inserted,
        "skipped_unchanged": all_unchanged,
    });
    if let Some(acct) = accounting_val {
        summary["accounting"] = acct;
    }
    Some(summary)
}

fn extract_hash_pr_number(text: &str) -> Option<u64> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if left_ok && bytes[i] == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if end > start
                && right_ok
                && let Ok(num) = text[start..end].parse::<u64>()
                && num > 0
            {
                return Some(num);
            }
            i = end.max(i + 1);
        } else {
            i += 1;
        }
    }
    None
}

fn extract_verdict_pr_number(finding: &Value) -> Option<u64> {
    if let Some(reason) = finding.get("reason").and_then(Value::as_str)
        && let Some(pr) = extract_hash_pr_number(reason)
    {
        return Some(pr);
    }
    let sender = finding
        .get("id")
        .and_then(Value::as_str)
        .and_then(|id| id.split('/').nth(1))?;
    let rest = sender
        .strip_prefix('R')
        .or_else(|| sender.strip_prefix('V'))
        .or_else(|| sender.strip_prefix('r'))
        .or_else(|| sender.strip_prefix('v'))?;
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    rest[..digits_len].parse::<u64>().ok().filter(|&n| n > 0)
}

fn evaluate_sqlite_ledger_checks(
    rows: &[coord_domain::LedgerRow],
    closed_prs: &BTreeSet<u64>,
    now_secs: i64,
) -> (Value, Vec<Value>) {
    match checks_cli::evaluate_ledger_rows_checks(rows, now_secs) {
        Ok(parsed) => {
            let verdict_findings: Vec<Value> = parsed["findings"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| item["category"] == "verdict-format")
                        .filter(|item| {
                            !extract_verdict_pr_number(item)
                                .is_some_and(|n| closed_prs.contains(&n))
                        })
                        .cloned()
                        .collect()
                })
                .unwrap_or_default();
            let summary = json!({
                "parsed_ledger_rows": parsed["parsed_ledger_rows"],
                "total_findings": parsed["count"],
                "verdict_format_findings": verdict_findings.len()
            });
            (summary, verdict_findings)
        }
        Err(err) => (
            json!({ "error": format!("cannot evaluate ledger: {}", err.message()) }),
            Vec::new(),
        ),
    }
}

async fn publish_watch_digest(
    db_path: &str,
    monitor_json_path: Option<&str>,
    ci_health: Option<&Value>,
    dropped_work: &Value,
    ledger_findings: &[Value],
    now_secs: i64,
) -> Value {
    let Some(now_ms) = now_secs.checked_mul(1_000).filter(|&ms| ms > 0) else {
        return json!({ "published": false, "error": "invalid clock" });
    };
    match publish_watch_digest_tx(
        db_path,
        monitor_json_path,
        ci_health,
        dropped_work,
        ledger_findings,
        now_ms,
    )
    .await
    {
        Ok(summary) => summary,
        Err(err) => json!({ "published": false, "error": err.message() }),
    }
}

async fn resolve_publish_observed(
    conn: &mut sqlx::SqliteConnection,
    db_path: &str,
    now_ms: i64,
) -> i64 {
    if legacy_import::is_temp_db_path(db_path) {
        return now_ms;
    }
    let existing_observed = digest_store::read_checks_digest(conn)
        .await
        .ok()
        .and_then(|doc| doc.get("observed").and_then(Value::as_i64))
        .unwrap_or(0);
    if existing_observed >= now_ms && existing_observed.saturating_sub(now_ms) < 60_000 {
        existing_observed.saturating_add(1)
    } else {
        now_ms
    }
}

async fn publish_watch_digest_tx(
    db_path: &str,
    monitor_json_path: Option<&str>,
    ci_health: Option<&Value>,
    dropped_work: &Value,
    ledger_findings: &[Value],
    now_ms: i64,
) -> Result<Value, AppError> {
    let legacy_items = match legacy_import::legacy_sync_mode_for_db(db_path) {
        LegacySyncMode::RefreshIfPresent => {
            legacy_import::read_fresh_legacy_briefing_items(db_path, now_ms).await
        }
        LegacySyncMode::CoordSqliteOnly => Vec::new(),
    };
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = async {
        let mut runs = workflow_store::load_active_playbook_runs(&mut conn).await?;
        let live = legacy_import::load_live_fleet_agents(Some(db_path), monitor_json_path);
        workflow_cli::apply_live_pr_owner_yield(&mut conn, &mut runs, &live).await;
        let items = collect_digest_items(
            legacy_items,
            ci_health,
            dropped_work,
            &runs,
            &live,
            ledger_findings,
        );
        let eligible_ids: Vec<String> = items
            .iter()
            .filter_map(|item| item.get("id").and_then(Value::as_str).map(str::to_owned))
            .collect();
        let observed = resolve_publish_observed(&mut conn, db_path, now_ms).await;
        digest_store::publish_digest(
            &mut conn,
            PublishDigestInput {
                target: "main".to_owned(),
                observed,
                version: None,
                items: Some(items),
                tracked_ids: None,
                eligible_ids,
            },
        )
        .await
    }
    .await;
    match res {
        Ok(summary) => {
            db::commit(&mut conn).await?;
            Ok(summary)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

fn failed_playbook_run_id(id: &str) -> Option<&str> {
    let rest = id.strip_prefix("playbook-failed/")?;
    let run_id = rest.split('/').next()?;
    (!run_id.trim().is_empty()).then_some(run_id)
}

fn push_unique_item(
    items: &mut Vec<Value>,
    seen_ids: &mut BTreeSet<String>,
    seen_failed_runs: &mut BTreeSet<String>,
    item: Value,
) {
    if let Some(id) = item.get("id").and_then(Value::as_str)
        && !id.trim().is_empty()
    {
        if let Some(run_id) = failed_playbook_run_id(id)
            && !seen_failed_runs.insert(run_id.to_owned())
        {
            return;
        }
        if seen_ids.insert(id.to_owned()) {
            items.push(item);
        }
    }
}

fn collect_digest_items(
    legacy_items: Vec<Value>,
    ci_health: Option<&Value>,
    dropped_work: &Value,
    playbook_runs: &[PlaybookRunSnapshot],
    live: &LiveFleetAgents,
    ledger_findings: &[Value],
) -> Vec<Value> {
    let mut items = Vec::new();
    let mut seen_ids = BTreeSet::new();
    let mut seen_failed_runs = BTreeSet::new();

    for item in legacy_items {
        push_unique_item(&mut items, &mut seen_ids, &mut seen_failed_runs, item);
    }

    if let Some(checks) = ci_health
        .and_then(|v| v.get("checks"))
        .and_then(Value::as_array)
    {
        for check in checks {
            if let Some(id) = check.get("id").and_then(Value::as_str)
                && (id.starts_with("monitor/") || id.starts_with("host-overcap/"))
            {
                push_unique_item(
                    &mut items,
                    &mut seen_ids,
                    &mut seen_failed_runs,
                    check.clone(),
                );
            }
        }
    }

    let dropped_work_findings = dropped_work.get("findings").and_then(Value::as_array);
    if let Some(findings) = dropped_work_findings {
        for f in findings {
            push_unique_item(
                &mut items,
                &mut seen_ids,
                &mut seen_failed_runs,
                json!({
                    "id": f["id"],
                    "reason": f["reason"],
                    "action": f["action"],
                    "category": f["category"],
                    "severity": f["severity"]
                }),
            );
        }
    }

    let live_reviewer_prs: BTreeSet<u64> = live
        .labels
        .iter()
        .filter_map(|label| workflow_cli::extract_reviewer_pr_from_label(label))
        .collect();
    // When `dropped_work` succeeded, `owner_work_store` already applied precision filtering
    // (72h window, superseding, closed task/PR, live worker) for failed playbooks; only run
    // `check_playbook_runs` for active (`running`/`waiting`) runs so suppressed failures do not leak.
    let runs_for_check: Vec<PlaybookRunSnapshot> = if dropped_work_findings.is_some() {
        playbook_runs
            .iter()
            .filter(|r| matches!(r.status.as_str(), "running" | "waiting"))
            .cloned()
            .collect()
    } else {
        playbook_runs.to_vec()
    };
    for f in check_playbook_runs(&runs_for_check, &live_reviewer_prs) {
        if dropped_work_findings.is_some() && f.category == "playbook-failed" {
            continue;
        }
        push_unique_item(
            &mut items,
            &mut seen_ids,
            &mut seen_failed_runs,
            json!({
                "id": f.id,
                "reason": f.reason,
                "action": f.action,
                "category": f.category,
                "severity": f.severity.as_str()
            }),
        );
    }

    for f in ledger_findings {
        push_unique_item(
            &mut items,
            &mut seen_ids,
            &mut seen_failed_runs,
            json!({
                "id": f["id"],
                "reason": f["reason"],
                "action": f["action"],
                "category": f["category"],
                "severity": f["severity"]
            }),
        );
    }

    items
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collect_digest_items_keeps_legacy_briefings_first_with_full_detail() {
        let legacy_items = vec![
            json!({
                "id": "message/2681",
                "reason": "Check result",
                "action": "Compare outcomes to evidence.",
                "results": [{"digest": "abcd", "reference": "W1526"}],
                "topics": ["bookings"]
            }),
            json!({
                "id": "W1526",
                "reason": "PR ready",
                "action": "Review PR #3010."
            }),
            json!({
                "id": "ci/review",
                "reason": "CI queued",
                "action": "Wait for green."
            }),
        ];
        let ci_health = json!({
            "checks": [
                {"id": "host-overcap/pat-dev2", "reason": "Host overcap", "action": "Drain host."}
            ]
        });
        let dropped_work = json!({
            "findings": [
                {
                    "id": "dropped-owner-work/W1293",
                    "reason": "Dropped owner work",
                    "action": "Assign worker.",
                    "category": "dropped-owner-work",
                    "severity": "high"
                },
                {
                    "id": "W1526",
                    "reason": "duplicate should be ignored",
                    "action": "ignored",
                    "category": "dup",
                    "severity": "low"
                }
            ]
        });
        let ledger_findings = vec![json!({
            "id": "verdict-format/line-1",
            "reason": "Bad verdict",
            "action": "Fix line.",
            "category": "verdict-format",
            "severity": "medium"
        })];

        let items = collect_digest_items(
            legacy_items,
            Some(&ci_health),
            &dropped_work,
            &[],
            &LiveFleetAgents::default(),
            &ledger_findings,
        );
        let ids: Vec<&str> = items
            .iter()
            .filter_map(|v| v.get("id").and_then(Value::as_str))
            .collect();
        assert_eq!(
            ids,
            vec![
                "message/2681",
                "W1526",
                "ci/review",
                "host-overcap/pat-dev2",
                "dropped-owner-work/W1293",
                "verdict-format/line-1"
            ]
        );
        assert_eq!(items[0]["topics"], json!(["bookings"]));
        assert_eq!(items[0]["results"][0]["reference"], "W1526");
        assert_eq!(items[1]["reason"], "PR ready");
    }

    #[test]
    fn write_atomic_private_file_writes_0600_and_leaves_no_temp_files() {
        let dir = tempfile::tempdir().expect("tempdir");
        let target = dir.path().join("coord.sqlite.monitor.json");

        write_atomic_private_file(&target, br#"{"at":100}"#).expect("initial write");
        assert_eq!(fs::read_to_string(&target).expect("read"), r#"{"at":100}"#);
        #[cfg(unix)]
        {
            let mode = fs::metadata(&target).expect("meta").permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }

        write_atomic_private_file(&target, br#"{"at":200}"#).expect("overwrite");
        assert_eq!(fs::read_to_string(&target).expect("read"), r#"{"at":200}"#);
        let entries: Vec<String> = fs::read_dir(dir.path())
            .expect("read_dir")
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["coord.sqlite.monitor.json"]);
    }

    #[test]
    fn parse_paseo_env_populates_port_agents_and_coordinator_pair() {
        let (default_port, none_sessions) = parse_paseo_env_with(|_| None).expect("empty env");
        assert_eq!(default_port, WatchConfig::DEFAULT_PASEO_PORT);
        assert!(none_sessions.is_none());

        let (port, sessions) = parse_paseo_env_with(|key| match key {
            "COORD_PASEO_PORT" => Some("7878".to_owned()),
            "COORD_PASEO_AGENTS" => Some("srv_alpha/agent-1, srv_beta/agent-2,".to_owned()),
            "COORD_COORDINATOR_SERVER" => Some("srv_alpha".to_owned()),
            "COORD_COORDINATOR_FILE" => Some("/tmp/coordinator-id".to_owned()),
            _ => None,
        })
        .expect("valid env");
        assert_eq!(port, 7878);
        let sessions = sessions.expect("configured sessions");
        assert_eq!(sessions.coordinator_server.as_deref(), Some("srv_alpha"));
        assert_eq!(
            sessions.coordinator_file.as_deref(),
            Some(Path::new("/tmp/coordinator-id"))
        );
        assert_eq!(
            sessions.pinned,
            vec![
                "srv_alpha/agent-1".to_owned(),
                "srv_beta/agent-2".to_owned()
            ]
        );

        assert!(
            parse_paseo_env_with(|key| (key == "COORD_PASEO_PORT").then(|| "0".to_owned()))
                .is_err()
        );
        assert!(
            parse_paseo_env_with(|key| (key == "COORD_PASEO_PORT").then(|| "nope".to_owned()))
                .is_err()
        );
        assert!(
            parse_paseo_env_with(|key| {
                (key == "COORD_COORDINATOR_SERVER").then(|| "srv_alpha".to_owned())
            })
            .is_err()
        );
        assert!(
            parse_paseo_env_with(|key| {
                (key == "COORD_PASEO_AGENTS").then(|| "bad-target".to_owned())
            })
            .is_err()
        );
    }

    #[test]
    fn collect_digest_items_dedups_failed_playbook_and_suppresses_check_playbook_failed_leak() {
        let dropped_work = json!({
            "findings": [{
                "id": "playbook-failed/run_befa65/unknown-step",
                "reason": "Playbook WMF5 FAILED at unknown-step (unknown) for W1620 45 min ago",
                "action": "Inspect run_befa65",
                "category": "playbook-failed",
                "severity": "high"
            }]
        });
        let runs = vec![
            PlaybookRunSnapshot {
                run_id: "run_befa65".to_owned(),
                host: "pat-dev-ts".to_owned(),
                playbook: "rsh-pr".to_owned(),
                worker: "WMF5".to_owned(),
                task_id: String::new(),
                pr_number: None,
                status: "failed".to_owned(),
                current_step: String::new(),
                head_sha: String::new(),
                provider: String::new(),
                model: String::new(),
                waiting_question: String::new(),
                failure_class: String::new(),
                evidence_path: "/tmp/run_befa65.json".to_owned(),
            },
            PlaybookRunSnapshot {
                run_id: "run_shipped".to_owned(),
                host: "pat-dev-ts".to_owned(),
                playbook: "rsh-pr".to_owned(),
                worker: "WTRLANG1".to_owned(),
                task_id: "W1501".to_owned(),
                pr_number: Some(3025),
                status: "failed".to_owned(),
                current_step: "ci".to_owned(),
                head_sha: String::new(),
                provider: String::new(),
                model: String::new(),
                waiting_question: String::new(),
                failure_class: "ci".to_owned(),
                evidence_path: "/tmp/run_shipped.json".to_owned(),
            },
            PlaybookRunSnapshot {
                run_id: "run_gate".to_owned(),
                host: "pat-dev-ts".to_owned(),
                playbook: "rsh-pr".to_owned(),
                worker: "WACT1".to_owned(),
                task_id: "W1630".to_owned(),
                pr_number: Some(3090),
                status: "waiting".to_owned(),
                current_step: "owner".to_owned(),
                head_sha: String::new(),
                provider: "codex-m".to_owned(),
                model: "gpt-5".to_owned(),
                waiting_question: "Approve merge?".to_owned(),
                failure_class: String::new(),
                evidence_path: "/tmp/run_gate.json".to_owned(),
            },
        ];

        let items = collect_digest_items(
            Vec::new(),
            None,
            &dropped_work,
            &runs,
            &LiveFleetAgents::default(),
            &[],
        );
        let ids: Vec<&str> = items
            .iter()
            .filter_map(|v| v.get("id").and_then(Value::as_str))
            .collect();
        assert_eq!(
            ids,
            vec![
                "playbook-failed/run_befa65/unknown-step",
                "playbook-gate/run_gate/owner"
            ]
        );
    }

    #[tokio::test]
    async fn staff_snapshot_refresher_detects_sqlite_edits_promptly_and_skips_unchanged() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("coord.sqlite");
        let db_str = db_path.to_str().expect("db utf8");
        let snapshot_path = dir.path().join("staff-status.json");
        let snapshot_str = snapshot_path.to_str().expect("snapshot utf8");
        let now = 1_797_500_000_i64;

        let sync = crate::administer(
            db_str,
            &json!({
                "kind": "sync_workboard",
                "project": "royalsilkholidays/rsh-erp",
                "attempt_at": now * 1_000,
                "completed_at": now * 1_000,
                "tasks": [{
                    "id": "W1501",
                    "title": "Booking email layout",
                    "state": "building",
                    "who": "WMAIL1",
                    "touched": "2026-12-17T08:00:00Z"
                }],
                "prs": []
            })
            .to_string(),
        )
        .await;
        assert!(sync.succeeded(), "{}", sync.json());

        let mut refresher = StaffSnapshotRefresher::new(db_str, snapshot_str, None);
        assert_eq!(
            refresher.refresh_if_changed(now, None).await,
            StaffRefreshOutcome::Published
        );
        assert!(snapshot_path.exists());
        assert_eq!(
            refresher.refresh_if_changed(now + 1, None).await,
            StaffRefreshOutcome::Unchanged
        );

        let updated = super::super::staff_status_store::staff_copy_set(
            db_str,
            "W1501",
            "Cleaner booking emails",
            "Formatting fixes in progress",
            now + 2,
        )
        .await;
        assert!(updated.succeeded(), "{}", updated.json());

        assert_eq!(
            refresher.refresh_if_changed(now + 3, None).await,
            StaffRefreshOutcome::Published
        );
        let raw = fs::read_to_string(&snapshot_path).expect("read snapshot");
        assert!(raw.contains("Cleaner booking emails"), "{raw}");
        assert_eq!(
            refresher.refresh_if_changed(now + 4, None).await,
            StaffRefreshOutcome::Unchanged
        );
    }

    #[tokio::test]
    async fn staff_snapshot_refresh_loop_updates_promptly_and_cancels_cleanly() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("coord.sqlite");
        let db_str = db_path.to_str().expect("db utf8");
        let snapshot_path = dir.path().join("staff-status.json");
        let snapshot_str = snapshot_path.to_str().expect("snapshot utf8");
        let now = 1_797_500_000_i64;

        let sync = crate::administer(
            db_str,
            &json!({
                "kind": "sync_workboard",
                "project": "royalsilkholidays/rsh-erp",
                "attempt_at": now * 1_000,
                "completed_at": now * 1_000,
                "tasks": [{
                    "id": "W1501",
                    "title": "Initial staff title",
                    "state": "building",
                    "who": "WMAIL1",
                    "touched": "2026-12-17T08:00:00Z"
                }],
                "prs": []
            })
            .to_string(),
        )
        .await;
        assert!(sync.succeeded(), "{}", sync.json());

        let refresh_fut = run_staff_snapshot_refresh_loop(
            db_str,
            snapshot_str,
            Duration::from_millis(25),
            Duration::from_millis(25),
            None,
            move || Ok(now + 10),
        );
        let driver = async {
            let mut saw_initial = false;
            for _ in 0..40 {
                if snapshot_path.exists() {
                    saw_initial = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(saw_initial, "initial snapshot must publish quickly");

            let edited = super::super::staff_status_store::staff_copy_set(
                db_str,
                "W1501",
                "Fast refresh title",
                "Published without network sync",
                now + 5,
            )
            .await;
            assert!(edited.succeeded(), "{}", edited.json());

            let mut saw_update = false;
            for _ in 0..40 {
                if let Ok(raw) = fs::read_to_string(&snapshot_path)
                    && raw.contains("Fast refresh title")
                {
                    saw_update = true;
                    break;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            assert!(
                saw_update,
                "staff snapshot loop must pick up SQLite edits promptly"
            );
        };
        tokio::select! {
            () = driver => {}
            () = refresh_fut => unreachable!("refresh loop never exits on its own"),
        }
    }

    #[tokio::test]
    async fn live_presence_debouncer_coalesces_bursts_and_skips_idle_writes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("coord.sqlite");
        let db_str = db_path.to_str().expect("db utf8");
        let snapshot_path = dir.path().join("staff-status.json");
        let snapshot_str = snapshot_path.to_str().expect("snapshot utf8");
        let now = 1_797_500_000_i64;
        let agent_id = "72b1a6d9-70d0-4460-a361-ef6bd98337fe";

        let sync = crate::administer(
            db_str,
            &json!({
                "kind": "sync_workboard",
                "project": "royalsilkholidays/rsh-erp",
                "attempt_at": now * 1_000,
                "completed_at": now * 1_000,
                "tasks": [{
                    "id": "W1501",
                    "title": "Booking email layout",
                    "state": "building",
                    "who": "72b1a6d9",
                    "touched": "2026-12-17T08:00:00Z"
                }],
                "prs": []
            })
            .to_string(),
        )
        .await;
        assert!(sync.succeeded(), "{}", sync.json());
        fs::write(
            format!("{db_str}.monitor.json"),
            json!({
                "at": now,
                "observers": { "workers": [{ "agents": [{ "id": agent_id, "status": "running", "label": "WMAIL1" }] }] }
            })
            .to_string(),
        )
        .expect("write monitor.json");

        let store = Arc::new(LivePresenceStore::new());
        let writes = Arc::new(AtomicU64::new(0));
        let writes_hook = Arc::clone(&writes);
        let refresh_fut = run_staff_snapshot_refresh_loop_with_hook(
            db_str,
            snapshot_str,
            Duration::from_secs(60),
            Duration::from_millis(200),
            Some(Arc::clone(&store)),
            move || Ok(now + 1),
            move || {
                writes_hook.fetch_add(1, Ordering::SeqCst);
            },
        );

        let driver = async {
            // Idle period performs zero writes.
            tokio::time::sleep(Duration::from_millis(120)).await;
            assert_eq!(
                writes.load(Ordering::SeqCst),
                0,
                "idle period must do 0 writes"
            );

            // Burst of 50 alternating tool events in ~50ms must coalesce into exactly 1 write.
            for idx in 0..50_u32 {
                let tool = if idx % 2 == 0 { "edit_file" } else { "Bash" };
                let _ = store.apply_session_frame(
                    "srv_local",
                    "agent_stream",
                    &json!({
                        "agentId": agent_id,
                        "event": {
                            "type": "timeline",
                            "item": { "type": "tool_call", "name": tool, "status": "running" }
                        }
                    }),
                    now + 1,
                );
                if idx % 10 == 0 {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            }
            // Wait past the 200ms debounce window.
            tokio::time::sleep(Duration::from_millis(320)).await;
            assert_eq!(
                writes.load(Ordering::SeqCst),
                1,
                "50-event burst must coalesce into 1 atomic write"
            );

            let raw = fs::read_to_string(&snapshot_path).expect("read debounced snapshot");
            let doc: Value = serde_json::from_str(&raw).expect("valid snapshot json");
            assert_eq!(doc["workers"][0]["live_phase"], "testing");
            assert_eq!(doc["workers"][0]["live_action"], "Running checks");
            assert!(!raw.contains("edit_file"), "raw tool name leaked: {raw}");
            assert!(!raw.contains("Bash"), "raw tool name leaked: {raw}");
            assert!(!raw.contains(agent_id), "raw UUID leaked: {raw}");

            // Further idle time performs zero additional writes.
            tokio::time::sleep(Duration::from_millis(300)).await;
            assert_eq!(
                writes.load(Ordering::SeqCst),
                1,
                "subsequent idle window must perform 0 writes"
            );
        };
        tokio::select! {
            () = driver => {}
            () = refresh_fut => unreachable!("refresh loop never exits on its own"),
        }
    }

    struct StubHandoffRuntime {
        health: std::sync::Mutex<Result<coord_domain::SessionHealth, String>>,
        spawns: std::sync::Mutex<Vec<String>>,
        prompts: std::sync::Mutex<Vec<String>>,
    }

    impl StubHandoffRuntime {
        fn new(health: Result<coord_domain::SessionHealth, String>) -> Self {
            Self {
                health: std::sync::Mutex::new(health),
                spawns: std::sync::Mutex::new(Vec::new()),
                prompts: std::sync::Mutex::new(Vec::new()),
            }
        }
    }

    impl CoordinatorRuntime for StubHandoffRuntime {
        fn spawn_coordinator<'a>(
            &'a self,
            req: &'a super::super::handoff_supervisor::SpawnCoordinatorRequest,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            super::super::handoff_supervisor::SpawnedCoordinator,
                            String,
                        >,
                    > + Send
                    + 'a,
            >,
        > {
            let op = req.operation_id.clone();
            let profile_id = req.profile_id.clone();
            self.spawns.lock().unwrap().push(op.clone());
            Box::pin(async move {
                Ok(super::super::handoff_supervisor::SpawnedCoordinator {
                    session_id: format!("paseo/srv_test/{op}"),
                    runtime_id: op,
                    profile_id,
                })
            })
        }

        fn find_by_operation<'a>(
            &'a self,
            _operation_id: &'a str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = Result<
                            Option<super::super::handoff_supervisor::SpawnedCoordinator>,
                            String,
                        >,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async { Ok(None) })
        }

        fn check_health<'a>(
            &'a self,
            _session_id: &'a str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<Output = Result<coord_domain::SessionHealth, String>>
                    + Send
                    + 'a,
            >,
        > {
            let res = self.health.lock().unwrap().clone();
            Box::pin(async move { res })
        }

        fn send_boot_prompt<'a>(
            &'a self,
            _session_id: &'a str,
            prompt: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>>
        {
            self.prompts.lock().unwrap().push(prompt.to_owned());
            Box::pin(async { Ok(()) })
        }

        fn archive_session<'a>(
            &'a self,
            _session_id: &'a str,
        ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>>
        {
            Box::pin(async { Ok(()) })
        }
    }

    async fn seed_active_term_for_guard(db_str: &str, now: i64) {
        let mut conn = db::open_writer(db_str).await.expect("open db");
        db::begin_immediate(&mut conn).await.expect("begin");
        handoffs::nominate_candidate_on_conn(
            &mut conn,
            "paseo/srv_test/81a6317a",
            0,
            now,
            100_000,
            200_000,
        )
        .await
        .expect("nominate");
        let binding = super::super::Coordinator::bind("paseo/srv_test/81a6317a".to_owned(), 1);
        handoffs::activate_candidate_on_conn(&mut conn, &binding, now)
            .await
            .expect("activate");
        db::commit(&mut conn).await.expect("commit");
    }

    #[tokio::test]
    async fn handoff_supervisor_guard_protects_healthy_active_coordinator_and_runs_on_wakeup() {
        use super::super::handoff_store::{AutoPolicyInput, EnqueueHandoffInput};
        use coord_domain::{HandoffTrigger, SessionHealth};

        let dir = tempfile::tempdir().expect("tempdir");
        let db_path = dir.path().join("coord.sqlite");
        let db_str = db_path.to_str().expect("db utf8");
        let pointer = dir.path().join("coord-id");
        let project = "org/repo";
        let now = 1_797_600_000_i64;
        seed_active_term_for_guard(db_str, now).await;

        let supervisor = HandoffSupervisor::with_project(Some(project));
        let mut notifications = 0_usize;

        let healthy = StubHandoffRuntime::new(Ok(SessionHealth::Idle));
        let r1 = step_handoff_guarded(
            db_str,
            project,
            &supervisor,
            &healthy,
            &pointer,
            now + 90_000,
            &mut || notifications += 1,
        )
        .await;
        assert!(!r1, "healthy coordinator before rotate_at must not rotate");
        assert_eq!(notifications, 0);
        assert!(healthy.spawns.lock().unwrap().is_empty());

        let unreachable = StubHandoffRuntime::new(Err("connection refused".to_owned()));
        let r2 = step_handoff_guarded(
            db_str,
            project,
            &supervisor,
            &unreachable,
            &pointer,
            now + 120_000,
            &mut || notifications += 1,
        )
        .await;
        assert!(!r2, "unreachable runtime must not trigger failover");

        let set_off = handoff_store::set_auto_policy(
            db_str,
            &AutoPolicyInput {
                project: Some(project.to_owned()),
                automatic: false,
                hygiene_interval_secs: None,
            },
            now + 10,
        )
        .await;
        assert!(set_off.succeeded(), "{}", set_off.json());
        let quota_dead =
            StubHandoffRuntime::new(Ok(SessionHealth::QuotaExhausted("429 usage limit".into())));
        let r3 = step_handoff_guarded(
            db_str,
            project,
            &supervisor,
            &quota_dead,
            &pointer,
            now + 20,
            &mut || notifications += 1,
        )
        .await;
        assert!(!r3, "auto_enabled=false must block automatic failover");

        let queued = handoff_store::enqueue_handoff(
            db_str,
            &EnqueueHandoffInput {
                project: Some(project.to_owned()),
                trigger: HandoffTrigger::Owner,
                target_profile: Some("claude-p".to_owned()),
                force: true,
                expected_generation: Some(1),
                from_session: None,
                from_profile: None,
            },
            now + 30,
        )
        .await;
        assert!(queued.succeeded(), "{}", queued.json());

        let r4 = step_handoff_guarded(
            db_str,
            project,
            &supervisor,
            &healthy,
            &pointer,
            now + 31,
            &mut || notifications += 1,
        )
        .await;
        assert!(r4, "explicit queued handoff must advance immediately");
        assert!(
            notifications >= 2,
            "expected >=2 transitions, got {notifications}"
        );
        assert_eq!(healthy.spawns.lock().unwrap().len(), 1);
        assert_eq!(healthy.prompts.lock().unwrap().len(), 1);
    }
}
