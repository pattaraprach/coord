//! Capacity-wait parsing, host eligibility matching, and admit-block checks.

use std::sync::LazyLock;

use regex::Regex;

/// Reason string emitted when a host is blocked only by CI admission pressure.
pub const ADMIT_ONLY_REASON: &str = "CI pressure or unknown";

/// Parsed single capacity clause from a task's `waits` field.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CapacityClause {
    /// Wait naming a specific worker label (`capacity WT1` or `capacity WT1 on HOST`).
    Named {
        /// Worker title label expected on the fleet.
        worker_label: String,
        /// Optional target host or launcher alias.
        target: Option<String>,
    },
    /// General capacity wait without a pre-assigned worker label (`launch capacity: ...`).
    Open {
        /// Optional target host or launcher alias.
        target: Option<String>,
    },
}

/// Freshness and connectivity state of an observed worker host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum HostStatus {
    /// Fresh observation with working Paseo CLI.
    Ok,
    /// Observation expired beyond the 120-second limit.
    Stale,
    /// Host unreachable or output unparseable.
    Unknown,
    /// Host reachable without Paseo CLI (e.g. dedicated CI runner).
    NoCli,
}

/// One workboard task considered for capacity wait evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskWaitInput {
    /// Tracker task identifier (for example `W1385`).
    pub id: String,
    /// Current tracker task state.
    pub state: String,
    /// Raw semicolon-delimited `waits` text.
    pub waits: Option<String>,
    /// Optional lane assignment (`main`, `pp`, `acct`, etc.).
    pub lane: Option<String>,
}

/// Observed worker host state and placement blockers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostObservation {
    /// Observed SSH host alias (for example `pat-dev3-ts`).
    pub host: String,
    /// Optional launcher alias (for example `pat-dev3`).
    pub alias: Option<String>,
    /// Inventory health status.
    pub status: HostStatus,
    /// Worker labels currently observed on the host.
    pub active_labels: Vec<String>,
    /// Placement blocking reasons (empty when eligible for launch).
    pub reasons: Vec<String>,
}

impl HostObservation {
    fn has_placement(&self) -> bool {
        self.alias.is_some()
    }

    fn matches_target(&self, target: Option<&str>) -> bool {
        match target {
            None => true,
            Some(wanted) => self.host == wanted || self.alias.as_deref() == Some(wanted),
        }
    }

    fn admit_only_signal(&self) -> Option<&str> {
        if self.status != HostStatus::Ok || !self.has_placement() || self.reasons.len() != 1 {
            return None;
        }
        let reason = self.reasons[0].as_str();
        if reason == ADMIT_ONLY_REASON
            || reason.starts_with("CI pressure:")
            || reason.starts_with("CI reading stale")
            || reason == "CI readings unavailable"
        {
            Some(reason)
        } else {
            None
        }
    }

    fn is_monitor_stopped(&self) -> bool {
        self.reasons
            .iter()
            .any(|reason| reason.starts_with("Coord monitor stopped"))
    }
}

/// Evaluation state of a task waiting on worker capacity.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CapacityWaitState {
    /// A session with the requested worker label already exists on the fleet.
    CheckExistingWorker,
    /// At least one matching host is currently clear and eligible for launch.
    CapacityAvailable,
    /// No matching host is currently eligible.
    WaitingForCapacity,
}

impl CapacityWaitState {
    /// Wire label matching `scripts/placement.mjs`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CheckExistingWorker => "check existing worker",
            Self::CapacityAvailable => "capacity available",
            Self::WaitingForCapacity => "waiting for capacity",
        }
    }
}

/// Evaluated capacity wait for one tracker task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CapacityWait {
    /// Stable check identifier (`capacity/<task_id>`).
    pub id: String,
    /// Tracker task identifier.
    pub task_id: String,
    /// Named worker label when specified in the clause.
    pub worker_label: Option<String>,
    /// Evaluated wait state.
    pub state: CapacityWaitState,
    /// Optional target host or launcher alias.
    pub target: Option<String>,
    /// Optional task lane.
    pub lane: Option<String>,
    /// Sorted list of eligible open hosts when `state == CapacityAvailable`.
    pub open_hosts: Vec<String>,
}

/// Actionable coordinator check derived from capacity waits and host placement.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlacementCheck {
    /// Stable check identifier (`capacity/<task_id>` or `capacity/<host>`).
    pub id: String,
    /// Safe single-line summary reason for notices.
    pub reason: String,
    /// Guidance for the coordinator.
    pub action: String,
}

/// Parse a task's semicolon-separated `waits` text into a single unambiguous capacity clause.
pub fn parse_capacity_clause(waits: &str) -> Option<CapacityClause> {
    let clauses: Vec<&str> = waits
        .split(';')
        .map(str::trim)
        .filter(|part| starts_capacity_clause(part))
        .collect();
    if clauses.len() != 1 {
        return None;
    }
    let clause = clauses[0];
    if let Some(named) = parse_named_capacity(clause) {
        return Some(named);
    }
    parse_open_capacity(clause)
}

