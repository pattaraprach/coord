//! CI host pressure evaluation, named admission block signals, and monitor-liveness checks.

use std::collections::{BTreeMap, BTreeSet};

use crate::{HostStatus, PlacementCheck};

/// Maximum tolerated age in seconds for a worker-host observer reading (2 minutes).
pub const OBSERVER_STALE_LIMIT_SECS: i64 = 120;

/// Maximum tolerated age in seconds for a CI host reading before admission fails closed (3 minutes).
pub const STALE_CI_LIMIT_SECS: i64 = 180;

/// Window in seconds during which a recent cgroup OOM kill keeps a host in `defer-heavy` (30 minutes).
pub const OOM_KILL_WINDOW_SECS: i64 = 1_800;

/// Window in seconds during which historical CI incidents stay visible in CI checks (35 minutes).
pub const RECENT_INCIDENT_WINDOW_SECS: i64 = 35 * 60;

/// Minimum active test memory in MiB that switches a host from `clear` to `defer-heavy`.
pub const DEFER_HEAVY_ACTIVE_MIB: u64 = 4_096;

/// Active test memory threshold in MiB that raises `High total test memory`.
pub const HIGH_TOTAL_TEST_MIB: u64 = 12_288;

/// Single test suite memory threshold in MiB that raises `Heavy test process`.
pub const HEAVY_SUITE_MIB: u64 = 8_192;

/// Overlapping test suite memory threshold in MiB (when `count > 1`) that raises `Heavy test overlap`.
pub const OVERLAP_SUITE_MIB: u64 = 4_096;

/// Minimum free memory floor in MiB before `Low available memory` triggers.
pub const MIN_FREE_FLOOR_MIB: u64 = 2_048;

/// High-level CI admission state of a host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CiHostState {
    /// Fresh sample with no pressure flags and active test memory below 4 GiB.
    Clear,
    /// Fresh sample showing CI or heavy-test pressure; defer new heavy launches.
    DeferHeavy,
    /// Sample missing, unavailable, or stale beyond [`STALE_CI_LIMIT_SECS`]; fail closed.
    Unknown,
}

impl CiHostState {
    /// Wire label matching `scripts/ci-pressure.mjs`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Clear => "clear",
            Self::DeferHeavy => "defer-heavy",
            Self::Unknown => "unknown",
        }
    }
}

/// Typed CI pressure or availability flag emitted by the probe summarizer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum CiFlag {
    /// Cgroup memory reached at least 85% of its configured limit.
    CiMemoryNearLimit,
    /// A cgroup OOM kill was recorded within the last 30 minutes.
    CiOutOfMemoryKill,
    /// Probe failed or returned no parseable sample for the host.
    CiReadingsUnavailable,
    /// Concurrent processes of the same test suite consume at least 4 GiB.
    HeavyTestOverlap,
    /// One test suite process consumes at least 8 GiB.
    HeavyTestProcess,
    /// Combined test processes consume at least 12 GiB.
    HighTotalTestMemory,
    /// Available memory fell below `max(2048 MiB, 10% of total RAM)`.
    LowAvailableMemory,
    /// Last reading is older than [`STALE_CI_LIMIT_SECS`] or in the future.
    StaleCiReading,
    /// Some `/proc` entries could not be read during the probe.
    TestInventoryIncomplete,
}

impl CiFlag {
    /// Wire string matching `scripts/ci-pressure.mjs`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::CiMemoryNearLimit => "CI memory near limit",
            Self::CiOutOfMemoryKill => "CI out-of-memory kill",
            Self::CiReadingsUnavailable => "CI readings unavailable",
            Self::HeavyTestOverlap => "Heavy test overlap",
            Self::HeavyTestProcess => "Heavy test process",
            Self::HighTotalTestMemory => "High total test memory",
            Self::LowAvailableMemory => "Low available memory",
            Self::StaleCiReading => "Stale CI reading",
            Self::TestInventoryIncomplete => "Test inventory incomplete",
        }
    }

    /// Parse a wire flag string from `monitor.json` into a typed [`CiFlag`].
    pub fn parse_wire(raw: &str) -> Option<Self> {
        match raw {
            "CI memory near limit" => Some(Self::CiMemoryNearLimit),
            "CI out-of-memory kill" => Some(Self::CiOutOfMemoryKill),
            "CI readings unavailable" => Some(Self::CiReadingsUnavailable),
            "Heavy test overlap" => Some(Self::HeavyTestOverlap),
            "Heavy test process" => Some(Self::HeavyTestProcess),
            "High total test memory" => Some(Self::HighTotalTestMemory),
            "Low available memory" => Some(Self::LowAvailableMemory),
            "Stale CI reading" => Some(Self::StaleCiReading),
            "Test inventory incomplete" => Some(Self::TestInventoryIncomplete),
            _ => None,
        }
    }

    /// Whether this flag should persist in 35-minute recent-history summaries.
    const fn is_recent_incident_flag(self) -> bool {
        !matches!(
            self,
            Self::CiReadingsUnavailable | Self::TestInventoryIncomplete
        )
    }
}

