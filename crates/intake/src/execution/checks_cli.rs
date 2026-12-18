use std::collections::{BTreeMap, BTreeSet};

use coord_domain::{
    ActiveCiRun, AdmitBlockSignal, BriefHandoffDecision, CiFlag, CiHistoryEntry, CiHostReading,
    CiHostState, CiKillBaseline, CiRunStatus, CiSliceSample, CiSnapshot, CiSuiteSample,
    CoordinatorFinding, HostPlacementSnapshot, HostStatus, LedgerScope, MonitorLiveness, PostedEta,
    PrSurface, ReadyPrContext, ReleaseApprovalWait, ReviewLaunch, VerifyPassInput,
    WorkerStartObservation, check_brief_handoff_paths, check_host_overcap,
    check_late_owner_approvals, check_ledger_verdicts_scoped, check_ready_sql_budgets,
    check_release_ci_starvation, check_sla_stalls_scoped, check_ui_verify_pass, evaluate_ci_fleet,
    evaluate_unified_admission, format_utc_hhmm, last_main_pass_secs, parse_waiting_tsv,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Reply,
    error::{AppError, CommandReply},
};

use super::legacy_import::{self, MonitorSnapshotLoad};

#[derive(Deserialize)]
struct MonitorOrCiInput {
    #[serde(default)]
    at: Option<i64>,
    #[serde(default)]
    ci: Option<CiBlockInput>,
    #[serde(default)]
    observers: Option<ObserversBlockInput>,
    #[serde(default)]
    hosts: Option<BTreeMap<String, CiHostInput>>,
    #[serde(default)]
    history: Vec<CiHistoryInput>,
}

#[derive(Deserialize)]
struct ObserversBlockInput {
    #[serde(default)]
    workers: Vec<ObserverWorkerInput>,
}

#[derive(Deserialize)]
struct ObserverWorkerInput {
    host: String,
    #[serde(default)]
    at: i64,
    #[serde(default)]
    status: String,
    #[serde(default)]
    agents: Vec<ObserverAgentInput>,
    #[serde(default)]
    placement: Option<ObserverPlacementInput>,
}

#[derive(Deserialize)]
struct ObserverAgentInput {
    #[serde(default)]
    status: String,
}

#[derive(Deserialize)]
struct ObserverPlacementInput {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    reasons: Vec<String>,
    #[serde(default)]
    active: Option<u64>,
    #[serde(default)]
    cap: Option<u64>,
    #[serde(default)]
    heavy: Option<u64>,
    #[serde(default)]
    slots: Option<u64>,
    #[serde(default)]
    swap_pct: Option<u64>,
}

#[derive(Deserialize)]
struct CiBlockInput {
    at: i64,
    hosts: BTreeMap<String, CiHostInput>,
    #[serde(default)]
    history: Vec<CiHistoryInput>,
}

#[derive(Deserialize)]
struct CiHostInput {
    at: i64,
    state: String,
    #[serde(default)]
    flags: Vec<String>,
    #[serde(default)]
    total: Option<u64>,
    #[serde(default)]
    free: Option<u64>,
    #[serde(default)]
    suites: Vec<CiSuiteInput>,
    #[serde(default)]
    slice: Option<CiSliceInput>,
    #[serde(default)]
    baseline: Option<CiBaselineInput>,
    #[serde(default, rename = "killAt")]
    kill_at: Option<i64>,
    #[serde(default, rename = "newKills")]
    new_kills: Option<u64>,
}

#[derive(Deserialize)]
struct CiSuiteInput {
    name: String,
    count: u64,
    anon: u64,
    locations: u64,
}

#[derive(Deserialize)]
struct CiSliceInput {
    epoch: String,
    limit: u64,
    anon: u64,
    kills: u64,
}

#[derive(Deserialize)]
struct CiBaselineInput {
    epoch: String,
    kills: u64,
}