/// Evaluate all capacity waits against the current fleet host observations.
pub fn evaluate_capacity_waits(
    tasks: &[TaskWaitInput],
    hosts: &[HostObservation],
) -> Vec<CapacityWait> {
    let fleet_fresh = !hosts
        .iter()
        .any(|row| matches!(row.status, HostStatus::Stale | HostStatus::Unknown));
    let candidates: Vec<&HostObservation> = hosts
        .iter()
        .filter(|row| row.status == HostStatus::Ok && row.has_placement())
        .collect();
    let mut waits = Vec::new();
    for task in tasks {
        if !matches!(
            task.state.as_str(),
            "waiting" | "waiting-worker" | "building" | "review"
        ) {
            continue;
        }
        let Some(raw) = task.waits.as_deref() else {
            continue;
        };
        let Some(clause) = parse_capacity_clause(raw) else {
            continue;
        };
        let (worker_label, target) = match clause {
            CapacityClause::Named {
                worker_label,
                target,
            } => (Some(worker_label), target),
            CapacityClause::Open { target } => (None, target),
        };
        let found = worker_label.as_deref().is_some_and(|label| {
            candidates
                .iter()
                .any(|row| row.active_labels.iter().any(|active| active == label))
        });
        let mut open_hosts = if fleet_fresh {
            candidates
                .iter()
                .filter(|row| row.matches_target(target.as_deref()) && row.reasons.is_empty())
                .map(|row| row.alias.clone().unwrap_or_else(|| row.host.clone()))
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        open_hosts.sort();
        let state = if found {
            CapacityWaitState::CheckExistingWorker
        } else if !open_hosts.is_empty() {
            CapacityWaitState::CapacityAvailable
        } else {
            CapacityWaitState::WaitingForCapacity
        };
        waits.push(CapacityWait {
            id: format!("capacity/{}", task.id),
            task_id: task.id.clone(),
            worker_label,
            state,
            target,
            lane: task.lane.clone(),
            open_hosts,
        });
    }
    waits
}

/// Convert capacity waits and host observations into actionable coordinator checks.
pub fn placement_checks(waits: &[CapacityWait], hosts: &[HostObservation]) -> Vec<PlacementCheck> {
    let mut checks = Vec::new();
    for wait in waits {
        if wait.state == CapacityWaitState::WaitingForCapacity {
            continue;
        }
        let prefix = wait.worker_label.as_deref().unwrap_or("Launch");
        let reason = format!("{prefix} {}", wait.state.as_str());
        let action = if wait.state == CapacityWaitState::CapacityAvailable
            && !wait.open_hosts.is_empty()
        {
            format!(
                "Open hosts: {}. Check the existing session and current work before using launch-worker. Capacity grants no approval.",
                wait.open_hosts.join(", ")
            )
        } else {
            "Check the existing session and current work before using launch-worker. Capacity grants no approval."
                .to_owned()
        };
        checks.push(PlacementCheck {
            id: wait.id.clone(),
            reason,
            action,
        });
    }
    let waiting: Vec<&CapacityWait> = waits
        .iter()
        .filter(|wait| wait.state == CapacityWaitState::WaitingForCapacity)
        .collect();
    let monitor_stopped = hosts.iter().any(HostObservation::is_monitor_stopped);
    if !waiting.is_empty() && !monitor_stopped {
        for row in hosts {
            let Some(signal) = row.admit_only_signal() else {
                continue;
            };
            if !waiting
                .iter()
                .any(|wait| row.matches_target(wait.target.as_deref()))
            {
                continue;
            }
            let alias = row.alias.as_deref().unwrap_or(&row.host);
            let reason = if signal == ADMIT_ONLY_REASON {
                "Host blocked only by admit".to_owned()
            } else {
                format!("Host blocked only by admit · {signal}")
            };
            checks.push(PlacementCheck {
                id: format!("capacity/{}", row.host),
                reason,
                action: format!(
                    "Check coord-feedback ci {} and admit {alias}. Open worker slots while launches wait. Capacity grants no approval.",
                    row.host
                ),
            });
        }
    }
    checks
}

static CAPACITY_START_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^(?i)(?:(?:launch|host)\s+)?capacity(?:[^A-Za-z0-9_]|$)")
        .expect("valid capacity start regex")
});

static NAMED_CAPACITY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"^capacity ([A-Z][A-Z0-9_-]{1,31}[a-z]?)(?: on ([A-Za-z0-9_.-]+))?$")
        .expect("valid named capacity regex")
});

static OPEN_CAPACITY_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"^(?i)(?:(?:launch|host)\s+)?capacity(?: on ([A-Za-z0-9_.-]+))?(?:\s*:\s*(?s:\S.*))?$",
    )
    .expect("valid open capacity regex")
});

fn starts_capacity_clause(part: &str) -> bool {
    CAPACITY_START_RE.is_match(part)
}

fn parse_named_capacity(clause: &str) -> Option<CapacityClause> {
    let caps = NAMED_CAPACITY_RE.captures(clause)?;
    Some(CapacityClause::Named {
        worker_label: caps[1].to_owned(),
        target: caps.get(2).map(|m| m.as_str().to_owned()),
    })
}