/// Measured test suite process group from `ci-probe.py`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiSuiteSample {
    /// Test assembly or `testhost` name.
    pub name: String,
    /// Number of running processes for this suite.
    pub count: u64,
    /// Total anonymous RSS memory in MiB.
    pub anon_mib: u64,
    /// Distinct working directories observed for this suite.
    pub locations: u64,
}

/// Measured systemd cgroup slice counters from `ci-probe.py`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiSliceSample {
    /// 16-hex-character boot/slice epoch identifier.
    pub epoch: String,
    /// Configured cgroup memory limit in MiB.
    pub limit_mib: u64,
    /// Current cgroup anonymous memory in MiB.
    pub anon_mib: u64,
    /// Cumulative cgroup OOM kills observed for this epoch.
    pub kills: u64,
}

/// Baseline OOM kill counter retained across samples for the same cgroup epoch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiKillBaseline {
    /// 16-hex-character cgroup epoch identifier.
    pub epoch: String,
    /// Last observed cumulative OOM kill count in this epoch.
    pub kills: u64,
}

/// Raw parsed host probe sample (corresponding to `ciSample` in `scripts/ci-pressure.mjs`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiHostSample {
    /// Total host RAM in MiB.
    pub total_mib: u64,
    /// Available host RAM in MiB.
    pub free_mib: u64,
    /// Count of unreadable `/proc` entries.
    pub unreadable: u64,
    /// Observed test suites consuming memory.
    pub suites: Vec<CiSuiteSample>,
    /// Optional systemd slice readings for dedicated CI hosts.
    pub slice: Option<CiSliceSample>,
}

/// Summarized CI reading stored per host in `monitor.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiHostReading {
    /// Unix epoch seconds when this host was sampled.
    pub at: i64,
    /// Effective CI admission state at sample time.
    pub state: CiHostState,
    /// Sorted, deduplicated flags raised by this sample.
    pub flags: Vec<CiFlag>,
    /// Total host RAM in MiB when probe succeeded.
    pub total_mib: Option<u64>,
    /// Available host RAM in MiB when probe succeeded.
    pub free_mib: Option<u64>,
    /// Observed test suites when probe succeeded.
    pub suites: Vec<CiSuiteSample>,
    /// Observed cgroup slice metrics when configured and available.
    pub slice: Option<CiSliceSample>,
    /// Retained cgroup kill baseline for subsequent diffing.
    pub baseline: Option<CiKillBaseline>,
    /// Timestamp of the last observed cgroup OOM kill, if any.
    pub kill_at: Option<i64>,
    /// Count of new kills detected in this sample, if any.
    pub new_kills: Option<u64>,
}

/// One historical CI flag transition entry recorded by the monitor.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiHistoryEntry {
    /// Unix epoch seconds when the flag transition occurred.
    pub at: i64,
    /// Host alias.
    pub host: String,
    /// Flags raised during this transition.
    pub flags: Vec<CiFlag>,
}

/// Full CI monitor snapshot evaluated at a caller-supplied wall-clock time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiSnapshot {
    /// Unix epoch seconds of the monitor's last completed cycle.
    pub monitor_at: i64,
    /// Latest stored reading per configured CI host.
    pub hosts: BTreeMap<String, CiHostReading>,
    /// Recent historical CI incidents.
    pub history: Vec<CiHistoryEntry>,
}

/// Whether the Coord monitor itself is actively producing fresh readings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum MonitorLiveness {
    /// At least one host has a fresh reading within [`STALE_CI_LIMIT_SECS`].
    Live,
    /// No fresh readings exist (or `monitor_at` is stale by at least [`STALE_CI_LIMIT_SECS`]).
    Stopped {
        /// Last known monitor timestamp in Unix seconds.
        since_secs: i64,
    },
}

/// Exact signal explaining why a host is blocked from CI admission.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AdmitBlockSignal {
    /// The monitor process itself stopped producing readings for > 3 minutes.
    MonitorStopped {
        /// Last known monitor timestamp in Unix seconds.
        since_secs: i64,
    },
    /// This specific host's reading is stale while the monitor is otherwise alive.
    CiReadingStale {
        /// Timestamp of this host's last stored reading in Unix seconds.
        last_good_secs: i64,
    },
    /// The monitor is alive, but this host's probe failed or returned no data.
    CiReadingsUnavailable,
    /// Fresh sample shows CI pressure or heavy tests above the defer threshold.
    CiPressure {
        /// Active pressure flags (may be empty when only `active_test_mib >= 4096`).
        flags: Vec<CiFlag>,
        /// Sum of anonymous RSS across active test suites in MiB.
        active_test_mib: u64,
        /// Largest active test suite `(name, anon_mib)` when present.
        top_suite: Option<(String, u64)>,
    },
}

