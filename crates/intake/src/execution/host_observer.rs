//! Concurrent native Rust SSH host observer, Paseo worker roster collector, and CI pressure probe.
//!
//! Replaces `scripts/host-observer.mjs`, `scripts/worker-roster.mjs`, `scripts/host-health.mjs`,
//! and `scripts/ci-pressure.mjs` sampling with bounded `tokio` concurrency and fail-closed validation.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
    process::Stdio,
    time::Duration,
};

use coord_domain::{
    ADMIT_ONLY_REASON, CiFlag, CiHostReading, CiHostSample, CiHostState, CiKillBaseline,
    CiSliceSample, CiSuiteSample, PlaybookRunSnapshot, SWAP_BUSY_THRESHOLD_PCT,
    parse_iso_utc_millis, summarize_ci_sample,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{io::AsyncReadExt as _, process::Command, task::JoinSet, time::timeout};

use crate::{
    Reply,
    error::{AppError, CommandReply},
};

use super::legacy_import::sibling_rust_monitor_path;

const CI_PROBE_PY: &str = include_str!("../../../../scripts/ci-probe.py");
const SSH_TIMEOUT_SECS: u64 = 13;
const PLACEMENT_TIMEOUT_SECS: u64 = 15;
const MAX_PLACEMENT_TIMEOUT_SECS: u64 = 60;
const MAX_PLACEMENT_STDOUT_BYTES: usize = 262_144;
const MAX_PLACEMENT_COUNT: u64 = 65_536;
const MAX_PLACEMENT_REASONS: usize = 16;
const MAX_HOSTS: usize = 12;
const PRIOR_AGENTS_MAX_AGE_SECS: u64 = 180;
const CI_HISTORY_CAP: usize = 32;
const HEAVY_HISTORY_SUITE_MIN_MIB: u64 = 4_096;
const MAX_HISTORY_SUITES: usize = 6;

const ROSTER_PROBE: &str = r#"
export PATH="$HOME/.local/bin:$PATH"
if ! command -v paseo >/dev/null; then
  echo unavailable
else
  timeout 6 paseo ls -g --background --json | python3 -c '
import json, re, sys
items=json.load(sys.stdin)
if not isinstance(items,list): raise ValueError()
def label(row):
    m=re.match(r"^[A-Z][A-Z0-9_-]{1,31}[a-z]?(?=\s|$)",row.get("name") or "")
    return m.group() if m else None
print(json.dumps([[r["id"],label(r),r["status"],(r.get("provider") or "").split("/")[0]]
    for r in items if r["status"]!="closed"]))' || echo error
fi"#;

const HEALTH_PROBE: &str = r#"
python3 -c '
import json,os,shutil,subprocess
disk=shutil.disk_usage(os.path.expanduser("~")).free//1048576
permits=None
if shutil.which("paseo"):
    try:
        p=subprocess.run(["paseo","permit","ls","--json"],capture_output=True,timeout=3,check=True)
        items=json.loads(p.stdout)
        if isinstance(items,list): permits=len(items)
    except (ValueError,subprocess.SubprocessError,OSError): pass
print(json.dumps([disk,permits]))' || echo unknown"#;

const PLAYBOOK_PROBE: &str = r##"
python3 -c '
from datetime import datetime
import glob,json,os
root=os.path.expanduser("~/.paseo/plugin-data/lerenn/paseo-playbooks/runs")
def to_ts(v):
    if isinstance(v,(int,float)) and v>0:
        return int(v//1000) if v>1e12 else int(v)
    if isinstance(v,str) and v.strip():
        try: return int(datetime.fromisoformat(v.strip().replace("Z","+00:00")).timestamp())
        except ValueError: return None
    return None
def run_ts(d,steps,path):
    cands=[]
    for k in ("completedAt","finishedAt","updatedAt","completed_at","finished_at","updated_at","startedAt","createdAt"):
        t=to_ts(d.get(k))
        if t: cands.append(t)
    for s in steps.values():
        if not isinstance(s,dict): continue
        for k in ("completedAt","finishedAt","updatedAt","completed_at","finished_at","updated_at"):
            t=to_ts(s.get(k))
            if t: cands.append(t)
        for att in (s.get("attempts") or []):
            if not isinstance(att,dict): continue
            for k in ("completedAt","finishedAt","updatedAt","completed_at","finished_at","updated_at"):
                t=to_ts(att.get(k))
                if t: cands.append(t)
    if cands: return max(cands)
    try: return int(os.path.getmtime(path))
    except OSError: return None
owners={}
op=os.path.expanduser("~/coord/pr-owners.tsv")
if os.path.exists(op):
    try:
        with open(op) as f:
            for ln in f:
                cols=ln.rstrip("\r\n").split("\t")
                if len(cols)>=2:
                    pk=cols[0].strip().lstrip("#")
                    if pk.isdigit():
                        owners[pk]=(cols[1].strip(),cols[2].strip() if len(cols)>=3 else "")
    except OSError: pass
out=[]
for p in sorted(glob.glob(root+"/*.json"))[-20:]:
    try:
        d=json.load(open(p))
        st=str(d.get("status") or "")
        inp=d.get("inputs") or {}
        pb=(d.get("playbook") or {}).get("id","")
        steps=d.get("steps") or {}
        cur,prov,mod,sha,fail_cls="","","","",""
        for name,s in steps.items():
            sst=s.get("status","")
            if sst in ("running","waiting","failed"):
                cur=name
                atts=s.get("attempts") or []
                if atts and isinstance(atts[-1],dict):
                    att=atts[-1]
                    tgt=str(att.get("target") or "")
                    if "/" in tgt:
                        prov,mod=tgt.split("/",1)
                    else:
                        prov=str(att.get("provider") or "")
                        mod=str(att.get("model") or "")
                    if not prov:
                        ain=att.get("inputs") or {}
                        for k in ("impl_provider","review_provider","verify_provider","provider"):
                            v=ain.get(k)
                            if isinstance(v,dict) and v.get("value"): prov=str(v["value"]); break
                    if not mod:
                        ain=att.get("inputs") or {}
                        for k in ("impl_model","review_model","verify_model","model"):
                            v=ain.get(k)
                            if isinstance(v,dict) and v.get("value"): mod=str(v["value"]); break
                    if sst=="failed":
                        fail_cls=str(att.get("infraFailure") or att.get("outcome") or s.get("summary") or "")[:120]
                outs=s.get("outputs") or {}
                sha=str(outs.get("head_sha") or outs.get("checked_sha") or "")
                break
        if not sha:
            for src in ("push_draft","review"):
                so=(steps.get(src) or {}).get("outputs") or {}
                cand=str(so.get("head_sha") or so.get("checked_sha") or "")
                if cand: sha=cand; break
        gates=d.get("gates") or []
        wq=""
        if isinstance(gates,list) and gates:
            g=gates[-1]
            if isinstance(g,dict): wq=str(g.get("prompt") or g.get("reason") or g.get("step") or "")[:160]
        worker=str(inp.get("worker") or "")
        task_id=str(inp.get("task_id") or inp.get("task") or "").strip()
        pr_s=str(inp.get("pr") or "").strip().lstrip("#")
        ts=run_ts(d,steps,p)
        if st=="failed" and pr_s in owners:
            oid,desc=owners[pr_s]
            if len(oid)>=6 and oid.upper() not in ("HOLD","PARK","LINE") and all(c.isalnum() or c in "-_" for c in oid):
                first=(desc.split() or [""])[0]
                worker=(first+" ("+oid+")") if first else oid
                st="running"
                cur="implement"
                fail_cls=""
                ts=None
        out.append({"run_id":d.get("id",""),"playbook":pb,"worker":worker,"task_id":task_id,"pr":str(inp.get("pr") or ""),"status":st,"step":cur,"sha":sha,"provider":prov,"model":mod,"wq":wq,"fail":fail_cls,"ev":p,"updated_at":ts})
    except Exception: pass
print(json.dumps(out))' || echo '[]'"##;

/// Observed Paseo playbook run paired with its optional real source timestamp (Unix seconds).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct ObservedPlaybookRun {
    pub(super) snapshot: PlaybookRunSnapshot,
    pub(super) updated_at: Option<i64>,
}

/// Configuration for concurrent fleet + CI host observation.
#[derive(Debug, Clone, Deserialize)]
pub struct FleetObserverConfig {
    /// Worker host SSH aliases to observe (for example `pat-dev-ts`, `pat-dev2-ts`).
    #[serde(default)]
    pub observe_hosts: Vec<String>,
    /// Optional SSH jump-host routes (`target_host -> jump_host`).
    #[serde(default)]
    pub jumps: BTreeMap<String, String>,
    /// CI-monitored hosts mapped to optional systemd cgroup slice path.
    #[serde(default)]
    pub ci_hosts: BTreeMap<String, Option<String>>,
    /// Minimum free disk floor in GiB per observed host.
    #[serde(default)]
    pub disk_min_gib: BTreeMap<String, u64>,
    /// Optional SSH host -> launcher alias mapping (`pat-dev-ts -> pat-dev`).
    #[serde(default)]
    pub placement_routes: BTreeMap<String, String>,
    /// Optional absolute path to the placement launcher (`COORD_PLACEMENT` or `$HOME/bin/launch-worker`).
    #[serde(default)]
    pub placement_cmd: Option<String>,
    /// Optional bounded timeout in seconds (`1..=60`) for `<placement> --capacity-json`.
    #[serde(default)]
    pub placement_timeout_secs: Option<u64>,
}

impl FleetObserverConfig {
    /// Load fleet observer configuration from standard `COORD_*` environment variables.
    ///
    /// # Errors
    /// Returns an error message when any `COORD_*` JSON environment variable is malformed.
    pub fn from_env() -> Result<Self, String> {
        let observe_hosts_raw = match std::env::var("COORD_OBSERVE_HOSTS") {
            Ok(val) => val,
            Err(std::env::VarError::NotPresent) => String::new(),
            Err(std::env::VarError::NotUnicode(_)) => {
                return Err("COORD_OBSERVE_HOSTS contains invalid UTF-8".to_owned());
            }
        };
        let observe_hosts: Vec<String> = observe_hosts_raw
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect();
        let jumps: BTreeMap<String, String> = parse_env_json_map("COORD_OBSERVER_JUMPS")?;
        let ci_hosts: BTreeMap<String, Option<String>> = parse_env_json_map("COORD_CI_HOSTS")?;
        let disk_min_gib: BTreeMap<String, u64> = parse_env_json_map("COORD_DISK_MIN_GIB")?;
        let placement_routes: BTreeMap<String, String> =
            parse_env_json_map("COORD_PLACEMENT_ROUTES")?;
        let placement_cmd = resolve_placement_cmd_from_env();
        Ok(Self {
            observe_hosts,
            jumps,
            ci_hosts,
            disk_min_gib,
            placement_routes,
            placement_cmd,
            placement_timeout_secs: None,
        })
    }

    fn validate(&self) -> Result<(), AppError> {
        if self.observe_hosts.len() > MAX_HOSTS || self.ci_hosts.len() > MAX_HOSTS {
            return Err(AppError::Invalid(
                "too many configured hosts (max 12)".into(),
            ));
        }
        for host in self
            .observe_hosts
            .iter()
            .chain(self.ci_hosts.keys())
            .chain(self.jumps.keys())
            .chain(self.jumps.values())
            .chain(self.placement_routes.keys())
            .chain(self.placement_routes.values())
        {
            if !is_valid_host_alias(host) {
                return Err(AppError::Invalid(format!("invalid SSH host alias: {host}")));
            }
        }
        for (target, jump) in &self.jumps {
            if target == jump {
                return Err(AppError::Invalid(format!(
                    "host {target} cannot jump to itself"
                )));
            }
        }
        for group in self.ci_hosts.values().flatten() {
            if !is_valid_cgroup_slice(group) {
                return Err(AppError::Invalid(format!("invalid cgroup slice: {group}")));
            }
        }
        if let Some(secs) = self.placement_timeout_secs
            && !(1..=MAX_PLACEMENT_TIMEOUT_SECS).contains(&secs)
        {
            return Err(AppError::Invalid(format!(
                "placement timeout must be 1..={MAX_PLACEMENT_TIMEOUT_SECS} seconds"
            )));
        }
        Ok(())
    }
}

/// Probe all configured fleet and CI hosts concurrently over SSH and return a monitor snapshot block.
pub async fn observe_fleet(
    config: FleetObserverConfig,
    prior_monitor_json: Option<&str>,
    now_secs: i64,
) -> Reply {
    run_observe_fleet(&config, prior_monitor_json, now_secs)
        .await
        .into()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HostRole {
    Worker,
    CiOnly,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum CiProbeMode {
    None,
    Plain,
    Slice,
}

#[derive(Clone)]
enum CiTarget {
    None,
    Plain,
    Slice(String),
}

impl CiTarget {
    const fn mode(&self) -> CiProbeMode {
        match self {
            Self::None => CiProbeMode::None,
            Self::Plain => CiProbeMode::Plain,
            Self::Slice(_) => CiProbeMode::Slice,
        }
    }
}

/// Core async runner returning structured JSON (`at`, `observers`, `ci`) for `coord watch` or CLI.
pub(super) async fn run_observe_fleet(
    config: &FleetObserverConfig,
    prior_monitor_json: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    config.validate()?;
    let prior = parse_prior_monitor_state(prior_monitor_json, now_secs);
    let (mut acc, placement_outcome) = tokio::join!(
        collect_ssh_probes(config, &prior, now_secs),
        probe_placement_capacity(config)
    );

    attach_worker_placements(
        config,
        &mut acc.workers,
        &acc.ci_readings,
        &placement_outcome,
    );

    acc.failed.sort();
    let workers: Vec<Value> = acc.workers.into_values().collect();
    let playbooks_json: Vec<Value> = acc.playbooks.iter().map(playbook_to_json).collect();
    let ci_hosts_json: BTreeMap<String, Value> = acc
        .ci_readings
        .iter()
        .map(|(host, reading)| (host.clone(), ci_reading_to_json(reading)))
        .collect();
    let ci_history_json =
        build_ci_history(&prior.ci_history, &prior.ci, &acc.ci_readings, now_secs);

    let mut doc = json!({
        "at": now_secs,
        "observers": {
            "configured": config.observe_hosts.len(),
            "failed": acc.failed,
            "workers": workers
        },
        "playbooks": playbooks_json,
        "ci": {
            "at": now_secs,
            "hosts": ci_hosts_json,
            "history": ci_history_json
        }
    });
    if matches!(placement_outcome, PlacementProbeOutcome::Failed) {
        doc["placementFailed"] = json!(true);
    }
    CommandReply::ok(&doc)
}

async fn collect_ssh_probes(
    config: &FleetObserverConfig,
    prior: &PriorMonitorState,
    now_secs: i64,
) -> ProbeAccumulator {
    let worker_set: BTreeSet<String> = config.observe_hosts.iter().cloned().collect();
    let all_hosts: BTreeSet<String> = worker_set
        .iter()
        .chain(config.ci_hosts.keys())
        .cloned()
        .collect();

    let mut set = JoinSet::new();
    for host in all_hosts {
        let role = if worker_set.contains(&host) {
            HostRole::Worker
        } else {
            HostRole::CiOnly
        };
        let ci_target = match config.ci_hosts.get(&host) {
            None => CiTarget::None,
            Some(None) => CiTarget::Plain,
            Some(Some(group)) => CiTarget::Slice(group.clone()),
        };
        let jump = config.jumps.get(&host).cloned();
        let floor_gib = config.disk_min_gib.get(&host).copied();
        set.spawn(async move {
            let outcome = probe_single_host(&host, jump.as_deref(), &ci_target, role).await;
            (host, role, ci_target.mode(), floor_gib, outcome)
        });
    }

    let mut acc = ProbeAccumulator::default();
    while let Some(joined) = set.join_next().await {
        let Ok((host, role, ci_mode, floor_gib, outcome)) = joined else {
            continue;
        };
        match outcome {
            Ok(raw) => {
                if let Ok(parsed) = parse_host_output(&host, &raw, ci_mode, floor_gib) {
                    if ci_mode != CiProbeMode::None {
                        let mut summary = summarize_ci_sample(
                            parsed.ci_sample.as_ref(),
                            prior.ci.get(&host),
                            now_secs,
                        );
                        if parsed.ci_sample.is_none() {
                            apply_stale_ci_flags_fallback(
                                &mut summary,
                                prior.ci.get(&host),
                                now_secs,
                            );
                        }
                        acc.ci_readings.insert(host.clone(), summary);
                    }
                    if role == HostRole::Worker {
                        let row = build_observed_worker_row(
                            &host,
                            parsed.roster_raw,
                            parsed.health_json,
                            prior.workers.get(&host),
                            now_secs,
                        );
                        acc.workers.insert(host.clone(), row);
                        acc.playbooks.extend(parsed.playbooks);
                    }
                    continue;
                }
                acc.record_failure(&host, role, ci_mode, prior, now_secs);
            }
            Err(_) => acc.record_failure(&host, role, ci_mode, prior, now_secs),
        }
    }
    acc
}

#[derive(Clone)]
struct PriorWorkerAgents {
    at: i64,
    agents: Vec<Value>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct PriorCiHistoryEntry {
    at: i64,
    host: String,
    flags: Vec<String>,
    free: Option<u64>,
    tests_mib: Option<u64>,
    new_kills: Option<u64>,
    suites: Vec<CiSuiteSample>,
}

#[derive(Default)]
struct PriorMonitorState {
    ci_at: i64,
    ci: BTreeMap<String, CiHostReading>,
    ci_history: Vec<PriorCiHistoryEntry>,
    workers: BTreeMap<String, PriorWorkerAgents>,
}

#[derive(Debug, Clone, Deserialize)]
struct RawPlacementEntry {
    #[serde(default)]
    active: Option<u64>,
    #[serde(default)]
    cap: Option<u64>,
    #[serde(default)]
    heavy: Option<u64>,
    #[serde(default)]
    slots: Option<u64>,
    #[serde(default)]
    cores: Option<u64>,
    #[serde(default)]
    swap_pct: Option<u64>,
    #[serde(default)]
    reasons: Vec<String>,
}

#[derive(Debug, Clone)]
enum PlacementProbeOutcome {
    NotConfigured,
    Succeeded(BTreeMap<String, RawPlacementEntry>),
    Failed,
}

fn resolve_placement_cmd_from_env() -> Option<String> {
    if let Ok(raw) = std::env::var("COORD_PLACEMENT") {
        let trimmed = raw.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_owned());
        }
    }
    let home = std::env::var("HOME").ok()?;
    if home.trim().is_empty() {
        return None;
    }
    let candidate = Path::new(&home).join("bin").join("launch-worker");
    candidate
        .is_file()
        .then(|| candidate.to_string_lossy().into_owned())
}

async fn probe_placement_capacity(config: &FleetObserverConfig) -> PlacementProbeOutcome {
    if config.observe_hosts.is_empty() {
        return PlacementProbeOutcome::NotConfigured;
    }
    let Some(cmd_path) = config.placement_cmd.as_deref().map(str::trim) else {
        return PlacementProbeOutcome::NotConfigured;
    };
    if cmd_path.is_empty() || !Path::new(cmd_path).is_absolute() {
        return PlacementProbeOutcome::Failed;
    }
    let timeout_secs = config
        .placement_timeout_secs
        .unwrap_or(PLACEMENT_TIMEOUT_SECS);
    let Some(stdout) = run_placement_command(cmd_path, timeout_secs).await else {
        return PlacementProbeOutcome::Failed;
    };
    parse_placement_capacity_json(&stdout).map_or(
        PlacementProbeOutcome::Failed,
        PlacementProbeOutcome::Succeeded,
    )
}

async fn run_placement_command(cmd_path: &str, timeout_secs: u64) -> Option<Vec<u8>> {
    let mut cmd = Command::new(cmd_path);
    cmd.kill_on_drop(true)
        .arg("--capacity-json")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut child = cmd.spawn().ok()?;
    let stdout = child.stdout.take()?;
    let limit = u64::try_from(MAX_PLACEMENT_STDOUT_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let read_and_wait = async move {
        let mut buf = Vec::new();
        let mut reader = stdout.take(limit);
        reader.read_to_end(&mut buf).await.ok()?;
        if buf.len() > MAX_PLACEMENT_STDOUT_BYTES {
            let _ = child.kill().await;
            return None;
        }
        let status = child.wait().await.ok()?;
        status.success().then_some(buf)
    };
    timeout(Duration::from_secs(timeout_secs), read_and_wait)
        .await
        .ok()
        .flatten()
}

fn parse_placement_capacity_json(bytes: &[u8]) -> Option<BTreeMap<String, RawPlacementEntry>> {
    let parsed: BTreeMap<String, RawPlacementEntry> = serde_json::from_slice(bytes).ok()?;
    for (alias, entry) in &parsed {
        if !is_valid_host_alias(alias) || entry.reasons.len() > MAX_PLACEMENT_REASONS {
            return None;
        }
        if entry.active.is_some_and(|v| v > MAX_PLACEMENT_COUNT)
            || entry.heavy.is_some_and(|v| v > MAX_PLACEMENT_COUNT)
            || entry.cap.is_some_and(|v| v == 0 || v > MAX_PLACEMENT_COUNT)
            || entry
                .slots
                .is_some_and(|v| v == 0 || v > MAX_PLACEMENT_COUNT)
            || entry
                .cores
                .is_some_and(|v| v == 0 || v > MAX_PLACEMENT_COUNT)
            || entry.swap_pct.is_some_and(|v| v > 100)
        {
            return None;
        }
    }
    Some(parsed)
}

fn attach_worker_placements(
    config: &FleetObserverConfig,
    workers: &mut BTreeMap<String, Value>,
    ci_readings: &BTreeMap<String, CiHostReading>,
    placement_outcome: &PlacementProbeOutcome,
) {
    for (host, row) in workers.iter_mut() {
        let Some(alias) = resolve_worker_placement_alias(host, config, placement_outcome) else {
            continue;
        };
        row["placement"] = build_worker_placement_json(
            host,
            &alias,
            row,
            ci_readings.get(host),
            config,
            placement_outcome,
        );
    }
}

fn resolve_worker_placement_alias(
    host: &str,
    config: &FleetObserverConfig,
    placement_outcome: &PlacementProbeOutcome,
) -> Option<String> {
    if let Some(mapped) = config.placement_routes.get(host) {
        return Some(mapped.clone());
    }
    if matches!(placement_outcome, PlacementProbeOutcome::NotConfigured) {
        return None;
    }
    if let PlacementProbeOutcome::Succeeded(report) = placement_outcome {
        if report.contains_key(host) {
            return Some(host.to_owned());
        }
        if let Some(stripped) = host.strip_suffix("-ts")
            && report.contains_key(stripped)
        {
            return Some(stripped.to_owned());
        }
    }
    Some(host.strip_suffix("-ts").unwrap_or(host).to_owned())
}

fn push_unique_reason(reasons: &mut Vec<String>, candidate: &str) {
    let trimmed = candidate.trim();
    if !trimmed.is_empty() && !reasons.iter().any(|r| r == trimmed) {
        reasons.push(trimmed.to_owned());
    }
}

fn build_worker_placement_json(
    host: &str,
    alias: &str,
    row: &Value,
    ci_reading: Option<&CiHostReading>,
    config: &FleetObserverConfig,
    placement_outcome: &PlacementProbeOutcome,
) -> Value {
    let sample = match placement_outcome {
        PlacementProbeOutcome::Succeeded(report) => report.get(alias),
        PlacementProbeOutcome::NotConfigured | PlacementProbeOutcome::Failed => None,
    };
    let mut reasons = Vec::new();
    let mut obj = serde_json::Map::new();
    obj.insert("name".to_owned(), json!(alias));
    if let Some(entry) = sample {
        append_placement_sample_fields(&mut obj, &mut reasons, entry);
    } else {
        push_unique_reason(&mut reasons, "capacity unknown");
    }
    append_worker_row_reasons(&mut reasons, row, ci_reading);
    if let Some(group) = config.ci_hosts.get(host).and_then(Option::as_deref) {
        obj.insert("group".to_owned(), json!(group));
    }
    if let Some(jump) = config.jumps.get(host) {
        obj.insert("jump".to_owned(), json!(jump));
    }
    obj.insert("reasons".to_owned(), json!(reasons));
    Value::Object(obj)
}

fn append_placement_sample_fields(
    obj: &mut serde_json::Map<String, Value>,
    reasons: &mut Vec<String>,
    entry: &RawPlacementEntry,
) {
    for reason in &entry.reasons {
        push_unique_reason(reasons, reason);
    }
    if let Some(active) = entry.active {
        obj.insert("active".to_owned(), json!(active));
    }
    if let Some(cap) = entry.cap {
        obj.insert("cap".to_owned(), json!(cap));
    }
    if let Some(heavy) = entry.heavy {
        obj.insert("heavy".to_owned(), json!(heavy));
    }
    if let Some(slots) = entry.slots {
        obj.insert("slots".to_owned(), json!(slots));
    }
    if let Some(cores) = entry.cores {
        obj.insert("cores".to_owned(), json!(cores));
    }
    if let Some(swap_pct) = entry.swap_pct {
        obj.insert("swap_pct".to_owned(), json!(swap_pct));
    }
    if entry.active.is_none()
        || entry.cap.is_none()
        || entry.heavy.is_none()
        || entry.slots.is_none()
        || entry.cores.is_none()
    {
        push_unique_reason(reasons, "capacity unknown");
    }
    if let (Some(active), Some(cap)) = (entry.active, entry.cap)
        && cap > 0
        && active >= cap
    {
        push_unique_reason(reasons, "worker cap");
    }
    if let (Some(heavy), Some(slots)) = (entry.heavy, entry.slots)
        && slots > 0
        && heavy >= slots
    {
        push_unique_reason(reasons, "heavy slots busy");
    }
    if let Some(swap_pct) = entry.swap_pct
        && swap_pct >= SWAP_BUSY_THRESHOLD_PCT
        && !reasons.iter().any(|r| r.starts_with("swap busy"))
    {
        push_unique_reason(reasons, &format!("swap busy ({swap_pct}%)"));
    }
}

fn append_worker_row_reasons(
    reasons: &mut Vec<String>,
    row: &Value,
    ci_reading: Option<&CiHostReading>,
) {
    let status_ok = row.get("status").and_then(Value::as_str) == Some("ok");
    let health = row.get("health");
    let has_disk = health
        .and_then(|h| h.get("diskMiB"))
        .and_then(Value::as_u64)
        .is_some();
    let has_floor = health
        .and_then(|h| h.get("floorGiB"))
        .and_then(Value::as_u64)
        .is_some_and(|v| v > 0);
    if !status_ok || !has_disk || !has_floor {
        push_unique_reason(reasons, "inventory unknown");
    }
    if health
        .and_then(|h| h.get("lowDisk"))
        .and_then(Value::as_bool)
        == Some(true)
    {
        push_unique_reason(reasons, "low disk");
    }
    if ci_reading.map(|r| r.state) != Some(CiHostState::Clear) {
        push_unique_reason(reasons, ADMIT_ONLY_REASON);
    }
}

fn build_observed_worker_row(
    host: &str,
    roster_raw: &str,
    health_json: Value,
    prior_worker: Option<&PriorWorkerAgents>,
    now_secs: i64,
) -> Value {
    let mut row = build_worker_row(host, roster_raw, now_secs);
    if row.get("status").and_then(Value::as_str) == Some("unknown")
        && let Some(prior) = prior_worker
    {
        row["at"] = json!(prior.at);
        row["status"] = json!("stale");
        row["agents"] = Value::Array(prior.agents.clone());
    }
    row["health"] = health_json;
    row
}

fn apply_stale_ci_flags_fallback(
    summary: &mut CiHostReading,
    prior: Option<&CiHostReading>,
    now_secs: i64,
) {
    let Some(prev) = prior else {
        return;
    };
    if prev.at <= 0
        || now_secs.abs_diff(prev.at) > PRIOR_AGENTS_MAX_AGE_SECS
        || prev.flags.is_empty()
    {
        return;
    }
    let mut merged: BTreeSet<CiFlag> = summary.flags.iter().copied().collect();
    let initial_len = merged.len();
    merged.extend(prev.flags.iter().copied());
    if merged.len() > initial_len {
        summary.flags = merged.into_iter().collect();
        summary.at = prev.at;
    }
}

#[derive(Default)]
struct ProbeAccumulator {
    failed: Vec<String>,
    workers: BTreeMap<String, Value>,
    ci_readings: BTreeMap<String, CiHostReading>,
    playbooks: Vec<ObservedPlaybookRun>,
}

impl ProbeAccumulator {
    fn record_failure(
        &mut self,
        host: &str,
        role: HostRole,
        ci_mode: CiProbeMode,
        prior: &PriorMonitorState,
        now_secs: i64,
    ) {
        if ci_mode != CiProbeMode::None {
            let mut summary = summarize_ci_sample(None, prior.ci.get(host), now_secs);
            apply_stale_ci_flags_fallback(&mut summary, prior.ci.get(host), now_secs);
            self.ci_readings.insert(host.to_owned(), summary);
        }
        if role == HostRole::Worker {
            self.failed.push(host.to_owned());
            let row = if let Some(saved) = prior.workers.get(host) {
                json!({
                    "host": host,
                    "at": saved.at,
                    "status": "stale",
                    "agents": saved.agents
                })
            } else {
                json!({ "host": host, "at": now_secs, "status": "unknown" })
            };
            self.workers.insert(host.to_owned(), row);
        }
    }
}

async fn probe_single_host(
    host: &str,
    jump: Option<&str>,
    ci_target: &CiTarget,
    role: HostRole,
) -> Result<String, AppError> {
    let remote_cmd = build_remote_probe_command(ci_target, role);
    match exec_ssh(host, None, &remote_cmd).await {
        Ok(out) => Ok(out),
        Err(first_err) if should_retry_ssh(&first_err) => {
            if let Some(jump_host) = jump {
                exec_ssh(host, Some(jump_host), &remote_cmd).await
            } else {
                tokio::time::sleep(Duration::from_millis(700)).await;
                exec_ssh(host, None, &remote_cmd).await
            }
        }
        Err(err) => Err(err),
    }
}

fn build_remote_probe_command(ci_target: &CiTarget, role: HostRole) -> String {
    let mut script = String::from(
        "head -1 /proc/stat && sleep 0.3 && head -1 /proc/stat && grep \"^MemAvailable:\" /proc/meminfo || exit 1\n",
    );
    if role == HostRole::Worker {
        script.push_str(ROSTER_PROBE);
        script.push_str(HEALTH_PROBE);
        script.push_str(PLAYBOOK_PROBE);
    } else {
        script.push_str("echo unavailable\necho unknown\necho '[]'");
    }
    match ci_target {
        CiTarget::None => {}
        CiTarget::Plain => {
            script.push_str("\npython3 -  <<'COORD_PROBE' || echo unknown\n");
            script.push_str(CI_PROBE_PY);
            script.push_str("\nCOORD_PROBE\n");
        }
        CiTarget::Slice(group) => {
            script.push_str("\npython3 - ");
            script.push_str(group);
            script.push_str(" <<'COORD_PROBE' || echo unknown\n");
            script.push_str(CI_PROBE_PY);
            script.push_str("\nCOORD_PROBE\n");
        }
    }
    script
}

async fn exec_ssh(host: &str, jump: Option<&str>, remote_cmd: &str) -> Result<String, AppError> {
    let mut cmd = Command::new("ssh");
    cmd.kill_on_drop(true);
    cmd.args([
        "-T",
        "-o",
        "BatchMode=yes",
        "-o",
        "StrictHostKeyChecking=yes",
        "-o",
        "ConnectTimeout=4",
    ]);
    if let Some(jump_host) = jump {
        cmd.arg("-o").arg(format!(
            "ProxyCommand=ssh -o StrictHostKeyChecking=yes -o BatchMode=yes -o ConnectTimeout=4 -W %h:%p {jump_host}"
        ));
    }
    cmd.arg(host).arg(remote_cmd);
    let output = timeout(Duration::from_secs(SSH_TIMEOUT_SECS), cmd.output())
        .await
        .map_err(|_| AppError::Invalid(format!("ssh timeout on {host}")))?
        .map_err(|e| AppError::Invalid(format!("ssh spawn failed on {host}: {e}")))?;
    if !output.status.success() {
        let code = output.status.code().unwrap_or(-1);
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(AppError::Invalid(format!("ssh({code}) {host}: {stderr}")));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn should_retry_ssh(err: &AppError) -> bool {
    let msg = err.message().to_ascii_lowercase();
    msg.starts_with("ssh(255)")
        && (msg.contains("connection reset")
            || msg.contains("connection closed")
            || msg.contains("timed out")
            || msg.contains("refused")
            || msg.contains("no route to host")
            || msg.contains("network is unreachable"))
}

struct ParsedHostProbe<'a> {
    roster_raw: &'a str,
    health_json: Value,
    ci_sample: Option<CiHostSample>,
    playbooks: Vec<ObservedPlaybookRun>,
}

fn parse_host_output<'a>(
    host: &str,
    raw: &'a str,
    ci_mode: CiProbeMode,
    floor_gib: Option<u64>,
) -> Result<ParsedHostProbe<'a>, AppError> {
    let lines: Vec<&str> = raw.trim().lines().collect();
    let expected = if ci_mode == CiProbeMode::None { 6 } else { 7 };
    if lines.len() != expected {
        return Err(AppError::Invalid(format!(
            "unexpected probe line count: {} (expected {expected})",
            lines.len()
        )));
    }
    let (idle_a, total_a) = parse_cpu_line(lines[0])?;
    let (idle_b, total_b) = parse_cpu_line(lines[1])?;
    let free_mib = parse_mem_available_mib(lines[2])?;
    let total_delta = total_b.saturating_sub(total_a);
    let idle_delta = idle_b.saturating_sub(idle_a);
    if total_delta == 0 || idle_delta > total_delta {
        return Err(AppError::Invalid("invalid CPU tick delta".into()));
    }
    let cpu_idle = (100 * idle_delta) / total_delta;
    let health_json = parse_health_line(lines[4], free_mib, cpu_idle, floor_gib);
    let playbooks = parse_playbooks_line(host, lines[5]);
    let ci_sample = if ci_mode == CiProbeMode::None {
        None
    } else {
        parse_ci_sample_line(lines[6], free_mib, ci_mode)
    };
    Ok(ParsedHostProbe {
        roster_raw: lines[3],
        health_json,
        ci_sample,
        playbooks,
    })
}

fn parse_observed_timestamp(item: &Value) -> Option<i64> {
    for key in [
        "updated_at",
        "completed_at",
        "finished_at",
        "updatedAt",
        "completedAt",
        "finishedAt",
    ] {
        let Some(val) = item.get(key) else {
            continue;
        };
        if let Some(secs) = val.as_i64().filter(|&v| v > 0) {
            return Some(if secs > 1_000_000_000_000 {
                secs / 1_000
            } else {
                secs
            });
        }
        if let Some(iso) = val.as_str()
            && let Some(ms) = parse_iso_utc_millis(iso.trim())
            && ms > 0
        {
            return Some(ms / 1_000);
        }
    }
    None
}

fn str_field(item: &Value, key: &str, default: &str) -> String {
    item.get(key)
        .and_then(Value::as_str)
        .unwrap_or(default)
        .to_owned()
}

fn parse_playbooks_line(host: &str, raw: &str) -> Vec<ObservedPlaybookRun> {
    let Ok(items) = serde_json::from_str::<Vec<Value>>(raw) else {
        return Vec::new();
    };
    items
        .into_iter()
        .filter_map(|item| {
            let run_id = item.get("run_id")?.as_str()?.trim().to_owned();
            if run_id.is_empty() {
                return None;
            }
            let pr_number = item
                .get("pr")
                .and_then(Value::as_str)
                .and_then(|s| s.trim().trim_start_matches('#').parse::<u64>().ok());
            let updated_at = parse_observed_timestamp(&item);
            Some(ObservedPlaybookRun {
                snapshot: PlaybookRunSnapshot {
                    run_id,
                    host: host.to_owned(),
                    playbook: str_field(&item, "playbook", ""),
                    worker: str_field(&item, "worker", ""),
                    task_id: str_field(&item, "task_id", ""),
                    pr_number,
                    status: str_field(&item, "status", "unknown"),
                    current_step: str_field(&item, "step", ""),
                    head_sha: str_field(&item, "sha", ""),
                    provider: str_field(&item, "provider", ""),
                    model: str_field(&item, "model", ""),
                    waiting_question: str_field(&item, "wq", ""),
                    failure_class: str_field(&item, "fail", ""),
                    evidence_path: str_field(&item, "ev", ""),
                },
                updated_at,
            })
        })
        .collect()
}

fn playbook_to_json(observed: &ObservedPlaybookRun) -> Value {
    let run = &observed.snapshot;
    let mut obj = json!({
        "run_id": run.run_id,
        "host": run.host,
        "playbook": run.playbook,
        "worker": run.worker,
        "task_id": run.task_id,
        "pr_number": run.pr_number,
        "status": run.status,
        "current_step": run.current_step,
        "head_sha": run.head_sha,
        "provider": run.provider,
        "model": run.model,
        "waiting_question": run.waiting_question,
        "failure_class": run.failure_class,
        "evidence_path": run.evidence_path
    });
    if let Some(ts) = observed.updated_at {
        obj["updated_at"] = json!(ts);
    }
    obj
}

/// Extract typed [`ObservedPlaybookRun`] entries from an `observe_fleet` JSON payload.
pub(super) fn parse_observed_playbooks(doc: &Value) -> Vec<ObservedPlaybookRun> {
    let Some(items) = doc.get("playbooks").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let run_id = item.get("run_id")?.as_str()?.to_owned();
            let updated_at = parse_observed_timestamp(item);
            Some(ObservedPlaybookRun {
                snapshot: PlaybookRunSnapshot {
                    run_id,
                    host: item.get("host")?.as_str()?.to_owned(),
                    playbook: item.get("playbook")?.as_str()?.to_owned(),
                    worker: str_field(item, "worker", ""),
                    task_id: str_field(item, "task_id", ""),
                    pr_number: item.get("pr_number").and_then(Value::as_u64),
                    status: item.get("status")?.as_str()?.to_owned(),
                    current_step: str_field(item, "current_step", ""),
                    head_sha: str_field(item, "head_sha", ""),
                    provider: str_field(item, "provider", ""),
                    model: str_field(item, "model", ""),
                    waiting_question: str_field(item, "waiting_question", ""),
                    failure_class: str_field(item, "failure_class", ""),
                    evidence_path: str_field(item, "evidence_path", ""),
                },
                updated_at,
            })
        })
        .collect()
}

