//! High-ROI coordinator workflow commands eliminating routine LLM token burn:
//! - `send NAME TEXT [--dry-run]` (resolves worker name -> host + full Paseo UUID)
//! - `stack-want HOST WORKER [TASK_ID] [--bug]` / `stack-free HOST WORKER` / `stack-ls [HOST]`
//! - `retry-launches [--dry-run]` (retries `launch-worker` and marks `started` on `PICK`)
//! - `playbooks` (active `rsh-pr` runs + provider-rule & duplicate-reviewer findings)
//! - `enqueue-check` (deterministic 6-gate exact-head evaluation)
//! - `pass-brief` (compact `<2 KB` exception-only Main coordinator briefing, never truncating decision lines)
//! - `triage-ledger` (splits routine auto-ACK vs full-text decision-required ledger lines).

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::{Path, PathBuf},
};

use coord_domain::{
    EnqueueDecision, EnqueueGateInput, GateCheck, LaunchQueueState, LedgerRow, LedgerTriageClass,
    OwnerHoldState, PassBriefRow, PlaybookRunSnapshot, StackPriority, check_playbook_runs,
    classify_ledger_row, format_compact_pass_brief, last_main_pass_secs, parse_waiting_tsv,
    replay_stack_slots_from_ledger,
};
use serde_json::{Value, json};
use sqlx::Row as _;
use tokio::process::Command;

use crate::{
    db,
    error::{AppError, CommandReply},
    paseo::routing::{
        PaseoRoutedTransport, ResolvedCoordinatorTarget, RoutedMessageRequest,
        RoutedMessageTransport, deterministic_message_id, resolve_coordinator_target,
    },
};

use super::{
    checks_cli,
    legacy_import::{self, LiveFleetAgents, MonitorSnapshotLoad},
    owner_work_store,
    workflow_store::{self, LaunchRetrySpec},
};

const MIN_LEDGER_SCHEMA_VERSION: i64 = 18;

/// Resolve coordinator `NAME` (in `SQLite` `coordinators`) or worker `NAME` (label or 6+ char UUID
/// prefix from live `monitor.json`) and deliver a Paseo message natively via `paseo::routing`.
///
/// Refuses to wake an `idle` worker when its host fails unified `admit` (worker cap, heavy slots,
/// CPU busy, RAM < 14, swap >= 50%, or CI pressure) unless `--force` is passed.
pub(super) async fn feedback_send(
    db_path: &str,
    rest: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let transport = PaseoRoutedTransport::from_env();
    feedback_send_with_transport(db_path, rest, monitor_json_path, now_secs, &transport).await
}