impl AdmitBlockSignal {
    /// Render a clear, specific human-readable reason naming the exact signal.
    pub fn describe(&self) -> String {
        match self {
            Self::MonitorStopped { since_secs } => {
                format!(
                    "Coord monitor stopped since {}",
                    format_utc_hhmm(*since_secs)
                )
            }
            Self::CiReadingStale { last_good_secs } => {
                format!(
                    "CI reading stale (since {})",
                    format_utc_hhmm(*last_good_secs)
                )
            }
            Self::CiReadingsUnavailable => "CI readings unavailable".to_owned(),
            Self::CiPressure {
                flags,
                active_test_mib,
                top_suite,
            } => format_ci_pressure_signal(flags, *active_test_mib, top_suite.as_ref()),
        }
    }
}

/// Evaluated live admission view for one host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostCiAssessment {
    /// Observed host alias (for example `pat-dev3-ts`).
    pub host: String,
    /// Effective state after staleness enforcement.
    pub state: CiHostState,
    /// Active flags after staleness enforcement.
    pub flags: Vec<CiFlag>,
    /// Exact block signal when `state != CiHostState::Clear`.
    pub block_signal: Option<AdmitBlockSignal>,
}

/// Complete fleet CI health assessment produced by [`evaluate_ci_fleet`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiFleetAssessment {
    /// Whether the monitor itself is live or stopped.
    pub liveness: MonitorLiveness,
    /// Per-host evaluated CI states and exact block signals.
    pub hosts: BTreeMap<String, HostCiAssessment>,
    /// Sorted list of hosts currently clear for CI admission (empty when stopped).
    pub admissible_hosts: Vec<String>,
    /// Coordinator checks: one loud `monitor/stopped` check when stopped, or per-host CI checks.
    pub checks: Vec<PlacementCheck>,
}

/// Summarize one raw host probe sample into a [`CiHostReading`] with exact parity to `ci-pressure.mjs`.
pub fn summarize_ci_sample(
    sample: Option<&CiHostSample>,
    prior: Option<&CiHostReading>,
    at: i64,
) -> CiHostReading {
    let prior_baseline = prior.and_then(|row| row.baseline.clone());
    let prior_kill_at = prior.and_then(|row| row.kill_at);
    let Some(sample) = sample else {
        return CiHostReading {
            at,
            state: CiHostState::Unknown,
            flags: vec![CiFlag::CiReadingsUnavailable],
            total_mib: None,
            free_mib: None,
            suites: Vec::new(),
            slice: None,
            baseline: prior_baseline,
            kill_at: prior_kill_at,
            new_kills: None,
        };
    };

    let mut flags = BTreeSet::new();
    let active_mib: u64 = sample
        .suites
        .iter()
        .fold(0u64, |acc, s| acc.saturating_add(s.anon_mib));

    let low_mem_floor = MIN_FREE_FLOOR_MIB.max(sample.total_mib / 10);
    if sample.free_mib.saturating_mul(10) < sample.total_mib || sample.free_mib < low_mem_floor {
        flags.insert(CiFlag::LowAvailableMemory);
    }
    if let Some(slice) = &sample.slice
        && slice.anon_mib.saturating_mul(100) >= slice.limit_mib.saturating_mul(85)
    {
        flags.insert(CiFlag::CiMemoryNearLimit);
    }
    if sample.unreadable > 0 {
        flags.insert(CiFlag::TestInventoryIncomplete);
    }
    if active_mib >= HIGH_TOTAL_TEST_MIB {
        flags.insert(CiFlag::HighTotalTestMemory);
    }
    for suite in &sample.suites {
        if suite.count > 1 && suite.anon_mib >= OVERLAP_SUITE_MIB {
            flags.insert(CiFlag::HeavyTestOverlap);
        } else if suite.anon_mib >= HEAVY_SUITE_MIB {
            flags.insert(CiFlag::HeavyTestProcess);
        }
    }

    let (new_kills, kill_at, baseline) = match &sample.slice {
        Some(slice) => {
            let delta = prior_baseline
                .as_ref()
                .filter(|base| base.epoch == slice.epoch && slice.kills > base.kills)
                .map(|base| slice.kills.saturating_sub(base.kills));
            let next_kill_at = if delta.is_some() {
                Some(at)
            } else {
                prior_kill_at
            };
            (
                delta,
                next_kill_at,
                Some(CiKillBaseline {
                    epoch: slice.epoch.clone(),
                    kills: slice.kills,
                }),
            )
        }
        None => (None, prior_kill_at, None),
    };

    if let Some(recorded_kill_at) = kill_at
        && recorded_kill_at <= at
        && at.saturating_sub(recorded_kill_at) < OOM_KILL_WINDOW_SECS
    {
        flags.insert(CiFlag::CiOutOfMemoryKill);
    }

    let flag_list: Vec<CiFlag> = flags.into_iter().collect();
    let state = if !flag_list.is_empty() || active_mib >= DEFER_HEAVY_ACTIVE_MIB {
        CiHostState::DeferHeavy
    } else {
        CiHostState::Clear
    };

    CiHostReading {
        at,
        state,
        flags: flag_list,
        total_mib: Some(sample.total_mib),
        free_mib: Some(sample.free_mib),
        suites: sample.suites.clone(),
        slice: sample.slice.clone(),
        baseline,
        kill_at,
        new_kills,
    }
}

