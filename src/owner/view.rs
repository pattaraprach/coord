//! Native Rust `ownerView` enrichment for `GET /api/board`.
//!
//! Assembles `briefing`, `operations`, `monitor`, `relays`, `links`, `related`, and
//! `questionsEnabled: true` in-process from `coord-intake` and the fresh monitor JSON
//! without spawning Node or `sqlite3` subprocesses.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use coord_intake::{
    BRIEFING_SLOTS, BRIEFING_TZ_OFFSET_SECS, LivePresenceSnapshot, WorkKind, classify_work_kind,
    is_ci_failed, is_terminal_task_state, normalize_task_state, resolve_project,
    worker_roster::{
        self, MONITOR_STALE_SECS, MonitorSnapshotLoad, ResolvedWorker, ResolvedWorkerRoster,
        is_monitor_scan_stale, is_worker_host_fresh, load_monitor_snapshot,
        monitor_candidate_paths,
    },
};
use serde_json::{Map, Value, json};

const HOUR_MS: i64 = 3_600_000;
const DAY_MS: i64 = 24 * HOUR_MS;
const RECENT_BRIEFINGS_LIMIT: usize = 8;
const CI_HISTORY_WINDOW_SECS: i64 = 35 * 60;
const DISPLAY_TITLE_LIMIT: usize = 80;
/// A feed observed within this window still counts as watched; older ones are earlier sessions.
const WATCHING_WINDOW_SECS: i64 = 30 * 60;
/// Feed signals that mean the session is being read right now.
const LIVE_FEED_SIGNALS: [&str; 4] = ["running", "idle", "catching_up", "quiet"];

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

/// Enrich a raw `coord_intake::board` payload into the `Snapshot` shape expected by `board.html`,
/// overlaying the live Paseo WebSocket presence snapshot via the canonical [`worker_roster`] resolver.
pub(crate) async fn enrich_board_with_presence(
    db_path: &str,
    monitor_json_path: Option<&str>,
    base_board: Value,
    presence: Option<&LivePresenceSnapshot>,
    now_secs: i64,
) -> Value {
    enrich_board_at(db_path, monitor_json_path, base_board, presence, now_secs).await
}

/// Every file `enrich_board` reads besides environment variables, so a cache keyed on their
/// size and mtime goes stale exactly when the board would change.
pub(crate) fn board_input_paths(db_path: &str, monitor_json_path: Option<&str>) -> Vec<PathBuf> {
    let mut paths = vec![
        PathBuf::from(db_path),
        PathBuf::from(format!("{db_path}-wal")),
    ];
    paths.extend(
        monitor_candidate_paths(Some(db_path), monitor_json_path)
            .into_iter()
            .map(PathBuf::from),
    );
    paths.extend(worker_roster::roster_auxiliary_paths());
    if let Some(file) = read_env("COORD_COORDINATOR_FILE") {
        paths.push(PathBuf::from(file));
    }
    paths
}

async fn enrich_board_at(
    db_path: &str,
    monitor_json_path: Option<&str>,
    mut base_board: Value,
    presence: Option<&LivePresenceSnapshot>,
    now_secs: i64,
) -> Value {
    let project = resolve_project(None);
    let (briefing, roster_res, ci_journey, continuity_reply) = tokio::join!(
        load_briefing(db_path, now_secs),
        worker_roster::resolve_live_worker_roster(
            db_path,
            monitor_json_path,
            Some(&project),
            now_secs,
            presence,
        ),
        coord_intake::read_ci_journey_view(db_path, Some(&project)),
        coord_intake::read_continuity_view(db_path, Some(&project), now_secs),
    );
    let continuity = parse_continuity_view(&continuity_reply);
    let roster = roster_res.unwrap_or_default();
    let monitor_state = load_monitor_snapshot(Some(db_path), monitor_json_path);
    let configured = configured_coordinator_source(read_env);
    let monitor = build_monitor(&base_board, &monitor_state, configured.as_deref(), now_secs);
    if let Some(presence_snap) = presence {
        overlay_live_coordinator_feed(&mut base_board, &monitor, presence_snap, now_secs);
    }
    let relay_ids = classify_automated_relays(&base_board);
    let operations = build_operations(
        &base_board,
        &monitor_state,
        &roster,
        &briefing,
        continuity.as_ref(),
        &relay_ids,
        now_secs,
    );

    if let Some(obj) = base_board.as_object_mut() {
        obj.insert("operations".to_owned(), operations);
        obj.insert("briefing".to_owned(), briefing.value);
        obj.insert("monitor".to_owned(), monitor);
        obj.insert("relays".to_owned(), json!(relay_ids));
        obj.insert("links".to_owned(), json!([]));
        obj.insert("related".to_owned(), json!({}));
        obj.insert("questionsEnabled".to_owned(), Value::Bool(true));
        obj.remove("questionsUntil");
        if let Some(journey) = ci_journey {
            obj.insert("ciJourney".to_owned(), journey);
        }
        if let Some(workspace) = load_workspace_from_env() {
            obj.insert("workspace".to_owned(), workspace);
        }
    }
    base_board
}