async fn feedback_send_with_transport<T: RoutedMessageTransport>(
    db_path: &str,
    rest: &[String],
    monitor_json_path: Option<&str>,
    now_secs: i64,
    transport: &T,
) -> Result<CommandReply, AppError> {
    let mut dry_run = false;
    let mut force = false;
    let mut positional = Vec::new();
    for arg in rest {
        match arg.as_str() {
            "--dry-run" => dry_run = true,
            "--force" => force = true,
            _ => positional.push(arg.as_str()),
        }
    }
    let [name, words @ ..] = positional.as_slice() else {
        return Err(AppError::Invalid(
            "Use send NAME \"message text\" [--dry-run] [--force]".into(),
        ));
    };
    if words.is_empty() {
        return Err(AppError::Invalid("Message text must not be empty".into()));
    }
    let message = words.join(" ");

    if let Ok(Some(coord_target)) = resolve_coordinator_target(db_path, Some(name), None).await {
        let mode = if dry_run {
            SendExecution::DryRun
        } else {
            SendExecution::Live
        };
        return send_to_registered_coordinator(&coord_target, &message, mode, now_secs, transport)
            .await;
    }

    let doc = match legacy_import::load_monitor_snapshot(Some(db_path), monitor_json_path) {
        MonitorSnapshotLoad::Loaded(val) => val,
        MonitorSnapshotLoad::Absent => {
            return Err(AppError::Invalid("monitor snapshot path required".into()));
        }
        MonitorSnapshotLoad::Corrupt => {
            return Err(AppError::Invalid(
                "monitor snapshot is unreadable or corrupt JSON".into(),
            ));
        }
    };
    let matches = resolve_worker_matches(&doc, name);
    if matches.is_empty() {
        return Err(AppError::NotFound(format!(
            "worker not found in monitor snapshot: {name}"
        )));
    }
    if matches.len() > 1 {
        let labels: Vec<String> = matches
            .iter()
            .map(|m| format!("{}@{} ({})", m.label, m.host, &m.id[..8.min(m.id.len())]))
            .collect();
        return Err(AppError::Conflict(format!(
            "ambiguous worker name '{name}': {}",
            labels.join(", ")
        )));
    }
    let target = &matches[0];
    if !coord_domain::is_valid_uuid(&target.id) {
        return Err(AppError::Invalid(format!(
            "invalid worker UUID: {}",
            target.id
        )));
    }
    if !force
        && target.status != "running"
        && target.status != "initializing"
        && let Some(blockers) = check_wake_blockers(&doc, &target.host, now_secs)
    {
        return CommandReply::rejected(&json!({
            "allowed": false,
            "refused_wake": true,
            "host": target.host,
            "id": target.id,
            "label": target.label,
            "status": target.status,
            "blockers": blockers,
            "reason": format!(
                "Refusing to wake idle worker {} on {}: {}. Wait for capacity or pass --force for an emergency stop/cleanup.",
                target.label,
                target.host,
                blockers.join(", ")
            )
        }));
    }
    if dry_run {
        return CommandReply::ok(&json!({
            "dry_run": true,
            "host": target.host,
            "id": target.id,
            "label": target.label,
            "status": target.status,
            "forced": force,
            "message": message
        }));
    }
    send_via_paseo_routing(target, &message, now_secs).await
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum SendExecution {
    DryRun,
    Live,
}

async fn send_to_registered_coordinator<T: RoutedMessageTransport>(
    target: &ResolvedCoordinatorTarget,
    message: &str,
    mode: SendExecution,
    now_secs: i64,
    transport: &T,
) -> Result<CommandReply, AppError> {
    if mode == SendExecution::DryRun {
        return CommandReply::ok(&json!({
            "dry_run": true,
            "coordinator": target.name,
            "server_id": target.server_id,
            "id": target.session_id,
            "label": target.name,
            "message": message
        }));
    }
    let msg_id = deterministic_message_id(
        "coord-send-v1",
        &format!("{}:{}:{now_secs}", target.session_id, message),
    );
    let outcome = transport
        .send(RoutedMessageRequest::queued(target, message, &msg_id))
        .await
        .map_err(|err| {
            AppError::Invalid(format!(
                "paseo send failed for coordinator {} ({}): {err}",
                target.name, target.session_id
            ))
        })?;
    CommandReply::ok(&json!({
        "sent": true,
        "coordinator": target.name,
        "server_id": target.server_id,
        "method": outcome.method,
        "id": target.session_id,
        "label": target.name
    }))
}

async fn send_via_paseo_routing(
    target: &ResolvedWorker,
    message: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let msg_id = deterministic_message_id(
        "coord-send-v1",
        &format!("{}:{}:{now_secs}", target.id, message),
    );
    let outcome = PaseoRoutedTransport::from_env()
        .send_to_worker(
            &target.host,
            &target.id,
            target.server_id.as_deref(),
            message,
            &msg_id,
        )
        .await
        .map_err(|err| {
            AppError::Invalid(format!(
                "paseo send failed on {} for {}: {err}",
                target.host, target.id
            ))
        })?;
    CommandReply::ok(&json!({
        "sent": true,
        "host": target.host,
        "id": target.id,
        "label": target.label,
        "status": target.status,
        "method": outcome.method
    }))
}

fn check_wake_blockers(doc: &Value, ssh_host: &str, now_secs: i64) -> Option<Vec<String>> {
    let Ok(health) = checks_cli::ci_health_from_snapshot(doc, now_secs) else {
        return Some(vec!["capacity status unavailable".to_owned()]);
    };
    if health.get("liveness").and_then(Value::as_str) != Some("live") {
        return Some(vec!["monitor stopped or stale".to_owned()]);
    }
    let Some(unified) = health.get("unified_hosts").and_then(Value::as_object) else {
        return Some(vec!["host placement unavailable".to_owned()]);
    };
    let Some(entry) = unified
        .values()
        .find(|row| row.get("host").and_then(Value::as_str) == Some(ssh_host))
    else {
        return Some(vec![format!("host placement unavailable for {ssh_host}")]);
    };
    if entry.get("eligible").and_then(Value::as_bool) == Some(true) {
        return None;
    }
    let blockers: Vec<String> = entry
        .get("blockers")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    if blockers.is_empty() {
        Some(vec!["host not eligible".to_owned()])
    } else {
        Some(blockers)
    }
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|val| val.trim().to_owned())
        .filter(|val| !val.is_empty())
}

fn home_subpath(parts: &[&str]) -> String {
    let mut path = non_empty_env("HOME").map_or_else(PathBuf::new, PathBuf::from);
    for part in parts {
        path.push(part);
    }
    path.to_string_lossy().into_owned()
}

fn resolve_placement_launcher() -> String {
    non_empty_env("COORD_PLACEMENT").unwrap_or_else(|| {
        if non_empty_env("HOME").is_some() {
            home_subpath(&["bin", "launch-worker"])
        } else {
            "launch-worker".to_owned()
        }
    })
}

struct ResolvedWorker {
    host: String,
    id: String,
    label: String,
    status: String,
    server_id: Option<String>,
}