/// Evaluate fleet-wide CI health, monitor liveness, admissible hosts, and checks at `now_secs`.
///
/// When the monitor itself has not produced any fresh reading for at least [`STALE_CI_LIMIT_SECS`]
/// (3 minutes), admission stays fail-closed (`admissible_hosts` is empty) and a single loud
/// `monitor/stopped` check is emitted instead of repeating per-host unknown checks.
pub fn evaluate_ci_fleet(snapshot: &CiSnapshot, now_secs: i64) -> CiFleetAssessment {
    let monitor_fresh = !snapshot.hosts.is_empty()
        && is_fresh_reading(snapshot.monitor_at, now_secs)
        && snapshot
            .hosts
            .values()
            .any(|row| is_fresh_reading(row.at, now_secs));

    if !monitor_fresh {
        let since_secs = last_monitor_activity(snapshot);
        let hhmm = format_utc_hhmm(since_secs);
        let hosts = snapshot
            .hosts
            .keys()
            .map(|host| {
                (
                    host.clone(),
                    HostCiAssessment {
                        host: host.clone(),
                        state: CiHostState::Unknown,
                        flags: vec![CiFlag::StaleCiReading],
                        block_signal: Some(AdmitBlockSignal::MonitorStopped { since_secs }),
                    },
                )
            })
            .collect();
        let check = PlacementCheck {
            id: "monitor/stopped".to_owned(),
            reason: format!("Coord monitor stopped since {hhmm}"),
            action: format!(
                "Coord monitor stopped since {hhmm}, restart the coord watch service. No fresh CI readings for > 3 min; admit stays fail-closed until monitor recovers."
            ),
        };
        return CiFleetAssessment {
            liveness: MonitorLiveness::Stopped { since_secs },
            hosts,
            admissible_hosts: Vec::new(),
            checks: vec![check],
        };
    }

    let mut hosts = BTreeMap::new();
    let mut admissible_hosts = Vec::new();
    let mut checks = Vec::new();

    for (host, row) in &snapshot.hosts {
        let assessment = assess_live_host(host, row, now_secs);
        if assessment.state == CiHostState::Clear {
            admissible_hosts.push(host.clone());
        }
        if let Some(check) = build_host_ci_check(host, &assessment, &snapshot.history, now_secs) {
            checks.push(check);
        }
        hosts.insert(host.clone(), assessment);
    }

    CiFleetAssessment {
        liveness: MonitorLiveness::Live,
        hosts,
        admissible_hosts,
        checks,
    }
}

/// Format Unix epoch seconds as `HH:MM UTC`.
pub fn format_utc_hhmm(unix_secs: i64) -> String {
    if unix_secs <= 0 {
        return "unknown time".to_owned();
    }
    jiff::Timestamp::from_second(unix_secs).map_or_else(
        |_| "unknown time".to_owned(),
        |ts| ts.strftime("%H:%M UTC").to_string(),
    )
}

fn is_fresh_reading(at: i64, now_secs: i64) -> bool {
    at > 0 && now_secs >= at && now_secs.saturating_sub(at) < STALE_CI_LIMIT_SECS
}

fn last_monitor_activity(snapshot: &CiSnapshot) -> i64 {
    snapshot
        .hosts
        .values()
        .map(|row| row.at)
        .chain(std::iter::once(snapshot.monitor_at))
        .max()
        .unwrap_or(0)
}

fn assess_live_host(host: &str, row: &CiHostReading, now_secs: i64) -> HostCiAssessment {
    if !is_fresh_reading(row.at, now_secs) {
        return HostCiAssessment {
            host: host.to_owned(),
            state: CiHostState::Unknown,
            flags: vec![CiFlag::StaleCiReading],
            block_signal: Some(AdmitBlockSignal::CiReadingStale {
                last_good_secs: row.at,
            }),
        };
    }

    match row.state {
        CiHostState::Clear => HostCiAssessment {
            host: host.to_owned(),
            state: CiHostState::Clear,
            flags: row.flags.clone(),
            block_signal: None,
        },
        CiHostState::Unknown => HostCiAssessment {
            host: host.to_owned(),
            state: CiHostState::Unknown,
            flags: if row.flags.is_empty() {
                vec![CiFlag::CiReadingsUnavailable]
            } else {
                row.flags.clone()
            },
            block_signal: Some(AdmitBlockSignal::CiReadingsUnavailable),
        },
        CiHostState::DeferHeavy => {
            let active_test_mib = row
                .suites
                .iter()
                .fold(0u64, |acc, s| acc.saturating_add(s.anon_mib));
            let top_suite = row
                .suites
                .iter()
                .max_by(|a, b| {
                    a.anon_mib
                        .cmp(&b.anon_mib)
                        .then_with(|| b.name.cmp(&a.name))
                })
                .map(|suite| (suite.name.clone(), suite.anon_mib));
            HostCiAssessment {
                host: host.to_owned(),
                state: CiHostState::DeferHeavy,
                flags: row.flags.clone(),
                block_signal: Some(AdmitBlockSignal::CiPressure {
                    flags: row.flags.clone(),
                    active_test_mib,
                    top_suite,
                }),
            }
        }
    }
}