fn parse_cpu_line(line: &str) -> Result<(u64, u64), AppError> {
    let mut parts = line.split_whitespace();
    if parts.next() != Some("cpu") {
        return Err(AppError::Invalid("missing cpu prefix".into()));
    }
    let mut ticks = [0_u64; 8];
    for slot in &mut ticks {
        let token = parts
            .next()
            .ok_or_else(|| AppError::Invalid("incomplete cpu line".into()))?;
        *slot = token
            .parse::<u64>()
            .map_err(|_| AppError::Invalid("non-numeric cpu tick".into()))?;
    }
    let total = ticks
        .iter()
        .try_fold(0_u64, |acc, &v| acc.checked_add(v))
        .ok_or_else(|| AppError::Invalid("cpu tick overflow".into()))?;
    Ok((ticks[3], total))
}

fn parse_mem_available_mib(line: &str) -> Result<u64, AppError> {
    let rest = line
        .strip_prefix("MemAvailable:")
        .ok_or_else(|| AppError::Invalid("missing MemAvailable".into()))?
        .trim();
    let kb_str = rest
        .strip_suffix("kB")
        .ok_or_else(|| AppError::Invalid("missing kB suffix".into()))?
        .trim();
    let kb = kb_str
        .parse::<u64>()
        .map_err(|_| AppError::Invalid("invalid MemAvailable number".into()))?;
    Ok(kb / 1024)
}

