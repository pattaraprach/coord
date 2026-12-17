//! Concurrent native Rust SSH host observer, Paseo worker roster collector, and CI pressure probe.
//!
//! Replaces `scripts/host-observer.mjs`, `scripts/worker-roster.mjs`, `scripts/host-health.mjs`,
//! and `scripts/ci-pressure.mjs` sampling with bounded `tokio` concurrency and fail-closed validation.

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    time::Duration,
};

use coord_domain::{
    CiHostReading, CiHostSample, CiSliceSample, CiSuiteSample, PlaybookRunSnapshot,
    summarize_ci_sample,
};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::{process::Command, task::JoinSet, time::timeout};

use crate::{
    Reply,
    error::{AppError, CommandReply},
};

use super::legacy_import::sibling_rust_monitor_path;

const CI_PROBE_PY: &str = include_str!("../../../../scripts/ci-probe.py");
const SSH_TIMEOUT_SECS: u64 = 13;
const MAX_HOSTS: usize = 12;
const PRIOR_AGENTS_MAX_AGE_SECS: u64 = 180;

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
import glob,json,os
root=os.path.expanduser("~/.paseo/plugin-data/lerenn/paseo-playbooks/runs")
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
        pr_s=str(inp.get("pr") or "").strip().lstrip("#")
        if st=="failed" and pr_s in owners:
            oid,desc=owners[pr_s]
            if len(oid)>=6 and oid.upper() not in ("HOLD","PARK","LINE") and all(c.isalnum() or c in "-_" for c in oid):
                first=(desc.split() or [""])[0]
                worker=(first+" ("+oid+")") if first else oid
                st="running"
                cur="implement"
                fail_cls=""
        out.append({"run_id":d.get("id",""),"playbook":pb,"worker":worker,"pr":str(inp.get("pr") or ""),"status":st,"step":cur,"sha":sha,"provider":prov,"model":mod,"wq":wq,"fail":fail_cls,"ev":p})
    except Exception: pass
print(json.dumps(out))' || echo '[]'"##;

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
}