fn build_host_ci_check(
    host: &str,
    assessment: &HostCiAssessment,
    history: &[CiHistoryEntry],
    now_secs: i64,
) -> Option<PlacementCheck> {
    let mut labels = BTreeSet::new();
    for flag in &assessment.flags {
        labels.insert(flag.as_str());
    }
    for entry in history {
        if entry.host != host
            || entry.at > now_secs
            || now_secs.saturating_sub(entry.at) >= RECENT_INCIDENT_WINDOW_SECS
        {
            continue;
        }
        for flag in &entry.flags {
            if flag.is_recent_incident_flag() {
                labels.insert(flag.as_str());
            }
        }
    }
    if labels.is_empty() {
        return None;
    }
    let joined = labels.into_iter().collect::<Vec<_>>().join(" · ");
    Some(PlacementCheck {
        id: format!("ci/{host}"),
        reason: format!("Recent CI · {joined}"),
        action: format!(
            "Check coord-feedback ci {host} for current state and recent incidents. Defer heavy runs while busy or unknown. Compare commits and test scope before retrying. Keep required checks."
        ),
    })
}

/// Swap usage percentage at or above which new launches and idle-worker wakes are blocked.
pub const SWAP_BUSY_THRESHOLD_PCT: u64 = 50;

/// Observed worker-host placement snapshot from `monitor.json` (`observers.workers`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostPlacementSnapshot {
    /// SSH host alias (for example `pat-dev3-ts`).
    pub host: String,
    /// Launcher alias (for example `pat-dev3`) when the host accepts launches.
    pub alias: Option<String>,
    /// Observation timestamp in Unix epoch seconds.
    pub at: i64,
    /// Inventory status (`ok`, `stale`, `unknown`, `no-cli`).
    pub status: HostStatus,
    /// Capacity/placement blockers (for example `worker cap`, `heavy slots busy`, `CPU busy`).
    pub reasons: Vec<String>,
    /// Effective active worker count (running + active-idle) reported by placement.
    pub active: Option<u64>,
    /// Configured worker cap for this host.
    pub cap: Option<u64>,
    /// Observed running `rsh-heavy` process count.
    pub heavy: Option<u64>,
    /// Configured `RSH_HEAVY_SLOTS` cap.
    pub slots: Option<u64>,
    /// Count of non-closed `idle` agents on this host.
    pub idle_count: u64,
    /// Observed swap usage percentage (`0..=100`) when reported.
    pub swap_pct: Option<u64>,
}

/// Combined CI + capacity admission verdict for one launcher host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostEligibility {
    /// SSH host alias (for example `pat-dev3-ts`).
    pub host: String,
    /// Launcher alias (for example `pat-dev3`).
    pub alias: String,
    /// Ordered combined blockers (empty when eligible for launch).
    pub blockers: Vec<String>,
}

/// Unified admission report shared by `admit` and `launch-worker`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifiedAdmissionReport {
    /// Monitor liveness from the CI assessment.
    pub liveness: MonitorLiveness,
    /// Sorted launcher aliases eligible under BOTH CI pressure and host capacity rules.
    pub admissible_aliases: Vec<String>,
    /// Per-host combined eligibility details keyed by launcher alias.
    pub hosts: BTreeMap<String, HostEligibility>,
}