fn parse_health_line(raw: &str, free_mb: u64, cpu_idle: u64, floor_gib: Option<u64>) -> Value {
    let (disk_mib, permits) = match serde_json::from_str::<Vec<Value>>(raw) {
        Ok(arr) if arr.len() == 2 => (arr[0].as_u64(), arr[1].as_u64()),
        _ => (None, None),
    };
    let low_disk = match (disk_mib, floor_gib) {
        (Some(d), Some(f)) => d < f.saturating_mul(1024),
        _ => false,
    };
    json!({
        "diskMiB": disk_mib,
        "permits": permits,
        "freeMb": free_mb,
        "cpuIdle": cpu_idle,
        "floorGiB": floor_gib,
        "lowDisk": low_disk
    })
}

fn build_worker_row(host: &str, raw: &str, at: i64) -> Value {
    if raw == "unavailable" {
        return json!({ "host": host, "at": at, "status": "no-cli" });
    }
    let Ok(items) = serde_json::from_str::<Vec<Vec<Value>>>(raw) else {
        return json!({ "host": host, "at": at, "status": "unknown" });
    };
    let mut seen = BTreeSet::new();
    let mut agents = Vec::with_capacity(items.len());
    for entry in items {
        if entry.len() != 4 {
            return json!({ "host": host, "at": at, "status": "unknown" });
        }
        let Some(id) = entry[0].as_str() else {
            return json!({ "host": host, "at": at, "status": "unknown" });
        };
        let label = entry[1].as_str().map(str::to_owned);
        let Some(status) = entry[2].as_str() else {
            return json!({ "host": host, "at": at, "status": "unknown" });
        };
        let Some(provider) = entry[3].as_str() else {
            return json!({ "host": host, "at": at, "status": "unknown" });
        };
        if !seen.insert(id.to_owned()) {
            return json!({ "host": host, "at": at, "status": "unknown" });
        }
        agents.push(json!({
            "id": id,
            "label": label,
            "status": status,
            "provider": provider
        }));
    }
    json!({ "host": host, "at": at, "status": "ok", "agents": agents })
}