fn resolve_worker_matches(doc: &Value, query: &str) -> Vec<ResolvedWorker> {
    let wanted = query.trim();
    let wanted_lower = wanted.to_ascii_lowercase();
    let mut out = Vec::new();
    let Some(workers) = doc
        .get("observers")
        .and_then(|o| o.get("workers"))
        .and_then(Value::as_array)
    else {
        return out;
    };
    for host_row in workers {
        let host = host_row.get("host").and_then(Value::as_str).unwrap_or("");
        let host_server_id = host_row
            .get("server_id")
            .or_else(|| host_row.get("serverId"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let Some(agents) = host_row.get("agents").and_then(Value::as_array) else {
            continue;
        };
        for agent in agents {
            let id = agent.get("id").and_then(Value::as_str).unwrap_or("");
            let label = agent.get("label").and_then(Value::as_str).unwrap_or("");
            let status = agent.get("status").and_then(Value::as_str).unwrap_or("");
            let server_id = agent
                .get("server_id")
                .or_else(|| agent.get("serverId"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or(host_server_id)
                .map(str::to_owned);
            let matched = (!label.is_empty() && label.eq_ignore_ascii_case(wanted))
                || (wanted.len() >= 6 && id.to_ascii_lowercase().starts_with(&wanted_lower));
            if matched {
                out.push(ResolvedWorker {
                    host: host.to_owned(),
                    id: id.to_owned(),
                    label: if label.is_empty() {
                        id[..8.min(id.len())].to_owned()
                    } else {
                        label.to_owned()
                    },
                    status: status.to_owned(),
                    server_id,
                });
            }
        }
    }
    out
}

/// Request a dev-stack slot on `HOST` (`stack-want HOST WORKER [TASK_ID] [--bug]`).
pub(super) async fn feedback_stack_want(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let mut priority = StackPriority::Normal;
    let mut positional = Vec::new();
    for arg in rest {
        if arg == "--bug" {
            priority = StackPriority::Bug;
        } else {
            positional.push(arg.as_str());
        }
    }
    if positional.len() < 2 {
        return Err(AppError::Invalid(
            "Use stack-want HOST WORKER [TASK_ID] [--bug]".into(),
        ));
    }
    let host = positional[0];
    let worker = positional[1];
    let task_id = positional.get(2).copied().unwrap_or("");
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res =
        workflow_store::request_stack_slot(&mut conn, host, worker, task_id, priority, now_secs)
            .await;
    finish_tx(&mut conn, res).await
}

/// Release a dev-stack slot on `HOST` (`stack-free HOST WORKER`), auto-granting the next waiter.
pub(super) async fn feedback_stack_free(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let [host, worker] = rest else {
        return Err(AppError::Invalid("Use stack-free HOST WORKER".into()));
    };
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = workflow_store::release_stack_slot(&mut conn, host, worker, now_secs).await;
    finish_tx(&mut conn, res).await
}

/// Load canonical ledger rows from `SQLite` `ledger_entries` ordered oldest first.
pub(super) async fn load_ledger_rows_from_sqlite(
    conn: &mut sqlx::SqliteConnection,
) -> Result<Vec<LedgerRow>, AppError> {
    if db::version(conn).await? < MIN_LEDGER_SCHEMA_VERSION {
        return Ok(Vec::new());
    }
    let rows = sqlx::query(
        "SELECT ts, ts_epoch, from_agent, to_agent, status, text, extra \
         FROM ledger_entries \
         ORDER BY ts_epoch ASC, id ASC",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| {
            let extra = row.get::<String, _>("extra");
            let trimmed_extra = extra.trim();
            let artifact =
                (!trimmed_extra.is_empty() && trimmed_extra != "-").then(|| extra.clone());
            let recipients = row
                .get::<String, _>("to_agent")
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect();
            LedgerRow {
                timestamp: row.get::<String, _>("ts"),
                at_secs: row.get::<i64, _>("ts_epoch"),
                sender: row.get::<String, _>("from_agent"),
                recipients,
                status: row.get::<String, _>("status"),
                text: row.get::<String, _>("text"),
                artifact,
            }
        })
        .collect())
}

async fn load_ledger_rows_for_command(
    db_path: &str,
    explicit_file: Option<&str>,
) -> Result<Vec<LedgerRow>, AppError> {
    if let Some(path) = explicit_file.map(str::trim).filter(|s| !s.is_empty()) {
        let raw = fs::read_to_string(path)?;
        return Ok(parse_waiting_tsv(&raw));
    }
    if !Path::new(db_path).try_exists()? {
        return Ok(Vec::new());
    }
    let mut conn = db::open_reader(db_path).await?;
    load_ledger_rows_from_sqlite(&mut conn).await
}

/// Seed active `held`/`queued` dev-stack slots from `STACK-GRANT`/`STACK-TAKEN`/`STACK-FREE`/`STACK-WANTED` lines.
pub(super) async fn feedback_stack_seed(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let rows = load_ledger_rows_for_command(db_path, rest.first().map(String::as_str)).await?;
    let entries = replay_stack_slots_from_ledger(&rows, now_secs);
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = workflow_store::seed_stack_slots(&mut conn, &entries, now_secs).await;
    finish_tx(&mut conn, res).await
}

/// List active (`held` and `queued`) dev-stack slots per host (`stack-ls [HOST]`).
pub(super) async fn feedback_stack_ls(
    db_path: &str,
    rest: &[String],
) -> Result<CommandReply, AppError> {
    let mut conn = db::open_reader(db_path).await?;
    let slots =
        workflow_store::list_stack_slots_for_host(&mut conn, rest.first().map(String::as_str))
            .await?;
    CommandReply::ok(&json!({ "slots": slots }))
}

/// Save retry spec for a queued launch so Coord can retry `launch-worker` itself.
pub(super) async fn save_retry_spec_if_present(
    conn: &mut sqlx::SqliteConnection,
    worker_label: &str,
    title: Option<String>,
    class_name: String,
    account: String,
    thinking: String,
    preferred_host: String,
) -> Result<(), AppError> {
    let Some(title) = title else {
        return Ok(());
    };
    workflow_store::save_launch_retry_spec(
        conn,
        &LaunchRetrySpec {
            worker_label: worker_label.to_owned(),
            title,
            class_name,
            account,
            thinking,
            preferred_host,
        },
    )
    .await
}

/// Retry all queued launches that have saved retry specs via `launch-worker`, marking `started` on `PICK`.
pub(super) async fn feedback_retry_launches(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let dry_run = rest.iter().any(|arg| arg == "--dry-run");
    let mut conn = db::open_writer(db_path).await?;
    let queue = workflow_store::load_retryable_launches(&mut conn).await?;
    let launcher = resolve_placement_launcher();
    let mut results = Vec::new();
    for item in queue {
        let mut args = vec![
            "--title".to_owned(),
            item.title.clone(),
            "--brief".to_owned(),
            item.brief_path.clone(),
            "--class".to_owned(),
            item.class_name.clone(),
            "--account".to_owned(),
            item.account.clone(),
            "--thinking".to_owned(),
            item.thinking.clone(),
        ];
        if !item.preferred_host.is_empty() {
            args.push("--host".to_owned());
            args.push(item.preferred_host.clone());
        }
        if dry_run {
            args.insert(0, "--show".to_owned());
        }
        let output = Command::new(&launcher)
            .kill_on_drop(true)
            .args(&args)
            .output()
            .await;
        let (picked_host, err_msg) = match output {
            Ok(out) => {
                let stdout = String::from_utf8_lossy(&out.stdout);
                let picked = stdout.lines().find_map(extract_pick_host);
                if picked.is_some() {
                    (picked, String::new())
                } else {
                    let tail = stdout.lines().last().unwrap_or("no eligible host");
                    (None, tail.to_owned())
                }
            }
            Err(err) => (None, format!("launch-worker failed: {err}")),
        };
        if !dry_run {
            db::begin_immediate(&mut conn).await?;
            let update_res = async {
                workflow_store::record_launch_attempt(
                    &mut conn,
                    &item.worker_label,
                    now_secs,
                    &err_msg,
                )
                .await?;
                if let Some(ref host) = picked_host {
                    let _ = owner_work_store::update_pending_launch_state(
                        &mut conn,
                        &item.worker_label,
                        LaunchQueueState::Started,
                        host,
                        now_secs,
                    )
                    .await?;
                }
                Ok::<(), AppError>(())
            }
            .await;
            if let Err(err) = update_res {
                db::rollback(&mut conn).await?;
                return Err(err);
            }
            db::commit(&mut conn).await?;
        }
        results.push(json!({
            "worker": item.worker_label,
            "task_id": item.task_id,
            "picked_host": picked_host,
            "error": err_msg
        }));
    }
    CommandReply::ok(&json!({ "dry_run": dry_run, "attempted": results.len(), "results": results }))
}

fn extract_pick_host(line: &str) -> Option<String> {
    let rest = line.strip_prefix("PICK ")?;
    rest.split_whitespace().next().map(str::to_owned)
}

/// Evaluate all 6 exact-head merge-enqueue gates deterministically from flags (`enqueue-check`).
pub(super) fn feedback_enqueue_check(rest: &[String]) -> Result<CommandReply, AppError> {
    if rest.len() < 2 {
        return Err(AppError::Invalid(
            "Use enqueue-check PR HEAD40 --verdict ok|missing --ci success|failure|none --threads N --ui ok|missing --owner ok|missing [--held]"
                .into(),
        ));
    }
    let pr_number = rest[0]
        .trim_start_matches('#')
        .parse::<u64>()
        .map_err(|_| AppError::Invalid("invalid PR number".into()))?;
    let head_sha = rest[1].clone();
    let mut verdict = GateCheck::Failed;
    let mut ci = String::new();
    let mut threads = 0_u32;
    let mut ui = GateCheck::Satisfied;
    let mut owner = GateCheck::Satisfied;
    let mut hold = OwnerHoldState::Clear;
    let mut i = 2_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--verdict" => verdict = parse_gate_opt(rest, &mut i, "--verdict")?,
            "--ci" => {
                i += 1;
                ci = rest
                    .get(i)
                    .cloned()
                    .ok_or_else(|| AppError::Invalid("missing --ci value".into()))?;
            }
            "--threads" => {
                i += 1;
                threads = rest
                    .get(i)
                    .ok_or_else(|| AppError::Invalid("missing --threads value".into()))?
                    .parse::<u32>()
                    .map_err(|_| AppError::Invalid("invalid --threads integer".into()))?;
            }
            "--ui" => ui = parse_gate_opt(rest, &mut i, "--ui")?,
            "--owner" => owner = parse_gate_opt(rest, &mut i, "--owner")?,
            "--held" => hold = OwnerHoldState::Held,
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown enqueue-check option: {other}"
                )));
            }
        }
        i += 1;
    }
    let decision = coord_domain::evaluate_enqueue_gates(&EnqueueGateInput {
        pr_number,
        head_sha,
        verdict_approved_at_head: verdict,
        ci_conclusion: ci,
        unresolved_threads: threads,
        ui_verify: ui,
        owner_approval: owner,
        owner_hold: hold,
    });
    match decision {
        EnqueueDecision::ReadyToEnqueue {
            pr_number,
            head_sha,
        } => CommandReply::ok(&json!({
            "decision": "enqueue",
            "pr": pr_number,
            "head_sha": head_sha
        })),
        EnqueueDecision::Blocked {
            pr_number,
            failed_gates,
        } => CommandReply::rejected(&json!({
            "decision": "blocked",
            "pr": pr_number,
            "failed_gates": failed_gates
        })),
        _ => Err(AppError::Invalid("unsupported enqueue decision".into())),
    }
}