async fn load_briefing(db_path: &str, now_secs: i64) -> LoadedBriefing {
    let project = resolve_project(None);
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

    let production_args = ["production".to_owned(), project.clone()];
    let (workboard_reply, freshness_reply, history_reply, production_reply) = tokio::join!(
        coord_intake::administer(db_path, &workboard_cmd),
        coord_intake::administer(db_path, &freshness_cmd),
        coord_intake::list_recent_briefings(db_path, RECENT_BRIEFINGS_LIMIT),
        coord_intake::work_cli(db_path, &production_args, now_secs),
    );
    let production = parse_production(&production_reply);

    let freshness = parse_freshness(&freshness_reply, &project);
    let history = normalize_briefing_history(&history_reply);
    let next_slot = next_briefing_slot_ms(now_ms);
    let freshness_json = freshness_to_json(&freshness);

    let parsed_tasks = workboard_reply
        .succeeded()
        .then(|| serde_json::from_str::<Value>(workboard_reply.json()).ok())
        .flatten()
        .and_then(|doc| doc.get("tasks").and_then(Value::as_array).cloned());

    let briefing_hours: Vec<u8> = BRIEFING_SLOTS.iter().map(|slot| slot.hour).collect();
    let Some(raw_tasks) = parsed_tasks else {
        return LoadedBriefing {
            value: json!({
                "tasks": [],
                "history": history,
                "freshness": freshness_json,
                "hours": briefing_hours,
                "next": next_slot,
                "latest": Value::Null,
                "modified": Value::Null,
                "production": production,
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
            "hours": briefing_hours,
            "next": next_slot,
            "latest": latest,
            "modified": modified,
            "production": production,
            "unavailable": false
        }),
        availability: WorkboardAvailability::Available,
        freshness_state: freshness.state,
        freshness_status: freshness.status,
        freshness_error: freshness.error,
    }
}

/// `{ version, sha, at, message }` of the production branch head the last GitHub sync saw,
/// or `null` before any sync recorded one. Hotfixes pushed straight to `production` show
/// here even though no release PR names them.
fn parse_production(reply: &coord_intake::Reply) -> Value {
    reply
        .succeeded()
        .then(|| serde_json::from_str::<Value>(reply.json()).ok())
        .flatten()
        .and_then(|doc| doc.get("production").filter(|v| v.is_object()).cloned())
        .map_or(Value::Null, |head| {
            json!({
                "version": head.get("version").cloned().unwrap_or(Value::Null),
                "sha": head.get("sha").cloned().unwrap_or(Value::Null),
                "at": head.get("at").cloned().unwrap_or(Value::Null),
                "message": head.get("message").cloned().unwrap_or(Value::Null),
            })
        })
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
    if is_ci_failed(checks) {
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

fn classify_pr_kind(title: &str, branch: &str) -> (&'static str, &'static str) {
    if let Some((kind, _)) = parse_explicit_prefix(title) {
        return (kind, "Title");
    }
    if let Some((prefix, _)) = branch.split_once('/') {
        if prefix.trim().eq_ignore_ascii_case("ci") {
            return ("CI", "Branch");
        }
        let branch_label = prefix.rsplit_once('-').map_or(prefix, |(_, suffix)| suffix);
        if is_recognized_prefix(prefix) || is_recognized_prefix(branch_label) {
            return (
                work_kind_owner_label(classify_work_kind("", Some(branch))),
                "Branch",
            );
        }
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

fn is_recognized_prefix(raw: &str) -> bool {
    matches!(
        raw.trim().to_ascii_lowercase().as_str(),
        "fix"
            | "bug"
            | "bugfix"
            | "hotfix"
            | "feat"
            | "feature"
            | "ci"
            | "chore"
            | "maintenance"
            | "refactor"
            | "docs"
            | "doc"
            | "perf"
            | "performance"
            | "test"
            | "tests"
            | "testing"
            | "build"
            | "style"
            | "deps"
            | "cleanup"
    )
}

fn work_kind_owner_label(kind: WorkKind) -> &'static str {
    match kind {
        WorkKind::BugFix => "Bug",
        WorkKind::Feature => "Feature",
        WorkKind::Chore => "Maintenance",
        _ => "Other",
    }
}

fn kind_from_label(raw: &str) -> Option<&'static str> {
    let trimmed = raw.trim();
    if trimmed.eq_ignore_ascii_case("ci") {
        return Some("CI");
    }
    if !is_recognized_prefix(trimmed) {
        return None;
    }
    Some(work_kind_owner_label(classify_work_kind(
        &format!("{trimmed}: x"),
        None,
    )))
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
        let norm_state = normalize_task_state(&state);
        if norm_state == "dropped" {
            dropped.push(json!({ "id": id, "title": title, "note": Value::Null }));
        }
        if matches!(norm_state, "waiting-owner" | "untriaged") || task_has_blocker {
            needs_attention.push(Value::String(id.clone()));
        }
        if !is_terminal_task_state(norm_state) {
            *counts.entry(norm_state.to_owned()).or_insert(0) += 1;
            next_steps.push(json!({
                "id": id,
                "title": title,
                "next": str_field(task, "next", ""),
                "who": str_field(task, "who", ""),
                "waits": str_field(task, "waits", ""),
                "state": norm_state,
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
    let offset_ms = BRIEFING_TZ_OFFSET_SECS.saturating_mul(1_000);
    let bangkok_ms = now_ms.saturating_add(offset_ms);
    let day_start_utc = bangkok_ms
        .div_euclid(DAY_MS)
        .saturating_mul(DAY_MS)
        .saturating_sub(offset_ms);
    for slot in BRIEFING_SLOTS {
        let slot_ms =
            day_start_utc.saturating_add(i64::from(slot.minutes_of_day()).saturating_mul(60_000));
        if slot_ms > now_ms {
            return slot_ms;
        }
    }
    let first_minutes = BRIEFING_SLOTS
        .first()
        .map_or(0, |slot| i64::from(slot.minutes_of_day()));
    day_start_utc
        .saturating_add(DAY_MS)
        .saturating_add(first_minutes.saturating_mul(60_000))
}

fn parse_continuity_view(reply: &coord_intake::Reply) -> Option<Value> {
    reply
        .succeeded()
        .then(|| serde_json::from_str::<Value>(reply.json()).ok())
        .flatten()
        .filter(Value::is_object)
}

fn build_operations(
    base_board: &Value,
    monitor: &MonitorSnapshotLoad,
    roster: &ResolvedWorkerRoster,
    briefing: &LoadedBriefing,
    continuity: Option<&Value>,
    relay_ids: &[i64],
    now_secs: i64,
) -> Value {
    let workers = extract_workers(monitor, roster, now_secs);
    let alerts = collect_alerts(monitor, briefing, continuity, now_secs);
    let handoff = match monitor {
        MonitorSnapshotLoad::Loaded(doc) => doc
            .get("handoff")
            .filter(|v| v.is_object())
            .cloned()
            .unwrap_or_else(|| json!({})),
        _ => json!({}),
    };
    let intake = build_intake(base_board, briefing, relay_ids);

    let mut ops = Map::new();
    ops.insert("workers".to_owned(), Value::Array(workers));
    ops.insert("alerts".to_owned(), Value::Array(alerts));
    ops.insert("handoff".to_owned(), handoff);
    if let Some(flow) = continuity {
        ops.insert("continuity".to_owned(), flow.clone());
    }
    ops.insert("intake".to_owned(), intake);
    ops.insert("stalled".to_owned(), json!([]));
    if let MonitorSnapshotLoad::Loaded(doc) = monitor
        && let Some(delivery) = doc.get("checkDelivery").and_then(Value::as_str)
    {
        ops.insert(
            "checkDelivery".to_owned(),
            Value::String(delivery.to_owned()),
        );
    }
    Value::Object(ops)
}

fn extract_workers(
    monitor: &MonitorSnapshotLoad,
    roster: &ResolvedWorkerRoster,
    now_secs: i64,
) -> Vec<Value> {
    let MonitorSnapshotLoad::Loaded(doc) = monitor else {
        return Vec::new();
    };
    let Some(rows) = doc
        .get("observers")
        .and_then(|obs| obs.get("workers"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut by_host: BTreeMap<&str, Vec<&ResolvedWorker>> = BTreeMap::new();
    for worker in &roster.workers {
        by_host
            .entry(worker.host.as_str())
            .or_default()
            .push(worker);
    }
    rows.iter()
        .filter_map(|row| {
            let host = row.get("host").and_then(Value::as_str)?;
            let at = row.get("at").and_then(Value::as_i64);
            let is_fresh = at.is_some_and(|ts| is_worker_host_fresh(ts, now_secs));
            if !is_fresh {
                return Some(json!({
                    "host": host,
                    "status": "stale",
                    "at": at.map_or(Value::Null, |ts| json!(ts))
                }));
            }
            let is_ok_with_agents = row
                .get("status")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case("ok"))
                && row.get("agents").is_some();
            if !is_ok_with_agents {
                return Some(row.clone());
            }
            let mut enriched = row.clone();
            let resolved_agents: Vec<Value> = by_host
                .get(host)
                .map(|list| {
                    list.iter()
                        .map(|worker| serialize_resolved_worker(worker))
                        .collect()
                })
                .unwrap_or_default();
            if let Some(obj) = enriched.as_object_mut() {
                obj.insert("agents".to_owned(), Value::Array(resolved_agents));
            }
            Some(enriched)
        })
        .collect()
}

fn serialize_resolved_worker(worker: &ResolvedWorker) -> Value {
    json!({
        "id": worker.agent_id,
        "label": worker.label,
        "status": worker.status,
        "provider": worker.provider,
        "activity": worker.owner_title,
        "detail": worker.owner_detail,
        "taskId": worker.task_id,
        "prNumber": worker.pr_number,
        "livePhase": worker.live_phase_str(),
        "liveAction": worker.live_action
    })
}

fn collect_alerts(
    monitor: &MonitorSnapshotLoad,
    briefing: &LoadedBriefing,
    continuity: Option<&Value>,
    now_secs: i64,
) -> Vec<Value> {
    let mut alerts = Vec::new();
    match monitor {
        MonitorSnapshotLoad::Corrupt => {
            alerts.push(make_alert(
                "monitor",
                "scan",
                "operator",
                "Check the last scan and retry.",
                "",
            ));
        }
        MonitorSnapshotLoad::Loaded(doc) => {
            let failed = doc.get("failed").and_then(Value::as_bool).unwrap_or(false);
            let stale_scan = doc.get("at").is_some() && is_monitor_scan_stale(doc, now_secs);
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
        _ => {}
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

    if let Some(flow) = continuity
        && flow.get("phase").and_then(Value::as_str) == Some("failed")
    {
        let detail = flow
            .get("problem")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("Automatic coordinator handoff halted.");
        alerts.push(make_alert(
            "handoff halted",
            "coordinator/handoff",
            "owner",
            "Inspect failover profiles, clear cooldowns if ready, and retry coordinator handoff.",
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
            .is_none_or(|at| now_secs < at || now_secs.saturating_sub(at) >= MONITOR_STALE_SECS);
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

fn is_automated_system_message(text: &str) -> bool {
    let mut trimmed = text.trim_start();
    if let Some(after_open) = trimmed.strip_prefix("<paseo-system")
        && let Some(close) = after_open.find('>')
    {
        trimmed = after_open[close + 1..].trim_start();
    }
    let Some(rest) = trimmed.strip_prefix('[') else {
        return false;
    };
    let Some(end) = rest.find(']') else {
        return false;
    };
    let tag = rest[..end].trim().to_ascii_lowercase();
    tag == "ledger"
        || tag.starts_with("ledger ")
        || tag == "train"
        || tag.starts_with("train ")
        || tag.starts_with("coord-")
        || tag == "owner-answers"
        || tag.starts_with("owner-answers ")
        || tag.starts_with("owner-answers-")
        || tag == "owner-summary"
        || tag.starts_with("owner-summary ")
        || tag.starts_with("owner-summary-")
}

fn classify_automated_relays(base_board: &Value) -> Vec<i64> {
    let messages = base_board
        .get("messages")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    messages
        .iter()
        .filter_map(|msg| {
            let id = msg.get("id").and_then(Value::as_i64)?;
            let text = msg.get("text").and_then(Value::as_str)?;
            is_automated_system_message(text).then_some(id)
        })
        .collect()
}

fn build_intake(base_board: &Value, briefing: &LoadedBriefing, relay_ids: &[i64]) -> Value {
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

    let relay_set: BTreeSet<i64> = relay_ids.iter().copied().collect();
    let messages = base_board
        .get("messages")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let remaining: Vec<Value> = messages
        .iter()
        .filter_map(|msg| msg.get("id").and_then(Value::as_i64))
        .filter(|id| !linked_receipts.contains(id) && !relay_set.contains(id))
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
        "relays": relay_set.len(),
        "unresolved": remaining.len(),
        "remaining": remaining,
        "context": [],
        "compared": compared,
        "gapCount": 0,
        "topics": []
    })
}

/// The feed of the coordinator this host is configured to watch.
///
/// `COORD_COORDINATOR_SERVER` with `COORD_COORDINATOR_FILE` (the file holds the current agent
/// id) wins; `COORD_PASEO_SERVER` with `COORD_PASEO_AGENT` is the fixed-session form. The
/// source is returned even before its first check, so a fresh rotation still shows it.
fn configured_coordinator_source(get_env: impl Fn(&str) -> Option<String>) -> Option<String> {
    let server = get_env("COORD_COORDINATOR_SERVER");
    let file = get_env("COORD_COORDINATOR_FILE");
    if let (Some(server), Some(file)) = (server, file)
        && let Ok(config) = coord_intake::PaseoSessionsConfig::from_options(
            Some(&server),
            Some(Path::new(&file)),
            &[],
        )
        && let Some(source) = coord_intake::resolve_sessions(&config).coordinator
    {
        return Some(source);
    }
    let server = get_env("COORD_PASEO_SERVER")?;
    let agent = get_env("COORD_PASEO_AGENT")?;
    coord_intake::PaseoSessionTarget::new(&server, &agent)
        .ok()
        .map(|target| target.source)
}

fn build_monitor(
    base_board: &Value,
    monitor: &MonitorSnapshotLoad,
    configured: Option<&str>,
    now_secs: i64,
) -> Value {
    let feeds = base_board
        .get("feeds")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let rotation_session = base_board
        .get("rotation")
        .and_then(|rot| rot.get("active"))
        .and_then(|active| active.get("session"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let coordinator = active_coordinator(configured, rotation_session, feeds);

    let mut watching: Vec<String> = coordinator.iter().map(|s| (*s).to_owned()).collect();
    for feed in feeds {
        let Some(source) = feed.get("source").and_then(Value::as_str) else {
            continue;
        };
        let recent = feed
            .get("observed_at")
            .and_then(Value::as_i64)
            .is_some_and(|at| now_secs.saturating_sub(at) <= WATCHING_WINDOW_SECS);
        if recent && !watching.iter().any(|w| w == source) {
            watching.push(source.to_owned());
        }
    }
    json!({
        "coordinator": coordinator,
        "missing": is_monitor_missing(monitor, now_secs),
        "watching": watching
    })
}

/// Pick the session the board presents as the coordinator: the configured one, else the
/// rotation's active session while its feed is live, else the most recently observed live
/// Paseo feed, else the rotation's session even if stale.
fn active_coordinator<'a>(
    configured: Option<&'a str>,
    rotation_session: Option<&'a str>,
    feeds: &'a [Value],
) -> Option<&'a str> {
    if configured.is_some() {
        return configured;
    }
    let is_live = |feed: &Value| {
        feed.get("signal")
            .and_then(Value::as_str)
            .is_some_and(|signal| LIVE_FEED_SIGNALS.contains(&signal))
    };
    let source_of = |feed: &'a Value| feed.get("source").and_then(Value::as_str);
    if let Some(session) = rotation_session
        && feeds
            .iter()
            .any(|feed| source_of(feed) == Some(session) && is_live(feed))
    {
        return Some(session);
    }
    feeds
        .iter()
        .filter(|feed| is_live(feed))
        .filter(|feed| source_of(feed).is_some_and(|s| s.starts_with("paseo/")))
        .max_by_key(|feed| feed.get("observed_at").and_then(Value::as_i64))
        .and_then(source_of)
        .or(rotation_session)
}

fn is_monitor_missing(monitor: &MonitorSnapshotLoad, now_secs: i64) -> bool {
    match monitor {
        MonitorSnapshotLoad::Loaded(doc) => is_monitor_scan_stale(doc, now_secs),
        _ => true,
    }
}

/// Overlay real-time Paseo presence onto the active coordinator's feed entry in `base_board["feeds"]`.
///
/// Preserves `"gap"` and `"unavailable"` discontinuities without masking them.
fn overlay_live_coordinator_feed(
    base_board: &mut Value,
    monitor: &Value,
    presence: &LivePresenceSnapshot,
    now_secs: i64,
) {
    let Some(coordinator_source) = monitor
        .get("coordinator")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let Some(agent_uuid) = coordinator_source
        .rsplit('/')
        .next()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return;
    };
    let Some(live) = presence.lookup(Some(agent_uuid), None, None) else {
        return;
    };
    let Some(feeds) = base_board.get_mut("feeds").and_then(Value::as_array_mut) else {
        return;
    };
    let (phase_str, phase_action, phase_working) = match live.live_phase {
        Some(phase) => (
            Some(phase.as_str()),
            Some(phase.plain_english_action()),
            phase.is_working(),
        ),
        None => (None, None, false),
    };
    let next_status =
        if live.status.eq_ignore_ascii_case("permission") || phase_str == Some("waiting") {
            "permission"
        } else if live.status.eq_ignore_ascii_case("running") || phase_working {
            "running"
        } else {
            "idle"
        };

    for feed in feeds {
        let matches_source = feed
            .get("source")
            .and_then(Value::as_str)
            .is_some_and(|src| src.eq_ignore_ascii_case(coordinator_source));
        if !matches_source {
            continue;
        }
        let Some(obj) = feed.as_object_mut() else {
            continue;
        };
        let current_state = obj
            .get("state")
            .and_then(Value::as_str)
            .map(|s| s.trim().to_ascii_lowercase());
        if matches!(current_state.as_deref(), Some("gap" | "unavailable")) {
            continue;
        }
        obj.insert("state".to_owned(), Value::String(next_status.to_owned()));
        obj.insert("signal".to_owned(), Value::String(next_status.to_owned()));
        let existing_obs = obj.get("observed_at").and_then(Value::as_i64).unwrap_or(0);
        obj.insert("observed_at".to_owned(), json!(existing_obs.max(now_secs)));
        if let (Some(phase), Some(action)) = (phase_str, phase_action) {
            obj.insert("livePhase".to_owned(), Value::String(phase.to_owned()));
            obj.insert("liveAction".to_owned(), Value::String(action.to_owned()));
        } else {
            obj.remove("livePhase");
            obj.remove("liveAction");
        }
    }
}

fn read_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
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

fn unix_millis(now_secs: i64) -> i64 {
    now_secs.saturating_mul(1_000).max(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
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

        let state = load_monitor_snapshot(Some(db_path.to_str().unwrap()), None);
        let workers = extract_workers(&state, &ResolvedWorkerRoster::default(), now);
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
        let alerts = collect_alerts(&state, &fresh_briefing, None, now);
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
        // 15:00 Bangkok (08:00Z) -> next slot is 21:00 Bangkok (14:00Z).
        let at_1500_bkk = base_day_utc + 8 * HOUR_MS;
        let expected_2100_bkk = base_day_utc + 14 * HOUR_MS;
        assert_eq!(next_briefing_slot_ms(at_1500_bkk), expected_2100_bkk);
    }

    #[test]
    fn automated_system_messages_classify_as_relays_not_unresolved() {
        let board = json!({
            "messages": [
                { "id": 1, "source": "s", "text": "[ledger] 12 events delivered" },
                { "id": 2, "source": "s", "text": "[train] PR #42 queued" },
                { "id": 3, "source": "s", "text": "[coord-checks] 3 open checks, digest abc123" },
                { "id": 4, "source": "s", "text": "[owner-answers batch=a7960320] 2 owner decision(s)" },
                { "id": 5, "source": "s", "text": "[coord-platform-update] restarted worker" },
                { "id": 6, "source": "s", "text": "[coord-platform-rule] policy updated" },
                { "id": 7, "source": "s", "text": "[coord-followup] reminder sent" },
                { "id": 8, "source": "s", "text": "[owner-summary-trigger] 12:00 slot" },
                { "id": 9, "source": "s", "text": "<paseo-system version=\"1\">\n[ledger] wrapped relay\n</paseo-system>" },
                { "id": 10, "source": "s", "text": "Please fix the booking invoice print layout" },
                { "id": 11, "source": "s", "text": "[urgent] Customer cannot save transfer pickup time" }
            ],
            "suggestions": []
        });
        let relays = classify_automated_relays(&board);
        assert_eq!(relays, vec![1, 2, 3, 4, 5, 6, 7, 8, 9]);

        let briefing = LoadedBriefing {
            value: json!({}),
            availability: WorkboardAvailability::Available,
            freshness_state: "fresh".to_owned(),
            freshness_status: "ok".to_owned(),
            freshness_error: None,
        };
        let intake = build_intake(&board, &briefing, &relays);
        assert_eq!(intake["relays"], 9);
        assert_eq!(intake["unresolved"], 2);
        let remaining_ids: Vec<i64> = intake["remaining"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|r| r["receipt"].as_i64())
            .collect();
        assert_eq!(remaining_ids, vec![10, 11]);
    }

    #[test]
    fn monitor_missing_reflects_absence_corruption_and_staleness() {
        let now = 1_797_480_000_i64;
        let board = json!({});

        assert_eq!(
            build_monitor(&board, &MonitorSnapshotLoad::Absent, None, now)["missing"],
            Value::Bool(true)
        );
        assert_eq!(
            build_monitor(&board, &MonitorSnapshotLoad::Corrupt, None, now)["missing"],
            Value::Bool(true)
        );
        assert_eq!(
            build_monitor(&board, &MonitorSnapshotLoad::Loaded(json!({})), None, now)["missing"],
            Value::Bool(true)
        );
        assert_eq!(
            build_monitor(
                &board,
                &MonitorSnapshotLoad::Loaded(json!({ "at": now - MONITOR_STALE_SECS - 1 })),
                None,
                now,
            )["missing"],
            Value::Bool(true)
        );
        assert_eq!(
            build_monitor(
                &board,
                &MonitorSnapshotLoad::Loaded(json!({ "at": now - MONITOR_STALE_SECS })),
                None,
                now,
            )["missing"],
            Value::Bool(false)
        );
    }

    #[test]
    fn failed_ci_conclusions_classify_as_failed_checks_and_blockers() {
        for conclusion in [
            "failure",
            "timed_out",
            "cancelled",
            "action_required",
            "startup_failure",
        ] {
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

    const LIVE_VPS: &str = "paseo/srv_7tuFhuo86P5u/81a6317a-0000-4000-8000-000000000001";
    const RETIRED_MAC: &str = "paseo/srv_DaJvvFwylzdZ/ebc9cd5f-0a78-466a-9c07-6e7caf200936";
    const OLD_MAC: &str = "paseo/srv_DaJvvFwylzdZ/0f0f0f0f-0000-4000-8000-000000000002";

    fn feed(source: &str, observed_at: i64, signal: &str) -> Value {
        json!({ "source": source, "observed_at": observed_at, "state": "running", "signal": signal })
    }

    fn live_board(now: i64) -> Value {
        json!({
            "rotation": { "active": { "session": RETIRED_MAC, "state": "gap", "signal": "stale" } },
            "feeds": [
                feed(LIVE_VPS, now - 20, "running"),
                feed(RETIRED_MAC, now - 4 * 86_400, "stale"),
                feed(OLD_MAC, now - 2 * 86_400, "stale"),
            ]
        })
    }

    #[test]
    fn configured_vps_coordinator_overrides_stale_rotation_session() {
        let now = 1_797_480_000_i64;
        let dir = tempdir().unwrap();
        let pointer = dir.path().join("coordinator-id");
        fs::write(&pointer, "81a6317a-0000-4000-8000-000000000001\n").unwrap();
        let pointer = pointer.to_str().unwrap().to_owned();
        let env = |name: &str| match name {
            "COORD_COORDINATOR_SERVER" => Some("srv_7tuFhuo86P5u".to_owned()),
            "COORD_COORDINATOR_FILE" => Some(pointer.clone()),
            _ => None,
        };
        let configured = configured_coordinator_source(env);
        assert_eq!(configured.as_deref(), Some(LIVE_VPS));

        let monitor = build_monitor(
            &live_board(now),
            &MonitorSnapshotLoad::Absent,
            configured.as_deref(),
            now,
        );
        assert_eq!(monitor["coordinator"], LIVE_VPS);

        // Configured but not yet checked: still the coordinator, and first in `watching`.
        let fresh = json!({ "rotation": { "active": { "session": RETIRED_MAC } }, "feeds": [] });
        let awaiting = build_monitor(&fresh, &MonitorSnapshotLoad::Absent, Some(LIVE_VPS), now);
        assert_eq!(awaiting["coordinator"], LIVE_VPS);
        assert_eq!(awaiting["watching"], json!([LIVE_VPS]));

        let fixed = |name: &str| match name {
            "COORD_PASEO_SERVER" => Some("srv_7tuFhuo86P5u".to_owned()),
            "COORD_PASEO_AGENT" => Some("81a6317a-0000-4000-8000-000000000001".to_owned()),
            _ => None,
        };
        assert_eq!(
            configured_coordinator_source(fixed).as_deref(),
            Some(LIVE_VPS)
        );
        assert_eq!(configured_coordinator_source(|_| None), None);
    }

    #[test]
    fn unconfigured_board_prefers_live_feed_over_stale_rotation_session() {
        let now = 1_797_480_000_i64;
        let monitor = build_monitor(&live_board(now), &MonitorSnapshotLoad::Absent, None, now);
        assert_eq!(monitor["coordinator"], LIVE_VPS);

        let live_rotation = json!({
            "rotation": { "active": { "session": RETIRED_MAC } },
            "feeds": [feed(LIVE_VPS, now - 10, "running"), feed(RETIRED_MAC, now - 30, "idle")]
        });
        let kept = build_monitor(&live_rotation, &MonitorSnapshotLoad::Absent, None, now);
        assert_eq!(
            kept["coordinator"], RETIRED_MAC,
            "a live rotation session stays"
        );

        let all_dead = json!({
            "rotation": { "active": { "session": RETIRED_MAC } },
            "feeds": [feed(RETIRED_MAC, now - 86_400, "stale")]
        });
        let stale = build_monitor(&all_dead, &MonitorSnapshotLoad::Absent, None, now);
        assert_eq!(
            stale["coordinator"], RETIRED_MAC,
            "nothing live: show the rotation session"
        );
        assert_eq!(
            build_monitor(&json!({}), &MonitorSnapshotLoad::Absent, None, now)["coordinator"],
            Value::Null
        );
    }

    #[test]
    fn dead_feeds_leave_watching_while_live_feeds_stay() {
        let now = 1_797_480_000_i64;
        let mut board = live_board(now);
        board["feeds"].as_array_mut().unwrap().push(feed(
            "paseo/srv_7tuFhuo86P5u/worker-1",
            now - WATCHING_WINDOW_SECS,
            "quiet",
        ));
        let monitor = build_monitor(&board, &MonitorSnapshotLoad::Absent, Some(LIVE_VPS), now);
        assert_eq!(
            monitor["watching"],
            json!([LIVE_VPS, "paseo/srv_7tuFhuo86P5u/worker-1"]),
            "retired Mac sessions fall out of watching; the coordinator is listed once"
        );
    }

    struct HotfixOnProduction;

    impl coord_intake::GitHubClient for HotfixOnProduction {
        fn list_open_prs(
            &self,
            _repo: &str,
            _limit: usize,
        ) -> Result<Vec<coord_domain::FetchedOpenPr>, String> {
            Ok(Vec::new())
        }

        fn view_pr(
            &self,
            _repo: &str,
            number: i64,
        ) -> Result<coord_domain::FetchedClosedPr, String> {
            Err(format!("unexpected view_pr({number})"))
        }

        fn compare_commit_included(
            &self,
            _repo: &str,
            _merged_sha: &str,
            _deploy_sha: &str,
        ) -> Result<coord_intake::CommitInclusion, String> {
            Ok(coord_intake::CommitInclusion::NotIncluded)
        }

        fn branch_commit_json(&self, _repo: &str, git_ref: &str) -> Result<Option<String>, String> {
            if git_ref != "production" {
                return Err(format!("unexpected ref {git_ref}"));
            }
            Ok(Some(
                json!({
                    "sha": "e1922a9b00000000000000000000000000000000",
                    "commit": {
                        "committer": { "date": "2026-12-17T08:41:12Z" },
                        "message": "Release 0.26.2: hotfix\n\npushed directly"
                    }
                })
                .to_string(),
            ))
        }

        fn file_at_ref(
            &self,
            _repo: &str,
            _path: &str,
            _git_ref: &str,
        ) -> Result<Option<String>, String> {
            Ok(Some(r#"{"version":"0.26.2"}"#.to_owned()))
        }
    }

    #[tokio::test]
    async fn briefing_production_shows_direct_push_hotfix_version() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("coord.sqlite");
        let db = db.to_str().unwrap();
        let now = 1_797_480_000_i64;

        let _ = coord_intake::tick(db, now).await;
        let empty = enrich_board_at(db, None, json!({}), None, now).await;
        assert_eq!(empty["briefing"]["production"], Value::Null);

        let project = resolve_project(None);
        coord_intake::sync_github_workboard_with_client(db, &project, 50, now, &HotfixOnProduction)
            .await
            .unwrap();
        let board = enrich_board_at(db, None, json!({}), None, now).await;
        assert_eq!(
            board["briefing"]["production"],
            json!({
                "version": "0.26.2",
                "sha": "e1922a9b00000000000000000000000000000000",
                "at": "2026-12-17T08:41:12Z",
                "message": "Release 0.26.2: hotfix"
            })
        );
    }

    #[tokio::test]
    async fn owner_board_workers_consume_canonical_roster_and_live_presence() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("coord.sqlite");
        let db = db_path.to_str().unwrap();
        let now = 1_797_580_000_i64;
        let project = resolve_project(None);

        let sync = coord_intake::administer(
            db,
            &json!({
                "kind": "sync_workboard",
                "project": project,
                "attempt_at": (now - 5) * 1_000,
                "completed_at": now * 1_000,
                "tasks": [
                    {
                        "id": "W1452",
                        "title": "Combines-with links on product detail",
                        "who": "WPRO1",
                        "next": "Run checks on #3041",
                        "state": "building",
                        "touched": "2026-12-18T10:00:00Z"
                    }
                ],
                "prs": [
                    {
                        "n": 3041,
                        "task": "W1452",
                        "title": "Combines-with links on product detail",
                        "state": "open",
                        "head_sha": "30d1f45a11111111111111111111111111111111"
                    }
                ]
            })
            .to_string(),
        )
        .await;
        assert!(sync.succeeded(), "{}", sync.json());

        let agent_id = "3cc29087-aaaa-4444-bbbb-000000000004";
        fs::write(
            format!("{db}.monitor.json"),
            json!({
                "at": now - 10,
                "observers": {
                    "workers": [{
                        "host": "pat-dev2-ts",
                        "at": now - 10,
                        "status": "ok",
                        "agents": [
                            { "id": agent_id, "label": "WPRO1", "status": "idle", "provider": "claude" }
                        ]
                    }]
                }
            })
            .to_string(),
        )
        .unwrap();

        let store = coord_intake::LivePresenceStore::new();
        assert!(store.apply_session_frame(
            "srv_pat_dev2",
            "agent_stream",
            &json!({
                "agentId": agent_id,
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "run_command", "status": "running" }
                }
            }),
            now - 1
        ));
        let snap = store.snapshot_at(now);

        let board = enrich_board_with_presence(db, None, json!({}), Some(&snap), now).await;
        let agent = &board["operations"]["workers"][0]["agents"][0];
        assert_eq!(agent["id"], agent_id);
        assert_eq!(agent["status"], "running");
        assert_eq!(agent["activity"], "Combines-with links on product detail");
        assert_eq!(agent["detail"], "#3041 · Run checks on #3041");
        assert_eq!(agent["taskId"], "W1452");
        assert_eq!(agent["prNumber"], 3041);
        assert_eq!(agent["livePhase"], "testing");
        assert_eq!(agent["liveAction"], "Running checks");
    }

    #[test]
    fn live_coordinator_overlay_flips_stale_idle_feed_and_never_masks_gap() {
        let now = 1_797_580_000_i64;
        let coord_uuid = "81a6317a-0000-4000-8000-000000000001";
        let coord_source = format!("paseo/srv_7tuFhuo86P5u/{coord_uuid}");
        let store = coord_intake::LivePresenceStore::new();
        assert!(store.apply_session_frame(
            "srv_7tuFhuo86P5u",
            "agent_stream",
            &json!({
                "agentId": coord_uuid.to_ascii_uppercase(),
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "run_command", "status": "running" }
                }
            }),
            now - 1,
        ));
        let snap = store.snapshot_at(now);
        let monitor = json!({ "coordinator": coord_source });

        let mut stale_idle = json!({
            "feeds": [{
                "source": coord_source,
                "observed_at": now - 900,
                "state": "idle",
                "signal": "stale"
            }]
        });
        overlay_live_coordinator_feed(&mut stale_idle, &monitor, &snap, now);
        let overlaid = &stale_idle["feeds"][0];
        assert_eq!(overlaid["state"], "running");
        assert_eq!(overlaid["signal"], "running");
        assert_eq!(overlaid["observed_at"], now);
        assert_eq!(overlaid["livePhase"], "testing");
        assert_eq!(overlaid["liveAction"], "Running checks");

        for discontinuity in ["gap", "unavailable"] {
            let mut broken = json!({
                "feeds": [{
                    "source": coord_source,
                    "observed_at": now - 900,
                    "state": discontinuity,
                    "signal": discontinuity
                }]
            });
            overlay_live_coordinator_feed(&mut broken, &monitor, &snap, now);
            assert_eq!(broken["feeds"][0]["state"], discontinuity);
            assert_eq!(broken["feeds"][0]["signal"], discontinuity);
            assert_eq!(broken["feeds"][0]["observed_at"], now - 900);
            assert!(broken["feeds"][0].get("livePhase").is_none());
        }
    }

    #[tokio::test]
    async fn owner_board_and_staff_status_agree_on_live_coordinator_states() {
        let dir = tempdir().unwrap();
        let db_path = dir.path().join("coord.sqlite");
        let db = db_path.to_str().unwrap();
        let now = 1_797_580_000_i64;
        let coord_uuid = "81a6317a-0000-4000-8000-000000000001";
        let coord_source = format!("paseo/srv_7tuFhuo86P5u/{coord_uuid}");

        let sync = coord_intake::sync(
            db,
            &json!({
                "source": coord_source,
                "observed_at": now - 10,
                "state": "idle",
                "epoch": "ep1",
                "after": 0,
                "through": 0
            })
            .to_string(),
        )
        .await;
        assert!(sync.succeeded(), "{}", sync.json());

        let base_board = json!({
            "rotation": { "active": { "session": coord_source } },
            "feeds": [{
                "source": coord_source,
                "observed_at": now - 10,
                "state": "idle",
                "signal": "idle"
            }]
        });

        let cases = [
            (
                "agent_stream",
                json!({
                    "agentId": coord_uuid,
                    "event": {
                        "type": "timeline",
                        "item": { "type": "tool_call", "name": "run_command", "status": "running" }
                    }
                }),
                "running",
                "working",
                Some(("testing", "Running checks")),
            ),
            (
                "agent_stream",
                json!({ "agentId": coord_uuid, "event": { "type": "permission_request" } }),
                "permission",
                "blocked",
                Some(("waiting", "Waiting for approval")),
            ),
            (
                "agent_status",
                json!({ "agentId": coord_uuid, "status": "idle" }),
                "idle",
                "idle",
                None,
            ),
        ];

        for (frame_type, payload, want_owner, want_staff, want_live) in cases {
            let store = coord_intake::LivePresenceStore::new();
            assert!(store.apply_session_frame("srv_7tuFhuo86P5u", frame_type, &payload, now - 1));
            let snap = store.snapshot_at(now);

            let board =
                enrich_board_with_presence(db, None, base_board.clone(), Some(&snap), now).await;
            let owner_feed = &board["feeds"][0];
            assert_eq!(owner_feed["state"], want_owner);
            assert_eq!(owner_feed["signal"], want_owner);

            let staff_reply = coord_intake::staff_status_with_presence(db, now, Some(&snap)).await;
            assert!(staff_reply.succeeded(), "{}", staff_reply.json());
            let staff_doc: Value = serde_json::from_str(staff_reply.json()).unwrap();
            let staff_coord = &staff_doc["coordinator"];
            assert_eq!(staff_coord["state"], want_staff);

            if let Some((phase, action)) = want_live {
                assert_eq!(owner_feed["livePhase"], phase);
                assert_eq!(owner_feed["liveAction"], action);
                assert_eq!(staff_coord["live_phase"], phase);
                assert_eq!(staff_coord["live_action"], action);
            } else {
                assert!(owner_feed.get("livePhase").is_none());
                assert!(staff_coord.get("live_phase").is_none());
            }
        }
    }
}