#[derive(Deserialize)]
struct RawCiProbe {
    total: u64,
    unreadable: u64,
    tests: Vec<(String, u64, u64, u64)>,
    #[serde(default)]
    slice: Option<RawCiSlice>,
}

#[derive(Deserialize)]
struct RawCiSlice {
    epoch: String,
    limit: u64,
    anon: u64,
    kills: u64,
}

fn parse_ci_sample_line(raw: &str, free_mib: u64, ci_mode: CiProbeMode) -> Option<CiHostSample> {
    let parsed: RawCiProbe = serde_json::from_str(raw).ok()?;
    let expects_slice = ci_mode == CiProbeMode::Slice;
    if parsed.total == 0
        || free_mib > parsed.total
        || parsed.tests.len() > 256
        || parsed.slice.is_some() != expects_slice
    {
        return None;
    }
    let suites: Vec<CiSuiteSample> = parsed
        .tests
        .into_iter()
        .map(|(name, count, anon_mib, locations)| CiSuiteSample {
            name,
            count,
            anon_mib,
            locations,
        })
        .collect();
    let slice = parsed.slice.map(|s| CiSliceSample {
        epoch: s.epoch,
        limit_mib: s.limit,
        anon_mib: s.anon,
        kills: s.kills,
    });
    Some(CiHostSample {
        total_mib: parsed.total,
        free_mib,
        unreadable: parsed.unreadable,
        suites,
        slice,
    })
}