fn parse_gate_opt(args: &[String], idx: &mut usize, name: &str) -> Result<GateCheck, AppError> {
    *idx += 1;
    let raw = args
        .get(*idx)
        .map(String::as_str)
        .ok_or_else(|| AppError::Invalid(format!("missing value for {name}")))?;
    match raw {
        "ok" | "pass" | "satisfied" | "n/a" => Ok(GateCheck::Satisfied),
        "missing" | "fail" | "failed" => Ok(GateCheck::Failed),
        other => Err(AppError::Invalid(format!("invalid {name} value: {other}"))),
    }
}

/// List active observed `rsh-pr` playbook runs and evaluate provider/duplicate-reviewer/gate rules.
pub(super) async fn feedback_playbooks(
    db_path: &str,
    monitor_json_path: Option<&str>,
) -> Result<CommandReply, AppError> {
    let mut conn = db::open_reader(db_path).await?;
    let mut runs = workflow_store::load_active_playbook_runs(&mut conn).await?;
    let live = legacy_import::load_live_fleet_agents(Some(db_path), monitor_json_path);
    apply_live_pr_owner_yield(&mut conn, &mut runs, &live).await;
    let live_reviewer_prs: BTreeSet<u64> = live
        .labels
        .iter()
        .filter_map(|label| extract_reviewer_pr_from_label(label))
        .collect();
    let findings = check_playbook_runs(&runs, &live_reviewer_prs);
    let runs_json: Vec<Value> = runs
        .iter()
        .map(|r| {
            json!({
                "run_id": r.run_id, "host": r.host, "playbook": r.playbook,
                "worker": r.worker, "pr_number": r.pr_number, "status": r.status,
                "current_step": r.current_step, "head_sha": r.head_sha,
                "provider": r.provider, "model": r.model,
                "waiting_question": r.waiting_question, "failure_class": r.failure_class,
                "evidence_path": r.evidence_path
            })
        })
        .collect();
    let findings_json: Vec<Value> = findings
        .iter()
        .map(|f| {
            json!({
                "id": f.id, "category": f.category, "severity": f.severity.as_str(),
                "reason": f.reason, "action": f.action
            })
        })
        .collect();
    CommandReply::ok(&json!({
        "count": runs_json.len(),
        "runs": runs_json,
        "findings": findings_json
    }))
}