#[derive(Deserialize)]
struct CiHistoryInput {
    at: i64,
    host: String,
    #[serde(default)]
    flags: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct BriefCheckInput {
    picked_host: String,
    brief_text: String,
    host_files: BTreeMap<String, BTreeSet<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RulesCheckInput {
    #[serde(default)]
    waiting_tsv: Option<String>,
    #[serde(default)]
    scope: Option<String>,
    #[serde(default)]
    since_secs: Option<i64>,
    #[serde(default)]
    open_prs: Option<Vec<u64>>,
    #[serde(default)]
    release_runs: Vec<CiRunInput>,
    #[serde(default)]
    pr_runs: Vec<CiRunInput>,
    #[serde(default)]
    posted_etas: Vec<PostedEtaInput>,
    #[serde(default)]
    ready_prs: Vec<ReadyPrInput>,
    #[serde(default)]
    verify_passes: Vec<VerifyPassInputJson>,
    #[serde(default)]
    release_approvals: Vec<ReleaseApprovalInput>,
    #[serde(default)]
    review_launches: Vec<ReviewLaunchInput>,
    #[serde(default)]
    workers: Vec<WorkerStartInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CiRunInput {
    run_id: String,
    name: String,
    #[serde(default)]
    pr_number: Option<u64>,
    #[serde(default)]
    runner_labels: Vec<String>,
    status: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PostedEtaInput {
    id: String,
    quoted_secs: u64,
    empty_queue_secs: u64,
    prior_queue_wait_secs: u64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReadyPrInput {
    pr_number: u64,
    #[serde(default)]
    task_id: Option<String>,
    sender: String,
    ready_text: String,
    #[serde(default)]
    covered_tests: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct VerifyPassInputJson {
    pr_number: u64,
    sender: String,
    surface: String,
    verdict_text: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReleaseApprovalInput {
    task_id: String,
    release_tag: String,
    candidate_built_at_secs: i64,
    approval_requested_at_secs: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ReviewLaunchInput {
    pr_number: u64,
    worker_label: String,
    launched_at_secs: i64,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct WorkerStartInput {
    worker_id: String,
    host: String,
    launched_at_secs: i64,
    #[serde(default)]
    first_tool_call_at_secs: Option<i64>,
}

/// Evaluate live CI health, named admit block signals, and monitor-stopped detection from JSON.
pub fn ci_health(input: &str, now_secs: i64) -> Reply {
    evaluate_ci_health(input, now_secs).into()
}

/// Validate that all `~/handoff/...` references in a brief exist on the picked host.
/// Returns a rejected reply (non-zero CLI exit) with missing paths and source hosts on refusal.
pub fn check_brief(input: &str) -> Reply {
    evaluate_brief(input).into()
}

/// Run deterministic coordinator rules (verdicts, CI starvation, SQL budgets, UI verify,
/// late owner approvals, and response SLAs) over structured JSON + raw `waiting.tsv`.
pub fn check_rules(input: &str, now_secs: i64) -> Reply {
    evaluate_rules(input, now_secs).into()
}

/// Load a monitor snapshot via [`legacy_import::load_monitor_snapshot`] and evaluate CI health.
pub(super) fn load_monitor_and_ci_health(
    db_path: Option<&str>,
    monitor_json_path: Option<&str>,
    now_secs: i64,
) -> Result<(Value, Value), AppError> {
    let doc = match legacy_import::load_monitor_snapshot(db_path, monitor_json_path) {
        MonitorSnapshotLoad::Loaded(val) => val,
        MonitorSnapshotLoad::Absent => {
            return Err(AppError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "monitor snapshot not found",
            )));
        }
        MonitorSnapshotLoad::Corrupt => {
            return Err(AppError::Invalid(
                "monitor snapshot is unreadable or corrupt JSON".into(),
            ));
        }
    };
    let health = ci_health_from_snapshot(&doc, now_secs)?;
    Ok((doc, health))
}

/// Evaluate CI health directly from an already-loaded monitor JSON [`Value`].
pub(super) fn ci_health_from_snapshot(doc: &Value, now_secs: i64) -> Result<Value, AppError> {
    let parsed: MonitorOrCiInput = serde_json::from_value(doc.clone())?;
    evaluate_ci_health_parsed(parsed, now_secs)
}

/// Evaluate active-scope ledger verdict and SLA checks directly over `SQLite` `LedgerRow`s.
pub(super) fn evaluate_ledger_rows_checks(
    ledger: &[coord_domain::LedgerRow],
    now_secs: i64,
) -> Result<Value, AppError> {
    let (scope_label, scope, effective_since) =
        resolve_ledger_scope(None, None, None, ledger, now_secs)?;
    let mut findings = check_ledger_verdicts_scoped(ledger, &scope);
    findings.extend(check_sla_stalls_scoped(ledger, &[], &[], now_secs, &scope));
    let finding_json: Vec<Value> = findings.iter().map(finding_to_json).collect();
    Ok(json!({
        "scope": scope_label,
        "since_secs": effective_since,
        "parsed_ledger_rows": ledger.len(),
        "count": finding_json.len(),
        "findings": finding_json
    }))
}

fn evaluate_ci_health(input: &str, now_secs: i64) -> Result<CommandReply, AppError> {
    let parsed: MonitorOrCiInput = serde_json::from_str(input)?;
    let response = evaluate_ci_health_parsed(parsed, now_secs)?;
    CommandReply::ok(&response)
}

fn evaluate_ci_health_parsed(parsed: MonitorOrCiInput, now_secs: i64) -> Result<Value, AppError> {
    let (monitor_at, raw_hosts, raw_history) = if let Some(ci) = parsed.ci {
        (ci.at, ci.hosts, ci.history)
    } else if let Some(hosts) = parsed.hosts {
        (parsed.at.unwrap_or(0), hosts, parsed.history)
    } else {
        return Err(AppError::Invalid(
            "expected monitor snapshot with 'ci' or 'hosts' object".to_owned(),
        ));
    };

    let hosts = raw_hosts
        .into_iter()
        .map(|(name, row)| Ok((name, to_host_reading(row)?)))
        .collect::<Result<BTreeMap<_, _>, AppError>>()?;

    let history = raw_history
        .into_iter()
        .map(|entry| CiHistoryEntry {
            at: entry.at,
            host: entry.host,
            flags: entry
                .flags
                .iter()
                .filter_map(|flag| CiFlag::parse_wire(flag))
                .collect(),
        })
        .collect();

    let snapshot = CiSnapshot {
        monitor_at,
        hosts,
        history,
    };
    let assessment = evaluate_ci_fleet(&snapshot, now_secs);
    let unified = parsed
        .observers
        .map(|obs| build_unified_admission(&assessment, obs.workers, now_secs));

    let (liveness, stopped_since, stopped_since_utc) = match assessment.liveness {
        MonitorLiveness::Live => ("live", None, None),
        MonitorLiveness::Stopped { since_secs } => (
            "stopped",
            Some(since_secs),
            Some(format_utc_hhmm(since_secs)),
        ),
        _ => ("unknown", None, None),
    };

    let host_map: BTreeMap<String, Value> = assessment
        .hosts
        .into_iter()
        .map(|(name, row)| {
            let flags: Vec<&str> = row.flags.iter().map(|f| f.as_str()).collect();
            let block_signal = row.block_signal.as_ref().map(AdmitBlockSignal::describe);
            (
                name,
                json!({
                    "state": row.state.as_str(),
                    "flags": flags,
                    "block_signal": block_signal
                }),
            )
        })
        .collect();

    let mut checks: Vec<Value> = assessment
        .checks
        .into_iter()
        .map(|c| {
            json!({
                "id": c.id,
                "reason": c.reason,
                "action": c.action
            })
        })
        .collect();

    let mut response = json!({
        "liveness": liveness,
        "stopped_since": stopped_since,
        "stopped_since_utc": stopped_since_utc,
        "admissible_hosts": assessment.admissible_hosts,
        "hosts": host_map,
        "checks": checks
    });
    if let Some((admissible_aliases, unified_hosts, overcap_checks)) = unified {
        for c in overcap_checks {
            checks.push(json!({
                "id": c.id,
                "reason": c.reason,
                "action": c.action
            }));
        }
        response["checks"] = json!(checks);
        response["admissible_hosts"] = json!(admissible_aliases);
        response["unified_admissible"] = json!(admissible_aliases);
        response["unified_hosts"] = json!(unified_hosts);
    }
    Ok(response)
}

fn build_unified_admission(
    assessment: &coord_domain::CiFleetAssessment,
    workers: Vec<ObserverWorkerInput>,
    now_secs: i64,
) -> (
    Vec<String>,
    BTreeMap<String, Value>,
    Vec<coord_domain::PlacementCheck>,
) {
    let snapshots: Vec<HostPlacementSnapshot> = workers
        .into_iter()
        .map(|w| {
            let status = match w.status.as_str() {
                "ok" => HostStatus::Ok,
                "stale" => HostStatus::Stale,
                "no-cli" => HostStatus::NoCli,
                _ => HostStatus::Unknown,
            };
            let idle_count =
                u64::try_from(w.agents.iter().filter(|a| a.status == "idle").count()).unwrap_or(0);
            let (alias, reasons, active, cap, heavy, slots, swap_pct) = match w.placement {
                Some(p) => (
                    p.name, p.reasons, p.active, p.cap, p.heavy, p.slots, p.swap_pct,
                ),
                None => (None, Vec::new(), None, None, None, None, None),
            };
            HostPlacementSnapshot {
                host: w.host,
                alias,
                at: w.at,
                status,
                reasons,
                active,
                cap,
                heavy,
                slots,
                idle_count,
                swap_pct,
            }
        })
        .collect();
    let overcap = check_host_overcap(&snapshots);
    let report = evaluate_unified_admission(assessment, &snapshots, now_secs);
    let hosts: BTreeMap<String, Value> = report
        .hosts
        .into_iter()
        .map(|(alias, row)| {
            (
                alias,
                json!({
                    "host": row.host,
                    "eligible": row.blockers.is_empty(),
                    "blockers": row.blockers
                }),
            )
        })
        .collect();
    (report.admissible_aliases, hosts, overcap)
}

fn evaluate_brief(input: &str) -> Result<CommandReply, AppError> {
    let req: BriefCheckInput = serde_json::from_str(input)?;
    match check_brief_handoff_paths(&req.brief_text, &req.picked_host, &req.host_files) {
        BriefHandoffDecision::Allow {
            picked_host,
            checked_paths,
        } => CommandReply::ok(&json!({
            "decision": "allow",
            "picked_host": picked_host,
            "checked_paths": checked_paths
        })),
        BriefHandoffDecision::Refuse {
            picked_host,
            missing,
            invalid_paths,
        } => {
            let missing_json: Vec<Value> = missing
                .into_iter()
                .map(|item| {
                    json!({
                        "path": item.path,
                        "found_on_hosts": item.found_on_hosts
                    })
                })
                .collect();
            CommandReply::rejected(&json!({
                "decision": "refuse",
                "picked_host": picked_host,
                "missing": missing_json,
                "invalid_paths": invalid_paths
            }))
        }
        _ => Err(AppError::Invalid(
            "unsupported brief handoff decision".to_owned(),
        )),
    }
}

fn evaluate_rules(input: &str, now_secs: i64) -> Result<CommandReply, AppError> {
    let req: RulesCheckInput = serde_json::from_str(input)?;
    let ledger = req
        .waiting_tsv
        .as_deref()
        .map(parse_waiting_tsv)
        .unwrap_or_default();

    let release_runs = req
        .release_runs
        .into_iter()
        .map(to_ci_run)
        .collect::<Result<Vec<_>, AppError>>()?;
    let pr_runs = req
        .pr_runs
        .into_iter()
        .map(to_ci_run)
        .collect::<Result<Vec<_>, AppError>>()?;
    let posted_etas: Vec<PostedEta> = req
        .posted_etas
        .into_iter()
        .map(|eta| PostedEta {
            id: eta.id,
            quoted_secs: eta.quoted_secs,
            empty_queue_secs: eta.empty_queue_secs,
            prior_queue_wait_secs: eta.prior_queue_wait_secs,
        })
        .collect();
    let ready_prs: Vec<ReadyPrContext> = req
        .ready_prs
        .into_iter()
        .map(|item| ReadyPrContext {
            pr_number: item.pr_number,
            task_id: item.task_id,
            sender: item.sender,
            ready_text: item.ready_text,
            covered_tests: item.covered_tests,
        })
        .collect();
    let verify_passes = req
        .verify_passes
        .into_iter()
        .map(to_verify_pass)
        .collect::<Result<Vec<_>, AppError>>()?;
    let approvals: Vec<ReleaseApprovalWait> = req
        .release_approvals
        .into_iter()
        .map(|item| ReleaseApprovalWait {
            task_id: item.task_id,
            release_tag: item.release_tag,
            candidate_built_at_secs: item.candidate_built_at_secs,
            approval_requested_at_secs: item.approval_requested_at_secs,
        })
        .collect();
    let launches: Vec<ReviewLaunch> = req
        .review_launches
        .into_iter()
        .map(|item| ReviewLaunch {
            pr_number: item.pr_number,
            worker_label: item.worker_label,
            launched_at_secs: item.launched_at_secs,
        })
        .collect();
    let workers: Vec<WorkerStartObservation> = req
        .workers
        .into_iter()
        .map(|item| WorkerStartObservation {
            worker_id: item.worker_id,
            host: item.host,
            launched_at_secs: item.launched_at_secs,
            first_tool_call_at_secs: item.first_tool_call_at_secs,
        })
        .collect();

    let (scope_label, scope, effective_since) = resolve_ledger_scope(
        req.scope.as_deref(),
        req.since_secs,
        req.open_prs,
        &ledger,
        now_secs,
    )?;

    let mut findings = Vec::new();
    findings.extend(check_ledger_verdicts_scoped(&ledger, &scope));
    findings.extend(check_release_ci_starvation(
        &release_runs,
        &pr_runs,
        &posted_etas,
    ));
    findings.extend(check_ready_sql_budgets(&ready_prs));
    findings.extend(check_ui_verify_pass(&verify_passes));
    findings.extend(check_late_owner_approvals(&approvals));
    findings.extend(check_sla_stalls_scoped(
        &ledger, &launches, &workers, now_secs, &scope,
    ));

    let finding_json: Vec<Value> = findings.iter().map(finding_to_json).collect();
    CommandReply::ok(&json!({
        "scope": scope_label,
        "since_secs": effective_since,
        "parsed_ledger_rows": ledger.len(),
        "count": finding_json.len(),
        "findings": finding_json
    }))
}

fn resolve_ledger_scope(
    raw_scope: Option<&str>,
    since_secs: Option<i64>,
    open_prs: Option<Vec<u64>>,
    ledger: &[coord_domain::LedgerRow],
    now_secs: i64,
) -> Result<(&'static str, LedgerScope, Option<i64>), AppError> {
    match raw_scope {
        None | Some("active") => {
            let effective_since = since_secs
                .or_else(|| last_main_pass_secs(ledger))
                .unwrap_or_else(|| now_secs.saturating_sub(86_400));
            let open_set = open_prs.map(|list| list.into_iter().collect::<BTreeSet<u64>>());
            Ok((
                "active",
                LedgerScope::Active {
                    since_secs: Some(effective_since),
                    open_prs: open_set,
                },
                Some(effective_since),
            ))
        }
        Some("all" | "full") => Ok(("full", LedgerScope::FullHistory, None)),
        Some(other) => Err(AppError::Invalid(format!(
            "unknown check-rules scope: {other} (expected 'active' or 'full')"
        ))),
    }
}

fn to_host_reading(row: CiHostInput) -> Result<CiHostReading, AppError> {
    let state = match row.state.as_str() {
        "clear" => CiHostState::Clear,
        "defer-heavy" => CiHostState::DeferHeavy,
        "unknown" => CiHostState::Unknown,
        other => return Err(AppError::Invalid(format!("unknown CI host state: {other}"))),
    };
    let flags = row
        .flags
        .iter()
        .filter_map(|flag| CiFlag::parse_wire(flag))
        .collect();
    let suites = row
        .suites
        .into_iter()
        .map(|s| CiSuiteSample {
            name: s.name,
            count: s.count,
            anon_mib: s.anon,
            locations: s.locations,
        })
        .collect();
    let slice = row.slice.map(|s| CiSliceSample {
        epoch: s.epoch,
        limit_mib: s.limit,
        anon_mib: s.anon,
        kills: s.kills,
    });
    let baseline = row.baseline.map(|b| CiKillBaseline {
        epoch: b.epoch,
        kills: b.kills,
    });
    Ok(CiHostReading {
        at: row.at,
        state,
        flags,
        total_mib: row.total,
        free_mib: row.free,
        suites,
        slice,
        baseline,
        kill_at: row.kill_at,
        new_kills: row.new_kills,
    })
}

fn to_ci_run(input: CiRunInput) -> Result<ActiveCiRun, AppError> {
    let status = match input.status.as_str() {
        "queued" => CiRunStatus::Queued,
        "in_progress" | "in-progress" | "running" => CiRunStatus::InProgress,
        "completed" => CiRunStatus::Completed,
        other => return Err(AppError::Invalid(format!("unknown CI run status: {other}"))),
    };
    Ok(ActiveCiRun {
        run_id: input.run_id,
        name: input.name,
        pr_number: input.pr_number,
        runner_labels: input.runner_labels,
        status,
    })
}

fn to_verify_pass(input: VerifyPassInputJson) -> Result<VerifyPassInput, AppError> {
    let surface = match input.surface.as_str() {
        "ui" => PrSurface::Ui,
        "non-ui" | "backend" | "docs" => PrSurface::NonUi,
        other => return Err(AppError::Invalid(format!("unknown PR surface: {other}"))),
    };
    Ok(VerifyPassInput {
        pr_number: input.pr_number,
        sender: input.sender,
        surface,
        verdict_text: input.verdict_text,
    })
}

fn finding_to_json(finding: &CoordinatorFinding) -> Value {
    json!({
        "id": finding.id,
        "category": finding.category,
        "severity": finding.severity.as_str(),
        "reason": finding.reason,
        "action": finding.action
    })
}