fn ci_reading_to_json(row: &CiHostReading) -> Value {
    let flags: Vec<&str> = row.flags.iter().map(|f| f.as_str()).collect();
    let suites: Vec<Value> = row
        .suites
        .iter()
        .map(|s| json!({"name": s.name, "count": s.count, "anon": s.anon_mib, "locations": s.locations}))
        .collect();
    let mut obj = json!({
        "at": row.at,
        "state": row.state.as_str(),
        "flags": flags,
        "total": row.total_mib,
        "free": row.free_mib,
        "suites": suites
    });
    if let Some(slice) = &row.slice {
        obj["slice"] = json!({
            "epoch": slice.epoch,
            "limit": slice.limit_mib,
            "anon": slice.anon_mib,
            "kills": slice.kills
        });
    }
    if let Some(base) = &row.baseline {
        obj["baseline"] = json!({ "epoch": base.epoch, "kills": base.kills });
    }
    if let Some(kill_at) = row.kill_at {
        obj["killAt"] = json!(kill_at);
    }
    if let Some(new_kills) = row.new_kills {
        obj["newKills"] = json!(new_kills);
    }
    obj
}

fn parse_prior_monitor_state(prior_monitor_json: Option<&str>, now_secs: i64) -> PriorMonitorState {
    let mut state = PriorMonitorState::default();
    let Some(path) = prior_monitor_json else {
        return state;
    };
    if let Ok(raw) = fs::read_to_string(path)
        && let Ok(doc) = serde_json::from_str::<Value>(&raw)
    {
        collect_prior_ci_state(&doc, &mut state);
        collect_prior_worker_agents(&doc, now_secs, &mut state.workers);
    }
    if let Some(sibling_path) = sibling_rust_monitor_path(path)
        && let Ok(raw) = fs::read_to_string(&sibling_path)
        && let Ok(doc) = serde_json::from_str::<Value>(&raw)
    {
        collect_prior_worker_agents(&doc, now_secs, &mut state.workers);
        let sibling_ci_at = doc
            .get("ci")
            .and_then(|c| c.get("at"))
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if sibling_ci_at > state.ci_at || (state.ci.is_empty() && sibling_ci_at > 0) {
            collect_prior_ci_state(&doc, &mut state);
        }
    }
    state
}

