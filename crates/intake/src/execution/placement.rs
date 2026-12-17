use coord_domain::{
    CapacityWait, HostObservation, HostStatus, PlacementCheck, TaskWaitInput,
    evaluate_capacity_waits, placement_checks,
};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::{
    Reply,
    error::{AppError, CommandReply},
};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PlacementRequest {
    tasks: Vec<TaskInput>,
    hosts: Vec<HostInput>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct TaskInput {
    id: String,
    state: String,
    #[serde(default)]
    waits: Option<String>,
    #[serde(default)]
    lane: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct HostInput {
    host: String,
    #[serde(default)]
    alias: Option<String>,
    status: String,
    #[serde(default)]
    active_labels: Vec<String>,
    #[serde(default)]
    reasons: Vec<String>,
}

fn parse_status(raw: &str) -> Result<HostStatus, AppError> {
    match raw {
        "ok" => Ok(HostStatus::Ok),
        "stale" => Ok(HostStatus::Stale),
        "unknown" => Ok(HostStatus::Unknown),
        "no-cli" => Ok(HostStatus::NoCli),
        _ => Err(AppError::Invalid(format!("unknown host status: {raw}"))),
    }
}

fn wait_json(wait: &CapacityWait) -> Value {
    let mut row = json!({
        "id": wait.id,
        "title": wait.worker_label,
        "state": wait.state.as_str(),
        "target": wait.target,
        "lane": wait.lane
    });
    if !wait.open_hosts.is_empty() {
        row["hosts"] = json!(wait.open_hosts);
    }
    row
}

fn check_json(check: &PlacementCheck) -> Value {
    json!({
        "id": check.id,
        "reason": check.reason,
        "action": check.action
    })
}

/// Evaluate capacity waits and admit-only host blockers from a typed JSON request.
pub fn placement(input: &str) -> Reply {
    evaluate(input).into()
}

fn evaluate(input: &str) -> Result<CommandReply, AppError> {
    let request: PlacementRequest = serde_json::from_str(input)?;
    let tasks: Vec<TaskWaitInput> = request
        .tasks
        .into_iter()
        .map(|task| TaskWaitInput {
            id: task.id,
            state: task.state,
            waits: task.waits,
            lane: task.lane,
        })
        .collect();
    let hosts: Vec<HostObservation> = request
        .hosts
        .into_iter()
        .map(|host| {
            Ok(HostObservation {
                host: host.host,
                alias: host.alias,
                status: parse_status(&host.status)?,
                active_labels: host.active_labels,
                reasons: host.reasons,
            })
        })
        .collect::<Result<_, AppError>>()?;
    let waits = evaluate_capacity_waits(&tasks, &hosts);
    let checks = placement_checks(&waits, &hosts);
    CommandReply::ok(&json!({
        "waits": waits.iter().map(wait_json).collect::<Vec<_>>(),
        "checks": checks.iter().map(check_json).collect::<Vec<_>>()
    }))
}