/// Evaluate unified host admission combining CI health and host capacity/slot blockers.
///
/// A host is admissible only when the monitor is live, its CI state is `clear`, its observer
/// inventory is fresh (`< 120s`) with status `ok`, and it has zero capacity blockers
/// (`worker cap`, `heavy slots busy`, `RAM below 14`, `disk below 40`, `CPU busy`).
pub fn evaluate_unified_admission(
    ci: &CiFleetAssessment,
    observers: &[HostPlacementSnapshot],
    now_secs: i64,
) -> UnifiedAdmissionReport {
    let mut hosts = BTreeMap::new();
    let mut admissible_aliases = Vec::new();
    let monitor_stopped_reason = match ci.liveness {
        MonitorLiveness::Stopped { since_secs } => Some(format!(
            "Coord monitor stopped since {}",
            format_utc_hhmm(since_secs)
        )),
        MonitorLiveness::Live => None,
    };

    for obs in observers {
        let Some(alias) = obs.alias.as_deref() else {
            continue;
        };
        let mut blockers = Vec::new();
        if let Some(stopped) = &monitor_stopped_reason {
            blockers.push(stopped.clone());
        } else {
            match ci.hosts.get(&obs.host) {
                Some(row) if row.state == CiHostState::Clear => {}
                Some(row) => {
                    blockers.push(
                        row.block_signal
                            .as_ref()
                            .map_or_else(|| "CI pressure".to_owned(), AdmitBlockSignal::describe),
                    );
                }
                None => blockers.push("CI readings unavailable".to_owned()),
            }
        }
        let inventory_fresh = obs.status == HostStatus::Ok
            && obs.at > 0
            && now_secs >= obs.at
            && now_secs.saturating_sub(obs.at) < OBSERVER_STALE_LIMIT_SECS;
        if !inventory_fresh {
            blockers.push("No fresh worker inventory".to_owned());
        }
        for reason in &obs.reasons {
            if reason == crate::ADMIT_ONLY_REASON {
                continue;
            }
            if !blockers.contains(reason) {
                blockers.push(reason.clone());
            }
        }
        if let (Some(active), Some(cap)) = (obs.active, obs.cap)
            && cap > 0
            && active >= cap
            && !blockers.iter().any(|b| b == "worker cap")
        {
            blockers.push("worker cap".to_owned());
        }
        if let (Some(heavy), Some(slots)) = (obs.heavy, obs.slots)
            && slots > 0
            && heavy >= slots
            && !blockers.iter().any(|b| b == "heavy slots busy")
        {
            blockers.push("heavy slots busy".to_owned());
        }
        if let Some(swap_pct) = obs.swap_pct
            && swap_pct >= SWAP_BUSY_THRESHOLD_PCT
            && !blockers.iter().any(|b| b.starts_with("swap busy"))
        {
            blockers.push(format!("swap busy ({swap_pct}%)"));
        }
        if blockers.is_empty() {
            admissible_aliases.push(alias.to_owned());
        }
        hosts.insert(
            alias.to_owned(),
            HostEligibility {
                host: obs.host.clone(),
                alias: alias.to_owned(),
                blockers,
            },
        );
    }
    admissible_aliases.sort();
    UnifiedAdmissionReport {
        liveness: ci.liveness,
        admissible_aliases,
        hosts,
    }
}

/// Emit deterministic `host-overcap/<alias>` checks whenever a host exceeds worker cap,
/// exceeds `rsh-heavy` slot cap, or hits swap pressure (`>= 50%`).
pub fn check_host_overcap(observers: &[HostPlacementSnapshot]) -> Vec<PlacementCheck> {
    let mut out = Vec::new();
    for obs in observers {
        let Some(alias) = obs.alias.as_deref() else {
            continue;
        };
        let mut breaches = Vec::new();
        if let (Some(active), Some(cap)) = (obs.active, obs.cap)
            && cap > 0
            && active > cap
        {
            breaches.push(format!("workers {active}/{cap}"));
        }
        if let (Some(heavy), Some(slots)) = (obs.heavy, obs.slots)
            && slots > 0
            && heavy > slots
        {
            breaches.push(format!("heavy {heavy}/{slots}"));
        }
        if let Some(swap_pct) = obs.swap_pct
            && swap_pct >= SWAP_BUSY_THRESHOLD_PCT
        {
            breaches.push(format!("swap {swap_pct}%"));
        }
        if breaches.is_empty() {
            continue;
        }
        let idle_note = if obs.idle_count > 0 {
            format!(" ({} idle open)", obs.idle_count)
        } else {
            String::new()
        };
        out.push(PlacementCheck {
            id: format!("host-overcap/{alias}"),
            reason: format!("Host overcap {alias}: {}{idle_note}", breaches.join(", ")),
            action: format!(
                "Do not launch or wake idle workers on {alias} until load clears; archive finished idle sessions on {alias}."
            ),
        });
    }
    out
}