impl FleetObserverConfig {
    /// Load fleet observer configuration from standard `COORD_*` environment variables.
    ///
    /// # Errors
    /// Returns an error message when any `COORD_*` JSON environment variable is malformed.
    pub fn from_env() -> Result<Self, String> {
        let observe_hosts: Vec<String> = std::env::var("COORD_OBSERVE_HOSTS")
            .unwrap_or_default()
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
        Ok(Self {
            observe_hosts,
            jumps,
            ci_hosts,
            disk_min_gib,
            placement_routes,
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
        let alias = config.placement_routes.get(&host).cloned();
        set.spawn(async move {
            let outcome = probe_single_host(&host, jump.as_deref(), &ci_target, role).await;
            (host, role, ci_target.mode(), floor_gib, alias, outcome)
        });
    }

    let mut acc = ProbeAccumulator::default();

    while let Some(joined) = set.join_next().await {
        let Ok((host, role, ci_mode, floor_gib, alias, outcome)) = joined else {
            continue;
        };
        match outcome {
            Ok(raw) => {
                if let Ok(parsed) = parse_host_output(&host, &raw, ci_mode, floor_gib) {
                    if ci_mode != CiProbeMode::None {
                        let summary = summarize_ci_sample(
                            parsed.ci_sample.as_ref(),
                            prior.ci.get(&host),
                            now_secs,
                        );
                        acc.ci_hosts
                            .insert(host.clone(), ci_reading_to_json(&summary));
                    }
                    if role == HostRole::Worker {
                        let row = build_observed_worker_row(
                            &host,
                            parsed.roster_raw,
                            parsed.health_json,
                            alias,
                            prior.workers.get(&host),
                            now_secs,
                        );
                        acc.workers.insert(host.clone(), row);
                        acc.playbooks.extend(parsed.playbooks);
                    }
                    continue;
                }
                acc.record_failure(&host, role, ci_mode, &prior, now_secs);
            }
            Err(_) => acc.record_failure(&host, role, ci_mode, &prior, now_secs),
        }
    }

    acc.failed.sort();
    let workers: Vec<Value> = acc.workers.into_values().collect();
    let playbooks_json: Vec<Value> = acc.playbooks.iter().map(playbook_to_json).collect();
    CommandReply::ok(&json!({
        "at": now_secs,
        "observers": {
            "configured": config.observe_hosts.len(),
            "failed": acc.failed,
            "workers": workers
        },
        "playbooks": playbooks_json,
        "ci": {
            "at": now_secs,
            "hosts": acc.ci_hosts,
            "history": []
        }
    }))
}

#[derive(Clone)]
struct PriorWorkerAgents {
    at: i64,
    agents: Vec<Value>,
}

#[derive(Default)]
struct PriorMonitorState {
    ci: BTreeMap<String, CiHostReading>,
    workers: BTreeMap<String, PriorWorkerAgents>,
}

fn build_observed_worker_row(
    host: &str,
    roster_raw: &str,
    health_json: Value,
    alias: Option<String>,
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
    if let Some(name) = alias {
        row["placement"] = json!({ "name": name, "reasons": [] });
    }
    row
}

#[derive(Default)]
struct ProbeAccumulator {
    failed: Vec<String>,
    workers: BTreeMap<String, Value>,
    ci_hosts: BTreeMap<String, Value>,
    playbooks: Vec<PlaybookRunSnapshot>,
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
            let summary = summarize_ci_sample(None, prior.ci.get(host), now_secs);
            self.ci_hosts
                .insert(host.to_owned(), ci_reading_to_json(&summary));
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
    playbooks: Vec<PlaybookRunSnapshot>,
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

fn parse_playbooks_line(host: &str, raw: &str) -> Vec<PlaybookRunSnapshot> {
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
            Some(PlaybookRunSnapshot {
                run_id,
                host: host.to_owned(),
                playbook: item
                    .get("playbook")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                worker: item
                    .get("worker")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                task_id: String::new(),
                pr_number,
                status: item
                    .get("status")
                    .and_then(Value::as_str)
                    .unwrap_or("unknown")
                    .to_owned(),
                current_step: item
                    .get("step")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                head_sha: item
                    .get("sha")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                provider: item
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                model: item
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                waiting_question: item
                    .get("wq")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                failure_class: item
                    .get("fail")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                evidence_path: item
                    .get("ev")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
            })
        })
        .collect()
}

fn playbook_to_json(run: &PlaybookRunSnapshot) -> Value {
    json!({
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
    })
}

/// Extract typed [`PlaybookRunSnapshot`] entries from an `observe_fleet` JSON payload.
pub(super) fn parse_observed_playbooks(doc: &Value) -> Vec<PlaybookRunSnapshot> {
    let Some(items) = doc.get("playbooks").and_then(Value::as_array) else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|item| {
            let run_id = item.get("run_id")?.as_str()?.to_owned();
            Some(PlaybookRunSnapshot {
                run_id,
                host: item.get("host")?.as_str()?.to_owned(),
                playbook: item.get("playbook")?.as_str()?.to_owned(),
                worker: item
                    .get("worker")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                task_id: item
                    .get("task_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                pr_number: item.get("pr_number").and_then(Value::as_u64),
                status: item.get("status")?.as_str()?.to_owned(),
                current_step: item
                    .get("current_step")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                head_sha: item
                    .get("head_sha")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                provider: item
                    .get("provider")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                model: item
                    .get("model")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                waiting_question: item
                    .get("waiting_question")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                failure_class: item
                    .get("failure_class")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                evidence_path: item
                    .get("evidence_path")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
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
        collect_prior_ci_readings(&doc, &mut state.ci);
        collect_prior_worker_agents(&doc, now_secs, &mut state.workers);
    }
    if let Some(sibling_path) = sibling_rust_monitor_path(path)
        && let Ok(raw) = fs::read_to_string(&sibling_path)
        && let Ok(doc) = serde_json::from_str::<Value>(&raw)
    {
        collect_prior_worker_agents(&doc, now_secs, &mut state.workers);
    }
    state
}

fn collect_prior_ci_readings(doc: &Value, out: &mut BTreeMap<String, CiHostReading>) {
    let Some(hosts) = doc
        .get("ci")
        .and_then(|c| c.get("hosts"))
        .and_then(Value::as_object)
    else {
        return;
    };
    for (host, val) in hosts {
        let baseline = val.get("baseline").and_then(|b| {
            Some(coord_domain::CiKillBaseline {
                epoch: b.get("epoch")?.as_str()?.to_owned(),
                kills: b.get("kills")?.as_u64()?,
            })
        });
        out.insert(
            host.clone(),
            CiHostReading {
                at: val.get("at").and_then(Value::as_i64).unwrap_or(0),
                state: coord_domain::CiHostState::Unknown,
                flags: Vec::new(),
                total_mib: None,
                free_mib: None,
                suites: Vec::new(),
                slice: None,
                baseline,
                kill_at: val.get("killAt").and_then(Value::as_i64),
                new_kills: val.get("newKills").and_then(Value::as_u64),
            },
        );
    }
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
    let raw = std::env::var(key).unwrap_or_else(|_| "{}".to_owned());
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
}
