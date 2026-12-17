use std::collections::BTreeSet;
use std::fs;
use std::time::{Duration, Instant};

use coord_domain::{
    DEFAULT_OPEN_PR_LIMIT, MAX_WATCH_INTERVAL_SECS, MIN_WATCH_INTERVAL_SECS, PlaybookRunSnapshot,
    check_playbook_runs, validate_github_repo,
};
use serde_json::{Value, json};

use crate::{Reply, db, error::AppError, error::CommandReply};

use super::{
    checks_cli,
    digest_store::{self, PublishDigestInput},
    feedback::{LegacySyncMode, dropped_work_check},
    github_transport::{GhCliClient, GitHubClient, sync_github_workboard_inner},
    host_observer::{FleetObserverConfig, parse_observed_playbooks, run_observe_fleet},
    legacy_import::{self, LiveFleetAgents},
    tracker, workflow_cli, workflow_store,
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

    let dropped_work = evaluate_watch_dropped_work(
        &config.db_path,
        &repo,
        config.monitor_json_path.as_deref(),
        now_secs,
    )
    .await;

    let (ledger_checks, ledger_findings) = match config.waiting_tsv_path.as_deref() {
        Some(path) => {
            let (summary, findings) = evaluate_optional_ledger_checks(path, now_secs);
            (Some(summary), findings)
        }
        None => (None, Vec::new()),
    };

    let digest = publish_watch_digest(
        &config.db_path,
        config.monitor_json_path.as_deref(),
        ci_health.as_ref(),
        &dropped_work,
        &ledger_findings,
        now_secs,
    )
    .await;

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
        "ledger_checks": ledger_checks,
        "digest": digest
    }))
}

async fn evaluate_watch_dropped_work(
    db_path: &str,
    repo: &str,
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Value {
    let sync_mode = if legacy_import::is_temp_db_path(db_path) {
        LegacySyncMode::CoordSqliteOnly
    } else {
        LegacySyncMode::RefreshIfPresent
    };
    let reply =
        dropped_work_check(db_path, Some(repo), monitor_json_path, sync_mode, now_secs).await;
    serde_json::from_str::<Value>(reply.json())
        .unwrap_or_else(|_| json!({ "error": "invalid dropped-work response" }))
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
            sleeper(remaining).await;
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
        tokio::time::sleep,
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

fn evaluate_optional_ledger_checks(path: &str, now_secs: i64) -> (Value, Vec<Value>) {
    match fs::read_to_string(path) {
        Ok(raw) => {
            let payload = json!({ "waiting_tsv": raw }).to_string();
            let reply = checks_cli::check_rules(&payload, now_secs);
            let parsed: Value = serde_json::from_str(reply.json())
                .unwrap_or_else(|_| json!({"error": "invalid rules json"}));
            let verdict_findings: Vec<Value> = parsed["findings"]
                .as_array()
                .map(|items| {
                    items
                        .iter()
                        .filter(|item| item["category"] == "verdict-format")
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
            json!({ "error": format!("cannot read ledger: {err}") }),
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
    let legacy_items = if legacy_import::is_temp_db_path(db_path) {
        Vec::new()
    } else {
        legacy_import::read_fresh_legacy_briefing_items(db_path, now_ms).await
    };
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = async {
        let mut runs = workflow_store::load_active_playbook_runs(&mut conn).await?;
        let live = legacy_import::load_live_fleet_agents(monitor_json_path);
        workflow_cli::apply_live_pr_owner_yield(&mut runs, &live);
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

fn push_unique_item(items: &mut Vec<Value>, seen_ids: &mut BTreeSet<String>, item: Value) {
    if let Some(id) = item.get("id").and_then(Value::as_str)
        && !id.trim().is_empty()
        && seen_ids.insert(id.to_owned())
    {
        items.push(item);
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

    for item in legacy_items {
        push_unique_item(&mut items, &mut seen_ids, item);
    }

    if let Some(checks) = ci_health
        .and_then(|v| v.get("checks"))
        .and_then(Value::as_array)
    {
        for check in checks {
            if let Some(id) = check.get("id").and_then(Value::as_str)
                && (id.starts_with("monitor/") || id.starts_with("host-overcap/"))
            {
                push_unique_item(&mut items, &mut seen_ids, check.clone());
            }
        }
    }

    if let Some(findings) = dropped_work.get("findings").and_then(Value::as_array) {
        for f in findings {
            push_unique_item(
                &mut items,
                &mut seen_ids,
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
    for f in check_playbook_runs(playbook_runs, &live_reviewer_prs) {
        push_unique_item(
            &mut items,
            &mut seen_ids,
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
}