fn collect_prior_ci_state(doc: &Value, state: &mut PriorMonitorState) {
    let Some(ci) = doc.get("ci") else {
        return;
    };
    if let Some(at) = ci.get("at").and_then(Value::as_i64) {
        state.ci_at = state.ci_at.max(at);
    }
    collect_prior_ci_readings(ci, &mut state.ci);
    collect_prior_ci_history(ci, &mut state.ci_history);
}

fn collect_prior_ci_readings(ci: &Value, out: &mut BTreeMap<String, CiHostReading>) {
    let Some(hosts) = ci.get("hosts").and_then(Value::as_object) else {
        return;
    };
    for (host, val) in hosts {
        let state = match val.get("state").and_then(Value::as_str) {
            Some("clear") => CiHostState::Clear,
            Some("defer-heavy") => CiHostState::DeferHeavy,
            _ => CiHostState::Unknown,
        };
        let flags: Vec<CiFlag> = val
            .get("flags")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|v| v.as_str().and_then(CiFlag::parse_wire))
                    .collect::<BTreeSet<_>>()
                    .into_iter()
                    .collect()
            })
            .unwrap_or_default();
        let suites = parse_prior_ci_suites(val.get("suites"));
        let slice = val.get("slice").and_then(|s| {
            Some(CiSliceSample {
                epoch: s.get("epoch")?.as_str()?.to_owned(),
                limit_mib: s.get("limit")?.as_u64()?,
                anon_mib: s.get("anon")?.as_u64()?,
                kills: s.get("kills")?.as_u64()?,
            })
        });
        let baseline = val.get("baseline").and_then(|b| {
            Some(CiKillBaseline {
                epoch: b.get("epoch")?.as_str()?.to_owned(),
                kills: b.get("kills")?.as_u64()?,
            })
        });
        out.insert(
            host.clone(),
            CiHostReading {
                at: val.get("at").and_then(Value::as_i64).unwrap_or(0),
                state,
                flags,
                total_mib: val.get("total").and_then(Value::as_u64),
                free_mib: val.get("free").and_then(Value::as_u64),
                suites,
                slice,
                baseline,
                kill_at: val.get("killAt").and_then(Value::as_i64),
                new_kills: val.get("newKills").and_then(Value::as_u64),
            },
        );
    }
}

