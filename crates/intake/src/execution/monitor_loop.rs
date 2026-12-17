use std::fs;
use std::time::{Duration, Instant};

use coord_domain::{
    DEFAULT_OPEN_PR_LIMIT, MAX_WATCH_INTERVAL_SECS, MIN_WATCH_INTERVAL_SECS, validate_github_repo,
};
use serde_json::{Value, json};

use crate::{Reply, db, error::AppError, error::CommandReply};

use super::{
    checks_cli,
    feedback::{LegacySyncMode, dropped_work_check},
    github_transport::{GhCliClient, GitHubClient, sync_github_workboard_inner},
    host_observer::{FleetObserverConfig, parse_observed_playbooks, run_observe_fleet},
    tracker, workflow_store,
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
    /// Optional path to `waiting.tsv` for ledger verdict and SLA checks.
    pub waiting_tsv_path: Option<String>,
    /// Single-shot or continuous supervision mode.
    pub mode: WatchMode,
}

impl WatchConfig {
    /// Create a default 60-second configuration for `db_path` and `repo`.
    pub fn new(db_path: String, repo: String, mode: WatchMode) -> Self {
        Self {
            db_path,
            repo,
            interval_secs: 60,
            open_pr_limit: DEFAULT_OPEN_PR_LIMIT,
            monitor_json_path: None,
            waiting_tsv_path: None,
            mode,
        }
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
        Ok(repo)
    }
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
    run_watch_cycle_inner(config, cycle_index, now_secs, client)
        .await
        .map_err(|err| err.message())
}

async fn run_watch_cycle_inner<C: GitHubClient>(
    config: &WatchConfig,
    cycle_index: usize,
    now_secs: i64,
    client: &C,
) -> Result<Value, AppError> {
    let repo = config.validate()?;
    let started = Instant::now();

    let tick_reply = crate::tick(&config.db_path, now_secs).await;
    let tick_json: Value = serde_json::from_str(tick_reply.json())
        .unwrap_or_else(|_| json!({"error": "invalid tick response"}));

    let github_sync = match sync_github_workboard_inner(
        &config.db_path,
        &repo,
        config.open_pr_limit,
        now_secs,
        client,
    )
    .await
    {
        Ok(summary) => json!({ "ok": true, "summary": summary }),
        Err(err) => json!({ "ok": false, "error": err.message() }),
    };

    let freshness = match now_secs.checked_mul(1_000) {
        Some(now_ms) if now_ms > 0 => {
            let mut conn = db::open_writer(&config.db_path).await?;
            tracker::freshness(&mut conn, Some(&repo), now_ms, None)
                .await
                .unwrap_or_else(|err| json!({ "error": err.message() }))
        }
        _ => json!({ "error": "invalid clock" }),
    };

    let ci_health = config
        .monitor_json_path
        .as_deref()
        .map(|path| evaluate_optional_ci_health(path, now_secs));

    let rust_fleet = observe_optional_fleet(
        &config.db_path,
        config.monitor_json_path.as_deref(),
        now_secs,
    )
    .await;

    let dropped_work = {
        let reply = dropped_work_check(
            &config.db_path,
            Some(&repo),
            config.monitor_json_path.as_deref(),
            LegacySyncMode::CoordSqliteOnly,
            now_secs,
        )
        .await;
        serde_json::from_str::<Value>(reply.json())
            .unwrap_or_else(|_| json!({ "error": "invalid dropped-work response" }))
    };

    let ledger_checks = config
        .waiting_tsv_path
        .as_deref()
        .map(|path| evaluate_optional_ledger_checks(path, now_secs));

    let elapsed_ms = u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
    Ok(json!({
        "cycle": cycle_index,
        "at": now_secs,
        "repo": repo,
        "duration_ms": elapsed_ms,
        "tick": tick_json,
        "github_sync": github_sync,
        "freshness": freshness,
        "ci_health": ci_health,
        "rust_fleet": rust_fleet,
        "dropped_work": dropped_work,
        "ledger_checks": ledger_checks
    }))
}