fn parse_open_capacity(clause: &str) -> Option<CapacityClause> {
    let caps = OPEN_CAPACITY_RE.captures(clause)?;
    Some(CapacityClause::Open {
        target: caps.get(1).map(|m| m.as_str().to_owned()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_named_and_open_capacity_clauses_and_rejects_ambiguous_ones() {
        assert_eq!(
            parse_capacity_clause("Pending witness; capacity V7"),
            Some(CapacityClause::Named {
                worker_label: "V7".into(),
                target: None,
            })
        );
        assert_eq!(
            parse_capacity_clause("capacity WT1 on pat-dev3"),
            Some(CapacityClause::Named {
                worker_label: "WT1".into(),
                target: Some("pat-dev3".into()),
            })
        );
        assert_eq!(
            parse_capacity_clause("launch capacity: worker to run SQL gate on #2920"),
            Some(CapacityClause::Open { target: None })
        );
        assert_eq!(
            parse_capacity_clause("Pending #2926; capacity on pat-dev3"),
            Some(CapacityClause::Open {
                target: Some("pat-dev3".into()),
            })
        );
        for invalid in [
            "No capacity V7",
            "capacity V7; capacity V8",
            "pending; capacity V7 if needed",
            "host capacity or main W1482",
            "launch capacity: a; capacity V8",
            "launch capacity:",
        ] {
            assert_eq!(parse_capacity_clause(invalid), None, "input {invalid:?}");
        }
    }

    #[test]
    fn evaluates_open_hosts_and_admit_only_blockers() {
        let mut hosts = vec![
            HostObservation {
                host: "pat-dev-ts".into(),
                alias: Some("pat-dev".into()),
                status: HostStatus::Ok,
                active_labels: vec![],
                reasons: vec!["worker cap".into(), ADMIT_ONLY_REASON.into()],
            },
            HostObservation {
                host: "pat-dev3-ts".into(),
                alias: Some("pat-dev3".into()),
                status: HostStatus::Ok,
                active_labels: vec![],
                reasons: vec![ADMIT_ONLY_REASON.into()],
            },
        ];
        let tasks = vec![TaskWaitInput {
            id: "W1385".into(),
            state: "waiting".into(),
            waits: Some("launch capacity: run SQL gate".into()),
            lane: Some("main".into()),
        }];
        let waits = evaluate_capacity_waits(&tasks, &hosts);
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0].state, CapacityWaitState::WaitingForCapacity);
        let admit_checks = placement_checks(&waits, &hosts);
        assert_eq!(admit_checks.len(), 1);
        assert_eq!(admit_checks[0].id, "capacity/pat-dev3-ts");
        assert_eq!(admit_checks[0].reason, "Host blocked only by admit");

        hosts[1].reasons.clear();
        let open_waits = evaluate_capacity_waits(&tasks, &hosts);
        assert_eq!(open_waits[0].state, CapacityWaitState::CapacityAvailable);
        assert_eq!(open_waits[0].open_hosts, vec!["pat-dev3"]);
        let open_checks = placement_checks(&open_waits, &hosts);
        assert_eq!(open_checks.len(), 1);
        assert_eq!(open_checks[0].id, "capacity/W1385");
        assert_eq!(open_checks[0].reason, "Launch capacity available");
        assert!(open_checks[0].action.contains("Open hosts: pat-dev3."));
    }

    #[test]
    fn surfaces_named_ci_signal_and_suppresses_per_host_admit_when_monitor_stopped() {
        let named_hosts = vec![HostObservation {
            host: "pat-dev3-ts".into(),
            alias: Some("pat-dev3".into()),
            status: HostStatus::Ok,
            active_labels: vec![],
            reasons: vec![
                "CI pressure: defer-heavy (7806 MiB tests, Rsh.Erp.Architecture.Tests 7806 MiB)"
                    .into(),
            ],
        }];
        let tasks = vec![TaskWaitInput {
            id: "W1526".into(),
            state: "waiting".into(),
            waits: Some("launch capacity: WSUP1".into()),
            lane: Some("main".into()),
        }];
        let waits = evaluate_capacity_waits(&tasks, &named_hosts);
        let checks = placement_checks(&waits, &named_hosts);
        assert_eq!(checks.len(), 1);
        assert_eq!(
            checks[0].reason,
            "Host blocked only by admit · CI pressure: defer-heavy (7806 MiB tests, Rsh.Erp.Architecture.Tests 7806 MiB)"
        );

        let stopped_hosts = vec![HostObservation {
            host: "pat-dev3-ts".into(),
            alias: Some("pat-dev3".into()),
            status: HostStatus::Ok,
            active_labels: vec![],
            reasons: vec!["Coord monitor stopped since 03:37 UTC".into()],
        }];
        let stopped_waits = evaluate_capacity_waits(&tasks, &stopped_hosts);
        assert_eq!(placement_checks(&stopped_waits, &stopped_hosts).len(), 0);
    }
}