pub(super) fn extract_reviewer_pr_from_label(label: &str) -> Option<u64> {
    let trimmed = label.trim();
    let rest = trimmed
        .strip_prefix('R')
        .or_else(|| trimmed.strip_prefix('V'))
        .or_else(|| trimmed.strip_prefix('r'))
        .or_else(|| trimmed.strip_prefix('v'))?;
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    rest[..digits_len].parse().ok().filter(|&n| n > 0)
}

struct PrOwnerEntry {
    owner_id: String,
    label: String,
}

fn is_hold_token(token: &str) -> bool {
    token.eq_ignore_ascii_case("HOLD")
        || token.eq_ignore_ascii_case("PARK")
        || token.eq_ignore_ascii_case("LINE")
}

fn is_coordinator_actor(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "main" | "pp" | "coord" | "owner" | "monitor"
    )
}

fn extract_agent_hex_in_note(note: &str) -> Option<String> {
    let words: Vec<&str> = note.split_whitespace().collect();
    for pair in words.windows(2) {
        let kw = pair[0].trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        if !(kw.eq_ignore_ascii_case("agent") || kw.eq_ignore_ascii_case("session")) {
            continue;
        }
        let val = pair[1].trim_matches(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-'));
        if let Some(prefix) = val.get(..8)
            && prefix.bytes().all(|b| b.is_ascii_hexdigit())
        {
            return Some(prefix.to_ascii_lowercase());
        }
    }
    None
}

fn extract_label_from_note(note: &str) -> String {
    let words: Vec<&str> = note.split_whitespace().collect();
    for pair in words.windows(2) {
        let kw = pair[0].trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        if kw.eq_ignore_ascii_case("note") {
            let val = pair[1].trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
            if !val.is_empty() && !is_hold_token(val) && !is_coordinator_actor(val) {
                return val.to_owned();
            }
        }
    }
    for word in words {
        let trimmed = word.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let clean = trimmed.trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        if !clean.is_empty()
            && !is_hold_token(clean)
            && !is_coordinator_actor(clean)
            && !clean.eq_ignore_ascii_case("agent")
            && !clean.eq_ignore_ascii_case("session")
            && !clean.eq_ignore_ascii_case("implementer")
            && !clean.eq_ignore_ascii_case("reviewer")
            && !clean.eq_ignore_ascii_case("verifier")
        {
            return clean.to_owned();
        }
    }
    String::new()
}

fn parse_sqlite_pr_owner_row(owner: &str, session_id: &str, note: &str) -> PrOwnerEntry {
    let owner = owner.trim();
    let session_id = session_id.trim();
    let note = note.trim();
    if !session_id.is_empty() {
        let label = if !owner.is_empty()
            && !owner.eq_ignore_ascii_case(session_id)
            && !is_coordinator_actor(owner)
            && !is_hold_token(owner)
        {
            owner.to_owned()
        } else {
            extract_label_from_note(note)
        };
        return PrOwnerEntry {
            owner_id: session_id.to_owned(),
            label,
        };
    }
    if is_hold_token(owner) {
        return PrOwnerEntry {
            owner_id: owner.to_owned(),
            label: String::new(),
        };
    }
    if let Some(hex) = extract_agent_hex_in_note(note) {
        let label = if !owner.is_empty() && !is_coordinator_actor(owner) {
            owner.to_owned()
        } else {
            extract_label_from_note(note)
        };
        return PrOwnerEntry {
            owner_id: hex,
            label,
        };
    }
    PrOwnerEntry {
        owner_id: owner.to_owned(),
        label: extract_label_from_note(note),
    }
}

async fn load_pr_owners_from_sqlite(
    conn: &mut sqlx::SqliteConnection,
) -> BTreeMap<u64, PrOwnerEntry> {
    let mut out = BTreeMap::new();
    if db::version(conn).await.unwrap_or(0) < MIN_LEDGER_SCHEMA_VERSION {
        return out;
    }
    let Ok(rows) = sqlx::query("SELECT pr, owner, session_id, note FROM pr_owners ORDER BY pr ASC")
        .fetch_all(&mut *conn)
        .await
    else {
        return out;
    };
    for row in rows {
        let Some(pr_num) = u64::try_from(row.get::<i64, _>("pr"))
            .ok()
            .filter(|&n| n > 0)
        else {
            continue;
        };
        let owner = row.get::<String, _>("owner");
        let session_id = row.get::<String, _>("session_id");
        let note = row.get::<String, _>("note");
        out.insert(
            pr_num,
            parse_sqlite_pr_owner_row(&owner, &session_id, &note),
        );
    }
    out
}

fn is_active_pr_owner_id(owner_id: &str) -> bool {
    !owner_id.is_empty()
        && !is_hold_token(owner_id)
        && !is_coordinator_actor(owner_id)
        && owner_id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn short_owner_id(owner_id: &str) -> &str {
    owner_id
        .get(..8)
        .filter(|prefix| {
            owner_id.len() > 8
                && prefix.bytes().all(|b| b.is_ascii_hexdigit())
                && owner_id.as_bytes().get(8) == Some(&b'-')
        })
        .unwrap_or(owner_id)
}

fn is_pr_owner_live(entry: &PrOwnerEntry, live: &LiveFleetAgents) -> bool {
    if !is_active_pr_owner_id(&entry.owner_id) {
        return false;
    }
    let id_lower = entry.owner_id.to_ascii_lowercase();
    let id_live = entry.owner_id.len() >= 6
        && live.id_prefixes.iter().any(|pfx| {
            let pfx_lower = pfx.to_ascii_lowercase();
            pfx_lower == id_lower
                || pfx_lower.starts_with(&id_lower)
                || id_lower.starts_with(&pfx_lower)
        });
    if id_live {
        return true;
    }
    let owner_label_live = live
        .labels
        .iter()
        .any(|label| label.eq_ignore_ascii_case(&entry.owner_id));
    if owner_label_live {
        return true;
    }
    !entry.label.is_empty()
        && live
            .labels
            .iter()
            .any(|label| label.eq_ignore_ascii_case(&entry.label))
}

/// Yield any `failed` playbook run whose PR has a live active owner in `SQLite` `pr_owners` + `monitor.json`.
pub(super) async fn apply_live_pr_owner_yield(
    conn: &mut sqlx::SqliteConnection,
    runs: &mut [PlaybookRunSnapshot],
    live: &LiveFleetAgents,
) {
    if !runs
        .iter()
        .any(|run| run.status == "failed" && run.pr_number.is_some())
    {
        return;
    }
    let owners = load_pr_owners_from_sqlite(conn).await;
    if owners.is_empty() {
        return;
    }
    for run in runs {
        if run.status != "failed" {
            continue;
        }
        let Some(pr_num) = run.pr_number else {
            continue;
        };
        let Some(entry) = owners.get(&pr_num) else {
            continue;
        };
        if !is_pr_owner_live(entry, live) {
            continue;
        }
        "running".clone_into(&mut run.status);
        "implement".clone_into(&mut run.current_step);
        run.failure_class.clear();
        let display_id = short_owner_id(&entry.owner_id);
        run.worker = if entry.label.is_empty() || entry.label.eq_ignore_ascii_case(display_id) {
            display_id.to_owned()
        } else {
            format!("{} ({display_id})", entry.label)
        };
    }
}

/// Classify active ledger lines since last `main PASS` into routine auto-ACK vs full-text decisions.
pub(super) async fn feedback_triage_ledger(
    db_path: &str,
    rest: &[String],
) -> Result<CommandReply, AppError> {
    let rows = load_ledger_rows_for_command(db_path, rest.first().map(String::as_str)).await?;
    let cutoff = last_main_pass_secs(&rows).unwrap_or(0);
    let mut main_replied: BTreeMap<&str, i64> = BTreeMap::new();
    for r in &rows {
        if r.sender == "main" {
            for recip in &r.recipients {
                main_replied
                    .entry(recip.as_str())
                    .and_modify(|ts| *ts = (*ts).max(r.at_secs))
                    .or_insert(r.at_secs);
            }
        }
    }
    let mut routine = Vec::new();
    let mut decisions = Vec::new();
    let mut auto_closed_followups = Vec::new();
    for r in rows.iter().filter(|row| row.at_secs >= cutoff) {
        let replied = main_replied
            .get(r.sender.as_str())
            .is_some_and(|&ts| ts >= r.at_secs);
        if replied {
            auto_closed_followups.push(json!({
                "sender": r.sender,
                "status": r.status,
                "at": r.timestamp
            }));
            continue;
        }
        let item = json!({
            "timestamp": r.timestamp,
            "sender": r.sender,
            "status": r.status,
            "text": r.text,
            "artifact": r.artifact
        });
        match classify_ledger_row(r) {
            LedgerTriageClass::RoutineAutoAck => routine.push(item),
            LedgerTriageClass::DecisionRequired => decisions.push(item),
            LedgerTriageClass::Ignore | _ => {}
        }
    }
    CommandReply::ok(&json!({
        "since_secs": cutoff,
        "routine_auto_ack_count": routine.len(),
        "decision_required_count": decisions.len(),
        "auto_closed_followups_count": auto_closed_followups.len(),
        "decisions": decisions,
        "routine_auto_ack": routine
    }))
}

/// Build the compact `<2 KB` Main coordinator exception-only pass briefing (`coord-feedback pass-brief`).
pub(super) async fn feedback_pass_brief(
    db_path: &str,
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let live = legacy_import::load_live_fleet_agents(Some(db_path), monitor_json_path);
    let project = legacy_import::resolve_project(None);
    let mut conn = db::open_reader(db_path).await?;
    let dw = owner_work_store::evaluate_dropped_owner_work(
        &mut conn,
        &project,
        &live.labels,
        &live.id_prefixes,
        now_secs,
    )
    .await?;
    let mut runs = workflow_store::load_active_playbook_runs(&mut conn).await?;
    apply_live_pr_owner_yield(&mut conn, &mut runs, &live).await;
    let raw_slots = workflow_store::list_stack_slots_for_host(&mut conn, None).await?;

    let mut rows = Vec::new();
    for run in &runs {
        let sha8 = if run.head_sha.len() >= 8 {
            run.head_sha[..8].to_owned()
        } else {
            "-".to_owned()
        };
        let decision = if run.waiting_question.is_empty() {
            "no".to_owned()
        } else {
            format!("yes: {}", run.waiting_question)
        };
        rows.push(PassBriefRow {
            task_id: if run.task_id.is_empty() {
                run.run_id.clone()
            } else {
                run.task_id.clone()
            },
            pr_number: run.pr_number,
            sha8,
            gate: run.current_step.clone(),
            who: format!("{} {}", run.worker, run.host),
            delta: run.status.clone(),
            decision,
            evidence: run.evidence_path.clone(),
        });
    }
    for f in dw.findings.iter().take(7) {
        let task_id = f.id.split('/').nth(1).unwrap_or(&f.id).to_owned();
        let trimmed = f
            .reason
            .strip_prefix(&format!("Dropped owner work {task_id} "))
            .unwrap_or(&f.reason);
        rows.push(PassBriefRow {
            task_id,
            pr_number: None,
            sha8: "-".to_owned(),
            gate: f.category.clone(),
            who: "-".to_owned(),
            delta: trimmed.chars().take(78).collect(),
            decision: "yes: staff/oq/close".to_owned(),
            evidence: "-".to_owned(),
        });
    }

    let mut stack_queues: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (host, items) in raw_slots {
        let labels: Vec<String> = items
            .iter()
            .map(|entry| {
                format!(
                    "{}({}/{})",
                    entry["worker"].as_str().unwrap_or("?"),
                    entry["status"].as_str().unwrap_or("?"),
                    entry["priority"].as_str().unwrap_or("?")
                )
            })
            .collect();
        stack_queues.insert(host, labels);
    }

    let (blocking_hosts, overcap_rows) =
        extract_host_alerts(db_path, monitor_json_path, now_secs, dw.queued_launches);
    for row in overcap_rows {
        rows.insert(0, row);
    }
    let text = format_compact_pass_brief(&rows, &[], &stack_queues, &blocking_hosts);
    CommandReply::ok(&json!({
        "bytes": text.len(),
        "active_playbooks": runs.len(),
        "dropped_work_count": dw.findings.len(),
        "queued_launches": dw.queued_launches,
        "brief": text
    }))
}

fn extract_host_alerts(
    db_path: &str,
    monitor_json_path: Option<&str>,
    now_secs: i64,
    queued_launches: usize,
) -> (Vec<String>, Vec<PassBriefRow>) {
    let Ok((_, health)) =
        checks_cli::load_monitor_and_ci_health(Some(db_path), monitor_json_path, now_secs)
    else {
        return (Vec::new(), Vec::new());
    };
    let mut blocking = Vec::new();
    if queued_launches > 0
        && let Some(unified) = health.get("unified_hosts").and_then(Value::as_object)
    {
        for (alias, row) in unified {
            if row.get("eligible").and_then(Value::as_bool) == Some(false)
                && let Some(blockers) = row.get("blockers").and_then(Value::as_array)
            {
                let text: Vec<&str> = blockers.iter().filter_map(Value::as_str).collect();
                if !text.is_empty() {
                    blocking.push(format!("{alias}: {}", text.join(", ")));
                }
            }
        }
    }
    let mut overcap_rows = Vec::new();
    if let Some(checks) = health.get("checks").and_then(Value::as_array) {
        for c in checks {
            let id = c.get("id").and_then(Value::as_str).unwrap_or("");
            if let Some(alias) = id.strip_prefix("host-overcap/") {
                overcap_rows.push(PassBriefRow {
                    task_id: alias.to_owned(),
                    pr_number: None,
                    sha8: "-".to_owned(),
                    gate: "host-overcap".to_owned(),
                    who: alias.to_owned(),
                    delta: c
                        .get("reason")
                        .and_then(Value::as_str)
                        .unwrap_or("overcap")
                        .chars()
                        .take(72)
                        .collect(),
                    decision: "yes: no wakes/archive idle".to_owned(),
                    evidence: "-".to_owned(),
                });
            }
        }
    }
    (blocking, overcap_rows)
}

async fn finish_tx(
    conn: &mut sqlx::SqliteConnection,
    res: Result<Value, AppError>,
) -> Result<CommandReply, AppError> {
    match res {
        Ok(val) => {
            db::commit(conn).await?;
            CommandReply::ok(&val)
        }
        Err(err) => {
            db::rollback(conn).await?;
            Err(err)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::coordinator_registry::{
        CoordinatorRole, RegisterCoordinatorInput, register_coordinator,
    };
    use crate::paseo::routing::RoutedDeliveryOutcome;
    use std::sync::Mutex;
    use tempfile::tempdir;

    struct SentCall {
        name: String,
        session_id: String,
        server_id: Option<String>,
        text: String,
    }

    #[derive(Default)]
    struct FakeRouted {
        sent: Mutex<Vec<SentCall>>,
    }

    impl RoutedMessageTransport for FakeRouted {
        fn send(
            &self,
            request: RoutedMessageRequest<'_>,
        ) -> impl std::future::Future<Output = Result<RoutedDeliveryOutcome, String>> + Send
        {
            self.sent.lock().expect("lock").push(SentCall {
                name: request.target.name.clone(),
                session_id: request.target.session_id.clone(),
                server_id: request.target.server_id.clone(),
                text: request.text.to_owned(),
            });
            let method = if request.target.server_id.is_some() {
                "paseo-remote"
            } else {
                "paseo-local"
            };
            std::future::ready(Ok(RoutedDeliveryOutcome {
                coordinator: request.target.name.clone(),
                delivered: true,
                method: method.to_owned(),
                error: None,
            }))
        }
    }

    #[tokio::test]
    async fn feedback_send_routes_registered_coordinator_via_paseo_routing() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("coord.sqlite").to_str().unwrap().to_owned();
        let pp_uuid = "1e072669-aaaa-4444-bbbb-111111111111";
        let reg = register_coordinator(
            &db,
            &RegisterCoordinatorInput {
                project: None,
                name: "pp".to_owned(),
                role: CoordinatorRole::Secondary,
                host_server_id: Some("srv_remote1".to_owned()),
                session_id: pp_uuid.to_owned(),
            },
            100,
        )
        .await;
        assert!(reg.succeeded(), "{}", reg.json());

        let fake = FakeRouted::default();
        let args = vec![
            "pp".to_owned(),
            "FINDING: (a) 'b' \"c\" $(id) ; | &".to_owned(),
        ];
        let reply = feedback_send_with_transport(&db, &args, None, 200, &fake)
            .await
            .unwrap();
        let doc: Value = serde_json::from_str(&reply.json).unwrap();
        assert_eq!(doc["sent"], true);
        assert_eq!(doc["coordinator"], "pp");
        assert_eq!(doc["method"], "paseo-remote");

        let sent = fake.sent.lock().expect("lock");
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].name, "pp");
        assert_eq!(sent[0].session_id, pp_uuid);
        assert_eq!(sent[0].server_id.as_deref(), Some("srv_remote1"));
        assert_eq!(sent[0].text, "FINDING: (a) 'b' \"c\" $(id) ; | &");
    }
}
