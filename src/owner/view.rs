//! Native Rust `ownerView` enrichment for `GET /api/board`.
//!
//! Assembles `briefing`, `operations`, `monitor`, `relays`, `links`, `related`, and
//! `questionsEnabled: true` in-process from `coord-intake` and the fresh monitor JSON
//! without spawning Node or `sqlite3` subprocesses.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;
const BANGKOK_OFFSET_MS: i64 = 7 * HOUR_MS;
const BRIEFING_HOURS: [i64; 4] = [9, 12, 15, 18];
const RECENT_BRIEFINGS_LIMIT: usize = 8;
const WORKER_FRESH_SECS: i64 = 120;
const MONITOR_STALE_SECS: i64 = 180;
const CI_STALE_SECS: i64 = 180;
const CI_HISTORY_WINDOW_SECS: i64 = 35 * 60;
const DISPLAY_TITLE_LIMIT: usize = 80;

enum MonitorState {
    Absent,
    Corrupt,
    Loaded(Value),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DraftStatus {
    Draft,
    Ready,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum WorkboardAvailability {
    Available,
    Unavailable,
}

struct FreshnessInfo {
    source: String,
    project: String,
    state: String,
    status: String,
    synced_at: Option<i64>,
    last_attempt_at: Option<i64>,
    error: Option<String>,
    modified_ms: i64,
}

struct LoadedBriefing {
    value: Value,
    availability: WorkboardAvailability,
    freshness_state: String,
    freshness_status: String,
    freshness_error: Option<String>,
}

/// Enrich a raw `coord_intake::board` payload into the `Snapshot` shape expected by `board.html`.
pub(crate) async fn enrich_board(
    db_path: &str,
    monitor_json_path: Option<&str>,
    base_board: Value,
) -> Value {
    enrich_board_at(db_path, monitor_json_path, base_board, now_unix_secs()).await
}

async fn enrich_board_at(
    db_path: &str,
    monitor_json_path: Option<&str>,
    mut base_board: Value,
    now_secs: i64,
) -> Value {
    let briefing = load_briefing(db_path, now_secs).await;
    let monitor_state = load_monitor_state(db_path, monitor_json_path);
    let monitor = build_monitor(&base_board, &monitor_state, now_secs);
    let operations = build_operations(&base_board, &monitor_state, &briefing, now_secs);

    if let Some(obj) = base_board.as_object_mut() {
        obj.insert("operations".to_owned(), operations);
        obj.insert("briefing".to_owned(), briefing.value);
        obj.insert("monitor".to_owned(), monitor);
        obj.insert("relays".to_owned(), json!([]));
        obj.insert("links".to_owned(), json!([]));
        obj.insert("related".to_owned(), json!({}));
        obj.insert("questionsEnabled".to_owned(), Value::Bool(true));
        obj.remove("questionsUntil");
        if let Some(workspace) = load_workspace_from_env() {
            obj.insert("workspace".to_owned(), workspace);
        }
    }
    base_board
}

async fn load_briefing(db_path: &str, now_secs: i64) -> LoadedBriefing {
    let project = resolve_project();
    let now_ms = unix_millis(now_secs);
    let max_age_seconds = read_tracker_max_age_secs();

    let workboard_cmd = json!({
        "kind": "load_workboard",
        "project": project
    })
    .to_string();
    let freshness_cmd = json!({
        "kind": "tracker_freshness",
        "project": project,
        "now_ms": now_ms,
        "max_age_seconds": max_age_seconds
    })
    .to_string();

    let (workboard_reply, freshness_reply, history_reply) = tokio::join!(
        coord_intake::administer(db_path, &workboard_cmd),
        coord_intake::administer(db_path, &freshness_cmd),
        coord_intake::list_recent_briefings(db_path, RECENT_BRIEFINGS_LIMIT),
    );

    let freshness = parse_freshness(&freshness_reply, &project);
    let history = normalize_briefing_history(&history_reply);
    let next_slot = next_briefing_slot_ms(now_ms);
    let freshness_json = freshness_to_json(&freshness);

    let parsed_tasks = workboard_reply
        .succeeded()
        .then(|| serde_json::from_str::<Value>(workboard_reply.json()).ok())
        .flatten()
        .and_then(|doc| doc.get("tasks").and_then(Value::as_array).cloned());

    let Some(raw_tasks) = parsed_tasks else {
        return LoadedBriefing {
            value: json!({
                "tasks": [],
                "history": history,
                "freshness": freshness_json,
                "hours": BRIEFING_HOURS,
                "next": next_slot,
                "latest": Value::Null,
                "modified": Value::Null,
                "unavailable": true
            }),
            availability: WorkboardAvailability::Unavailable,
            freshness_state: freshness.state,
            freshness_status: freshness.status,
            freshness_error: freshness.error,
        };
    };

    let tasks: Vec<Value> = raw_tasks.iter().map(normalize_task).collect();
    let latest = summarize_latest(&tasks, now_ms, freshness.modified_ms);
    let modified = (freshness.modified_ms > 0)
        .then_some(freshness.modified_ms)
        .map_or(Value::Null, |ts| json!(ts));

    LoadedBriefing {
        value: json!({
            "tasks": tasks,
            "history": history,
            "freshness": freshness_json,
            "hours": BRIEFING_HOURS,
            "next": next_slot,
            "latest": latest,
            "modified": modified,
            "unavailable": false
        }),
        availability: WorkboardAvailability::Available,
        freshness_state: freshness.state,
        freshness_status: freshness.status,
        freshness_error: freshness.error,
    }
}

fn parse_freshness(reply: &coord_intake::Reply, project: &str) -> FreshnessInfo {
    let parsed = reply
        .succeeded()
        .then(|| serde_json::from_str::<Value>(reply.json()).ok())
        .flatten();
    let Some(doc) = parsed else {
        return FreshnessInfo {
            source: "sync_state".to_owned(),
            project: project.to_owned(),
            state: "stale".to_owned(),
            status: "unknown".to_owned(),
            synced_at: None,
            last_attempt_at: None,
            error: None,
            modified_ms: 0,
        };
    };
    let synced_at = doc
        .get("lastSuccessAt")
        .and_then(Value::as_i64)
        .filter(|&v| v > 0);
    let modified_ms = doc
        .get("modified")
        .and_then(Value::as_i64)
        .filter(|&v| v > 0)
        .or(synced_at)
        .unwrap_or(0);
    FreshnessInfo {
        source: str_field(&doc, "source", "sync_state"),
        project: str_field(&doc, "project", project),
        state: str_field(&doc, "state", "stale"),
        status: str_field(&doc, "status", "never"),
        synced_at,
        last_attempt_at: doc.get("lastAttemptAt").and_then(Value::as_i64),
        error: doc
            .get("error")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned),
        modified_ms,
    }
}

fn freshness_to_json(info: &FreshnessInfo) -> Value {
    json!({
        "source": info.source,
        "project": info.project,
        "state": info.state,
        "status": info.status,
        "synced_at": info.synced_at,
        "lastSuccessAt": info.synced_at,
        "lastAttemptAt": info.last_attempt_at,
        "stale": info.state == "stale",
        "error": info.error
    })
}

fn normalize_task(raw: &Value) -> Value {
    let id = str_field(raw, "id", "");
    let title = str_field(raw, "title", "");
    let state = str_field(raw, "state", "");
    let who = str_field(raw, "who", "");
    let next = str_field(raw, "next", "");
    let waits = str_field(raw, "waits", "");
    let eta = str_field(raw, "eta", "");
    let touched = str_field(raw, "touched", "");
    let created = str_field(raw, "created", "");
    let lane = str_field(raw, "lane", "");
    let prs: Vec<Value> = raw
        .get("prs")
        .and_then(Value::as_array)
        .map(|items| items.iter().map(normalize_pr).collect())
        .unwrap_or_default();
    let display = display_work(&title, &prs);
    json!({
        "id": id,
        "title": title,
        "state": state,
        "who": who,
        "next": next,
        "waits": waits,
        "eta": eta,
        "touched": touched,
        "created": created,
        "lane": lane,
        "quiet": false,
        "prs": prs,
        "display": display,
        "issues": []
    })
}

fn normalize_pr(raw: &Value) -> Value {
    let n = raw.get("n").and_then(Value::as_i64).unwrap_or(0);
    let title = str_field(raw, "title", "");
    let raw_state = str_field(raw, "state", "unknown");
    let draft_flag = if raw.get("draft").and_then(Value::as_bool).unwrap_or(false) {
        DraftStatus::Draft
    } else {
        DraftStatus::Ready
    };
    let merge_str = raw
        .get("merge_state")
        .or_else(|| raw.get("merge"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let checks_str = raw.get("checks").and_then(Value::as_str).unwrap_or("");
    let branch = str_field(raw, "branch", "");
    let base_str = raw.get("base").and_then(Value::as_str).unwrap_or("");
    let pushed = str_field(raw, "pushed", "");
    let merged_at = raw
        .get("merged_at")
        .or_else(|| raw.get("mergedAt"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let live_str = raw.get("live").and_then(Value::as_str).unwrap_or("");

    let state = classify_pr_state(
        &raw_state, draft_flag, merge_str, checks_str, base_str, live_str,
    );
    let (kind, kind_source) = classify_pr_kind(&title, &branch);

    json!({
        "n": n,
        "title": title,
        "rawState": raw_state,
        "state": state,
        "draft": draft_flag == DraftStatus::Draft,
        "merge": non_empty_value(merge_str),
        "checks": non_empty_value(checks_str),
        "branch": branch,
        "base": non_empty_value(base_str),
        "pushed": pushed,
        "mergedAt": merged_at,
        "live": non_empty_value(live_str),
        "kind": kind,
        "kindSource": kind_source
    })
}

fn classify_pr_state(
    raw_state: &str,
    draft: DraftStatus,
    merge: &str,
    checks: &str,
    base: &str,
    live: &str,
) -> String {
    if raw_state == "merged" {
        if is_hex_sha(live) {
            return "deployed".to_owned();
        }
        if base.is_empty() {
            return "unknown base".to_owned();
        }
        return if base == "main" {
            "merged on main".to_owned()
        } else {
            "merged on branch".to_owned()
        };
    }
    if raw_state != "open" {
        return raw_state.to_owned();
    }
    if merge == "DIRTY" {
        return "conflict".to_owned();
    }
    if is_failed_ci(checks) {
        return "failed checks".to_owned();
    }
    if draft == DraftStatus::Draft {
        return "draft".to_owned();
    }
    if !base.is_empty() && base != "main" {
        return "dependent PR".to_owned();
    }
    if checks == "success" {
        "checks passed".to_owned()
    } else {
        "checks unconfirmed".to_owned()
    }
}

fn is_failed_ci(checks: &str) -> bool {
    matches!(
        checks,
        "failure" | "timed_out" | "action_required" | "startup_failure"
    )
}

fn classify_pr_kind(title: &str, branch: &str) -> (&'static str, &'static str) {
    if let Some((kind, _)) = parse_explicit_prefix(title) {
        return (kind, "Title");
    }
    if let Some((prefix, _)) = branch.split_once('/')
        && let Some(kind) = kind_from_label(prefix)
    {
        return (kind, "Branch");
    }
    ("Other", "Fallback")
}

fn display_work(title: &str, prs: &[Value]) -> Value {
    let collapsed: String = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if let Some((kind, rest)) = parse_explicit_prefix(&collapsed) {
        return json!({
            "kind": kind,
            "title": short_title(rest)
        });
    }
    let pr_kinds: BTreeSet<&str> = prs
        .iter()
        .filter_map(|pr| pr.get("kind").and_then(Value::as_str))
        .filter(|&k| k != "Other")
        .collect();
    let kind = if pr_kinds.len() == 1 {
        pr_kinds.into_iter().next().unwrap_or("Other")
    } else {
        "Other"
    };
    json!({
        "kind": kind,
        "title": short_title(&collapsed)
    })
}

fn parse_explicit_prefix(text: &str) -> Option<(&'static str, &str)> {
    let trimmed = text.trim();
    if let Some((head, rest)) = trimmed.split_once(" · ")
        && let Some(kind) = kind_from_label(head.trim())
        && !rest.trim().is_empty()
    {
        return Some((kind, rest.trim()));
    }
    let (head, rest) = trimmed.split_once(':')?;
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let head = head.trim_end_matches('!');
    let prefix = head.split_once('(').map_or(head, |(label, _)| label).trim();
    Some((kind_from_label(prefix)?, rest))
}

fn kind_from_label(raw: &str) -> Option<&'static str> {
    match raw.to_ascii_lowercase().as_str() {
        "fix" | "bug" => Some("Bug"),
        "feat" | "feature" => Some("Feature"),
        "ci" => Some("CI"),
        "chore" | "maintenance" | "refactor" | "docs" | "perf" | "performance" | "test"
        | "testing" => Some("Maintenance"),
        _ => None,
    }
}

fn short_title(text: &str) -> String {
    let count = text.chars().count();
    if count <= DISPLAY_TITLE_LIMIT {
        return text.to_owned();
    }
    let prefix: String = text.chars().take(DISPLAY_TITLE_LIMIT - 1).collect();
    let next_char = text.chars().nth(DISPLAY_TITLE_LIMIT - 1);
    let cut = if next_char == Some(' ') {
        prefix.as_str()
    } else {
        prefix
            .rfind(' ')
            .filter(|&pos| pos > 0)
            .map_or(prefix.as_str(), |pos| &prefix[..pos])
    };
    format!("{cut}…")
}

fn summarize_latest(tasks: &[Value], read_at_ms: i64, modified_ms: i64) -> Value {
    let mut dropped = Vec::new();
    let mut next_steps = Vec::new();
    let mut needs_attention = Vec::new();
    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut pr_groups = PrSummaryGroups::default();

    for task in tasks {
        let id = str_field(task, "id", "");
        let state = str_field(task, "state", "");
        let title = str_field(task, "title", "");
        let prs = task.get("prs").and_then(Value::as_array);
        let mut task_has_blocker = false;

        if let Some(items) = prs {
            for pr in items {
                if pr_groups.record(pr) {
                    task_has_blocker = true;
                }
            }
        }
        if state == "dropped" {
            dropped.push(json!({ "id": id, "title": title, "note": Value::Null }));
        }
        if matches!(state.as_str(), "waiting-owner" | "untriaged") || task_has_blocker {
            needs_attention.push(Value::String(id.clone()));
        }
        if !matches!(
            state.as_str(),
            "merged" | "live" | "dropped" | "done" | "parked"
        ) {
            *counts.entry(state.clone()).or_insert(0) += 1;
            next_steps.push(json!({
                "id": id,
                "title": title,
                "next": str_field(task, "next", ""),
                "who": str_field(task, "who", ""),
                "waits": str_field(task, "waits", ""),
                "state": state,
                "quiet": false
            }));
        }
    }

    json!({
        "readAt": read_at_ms,
        "modified": modified_ms,
        "comparedAt": Value::Null,
        "missing": [],
        "dropped": dropped,
        "changed": [],
        "nextSteps": next_steps,
        "needsAttention": needs_attention,
        "counts": counts,
        "total": tasks.len(),
        "unmatched": 0,
        "merged": pr_groups.merged,
        "dependent": pr_groups.dependent,
        "deployed": pr_groups.deployed,
        "blockers": pr_groups.blockers,
        "drafts": pr_groups.drafts,
        "unknownBase": pr_groups.unknown_base,
        "openChecksPassed": pr_groups.open_checks_passed,
        "coordinatorChecks": []
    })
}

#[derive(Default)]
struct PrSummaryGroups {
    merged: Vec<i64>,
    dependent: Vec<i64>,
    deployed: Vec<i64>,
    blockers: Vec<i64>,
    drafts: Vec<i64>,
    unknown_base: Vec<i64>,
    open_checks_passed: Vec<i64>,
}

impl PrSummaryGroups {
    fn record(&mut self, pr: &Value) -> bool {
        let Some(num) = pr.get("n").and_then(Value::as_i64) else {
            return false;
        };
        match pr.get("state").and_then(Value::as_str).unwrap_or("") {
            "merged on main" => self.merged.push(num),
            "merged on branch" => self.dependent.push(num),
            "deployed" => self.deployed.push(num),
            "failed checks" | "conflict" => {
                self.blockers.push(num);
                return true;
            }
            "draft" => self.drafts.push(num),
            "unknown base" => self.unknown_base.push(num),
            "checks passed" => self.open_checks_passed.push(num),
            _ => {}
        }
        false
    }
}

fn normalize_briefing_history(reply: &coord_intake::Reply) -> Vec<Value> {
    if !reply.succeeded() {
        return Vec::new();
    }
    let Ok(doc) = serde_json::from_str::<Value>(reply.json()) else {
        return Vec::new();
    };
    let Some(rows) = doc.get("briefings").and_then(Value::as_array) else {
        return Vec::new();
    };
    rows.iter().map(normalize_history_entry).collect()
}

fn normalize_history_entry(row: &Value) -> Value {
    let saved_at_ms = row
        .get("saved_at")
        .and_then(Value::as_i64)
        .unwrap_or(0)
        .saturating_mul(1_000);
    let slot_ms = row
        .get("slot")
        .and_then(|v| {
            v.as_i64()
                .or_else(|| v.as_str().and_then(|s| s.trim().parse::<i64>().ok()))
        })
        .unwrap_or(saved_at_ms);

    let mut obj = row
        .get("summary")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    obj.insert("slot".to_owned(), json!(slot_ms));
    obj.entry("readAt").or_insert_with(|| json!(saved_at_ms));
    obj.entry("modified").or_insert_with(|| json!(saved_at_ms));
    obj.entry("comparedAt").or_insert(Value::Null);
    obj.entry("counts").or_insert_with(|| json!({}));
    obj.entry("total").or_insert_with(|| json!(0));
    obj.entry("unmatched").or_insert_with(|| json!(0));
    for array_key in [
        "missing",
        "dropped",
        "changed",
        "nextSteps",
        "needsAttention",
        "merged",
        "dependent",
        "deployed",
        "blockers",
        "drafts",
        "unknownBase",
        "openChecksPassed",
    ] {
        obj.entry(array_key).or_insert_with(|| json!([]));
    }
    Value::Object(obj)
}

fn next_briefing_slot_ms(now_ms: i64) -> i64 {
    let bangkok_ms = now_ms.saturating_add(BANGKOK_OFFSET_MS);
    let day_start_utc = bangkok_ms
        .div_euclid(DAY_MS)
        .saturating_mul(DAY_MS)
        .saturating_sub(BANGKOK_OFFSET_MS);
    let candidates = [
        BRIEFING_HOURS[0],
        BRIEFING_HOURS[1],
        BRIEFING_HOURS[2],
        BRIEFING_HOURS[3],
        BRIEFING_HOURS[0] + 24,
    ];
    for hour in candidates {
        let slot = day_start_utc.saturating_add(hour.saturating_mul(HOUR_MS));
        if slot > now_ms {
            return slot;
        }
    }
    day_start_utc.saturating_add((BRIEFING_HOURS[0] + 24).saturating_mul(HOUR_MS))
}

fn load_monitor_state(db_path: &str, explicit_path: Option<&str>) -> MonitorState {
    let candidates = monitor_candidate_paths(db_path, explicit_path);
    for path in candidates {
        match fs::read_to_string(&path) {
            Ok(raw) => {
                return match serde_json::from_str::<Value>(&raw) {
                    Ok(val) if val.is_object() => MonitorState::Loaded(val),
                    _ => MonitorState::Corrupt,
                };
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(_) => return MonitorState::Corrupt,
        }
    }
    MonitorState::Absent
}

fn monitor_candidate_paths(db_path: &str, explicit_path: Option<&str>) -> Vec<String> {
    let mut out = Vec::new();
    let rust_fallback = format!("{db_path}.rust-monitor.json");
    if let Some(path) = explicit_path.map(str::trim).filter(|s| !s.is_empty()) {
        out.push(path.to_owned());
        if let Some(stem) = path.strip_suffix(".monitor.json") {
            let sibling = format!("{stem}.rust-monitor.json");
            if sibling != path {
                out.push(sibling);
            }
        }
        if !out.iter().any(|p| p == &rust_fallback) {
            out.push(rust_fallback);
        }
        return out;
    }
    out.push(format!("{db_path}.monitor.json"));
    out.push(rust_fallback);
    out
}

fn build_operations(
    base_board: &Value,
    monitor: &MonitorState,
    briefing: &LoadedBriefing,
    now_secs: i64,
) -> Value {
    let workers = extract_workers(monitor, now_secs);
    let alerts = collect_alerts(monitor, briefing, now_secs);
    let handoff = match monitor {
        MonitorState::Loaded(doc) => doc
            .get("handoff")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({})),
        MonitorState::Absent | MonitorState::Corrupt => json!({}),
    };
    let intake = build_intake(base_board, briefing);

    let mut ops = Map::new();
    ops.insert("workers".to_owned(), Value::Array(workers));
    ops.insert("alerts".to_owned(), Value::Array(alerts));
    ops.insert("handoff".to_owned(), handoff);
    ops.insert("intake".to_owned(), intake);
    ops.insert("stalled".to_owned(), json!([]));
    if let MonitorState::Loaded(doc) = monitor
        && let Some(delivery) = doc.get("checkDelivery").and_then(Value::as_str)
    {
        ops.insert(
            "checkDelivery".to_owned(),
            Value::String(delivery.to_owned()),
        );
    }
    Value::Object(ops)
}

fn extract_workers(monitor: &MonitorState, now_secs: i64) -> Vec<Value> {
    let MonitorState::Loaded(doc) = monitor else {
        return Vec::new();
    };
    let Some(rows) = doc
        .get("observers")
        .and_then(|obs| obs.get("workers"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    rows.iter()
        .filter_map(|row| {
            let host = row.get("host").and_then(Value::as_str)?;
            let at = row.get("at").and_then(Value::as_i64);
            let is_fresh = at.is_some_and(|ts| {
                now_secs >= ts && now_secs.saturating_sub(ts) < WORKER_FRESH_SECS
            });
            if is_fresh {
                Some(row.clone())
            } else {
                Some(json!({
                    "host": host,
                    "status": "stale",
                    "at": at.map_or(Value::Null, |ts| json!(ts))
                }))
            }
        })
        .collect()
}

fn collect_alerts(monitor: &MonitorState, briefing: &LoadedBriefing, now_secs: i64) -> Vec<Value> {
    let mut alerts = Vec::new();
    match monitor {
        MonitorState::Corrupt => {
            alerts.push(make_alert(
                "monitor",
                "scan",
                "operator",
                "Check the last scan and retry.",
                "",
            ));
        }
        MonitorState::Loaded(doc) => {
            let failed = doc.get("failed").and_then(Value::as_bool).unwrap_or(false);
            let stale_scan = doc
                .get("at")
                .and_then(Value::as_i64)
                .is_some_and(|at| now_secs.saturating_sub(at).abs() > MONITOR_STALE_SECS);
            if failed || stale_scan {
                alerts.push(make_alert(
                    "monitor",
                    "scan",
                    "operator",
                    "Check the last scan and retry.",
                    "",
                ));
            }
            if let Some(failed_hosts) = doc
                .get("observers")
                .and_then(|o| o.get("failed"))
                .and_then(Value::as_array)
            {
                for host in failed_hosts.iter().filter_map(Value::as_str) {
                    alerts.push(make_alert(
                        "host unavailable",
                        host,
                        "operator",
                        "Capacity unknown. Keep new work off this host until the next reading.",
                        "",
                    ));
                }
            }
            append_ci_alerts(doc.get("ci"), now_secs, &mut alerts);
        }
        MonitorState::Absent => {}
    }

    if briefing.availability == WorkboardAvailability::Unavailable
        || briefing.freshness_state == "stale"
    {
        let detail = briefing
            .freshness_error
            .as_deref()
            .unwrap_or(&briefing.freshness_status);
        alerts.push(make_alert(
            "stale source",
            "tracker",
            "operator",
            "Restore the workboard feed. Treat task rows as historical.",
            detail,
        ));
    } else if briefing.freshness_state == "degraded" {
        let detail = briefing.freshness_error.as_deref().unwrap_or("Sync failed");
        alerts.push(make_alert(
            "sync degraded",
            "tracker",
            "operator",
            "Last workboard sync failed; using prior snapshot until expiry.",
            detail,
        ));
    }
    alerts
}

fn append_ci_alerts(ci: Option<&Value>, now_secs: i64, alerts: &mut Vec<Value>) {
    let Some(hosts) = ci.and_then(|c| c.get("hosts")).and_then(Value::as_object) else {
        return;
    };
    let history = ci
        .and_then(|c| c.get("history"))
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);

    for (host, row) in hosts {
        let mut flags: BTreeSet<String> = BTreeSet::new();
        let reading_at = row.get("at").and_then(Value::as_i64);
        let stale = reading_at
            .is_none_or(|at| now_secs < at || now_secs.saturating_sub(at) >= CI_STALE_SECS);
        if stale {
            flags.insert("Stale CI reading".to_owned());
        } else if let Some(raw_flags) = row.get("flags").and_then(Value::as_array) {
            for flag in raw_flags.iter().filter_map(Value::as_str) {
                flags.insert(flag.to_owned());
            }
        }
        for item in history {
            if item.get("host").and_then(Value::as_str) != Some(host.as_str()) {
                continue;
            }
            let Some(item_at) = item.get("at").and_then(Value::as_i64) else {
                continue;
            };
            if item_at > now_secs || now_secs.saturating_sub(item_at) >= CI_HISTORY_WINDOW_SECS {
                continue;
            }
            if let Some(item_flags) = item.get("flags").and_then(Value::as_array) {
                for flag in item_flags.iter().filter_map(Value::as_str) {
                    if !matches!(
                        flag,
                        "CI readings unavailable" | "Test inventory incomplete"
                    ) {
                        flags.insert(flag.to_owned());
                    }
                }
            }
        }
        if flags.is_empty() {
            continue;
        }
        let detail = format!(
            "Recent CI · {}",
            flags.into_iter().collect::<Vec<_>>().join(" · ")
        );
        let action = format!(
            "Check coord-feedback ci {host} for current state and recent incidents. Defer heavy runs while busy or unknown. Compare commits and test scope before retrying. Keep required checks."
        );
        alerts.push(make_alert(
            "CI pressure",
            &format!("ci/{host}"),
            "coordinator",
            &action,
            &detail,
        ));
    }
}

fn make_alert(kind: &str, id: &str, actor: &str, action: &str, detail: &str) -> Value {
    json!({
        "id": id,
        "kind": kind,
        "actor": actor,
        "action": action,
        "detail": detail
    })
}

fn build_intake(base_board: &Value, briefing: &LoadedBriefing) -> Value {
    let mut linked_receipts = BTreeSet::new();
    if let Some(suggestions) = base_board.get("suggestions").and_then(Value::as_array) {
        for suggestion in suggestions {
            if let Some(evidence) = suggestion.get("evidence").and_then(Value::as_array) {
                for entry in evidence {
                    if let Some(receipt) = entry.get("receipt").and_then(Value::as_i64) {
                        linked_receipts.insert(receipt);
                    }
                }
            }
        }
    }

    let messages = base_board
        .get("messages")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let remaining: Vec<Value> = messages
        .iter()
        .filter_map(|msg| msg.get("id").and_then(Value::as_i64))
        .filter(|id| !linked_receipts.contains(id))
        .map(|receipt| {
            json!({
                "receipt": receipt,
                "action": "Review and classify this message.",
                "label": "Unclassified message"
            })
        })
        .collect();
    let compared = briefing.availability == WorkboardAvailability::Available
        && briefing.freshness_state != "stale";

    json!({
        "pending": messages.len(),
        "relays": 0,
        "unresolved": remaining.len(),
        "remaining": remaining,
        "context": [],
        "compared": compared,
        "gapCount": 0,
        "topics": []
    })
}

fn build_monitor(base_board: &Value, monitor: &MonitorState, now_secs: i64) -> Value {
    let coordinator = base_board
        .get("rotation")
        .and_then(|rot| rot.get("active"))
        .and_then(|active| active.get("session"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map_or(Value::Null, |session| Value::String(session.to_owned()));
    let watching: Vec<Value> = base_board
        .get("feeds")
        .and_then(Value::as_array)
        .map(|feeds| {
            feeds
                .iter()
                .filter_map(|f| f.get("source").and_then(Value::as_str))
                .map(|source| Value::String(source.to_owned()))
                .collect()
        })
        .unwrap_or_default();
    json!({
        "coordinator": coordinator,
        "missing": is_monitor_missing(monitor, now_secs),
        "watching": watching
    })
}

fn is_monitor_missing(monitor: &MonitorState, now_secs: i64) -> bool {
    match monitor {
        MonitorState::Absent | MonitorState::Corrupt => true,
        MonitorState::Loaded(doc) => doc
            .get("at")
            .and_then(Value::as_i64)
            .is_none_or(|at| now_secs.saturating_sub(at).abs() > MONITOR_STALE_SECS),
    }
}

fn resolve_project() -> String {
    for var in ["COORD_TRACKER_REPO", "COORD_REPO"] {
        if let Ok(raw) = std::env::var(var) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    coord_intake::DEFAULT_PROJECT.to_owned()
}

fn read_tracker_max_age_secs() -> Option<i64> {
    std::env::var("COORD_TRACKER_MAX_AGE")
        .ok()
        .and_then(|raw| raw.trim().parse::<i64>().ok())
        .filter(|&secs| secs >= 1)
}

fn load_workspace_from_env() -> Option<Value> {
    let raw = std::env::var("COORD_WORKSPACE").ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    serde_json::from_str::<Value>(trimmed)
        .ok()
        .filter(Value::is_object)
}

fn str_field(obj: &Value, key: &str, default: &str) -> String {
    obj.get(key)
        .and_then(Value::as_str)
        .map_or_else(|| default.to_owned(), str::to_owned)
}

fn non_empty_value(raw: &str) -> Value {
    if raw.is_empty() {
        Value::Null
    } else {
        Value::String(raw.to_owned())
    }
}

fn is_hex_sha(raw: &str) -> bool {
    (7..=64).contains(&raw.len()) && raw.as_bytes().iter().all(u8::is_ascii_hexdigit)
}

fn now_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

fn unix_millis(now_secs: i64) -> i64 {
    now_secs.saturating_mul(1_000).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn display_work_strips_conventional_prefix_and_truncates() {
        let parsed = display_work("fix(booking): Resolve stale rate lookup", &[]);
        assert_eq!(parsed["kind"], "Bug");
        assert_eq!(parsed["title"], "Resolve stale rate lookup");

        let long_title = format!("feat: {}", "word ".repeat(30));
        let truncated = display_work(&long_title, &[]);
        assert_eq!(truncated["kind"], "Feature");
        assert!(truncated["title"].as_str().unwrap().chars().count() <= DISPLAY_TITLE_LIMIT);
        assert!(truncated["title"].as_str().unwrap().ends_with('…'));
    }

    #[test]
    fn monitor_state_falls_back_to_rust_monitor_json_and_extracts_alerts() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("coord.sqlite");
        let rust_monitor = dir.path().join("coord.sqlite.rust-monitor.json");
        let now = 1_797_480_000_i64;
        fs::write(
            &rust_monitor,
            json!({
                "at": now - 15,
                "observers": {
                    "configured": 2,
                    "failed": ["pat-dev2-ts"],
                    "workers": [
                        {
                            "host": "pat-dev-ts",
                            "at": now - 10,
                            "status": "ok",
                            "agents": [{ "id": "a1", "label": "W1526", "status": "running", "provider": "codex" }]
                        },
                        {
                            "host": "pat-stale-ts",
                            "at": now - 300,
                            "status": "ok",
                            "agents": []
                        }
                    ]
                },
                "ci": {
                    "at": now - 10,
                    "hosts": {
                        "pat-dev-ts": {
                            "at": now - 10,
                            "state": "defer-heavy",
                            "flags": ["High total test memory"]
                        }
                    },
                    "history": []
                }
            })
            .to_string(),
        )
        .unwrap();

        let state = load_monitor_state(db_path.to_str().unwrap(), None);
        let workers = extract_workers(&state, now);
        assert_eq!(workers.len(), 2);
        assert_eq!(workers[0]["host"], "pat-dev-ts");
        assert_eq!(workers[0]["status"], "ok");
        assert_eq!(workers[1]["host"], "pat-stale-ts");
        assert_eq!(workers[1]["status"], "stale");

        let fresh_briefing = LoadedBriefing {
            value: json!({}),
            availability: WorkboardAvailability::Available,
            freshness_state: "fresh".to_owned(),
            freshness_status: "ok".to_owned(),
            freshness_error: None,
        };
        let alerts = collect_alerts(&state, &fresh_briefing, now);
        assert!(
            alerts
                .iter()
                .any(|a| a["kind"] == "host unavailable" && a["id"] == "pat-dev2-ts")
        );
        assert!(
            alerts
                .iter()
                .any(|a| a["kind"] == "CI pressure" && a["id"] == "ci/pat-dev-ts")
        );
    }

    #[test]
    fn next_briefing_slot_advances_across_bangkok_schedule() {
        // 2026-12-17T03:30:00Z = 10:30 Bangkok -> next slot is 12:00 Bangkok (05:00Z).
        let base_day_utc = 20_804_i64 * DAY_MS; // 2026-12-17T00:00:00Z
        let at_1030_bkk = base_day_utc + 3 * HOUR_MS + 1_800_000;
        let expected_1200_bkk = base_day_utc + 5 * HOUR_MS;
        assert_eq!(next_briefing_slot_ms(at_1030_bkk), expected_1200_bkk);
    }

    #[test]
    fn monitor_missing_reflects_absence_corruption_and_staleness() {
        let now = 1_797_480_000_i64;
        let board = json!({});

        assert_eq!(
            build_monitor(&board, &MonitorState::Absent, now)["missing"],
            Value::Bool(true)
        );
        assert_eq!(
            build_monitor(&board, &MonitorState::Corrupt, now)["missing"],
            Value::Bool(true)
        );
        assert_eq!(
            build_monitor(&board, &MonitorState::Loaded(json!({})), now)["missing"],
            Value::Bool(true)
        );
        assert_eq!(
            build_monitor(
                &board,
                &MonitorState::Loaded(json!({ "at": now - MONITOR_STALE_SECS - 1 })),
                now,
            )["missing"],
            Value::Bool(true)
        );
        assert_eq!(
            build_monitor(
                &board,
                &MonitorState::Loaded(json!({ "at": now - MONITOR_STALE_SECS })),
                now,
            )["missing"],
            Value::Bool(false)
        );
    }

    #[test]
    fn failed_ci_conclusions_classify_as_failed_checks_and_blockers() {
        for conclusion in ["failure", "timed_out", "action_required", "startup_failure"] {
            let state =
                classify_pr_state("open", DraftStatus::Ready, "CLEAN", conclusion, "main", "");
            assert_eq!(
                state, "failed checks",
                "conclusion `{conclusion}` must fail CI"
            );
        }
        assert_eq!(
            classify_pr_state("open", DraftStatus::Ready, "CLEAN", "success", "main", ""),
            "checks passed"
        );
        let task = normalize_task(&json!({
            "id": "W99",
            "title": "fix: handle timeout",
            "state": "building",
            "prs": [{
                "n": 77,
                "title": "fix: handle timeout",
                "state": "open",
                "draft": false,
                "merge_state": "CLEAN",
                "checks": "timed_out",
                "base": "main"
            }]
        }));
        let latest = summarize_latest(&[task], 1_000, 1_000);
        assert_eq!(latest["blockers"], json!([77]));
        assert_eq!(latest["needsAttention"], json!(["W99"]));
    }
}