fn parse_prior_ci_suites(raw: Option<&Value>) -> Vec<CiSuiteSample> {
    raw.and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|s| {
                    Some(CiSuiteSample {
                        name: s.get("name")?.as_str()?.to_owned(),
                        count: s.get("count")?.as_u64()?,
                        anon_mib: s.get("anon")?.as_u64()?,
                        locations: s.get("locations")?.as_u64()?,
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

fn collect_prior_ci_history(ci: &Value, out: &mut Vec<PriorCiHistoryEntry>) {
    let Some(items) = ci.get("history").and_then(Value::as_array) else {
        return;
    };
    for item in items {
        let Some(at) = item.get("at").and_then(Value::as_i64).filter(|&t| t > 0) else {
            continue;
        };
        let Some(host) = item
            .get("host")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|h| !h.is_empty())
        else {
            continue;
        };
        let flags: Vec<String> = item
            .get("flags")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        if flags.is_empty() {
            continue;
        }
        out.push(PriorCiHistoryEntry {
            at,
            host: host.to_owned(),
            flags,
            free: item.get("free").and_then(Value::as_u64),
            tests_mib: item.get("testsMiB").and_then(Value::as_u64),
            new_kills: item.get("newKills").and_then(Value::as_u64),
            suites: parse_prior_ci_suites(item.get("suites")),
        });
    }
}

fn build_ci_history(
    prior_history: &[PriorCiHistoryEntry],
    prior_hosts: &BTreeMap<String, CiHostReading>,
    current_hosts: &BTreeMap<String, CiHostReading>,
    now_secs: i64,
) -> Vec<Value> {
    let mut combined = Vec::with_capacity(prior_history.len().saturating_add(current_hosts.len()));
    for (host, row) in current_hosts {
        let prev_flags = prior_hosts
            .get(host)
            .map_or(&[][..], |prev| prev.flags.as_slice());
        let flags_changed = row.flags != prev_flags;
        let has_new_kills = row.new_kills.is_some_and(|k| k > 0);
        if row.flags.is_empty() || (!has_new_kills && !flags_changed) {
            continue;
        }
        let tests_mib = row.total_mib.map(|_| {
            row.suites
                .iter()
                .fold(0_u64, |acc, s| acc.saturating_add(s.anon_mib))
        });
        let heavy_suites: Vec<CiSuiteSample> = row
            .suites
            .iter()
            .filter(|s| s.anon_mib >= HEAVY_HISTORY_SUITE_MIN_MIB)
            .take(MAX_HISTORY_SUITES)
            .cloned()
            .collect();
        combined.push(PriorCiHistoryEntry {
            at: now_secs,
            host: host.clone(),
            flags: row.flags.iter().map(|f| f.as_str().to_owned()).collect(),
            free: row.free_mib,
            tests_mib,
            new_kills: row.new_kills,
            suites: heavy_suites,
        });
    }
    combined.extend(prior_history.iter().cloned());
    combined.sort_by_key(|entry| std::cmp::Reverse(entry.at));

    let mut seen = BTreeSet::new();
    let mut deduped = Vec::with_capacity(CI_HISTORY_CAP);
    for entry in combined {
        let key = (
            entry.at,
            entry.host.clone(),
            entry.flags.clone(),
            entry.new_kills,
        );
        if seen.insert(key) {
            deduped.push(ci_history_entry_to_json(&entry));
            if deduped.len() >= CI_HISTORY_CAP {
                break;
            }
        }
    }
    deduped
}

fn ci_history_entry_to_json(entry: &PriorCiHistoryEntry) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("at".to_owned(), json!(entry.at));
    obj.insert("host".to_owned(), json!(entry.host));
    obj.insert("flags".to_owned(), json!(entry.flags));
    if let Some(free) = entry.free {
        obj.insert("free".to_owned(), json!(free));
    }
    if let Some(tests_mib) = entry.tests_mib {
        obj.insert("testsMiB".to_owned(), json!(tests_mib));
    }
    if let Some(new_kills) = entry.new_kills {
        obj.insert("newKills".to_owned(), json!(new_kills));
    }
    if !entry.suites.is_empty() {
        let suites: Vec<Value> = entry
            .suites
            .iter()
            .map(|s| {
                json!({
                    "name": s.name,
                    "count": s.count,
                    "anon": s.anon_mib,
                    "locations": s.locations
                })
            })
            .collect();
        obj.insert("suites".to_owned(), Value::Array(suites));
    }
    Value::Object(obj)
}

fn collect_prior_worker_agents(
    doc: &Value,
    now_secs: i64,
    out: &mut BTreeMap<String, PriorWorkerAgents>,
) {
    let doc_at = doc.get("at").and_then(Value::as_i64);
    let Some(workers) = doc
        .get("observers")
        .and_then(|o| o.get("workers"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for entry in workers {
        let Some(host) = entry.get("host").and_then(Value::as_str) else {
            continue;
        };
        if host.is_empty() {
            continue;
        }
        let Some(prior_at) = entry.get("at").and_then(Value::as_i64).or(doc_at) else {
            continue;
        };
        if prior_at <= 0 || now_secs.abs_diff(prior_at) > PRIOR_AGENTS_MAX_AGE_SECS {
            continue;
        }
        let Some(agents) = entry.get("agents").and_then(Value::as_array) else {
            continue;
        };
        let status = entry.get("status").and_then(Value::as_str).unwrap_or("");
        if agents.is_empty() && status != "ok" {
            continue;
        }
        let should_replace = match out.get(host) {
            None => true,
            Some(existing) => {
                (!agents.is_empty() && existing.agents.is_empty())
                    || (!agents.is_empty() && prior_at > existing.at)
            }
        };
        if should_replace {
            out.insert(
                host.to_owned(),
                PriorWorkerAgents {
                    at: prior_at,
                    agents: agents.clone(),
                },
            );
        }
    }
}

fn parse_env_json_map<T: for<'de> Deserialize<'de>>(key: &str) -> Result<T, String> {
    let raw = match std::env::var(key) {
        Ok(val) if val.trim().is_empty() => "{}".to_owned(),
        Ok(val) => val,
        Err(std::env::VarError::NotPresent) => "{}".to_owned(),
        Err(std::env::VarError::NotUnicode(_)) => {
            return Err(format!("{key} contains invalid UTF-8"));
        }
    };
    serde_json::from_str(&raw).map_err(|e| format!("invalid JSON in {key}: {e}"))
}

fn is_valid_host_alias(host: &str) -> bool {
    let bytes = host.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 63
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn is_valid_cgroup_slice(slice: &str) -> bool {
    !slice.is_empty()
        && slice.split('/').all(|seg| {
            seg.strip_suffix(".slice")
                .is_some_and(|stem| !stem.is_empty())
                && seg
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn record_failure_retains_fresh_prior_worker_agents_as_stale_and_drops_expired() {
        let dir = tempdir().expect("tempdir");
        let prior_path = dir.path().join("coord.sqlite.monitor.json");
        let prior_at = 1_797_484_000_i64;
        fs::write(
            &prior_path,
            json!({
                "at": prior_at,
                "observers": {
                    "workers": [{
                        "host": "pat-dev3-ts",
                        "at": prior_at,
                        "status": "ok",
                        "agents": [
                            {"id": "11111111-0000-0000-0000-000000000000", "label": "WTRR1", "status": "running", "provider": "codex"},
                            {"id": "22222222-0000-0000-0000-000000000000", "label": "WDBL1", "status": "running", "provider": "codex"}
                        ]
                    }]
                }
            })
            .to_string(),
        )
        .expect("write prior monitor");

        let fresh_prior = parse_prior_monitor_state(prior_path.to_str(), prior_at + 120);
        let mut acc = ProbeAccumulator::default();
        acc.record_failure(
            "pat-dev3-ts",
            HostRole::Worker,
            CiProbeMode::None,
            &fresh_prior,
            prior_at + 120,
        );
        let row = acc.workers.get("pat-dev3-ts").expect("worker row");
        assert_eq!(row["status"], "stale");
        assert_eq!(row["at"], prior_at);
        assert_eq!(row["agents"].as_array().expect("agents").len(), 2);
        assert_eq!(row["agents"][0]["label"], "WTRR1");
        assert_eq!(acc.failed, vec!["pat-dev3-ts"]);

        let expired_prior = parse_prior_monitor_state(prior_path.to_str(), prior_at + 181);
        let mut expired_acc = ProbeAccumulator::default();
        expired_acc.record_failure(
            "pat-dev3-ts",
            HostRole::Worker,
            CiProbeMode::None,
            &expired_prior,
            prior_at + 181,
        );
        let expired_row = expired_acc.workers.get("pat-dev3-ts").expect("worker row");
        assert_eq!(expired_row["status"], "unknown");
        assert!(expired_row.get("agents").is_none());
    }

    #[test]
    fn prior_ci_history_and_flags_are_preserved_deduped_and_capped_at_32() {
        let dir = tempdir().expect("tempdir");
        let prior_path = dir.path().join("coord.sqlite.monitor.json");
        let base_at = 1_797_484_000_i64;
        let prior_history: Vec<Value> = (0..32)
            .map(|i| {
                json!({
                    "at": base_at - i * 60,
                    "host": "pat-dev-ts",
                    "flags": ["Low available memory"]
                })
            })
            .collect();
        fs::write(
            &prior_path,
            json!({
                "at": base_at,
                "ci": {
                    "at": base_at,
                    "hosts": {
                        "pat-dev3-ts": {
                            "at": base_at,
                            "state": "defer-heavy",
                            "flags": ["Low available memory", "Heavy test process"],
                            "killAt": base_at - 10
                        }
                    },
                    "history": prior_history
                }
            })
            .to_string(),
        )
        .expect("write prior monitor");

        let prior = parse_prior_monitor_state(prior_path.to_str(), base_at + 60);
        assert_eq!(prior.ci_history.len(), 32);
        let prior_row = prior.ci.get("pat-dev3-ts").expect("prior ci host");
        assert!(prior_row.flags.contains(&CiFlag::LowAvailableMemory));
        assert!(prior_row.flags.contains(&CiFlag::HeavyTestProcess));

        let mut acc = ProbeAccumulator::default();
        acc.record_failure(
            "pat-dev3-ts",
            HostRole::Worker,
            CiProbeMode::Plain,
            &prior,
            base_at + 60,
        );
        let fallback = acc.ci_readings.get("pat-dev3-ts").expect("fallback ci");
        assert_eq!(fallback.at, base_at);
        assert_eq!(fallback.state, CiHostState::Unknown);
        assert!(fallback.flags.contains(&CiFlag::CiReadingsUnavailable));
        assert!(fallback.flags.contains(&CiFlag::LowAvailableMemory));
        assert!(fallback.flags.contains(&CiFlag::HeavyTestProcess));

        let history =
            build_ci_history(&prior.ci_history, &prior.ci, &acc.ci_readings, base_at + 60);
        assert_eq!(history.len(), 32);
        assert_eq!(history[0]["host"], "pat-dev3-ts");
        assert_eq!(history[0]["at"], base_at + 60);
    }

    #[test]
    fn parse_playbooks_line_and_observed_playbooks_preserve_real_timestamps() {
        let raw = json!([
            {
                "run_id": "run_sec",
                "playbook": "rsh-pr",
                "worker": "WTRLANG1",
                "task_id": "W1501",
                "pr": "#3025",
                "status": "failed",
                "step": "ci",
                "updated_at": 1_797_400_123_i64
            },
            {
                "run_id": "run_ms",
                "playbook": "rsh-pr",
                "worker": "WCARD1",
                "pr": "3024",
                "status": "failed",
                "step": "review",
                "completedAt": 1_797_400_456_789_i64
            },
            {
                "run_id": "run_iso",
                "playbook": "rsh-pr",
                "worker": "WMF5",
                "pr": "",
                "status": "failed",
                "step": "",
                "completed_at": "2026-12-17T08:00:00Z"
            }
        ])
        .to_string();

        let parsed = parse_playbooks_line("pat-dev-ts", &raw);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].snapshot.task_id, "W1501");
        assert_eq!(parsed[0].snapshot.pr_number, Some(3025));
        assert_eq!(parsed[0].updated_at, Some(1_797_400_123));
        assert_eq!(parsed[1].updated_at, Some(1_797_400_456));
        assert_eq!(
            parsed[2].updated_at,
            parse_iso_utc_millis("2026-12-17T08:00:00Z").map(|ms| ms / 1_000)
        );

        let doc = json!({
            "playbooks": parsed.iter().map(playbook_to_json).collect::<Vec<_>>()
        });
        let roundtrip = parse_observed_playbooks(&doc);
        assert_eq!(roundtrip, parsed);
    }
}