async fn observe_optional_fleet(
    db_path: &str,
    prior_monitor_json: Option<&str>,
    now_secs: i64,
) -> Option<Value> {
    let config = FleetObserverConfig::from_env().ok()?;
    if config.observe_hosts.is_empty() && config.ci_hosts.is_empty() {
        return None;
    }
    let reply = run_observe_fleet(&config, prior_monitor_json, now_secs)
        .await
        .ok()?;
    let parsed: Value = serde_json::from_str(&reply.json).ok()?;
    if let Ok(out_path) = std::env::var("COORD_RUST_MONITOR_OUT")
        && !out_path.trim().is_empty()
    {
        let tmp_path = format!("{out_path}.tmp");
        if fs::write(&tmp_path, &reply.json).is_ok() {
            let _ = fs::rename(&tmp_path, &out_path);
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
    Some(json!({
        "ok": true,
        "configured": configured,
        "failed": failed,
        "playbooks_saved": playbooks_saved
    }))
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
    sleeper: Sleep,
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
        || now_clock().map_err(AppError::Invalid),
        sleeper,
        on_cycle,
    )
    .await
    .map_err(|err| err.message())
}

async fn run_watch_loop_inner<C, Clock, Sleep, Sink>(
    config: &WatchConfig,
    client: &C,
    mut now_clock: Clock,
    mut sleeper: Sleep,
    mut on_cycle: Sink,
) -> Result<Value, AppError>
where
    C: GitHubClient,
    Clock: FnMut() -> Result<i64, AppError>,
    Sleep: FnMut(Duration),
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
        let report = run_watch_cycle_inner(config, completed, now_secs, client).await?;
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
            sleeper(remaining);
        }
    }

    Ok(json!({
        "repo": repo,
        "cycles_completed": completed,
        "last_cycle": last_report
    }))
}

/// Run the production native Rust monitor (`coord <db> watch`), emitting each cycle JSON via `on_cycle`.
pub async fn watch<Sink>(config: WatchConfig, on_cycle: Sink) -> Reply
where
    Sink: FnMut(&Value),
{
    let client = GhCliClient;
    let result = run_watch_loop_inner(
        &config,
        &client,
        crate::unix_seconds,
        std::thread::sleep,
        on_cycle,
    )
    .await;
    match result {
        Ok(summary) => CommandReply::ok(&summary).into(),
        Err(err) => Err(err).into(),
    }
}

fn evaluate_optional_ci_health(path: &str, now_secs: i64) -> Value {
    match fs::read_to_string(path) {
        Ok(raw) => {
            let reply = checks_cli::ci_health(&raw, now_secs);
            serde_json::from_str(reply.json())
                .unwrap_or_else(|_| json!({"error": "invalid ci-health json"}))
        }
        Err(err) => json!({
            "liveness": "stopped",
            "error": format!("cannot read monitor snapshot: {err}")
        }),
    }
}

fn evaluate_optional_ledger_checks(path: &str, now_secs: i64) -> Value {
    match fs::read_to_string(path) {
        Ok(raw) => {
            let payload = json!({ "waiting_tsv": raw }).to_string();
            let reply = checks_cli::check_rules(&payload, now_secs);
            let parsed: Value = serde_json::from_str(reply.json())
                .unwrap_or_else(|_| json!({"error": "invalid rules json"}));
            let verdict_count = parsed["findings"].as_array().map_or(0, |items| {
                items
                    .iter()
                    .filter(|item| item["category"] == "verdict-format")
                    .count()
            });
            json!({
                "parsed_ledger_rows": parsed["parsed_ledger_rows"],
                "total_findings": parsed["count"],
                "verdict_format_findings": verdict_count
            })
        }
        Err(err) => json!({ "error": format!("cannot read ledger: {err}") }),
    }
}