fn format_ci_pressure_signal(
    flags: &[CiFlag],
    active_test_mib: u64,
    top_suite: Option<&(String, u64)>,
) -> String {
    if !flags.is_empty() {
        let joined = flags
            .iter()
            .map(|flag| flag.as_str())
            .collect::<Vec<_>>()
            .join(" · ");
        if let Some((name, anon)) = top_suite {
            return format!("CI pressure: {joined} ({name} {anon} MiB)");
        }
        return format!("CI pressure: {joined}");
    }
    if let Some((name, anon)) = top_suite {
        format!("CI pressure: defer-heavy ({active_test_mib} MiB tests, {name} {anon} MiB)")
    } else {
        format!("CI pressure: defer-heavy ({active_test_mib} MiB tests)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clear_reading(at: i64) -> CiHostReading {
        CiHostReading {
            at,
            state: CiHostState::Clear,
            flags: Vec::new(),
            total_mib: Some(62_965),
            free_mib: Some(50_000),
            suites: Vec::new(),
            slice: None,
            baseline: None,
            kill_at: None,
            new_kills: None,
        }
    }

    #[test]
    fn monitor_stopped_emits_single_loud_check_and_fails_closed() {
        let stopped_at = 1_797_478_670; // 03:37 UTC
        let now = stopped_at + 600;
        let mut hosts = BTreeMap::new();
        hosts.insert("pat-dev-ts".to_owned(), clear_reading(stopped_at));
        hosts.insert("pat-dev2-ts".to_owned(), clear_reading(stopped_at));
        hosts.insert("pat-dev3-ts".to_owned(), clear_reading(stopped_at));
        let snapshot = CiSnapshot {
            monitor_at: stopped_at,
            hosts,
            history: Vec::new(),
        };

        let result = evaluate_ci_fleet(&snapshot, now);
        assert_eq!(
            result.liveness,
            MonitorLiveness::Stopped {
                since_secs: stopped_at
            }
        );
        assert_eq!(result.admissible_hosts.len(), 0);
        assert_eq!(result.checks.len(), 1);
        assert_eq!(result.checks[0].id, "monitor/stopped");
        assert!(
            result.checks[0]
                .reason
                .contains("Coord monitor stopped since 03:37 UTC")
        );
        assert!(
            result.checks[0]
                .action
                .contains("restart the coord watch service")
        );
        for host in result.hosts.values() {
            assert_eq!(host.state, CiHostState::Unknown);
            assert_eq!(
                host.block_signal,
                Some(AdmitBlockSignal::MonitorStopped {
                    since_secs: stopped_at
                })
            );
        }
    }

    #[test]
    fn live_fleet_names_exact_ci_pressure_and_stale_host_signals() {
        let now = 1_797_479_500;
        let fresh = now - 20;
        let stale = now - 300;
        let mut hosts = BTreeMap::new();
        hosts.insert("pat-dev-ts".to_owned(), clear_reading(fresh));
        hosts.insert(
            "pat-dev2-ts".to_owned(),
            CiHostReading {
                at: stale,
                ..clear_reading(stale)
            },
        );
        hosts.insert(
            "pat-dev3-ts".to_owned(),
            summarize_ci_sample(
                Some(&CiHostSample {
                    total_mib: 64_219,
                    free_mib: 21_288,
                    unreadable: 0,
                    suites: vec![CiSuiteSample {
                        name: "Rsh.Erp.Architecture.Tests".to_owned(),
                        count: 1,
                        anon_mib: 7_806,
                        locations: 1,
                    }],
                    slice: None,
                }),
                None,
                fresh,
            ),
        );

        let result = evaluate_ci_fleet(
            &CiSnapshot {
                monitor_at: fresh,
                hosts,
                history: Vec::new(),
            },
            now,
        );

        assert_eq!(result.liveness, MonitorLiveness::Live);
        assert_eq!(result.admissible_hosts, vec!["pat-dev-ts".to_owned()]);

        let dev2 = result.hosts.get("pat-dev2-ts").expect("dev2");
        assert_eq!(dev2.state, CiHostState::Unknown);
        assert!(
            dev2.block_signal
                .as_ref()
                .expect("signal")
                .describe()
                .starts_with("CI reading stale (since ")
        );

        let dev3 = result.hosts.get("pat-dev3-ts").expect("dev3");
        assert_eq!(dev3.state, CiHostState::DeferHeavy);
        assert_eq!(
            dev3.block_signal.as_ref().expect("signal").describe(),
            "CI pressure: defer-heavy (7806 MiB tests, Rsh.Erp.Architecture.Tests 7806 MiB)"
        );
    }

    #[test]
    fn summarize_ci_sample_matches_all_pressure_and_oom_thresholds() {
        let first = summarize_ci_sample(
            Some(&CiHostSample {
                total_mib: 30_000,
                free_mib: 2_500,
                unreadable: 1,
                suites: vec![
                    CiSuiteSample {
                        name: "Rsh.Erp.Api.Tests".to_owned(),
                        count: 2,
                        anon_mib: 4_500,
                        locations: 2,
                    },
                    CiSuiteSample {
                        name: "Rsh.Erp.Architecture.Tests".to_owned(),
                        count: 1,
                        anon_mib: 8_500,
                        locations: 1,
                    },
                ],
                slice: Some(CiSliceSample {
                    epoch: "292b1b345fa47d8f".to_owned(),
                    limit_mib: 20_000,
                    anon_mib: 17_000,
                    kills: 3,
                }),
            }),
            None,
            1_000,
        );
        assert_eq!(first.state, CiHostState::DeferHeavy);
        assert!(first.flags.contains(&CiFlag::LowAvailableMemory));
        assert!(first.flags.contains(&CiFlag::CiMemoryNearLimit));
        assert!(first.flags.contains(&CiFlag::TestInventoryIncomplete));
        assert!(first.flags.contains(&CiFlag::HighTotalTestMemory));
        assert!(first.flags.contains(&CiFlag::HeavyTestOverlap));
        assert!(first.flags.contains(&CiFlag::HeavyTestProcess));
        assert!(!first.flags.contains(&CiFlag::CiOutOfMemoryKill));

        let second = summarize_ci_sample(
            Some(&CiHostSample {
                total_mib: 30_000,
                free_mib: 20_000,
                unreadable: 0,
                suites: Vec::new(),
                slice: Some(CiSliceSample {
                    epoch: "292b1b345fa47d8f".to_owned(),
                    limit_mib: 20_000,
                    anon_mib: 500,
                    kills: 5,
                }),
            }),
            Some(&first),
            1_060,
        );
        assert_eq!(second.new_kills, Some(2));
        assert_eq!(second.kill_at, Some(1_060));
        assert_eq!(second.flags, vec![CiFlag::CiOutOfMemoryKill]);
        assert_eq!(second.state, CiHostState::DeferHeavy);

        let missing = summarize_ci_sample(None, Some(&second), 1_120);
        assert_eq!(missing.state, CiHostState::Unknown);
        assert_eq!(missing.flags, vec![CiFlag::CiReadingsUnavailable]);
        assert_eq!(missing.kill_at, Some(1_060));
    }

    #[test]
    fn unified_admission_blocks_hosts_with_worker_cap_or_heavy_slots_even_when_ci_clear() {
        let now = 1_797_482_640_i64;
        let fresh = now - 15;
        let mut ci_hosts = BTreeMap::new();
        ci_hosts.insert("pat-dev-ts".to_owned(), clear_reading(fresh));
        ci_hosts.insert("pat-dev2-ts".to_owned(), clear_reading(fresh));
        ci_hosts.insert("pat-dev3-ts".to_owned(), clear_reading(fresh));
        let ci = evaluate_ci_fleet(
            &CiSnapshot {
                monitor_at: fresh,
                hosts: ci_hosts,
                history: Vec::new(),
            },
            now,
        );
        let observers = vec![
            HostPlacementSnapshot {
                host: "pat-dev-ts".to_owned(),
                alias: Some("pat-dev".to_owned()),
                at: fresh,
                status: HostStatus::Ok,
                reasons: vec!["CPU busy".to_owned()],
                active: Some(3),
                cap: Some(4),
                heavy: Some(2),
                slots: Some(4),
                idle_count: 1,
                swap_pct: Some(5),
            },
            HostPlacementSnapshot {
                host: "pat-dev2-ts".to_owned(),
                alias: Some("pat-dev2".to_owned()),
                at: fresh,
                status: HostStatus::Ok,
                reasons: vec!["worker cap".to_owned(), "heavy slots busy".to_owned()],
                active: Some(2),
                cap: Some(2),
                heavy: Some(2),
                slots: Some(2),
                idle_count: 0,
                swap_pct: Some(0),
            },
            HostPlacementSnapshot {
                host: "pat-dev3-ts".to_owned(),
                alias: Some("pat-dev3".to_owned()),
                at: fresh,
                status: HostStatus::Ok,
                reasons: Vec::new(),
                active: Some(2),
                cap: Some(5),
                heavy: Some(1),
                slots: Some(5),
                idle_count: 0,
                swap_pct: Some(0),
            },
        ];

        let unified = evaluate_unified_admission(&ci, &observers, now);
        assert_eq!(unified.admissible_aliases, vec!["pat-dev3".to_owned()]);
        assert_eq!(
            unified.hosts.get("pat-dev2").expect("pat-dev2").blockers,
            vec!["worker cap".to_owned(), "heavy slots busy".to_owned()]
        );
        assert_eq!(check_host_overcap(&observers).len(), 0);
    }

    #[test]
    fn overcap_and_swap_pressure_block_admission_and_emit_host_overcap_check() {
        let now = 1_797_458_000;
        let fresh = now - 20;
        let mut ci_hosts = BTreeMap::new();
        ci_hosts.insert("pat-dev3-ts".to_owned(), clear_reading(fresh));
        let ci = evaluate_ci_fleet(
            &CiSnapshot {
                monitor_at: fresh,
                hosts: ci_hosts,
                history: Vec::new(),
            },
            now,
        );
        let observers = vec![HostPlacementSnapshot {
            host: "pat-dev3-ts".to_owned(),
            alias: Some("pat-dev3".to_owned()),
            at: fresh,
            status: HostStatus::Ok,
            reasons: Vec::new(),
            active: Some(6),
            cap: Some(5),
            heavy: Some(6),
            slots: Some(5),
            idle_count: 4,
            swap_pct: Some(100),
        }];

        let unified = evaluate_unified_admission(&ci, &observers, now);
        assert_eq!(unified.admissible_aliases.len(), 0);
        let blockers = &unified.hosts.get("pat-dev3").expect("pat-dev3").blockers;
        assert!(blockers.contains(&"worker cap".to_owned()));
        assert!(blockers.contains(&"heavy slots busy".to_owned()));
        assert!(blockers.contains(&"swap busy (100%)".to_owned()));

        let checks = check_host_overcap(&observers);
        assert_eq!(checks.len(), 1);
        assert_eq!(checks[0].id, "host-overcap/pat-dev3");
        assert!(checks[0].reason.contains("workers 6/5"));
        assert!(checks[0].reason.contains("heavy 6/5"));
        assert!(checks[0].reason.contains("swap 100%"));
        assert!(checks[0].reason.contains("4 idle open"));
    }
}
