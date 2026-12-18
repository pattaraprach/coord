//! `SQLite` store for the zero-jargon staff status page and curated `staff_copy` cache.
//!
//! Delegates live worker roster resolution (monitor JSON, `pr_owners`, `pr-owners.tsv`,
//! `ledger_entries`, `waiting.tsv`, playbooks, and real-time Paseo [`LivePresenceSnapshot`])
//! to [`super::worker_roster`] so Staff Page and Owner Board share one canonical source of
//! truth, then delegates plain-English projection to [`coord_domain::build_staff_status`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Write as _};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use coord_domain::{
    BugHint, LiveStatus, PrChecksState, PrPresence, RawStaffTaskInput, StaffCoordinatorStatus,
    StaffStatusSnapshot, WorkerAssignment, build_staff_status, parse_touched_secs,
    sanitize_staff_cached_title, sanitize_staff_update,
};
use serde_json::{Value, json};
use sqlx::SqliteConnection;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
    paseo::{LivePresenceSnapshot, PaseoSessionTarget, PaseoSessionsConfig, resolve_sessions},
};

use super::legacy_import::resolve_project;
use super::worker_roster::{
    self, MIN_STAFF_COPY_SCHEMA_VERSION, MIN_TRACKER_SCHEMA_VERSION, PlaybookLookup, StaffCopyRow,
    StaffTaskRow, TaskPrSummary, matching_copy, resolve_playbook_step, task_title_hash,
};

static SNAPSHOT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);
const LIVE_FEED_SIGNALS: [&str; 4] = ["running", "idle", "catching_up", "quiet"];

/// Read a sanitized, jargon-free staff status snapshot from `coord.sqlite` (read-only).
pub async fn staff_status(db_path: &str, now_secs: i64) -> Reply {
    load_staff_status(db_path, now_secs, None).await.into()
}

/// Build a sanitized staff status snapshot and atomically write it with `0640` permissions.
pub async fn publish_staff_snapshot(db_path: &str, snapshot_path: &str, now_secs: i64) -> Reply {
    write_staff_snapshot(db_path, snapshot_path, now_secs, None)
        .await
        .into()
}

/// Build a sanitized staff status snapshot with live Paseo presence overlay and atomically write it.
pub(crate) async fn publish_staff_snapshot_with_presence(
    db_path: &str,
    snapshot_path: &str,
    now_secs: i64,
    presence: Option<&LivePresenceSnapshot>,
) -> Reply {
    write_staff_snapshot(db_path, snapshot_path, now_secs, presence)
        .await
        .into()
}

/// Read a sanitized staff status snapshot with live Paseo presence overlay (read-only).
pub async fn staff_status_with_presence(
    db_path: &str,
    now_secs: i64,
    presence: Option<&LivePresenceSnapshot>,
) -> Reply {
    load_staff_status(db_path, now_secs, presence).await.into()
}

/// Validate and store a curated plain-English title and latest update blurb in `staff_copy`.
pub async fn staff_copy_set(
    db_path: &str,
    task_id: &str,
    title: &str,
    update: &str,
    now_secs: i64,
) -> Reply {
    save_staff_copy(db_path, task_id, title, update, now_secs)
        .await
        .into()
}

/// List all stored plain-English `staff_copy` entries from `coord.sqlite` (read-only).
pub async fn staff_copy_list(db_path: &str) -> Reply {
    list_staff_copy(db_path).await.into()
}

async fn load_staff_status(
    db_path: &str,
    now_secs: i64,
    presence: Option<&LivePresenceSnapshot>,
) -> Result<CommandReply, AppError> {
    if now_secs < 0 {
        return Err(AppError::Invalid(
            "expected nonnegative Unix seconds".into(),
        ));
    }
    if !Path::new(db_path).try_exists()? {
        let mut snapshot = build_staff_status(&[], &[], now_secs);
        apply_snapshot_swallow_seq(&mut snapshot, presence);
        snapshot.coordinator = resolve_staff_coordinator(read_env, None, &[], presence);
        return serialize_snapshot(&snapshot);
    }

    let mut conn = db::open_reader(db_path).await?;
    let version = db::version(&mut conn).await?;
    let feeds = if version >= 4 {
        crate::messaging::checkpoints::list(&mut conn, now_secs).await?
    } else {
        Vec::new()
    };
    let rotation = super::summary(&mut conn, now_secs).await?;
    let rotation_session = extract_rotation_session(&rotation);
    if version < MIN_TRACKER_SCHEMA_VERSION {
        let mut snapshot = build_staff_status(&[], &[], now_secs);
        apply_snapshot_swallow_seq(&mut snapshot, presence);
        snapshot.coordinator =
            resolve_staff_coordinator(read_env, rotation_session.as_deref(), &feeds, presence);
        return serialize_snapshot(&snapshot);
    }

    let project = resolve_project(None);
    let data = worker_roster::load_workboard_data(&mut conn, version, &project).await?;
    let mut live_agents = worker_roster::load_fresh_live_agents(db_path, None, now_secs).await;
    let roster = worker_roster::resolve_agents_with_data(&mut live_agents, &data, presence);
    let worker_inputs = roster.to_staff_worker_inputs();
    let inputs = join_inputs(
        data.tasks,
        &data.prs.by_task,
        &data.playbooks,
        &data.copies,
        &roster.assigned_task_ids,
    );
    let mut snapshot = build_staff_status(&inputs, &worker_inputs, now_secs);
    apply_snapshot_swallow_seq(&mut snapshot, presence);
    snapshot.coordinator =
        resolve_staff_coordinator(read_env, rotation_session.as_deref(), &feeds, presence);
    serialize_snapshot(&snapshot)
}

fn apply_snapshot_swallow_seq(
    snapshot: &mut StaffStatusSnapshot,
    presence: Option<&LivePresenceSnapshot>,
) {
    if let Some(seq) = presence.map(|snap| snap.swallow_seq).filter(|&n| n > 0) {
        snapshot.swallow_seq = Some(seq);
    }
}

struct CoordinatorRef {
    source: Option<String>,
    agent_id: String,
}

fn read_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
}

fn extract_rotation_session(rotation: &Value) -> Option<String> {
    rotation
        .get("active")
        .and_then(|active| active.get("session"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn extract_agent_id(raw: &str) -> Option<String> {
    let id = raw.trim().rsplit('/').next()?.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

fn configured_coordinator_ref(get_env: impl Fn(&str) -> Option<String>) -> Option<CoordinatorRef> {
    if let Some(file) = get_env("COORD_COORDINATOR_FILE") {
        if let Some(server) = get_env("COORD_COORDINATOR_SERVER")
            && let Ok(config) =
                PaseoSessionsConfig::from_options(Some(&server), Some(Path::new(&file)), &[])
            && let Some(source) = resolve_sessions(&config).coordinator
            && let Some(agent_id) = extract_agent_id(&source)
        {
            return Some(CoordinatorRef {
                source: Some(source),
                agent_id,
            });
        }
        if let Ok(raw) = fs::read_to_string(&file)
            && let Some(agent_id) = extract_agent_id(&raw)
            && coord_domain::is_valid_uuid(&agent_id)
        {
            return Some(CoordinatorRef {
                source: None,
                agent_id,
            });
        }
    }
    if let Some(raw_agent) = get_env("COORD_PASEO_AGENT")
        && let Some(agent_id) = extract_agent_id(&raw_agent)
    {
        let source = get_env("COORD_PASEO_SERVER").and_then(|server| {
            PaseoSessionTarget::new(&server, &agent_id)
                .ok()
                .map(|target| target.source)
        });
        return Some(CoordinatorRef { source, agent_id });
    }
    None
}

fn active_coordinator_source<'a>(
    rotation_session: Option<&'a str>,
    feeds: &'a [Value],
) -> Option<&'a str> {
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

fn resolve_coordinator_ref(
    get_env: impl Fn(&str) -> Option<String>,
    rotation_session: Option<&str>,
    feeds: &[Value],
) -> Option<CoordinatorRef> {
    if let Some(configured) = configured_coordinator_ref(get_env) {
        return Some(configured);
    }
    let source = active_coordinator_source(rotation_session, feeds)?;
    let agent_id = extract_agent_id(source)?;
    Some(CoordinatorRef {
        source: Some(source.to_owned()),
        agent_id,
    })
}

fn find_coordinator_feed<'a>(target: &CoordinatorRef, feeds: &'a [Value]) -> Option<&'a Value> {
    if let Some(source) = target.source.as_deref()
        && let Some(exact) = feeds.iter().find(|feed| {
            feed.get("source")
                .and_then(Value::as_str)
                .is_some_and(|src| src.eq_ignore_ascii_case(source))
        })
    {
        return Some(exact);
    }
    feeds
        .iter()
        .filter(|feed| {
            feed.get("source")
                .and_then(Value::as_str)
                .and_then(extract_agent_id)
                .is_some_and(|id| id.eq_ignore_ascii_case(&target.agent_id))
        })
        .max_by_key(|feed| feed.get("observed_at").and_then(Value::as_i64))
}

fn resolve_staff_coordinator(
    get_env: impl Fn(&str) -> Option<String>,
    rotation_session: Option<&str>,
    feeds: &[Value],
    presence: Option<&LivePresenceSnapshot>,
) -> Option<StaffCoordinatorStatus> {
    let target = resolve_coordinator_ref(get_env, rotation_session, feeds)?;
    if let Some(live) = presence.and_then(|snap| snap.lookup(Some(&target.agent_id), None, None)) {
        return Some(StaffCoordinatorStatus::from_live(
            &live.status,
            live.live_phase,
        ));
    }
    let feed = find_coordinator_feed(&target, feeds)?;
    let raw_state = feed.get("state").and_then(Value::as_str)?;
    StaffCoordinatorStatus::from_checkpoint_state(raw_state)
}

async fn write_staff_snapshot(
    db_path: &str,
    snapshot_path: &str,
    now_secs: i64,
    presence: Option<&LivePresenceSnapshot>,
) -> Result<CommandReply, AppError> {
    let clean_path = snapshot_path.trim();
    if clean_path.is_empty() {
        return Err(AppError::Invalid("snapshot_path must not be empty".into()));
    }
    let reply = load_staff_status(db_path, now_secs, presence).await?;
    let bytes = reply.json.into_bytes();
    let byte_len = bytes.len();
    let target = PathBuf::from(clean_path);
    tokio::task::spawn_blocking(move || write_atomic_staff_snapshot(&target, &bytes))
        .await
        .map_err(|err| AppError::Io(io::Error::other(err.to_string())))??;
    CommandReply::ok(&json!({
        "ok": true,
        "path": clean_path,
        "bytes": byte_len,
        "generated_at": now_secs
    }))
}

fn write_atomic_staff_snapshot(target: &Path, content: &[u8]) -> io::Result<()> {
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "invalid staff snapshot path")
        })?;
    if let Some(parent) = target.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let seq = SNAPSHOT_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    let temp_name = format!(".{file_name}.{pid}.{nanos}.{seq}.tmp");
    let temp_path = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(temp_name),
        _ => PathBuf::from(temp_name),
    };

    let write_result = (|| -> io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o640);
        let mut file = opts.open(&temp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o640))?;
        fs::rename(&temp_path, target)?;
        Ok(())
    })();
    if write_result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_result
}

async fn save_staff_copy(
    db_path: &str,
    task_id: &str,
    title: &str,
    update: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    if now_secs < 0 {
        return Err(AppError::Invalid(
            "expected nonnegative Unix seconds".into(),
        ));
    }
    let clean_task_id = task_id.trim();
    if clean_task_id.is_empty() {
        return Err(AppError::Invalid("task_id must not be empty".into()));
    }
    let clean_title = sanitize_staff_cached_title(title).ok_or_else(|| {
        AppError::Invalid(
            "staff title rejected: must be plain English without IDs, paths, or jargon".into(),
        )
    })?;
    let clean_update = sanitize_staff_update(update).ok_or_else(|| {
        AppError::Invalid(
            "staff update rejected: must be plain English (10-240 chars) without IDs or jargon"
                .into(),
        )
    })?;

    let project = resolve_project(None);
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let write_res = upsert_staff_copy(
        &mut conn,
        &project,
        clean_task_id,
        &clean_title,
        &clean_update,
        now_secs,
    )
    .await;
    match write_res {
        Ok(source_hash) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&json!({
                "saved": true,
                "project": project,
                "task_id": clean_task_id,
                "source_hash": source_hash,
                "staff_title": clean_title,
                "staff_update": clean_update,
                "updated_at": now_secs
            }))
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn upsert_staff_copy(
    conn: &mut SqliteConnection,
    project: &str,
    task_id: &str,
    staff_title: &str,
    staff_update: &str,
    now_secs: i64,
) -> Result<String, AppError> {
    let raw_title: Option<String> =
        sqlx::query_scalar("SELECT title FROM tracker_tasks WHERE project = ? AND id = ?")
            .bind(project)
            .bind(task_id)
            .fetch_optional(&mut *conn)
            .await?;
    let source_hash = raw_title
        .as_deref()
        .map_or_else(String::new, task_title_hash);

    sqlx::query(
        "INSERT INTO staff_copy (project, task_id, source_hash, staff_title, staff_update, updated_at) \
         VALUES (?, ?, ?, ?, ?, ?) \
         ON CONFLICT(project, task_id) DO UPDATE SET \
           source_hash = excluded.source_hash, \
           staff_title = excluded.staff_title, \
           staff_update = excluded.staff_update, \
           updated_at = excluded.updated_at",
    )
    .bind(project)
    .bind(task_id)
    .bind(&source_hash)
    .bind(staff_title)
    .bind(staff_update)
    .bind(now_secs)
    .execute(&mut *conn)
    .await?;

    Ok(source_hash)
}

async fn list_staff_copy(db_path: &str) -> Result<CommandReply, AppError> {
    if !Path::new(db_path).try_exists()? {
        return CommandReply::ok(&json!({ "items": [] }));
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_STAFF_COPY_SCHEMA_VERSION {
        return CommandReply::ok(&json!({ "items": [] }));
    }
    let project = resolve_project(None);
    let rows = worker_roster::fetch_staff_copy(&mut conn, &project).await?;
    CommandReply::ok(&json!({ "items": rows }))
}

fn join_inputs(
    tasks: Vec<StaffTaskRow>,
    pr_map: &BTreeMap<String, TaskPrSummary>,
    playbooks: &PlaybookLookup,
    copy_map: &BTreeMap<String, StaffCopyRow>,
    live_assigned_tasks: &BTreeSet<String>,
) -> Vec<RawStaffTaskInput> {
    tasks
        .into_iter()
        .map(|task| {
            let pr_summary = pr_map.get(&task.id);
            let playbook_step = resolve_playbook_step(&task.id, pr_summary, playbooks);
            let (pr_presence, has_draft_pr, pr_checks, live_status, pr_pushed_secs) = pr_summary
                .map_or(
                    (
                        PrPresence::None,
                        false,
                        PrChecksState::Other,
                        LiveStatus::NotLive,
                        None,
                    ),
                    |summary| {
                        (
                            summary.pr_presence,
                            summary.has_draft_pr,
                            summary.pr_checks,
                            summary.live_status,
                            summary.latest_pushed_secs,
                        )
                    },
                );
            let worker_assignment = if live_assigned_tasks.contains(&task.id)
                || has_draft_pr
                || !playbook_step.is_empty()
            {
                WorkerAssignment::Assigned
            } else {
                WorkerAssignment::Unassigned
            };
            let playbook_updated_secs =
                resolve_playbook_updated_secs(&task.id, pr_summary, playbooks);
            let touched_secs = [
                parse_touched_secs(&task.touched),
                pr_pushed_secs,
                playbook_updated_secs,
            ]
            .into_iter()
            .flatten()
            .max();
            let matched_copy = matching_copy(&task, copy_map);
            let cached_title = matched_copy.map(|copy| copy.staff_title.clone());
            let cached_update = matched_copy.map(|copy| copy.staff_update.clone());
            let (pr_numbers, linked_pr_text) = pr_summary.map_or_else(
                || (Vec::new(), Vec::new()),
                |summary| (summary.pr_numbers.clone(), summary.pr_text.clone()),
            );
            RawStaffTaskInput {
                title: task.title,
                state: task.state,
                bug_hint: BugHint::Normal,
                pr_presence,
                pr_checks,
                live_status,
                worker_assignment,
                created_secs: parse_touched_secs(&task.created),
                touched_secs,
                playbook_step,
                cached_title,
                cached_update,
                task_id: task.id,
                pr_numbers,
                linked_pr_text,
            }
        })
        .collect()
}

fn resolve_playbook_updated_secs(
    task_id: &str,
    pr_summary: Option<&TaskPrSummary>,
    playbooks: &PlaybookLookup,
) -> Option<i64> {
    let mut best = playbooks.updated_by_task.get(task_id).copied();
    if let Some(summary) = pr_summary {
        for pr_number in &summary.pr_numbers {
            if let Some(&ts) = playbooks.updated_by_pr.get(pr_number) {
                best = Some(best.map_or(ts, |prev| prev.max(ts)));
            }
        }
    }
    best
}

fn serialize_snapshot(snapshot: &StaffStatusSnapshot) -> Result<CommandReply, AppError> {
    let value = serde_json::to_value(snapshot)?;
    CommandReply::ok(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use coord_domain::{LiveWorkerPhase, RawStaffWorkerInput, StaffWorkerBadge};
    use worker_roster::{
        AgentDuty, LoadedWorkboardData, MAX_WAITING_TSV_TAIL_LINES, ObservedAgent, PlaybookLookup,
        PrLookup, PrOwnerLookup, StaffPlaybookRow, StaffPrRow, WaitingTsvLookup, code_duty,
        extract_worker_tokens, index_playbooks, index_pr_owners, load_fresh_live_agents, note_duty,
        parse_pr_owners_tsv, parse_waiting_tsv_claims, read_tail_lines, resolve_with_phases,
        summarize_prs,
    };

    fn sample_task(id: &str, title: &str, who: &str, state: &str) -> StaffTaskRow {
        StaffTaskRow {
            id: id.to_owned(),
            title: title.to_owned(),
            who: who.to_owned(),
            next: String::new(),
            state: state.to_owned(),
            created: "2026-12-16T03:00:00Z".to_owned(),
            touched: "2026-12-17T03:50:00Z".to_owned(),
        }
    }

    fn open_pr_row(n: i64, task: &str, pushed: &str) -> StaffPrRow {
        StaffPrRow {
            n,
            task: task.to_owned(),
            title: "Transfer menu fix".to_owned(),
            branch: "main-transfer-menu".to_owned(),
            state: "open".to_owned(),
            draft: 0,
            checks: "success".to_owned(),
            pushed: pushed.to_owned(),
            live: String::new(),
        }
    }

    fn sample_agent(id_prefix: &str, label: &str, status: &str) -> ObservedAgent {
        ObservedAgent {
            host: String::new(),
            agent_id: if id_prefix.is_empty() {
                label.to_owned()
            } else {
                id_prefix.to_owned()
            },
            raw_id: None,
            roster_key: None,
            id_prefix: (!id_prefix.is_empty()).then(|| id_prefix.to_ascii_lowercase()),
            label: (!label.is_empty()).then(|| label.to_owned()),
            label_key: (!label.is_empty()).then(|| label.to_ascii_lowercase()),
            label_tokens: extract_worker_tokens(label),
            provider: String::new(),
            status: status.to_owned(),
        }
    }

    fn join_workers_for_test(
        agents: &[ObservedAgent],
        tasks: Vec<StaffTaskRow>,
        prs: PrLookup,
        playbooks: PlaybookLookup,
        owners: PrOwnerLookup,
        waiting: WaitingTsvLookup,
    ) -> (
        Vec<RawStaffWorkerInput>,
        BTreeSet<String>,
        LoadedWorkboardData,
    ) {
        let data = LoadedWorkboardData {
            tasks,
            prs,
            playbooks,
            owners,
            waiting,
            copies: BTreeMap::new(),
        };
        let roster = resolve_with_phases(agents, &[], &data);
        (
            roster.to_staff_worker_inputs(),
            roster.assigned_task_ids,
            data,
        )
    }

    #[tokio::test]
    async fn ambiguous_monitor_prefix_cannot_assign_a_task_to_both_sessions() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("example.sqlite");
        let db = db.to_str().unwrap();
        let now = 1_797_494_400;
        let doc = json!({"at":now, "observers":{"workers":[{"agents":[
            {"id":"72b1a6d9-70d0-4460-a361-ef6bd98337fe","status":"running"},
            {"id":"72b1a6d9-dc00-4c5d-a264-e503ff146afe","status":"running"}
        ]}]}});
        fs::write(format!("{db}.monitor.json"), doc.to_string()).unwrap();
        let agents = load_fresh_live_agents(db, None, now).await;
        let workers = join_live(&live_fleet(), &agents);
        assert_eq!(workers.len(), 2);
        assert!(workers.iter().all(|worker| worker.task_title.is_none()));
    }

    #[test]
    fn worker_state_requires_an_explicit_signal_and_running_takes_priority() {
        let mut fleet = live_fleet();
        let mut worker = sample_agent("72b1a6d9", "R3026p0", "idle");
        for (status, task_state, expected) in [
            ("idle", "review", "idle"),
            ("idle", "merged", "idle"),
            ("waiting", "waiting-owner", "blocked"),
            ("idle", "live", "completed"),
            ("running", "live", "working"),
            ("initializing", "waiting-owner", "working"),
            ("blocked", "building", "blocked"),
            ("completed", "review", "completed"),
        ] {
            fleet.tasks[0].state = task_state.to_owned();
            worker.status = status.to_owned();
            let input = join_live(&fleet, std::slice::from_ref(&worker));
            let badge = badge_for(&input[0]);
            assert_eq!(badge.state, expected, "{status} with {task_state}");
            if expected != "idle" {
                assert!(badge.activity.contains("flight"), "{}", badge.activity);
            }
        }
    }

    #[test]
    fn matches_workers_by_uuid_prefix_case_insensitive_tokens_and_playbooks() {
        let tasks = vec![
            sample_task(
                "W1533",
                "Airport rep assignment missing from the transfer line menu on booking 3f825274",
                "WREP1 49b32754 pat-dev",
                "building",
            ),
            sample_task(
                "W1534",
                "Transfer report shows 2x Van / Sedan+Van for one booked van (RSH26-0014)",
                "paseo/pat-dev2-ts/wtrr1",
                "building",
            ),
            sample_task(
                "W1535",
                "Group booking emails by verified party and show automatic replies",
                "RSH backend",
                "building",
            ),
            sample_task(
                "W1536",
                "Returning to a booking can load the entire screen twice and delay other screens",
                "",
                "review",
            ),
            sample_task("W1537", "Add itinerary day copy shortcut", "WSPD1", "live"),
            sample_task(
                "W1538",
                "Manual service: staff cannot write a description; service type list is empty",
                "WSPD1 pat-dev2-ts",
                "building",
            ),
        ];
        let pr_lookup = summarize_prs(vec![open_pr_row(2910, "W1536", "2026-12-17T03:55:00Z")]);
        let playbooks = index_playbooks(
            vec![StaffPlaybookRow {
                pr_number: Some(2910),
                task_id: String::new(),
                worker: "WITRD1".to_owned(),
                current_step: "verify".to_owned(),
                updated_at: 1_797_494_300,
            }],
            &pr_lookup.pr_to_task,
        );
        let agents = vec![
            sample_agent("49b32754", "OTHER", "running"),
            sample_agent("11111111", "WTRR1", "running"),
            sample_agent("22222222", "rsh", "running"),
            sample_agent("33333333", "witrd1", "running"),
            sample_agent("44444444", "WSPD1", "running"),
            sample_agent("55555555", "WARCH1", "running"),
        ];

        let (worker_inputs, assigned, _) = join_workers_for_test(
            &agents,
            tasks,
            pr_lookup,
            playbooks,
            PrOwnerLookup::default(),
            WaitingTsvLookup::default(),
        );
        assert!(assigned.contains("W1533"));
        assert!(assigned.contains("W1534"));
        assert!(assigned.contains("W1535"));
        assert!(assigned.contains("W1536"));
        assert!(assigned.contains("W1538"));
        assert!(!assigned.contains("W1537"));

        let snapshot = build_staff_status(&[], &worker_inputs, 1_797_494_400);
        assert_eq!(snapshot.workers_active, 6);
        let activities: Vec<&str> = snapshot
            .workers
            .iter()
            .map(|w| w.activity.as_str())
            .collect();
        assert!(activities.contains(&"Airport rep missing from transfer menu"));
        assert!(activities.contains(&"Group booking emails by verified party"));
        assert!(activities.contains(&"Returning to a booking loads the screen twice"));
        assert!(activities.contains(&"Manual service: staff cannot write a description"));
        assert_eq!(
            activities
                .iter()
                .filter(|&&a| a == "Improving the app")
                .count(),
            1
        );
        let json = serde_json::to_string(&snapshot).unwrap();
        for forbidden in [
            "WREP1", "WTRR1", "WITRD1", "WSPD1", "WARCH1", "49b32754", "pat-dev",
        ] {
            assert!(
                !json.contains(forbidden),
                "leaked token {forbidden}: {json}"
            );
        }
    }

    #[test]
    fn shared_host_tokens_never_cross_match_unrelated_workers() {
        let tasks = vec![sample_task(
            "W1540",
            "Booking voucher PDF missing guest name",
            "WDBL1 pat-dev2-ts backend",
            "building",
        )];
        let pr_lookup = summarize_prs(Vec::new());
        let playbooks = index_playbooks(Vec::new(), &pr_lookup.pr_to_task);
        let agents = vec![sample_agent("99999999", "WDBG2 pat-dev2-ts", "running")];

        let (worker_inputs, assigned, _) = join_workers_for_test(
            &agents,
            tasks,
            pr_lookup,
            playbooks,
            PrOwnerLookup::default(),
            WaitingTsvLookup::default(),
        );
        assert!(assigned.is_empty());
        assert_eq!(worker_inputs.len(), 1);
        assert!(worker_inputs[0].task_title.is_none());
    }

    fn pr_row(n: i64, task: &str, title: &str) -> StaffPrRow {
        StaffPrRow {
            n,
            task: task.to_owned(),
            title: title.to_owned(),
            branch: format!("w{n}-branch"),
            state: "open".to_owned(),
            draft: 0,
            checks: "success".to_owned(),
            pushed: "2026-12-17T03:55:00Z".to_owned(),
            live: String::new(),
        }
    }

    const LIVE_PR_OWNERS_TSV: &str = "\
3026\t72b1a6d9\tR3026p0 reviewer: second pass on the arrival flight sheet\t2026-12-17T06:10:00Z
3027\tfacc0700\tW3027p implementer pat-dev: push 1a2b3c4d\t2026-12-17T06:20:00Z
3022\te78e104c\tWMF6b implementer\t2026-12-17T06:30:00Z
3023\t724c5d12\tWCNS1 implementer\t2026-12-17T06:31:00Z
2813\t5afd75be\tWMIG2813b implementer\t2026-12-17T06:32:00Z
3031\tLINE\tWBTN4 queued for the button row\t2026-12-17T06:33:00Z
";

    fn live_fleet() -> LoadedWorkboardData {
        let tasks = vec![
            sample_task(
                "W3026",
                "Show the guest arrival flight on the transfer sheet",
                "",
                "review",
            ),
            sample_task(
                "W3028",
                "Itinerary PDF lists the meals for each day",
                "",
                "review",
            ),
            sample_task(
                "W2813",
                "Move supplier contacts into the new hotel form",
                "",
                "building",
            ),
            sample_task(
                "W2968",
                "Let staff reorder the tour days by dragging",
                "",
                "building",
            ),
            sample_task(
                "W3022",
                "Group the booking timeline by travel date",
                "",
                "building",
            ),
            sample_task(
                "W3023",
                "Bug: a same-date trip move drops the booked transfer",
                "",
                "building",
            ),
            sample_task(
                "W2837",
                "Quote totals include the child discount",
                "",
                "review",
            ),
            sample_task("W3031", "Line up the booking action buttons", "", "planned"),
        ];
        let prs = summarize_prs(vec![
            pr_row(3026, "W3026", "Arrival flight on the transfer sheet"),
            pr_row(3027, "", "Add a supplier phone field to the hotel form"),
            pr_row(3028, "W3028", "Itinerary PDF day meals"),
            pr_row(2813, "W2813", "Supplier contacts migration"),
            pr_row(2968, "W2968", "Drag to reorder tour days"),
            pr_row(3022, "W3022", "Booking timeline by travel date"),
            pr_row(
                3023,
                "W3023",
                "Keep the transfer when a trip moves on the same date",
            ),
            pr_row(2837, "W2837", "Child discount in quote totals"),
            pr_row(3031, "W3031", "Booking action buttons in one row"),
        ]);
        let playbooks = index_playbooks(
            vec![StaffPlaybookRow {
                pr_number: None,
                task_id: String::new(),
                worker: "WBTN4".to_owned(),
                current_step: "build".to_owned(),
                updated_at: 1_797_494_300,
            }],
            &prs.pr_to_task,
        );
        let owners = index_pr_owners(parse_pr_owners_tsv(LIVE_PR_OWNERS_TSV));
        LoadedWorkboardData {
            tasks,
            prs,
            playbooks,
            owners,
            waiting: WaitingTsvLookup::default(),
            copies: BTreeMap::new(),
        }
    }

    fn join_live(
        fleet: &LoadedWorkboardData,
        agents: &[ObservedAgent],
    ) -> Vec<RawStaffWorkerInput> {
        resolve_with_phases(agents, &[], fleet).to_staff_worker_inputs()
    }

    fn badge_for(worker: &RawStaffWorkerInput) -> StaffWorkerBadge {
        let snapshot = build_staff_status(&[], std::slice::from_ref(worker), 1_797_494_400);
        snapshot
            .workers
            .into_iter()
            .next()
            .expect("one working badge")
    }

    #[test]
    fn generic_rsh_sessions_resolve_through_pr_owner_claims() {
        let fleet = live_fleet();
        let workers = join_live(
            &fleet,
            &[
                sample_agent("72b1a6d9", "RSH", "running"),
                sample_agent("facc0700", "RSH", "running"),
            ],
        );

        assert_eq!(
            workers[0].task_title.as_deref(),
            Some("Show the guest arrival flight on the transfer sheet")
        );
        assert_eq!(workers[0].task_stage_hint, "review");
        assert_eq!(badge_for(&workers[0]).role, "checker");

        assert_eq!(
            workers[1].task_title.as_deref(),
            Some("Add a supplier phone field to the hotel form"),
            "a PR with no linked task still names its own title"
        );
        assert_eq!(workers[1].task_stage_hint, "building");
        assert_eq!(badge_for(&workers[1]).role, "builder");
    }

    #[test]
    fn worker_codes_resolve_through_embedded_known_pr_numbers() {
        let fleet = live_fleet();
        let workers = join_live(
            &fleet,
            &[
                sample_agent("a0000001", "R3028", "running"),
                sample_agent("a0000002", "WMIG2813b", "running"),
                sample_agent("a0000003", "W2968M", "running"),
                sample_agent("a0000004", "V2837b", "running"),
            ],
        );
        let titles: Vec<Option<&str>> = workers.iter().map(|w| w.task_title.as_deref()).collect();
        assert_eq!(
            titles,
            [
                Some("Itinerary PDF lists the meals for each day"),
                Some("Move supplier contacts into the new hotel form"),
                Some("Let staff reorder the tour days by dragging"),
                Some("Quote totals include the child discount"),
            ]
        );
        let roles: Vec<&str> = workers.iter().map(|w| badge_for(w).role).collect();
        assert_eq!(roles, ["checker", "builder", "builder", "checker"]);
    }

    #[test]
    fn implementer_on_a_bug_task_shows_as_fixer_even_with_an_open_pr() {
        let fleet = live_fleet();
        let workers = join_live(
            &fleet,
            &[
                sample_agent("724c5d12", "WCNS1", "running"),
                sample_agent("e78e104c", "WMF6b", "running"),
            ],
        );
        assert_eq!(
            workers[0].task_title.as_deref(),
            Some("Bug: a same-date trip move drops the booked transfer")
        );
        assert_eq!(workers[0].task_bug_hint, BugHint::Bug);
        assert_eq!(badge_for(&workers[0]).role, "fixer");

        assert_eq!(
            workers[1].task_title.as_deref(),
            Some("Group the booking timeline by travel date")
        );
        assert_eq!(workers[1].task_bug_hint, BugHint::Normal);
        assert_eq!(badge_for(&workers[1]).role, "builder");
    }

    #[test]
    fn unclaimed_rsh_session_takes_a_playbook_run_linked_through_its_pr_owner_note() {
        let fleet = live_fleet();
        let workers = join_live(&fleet, &[sample_agent("bbbbbbbb", "RSH", "running")]);
        assert_eq!(
            workers[0].task_title.as_deref(),
            Some("Line up the booking action buttons")
        );
        assert_eq!(workers[0].task_stage_hint, "build");
    }

    #[test]
    fn unknown_digits_and_session_ids_in_labels_never_match_a_pr() {
        let fleet = live_fleet();
        let workers = join_live(
            &fleet,
            &[
                sample_agent("c0000001", "WABC999", "running"),
                sample_agent("c0000002", "WX 30230000", "running"),
                sample_agent("c0000003", "VPP6", "running"),
            ],
        );
        assert!(
            workers.iter().all(|w| w.task_title.is_none()),
            "{workers:?}"
        );
        assert_eq!(badge_for(&workers[2]).role, "checker");
    }

    #[test]
    fn pr_owner_index_keeps_the_newest_claim_and_ignores_line_as_a_session() {
        let claims = parse_pr_owners_tsv(
            "# header\n\
             3001\t72b1a6d9\tR3001 reviewer\t2026-12-17T05:00:00Z\n\
             3026\t72b1a6d9-aaaa-4444-bbbb-111111111111\tR3026p0 reviewer\t\n\
             3040\tLINE\tWQ7 queued\t2026-12-17T04:00:00Z\n\
             bad\tfacc0700\tnote\t2026-12-17T05:00:00Z\n",
        );
        assert_eq!(claims.len(), 3);
        let lookup = index_pr_owners(claims);
        assert_eq!(lookup.by_session.get("72b1a6d9").map(|e| e.pr), Some(3026));
        assert_eq!(lookup.by_worker.get("r3026p0").map(|e| e.pr), Some(3026));
        assert_eq!(lookup.by_worker.get("wq7").map(|e| e.pr), Some(3040));
        assert!(!lookup.by_session.contains_key("line"));
        assert!(!lookup.by_worker.contains_key("line"));
    }

    #[test]
    fn labels_and_notes_name_checker_and_implementer_duties() {
        for (code, duty) in [
            ("R3028", AgentDuty::Checker),
            ("R3026p0", AgentDuty::Checker),
            ("V2837b", AgentDuty::Checker),
            ("VPP6", AgentDuty::Checker),
            ("WMIG2813b", AgentDuty::Implementer),
            ("W2968M", AgentDuty::Implementer),
            ("RSH", AgentDuty::Unknown),
            ("Verify", AgentDuty::Unknown),
            ("witrd1", AgentDuty::Unknown),
        ] {
            assert_eq!(code_duty(code), duty, "{code}");
        }
        assert_eq!(note_duty("R3026p0 reviewer"), AgentDuty::Checker);
        assert_eq!(note_duty("second-pass verifier"), AgentDuty::Checker);
        assert_eq!(note_duty("W3027p implementer"), AgentDuty::Implementer);
        assert_eq!(note_duty("queued"), AgentDuty::Unknown);
    }

    #[test]
    fn waiting_tsv_tail_maps_worker_codes_and_sessions_and_ignores_pass_broadcasts() {
        let raw = "\
2026-12-17T06:10:00Z\tWITFX1->main\tSTATUS\tW1553 Itinerary v5 S5 building Days view print\t-
2026-12-17T06:12:00Z\tmain->WMAN9\tDELTA\t#2847 tighten manual service description\t-
2026-12-17T06:15:00Z\tmain->all\tLAUNCH\tWMAN9 747014a9 #2847\t-
2026-12-17T06:20:00Z\tmain->all\tPASS\tWITFX1 on #9999; WMAN9 on W9999\t-
";
        let lookup = parse_waiting_tsv_claims(raw);
        let witfx = lookup.by_worker.get("witfx1").expect("witfx1");
        assert_eq!(witfx.task_id.as_deref(), Some("W1553"));
        assert_eq!(witfx.pr, None);

        let wman = lookup.by_worker.get("wman9").expect("wman9");
        assert_eq!(wman.task_id, None);
        assert_eq!(wman.pr, Some(2847));

        let sess = lookup.by_session.get("747014a9").expect("747014a9");
        assert_eq!(sess.task_id, None);
        assert_eq!(sess.pr, Some(2847));
    }

    #[test]
    fn read_tail_lines_bounds_large_waiting_tsv_to_last_250_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("waiting.tsv");
        let mut content = String::new();
        for idx in 1..=600 {
            use std::fmt::Write as _;
            let _ = writeln!(
                content,
                "2026-12-17T06:00:00Z\tW{idx}->main\tSTATUS\tW{idx} padding line to exceed sixty-four kilobytes for bounded tail read verification\t-"
            );
        }
        fs::write(&path, &content).unwrap();

        let tail = read_tail_lines(&path).unwrap();
        let lines: Vec<&str> = tail.lines().collect();
        assert_eq!(lines.len(), MAX_WAITING_TSV_TAIL_LINES);
        assert!(lines.first().unwrap().contains("W351->main"));
        assert!(lines.last().unwrap().contains("W600->main"));
    }

    #[test]
    fn pr_title_fallback_rescues_stale_or_jargon_linked_task() {
        let tasks = vec![sample_task(
            "W1568",
            "W1479 PR-4: Extra protection checks only its own lines",
            "",
            "building",
        )];
        let prs = summarize_prs(vec![pr_row(
            3026,
            "W1568",
            "Buttons follow the density, one height per place (W1567, resume of #2560)",
        )]);
        let owners = index_pr_owners(parse_pr_owners_tsv(
            "3026\ta8dcd41c\tWBTN1 implementer\t2026-12-17T06:30:00Z\n",
        ));
        let agents = vec![sample_agent("a8dcd41c", "RSH", "running")];
        let playbooks = index_playbooks(Vec::new(), &prs.pr_to_task);
        let (workers, _, _) = join_workers_for_test(
            &agents,
            tasks,
            prs,
            playbooks,
            owners,
            WaitingTsvLookup::default(),
        );
        let badge = badge_for(&workers[0]);
        assert_eq!(badge.role, "builder");
        assert_eq!(
            badge.activity,
            "Buttons follow the density, one height per place"
        );
    }

    fn stage_classification_tasks() -> Vec<StaffTaskRow> {
        vec![
            sample_task(
                "W1575",
                "Guest meal preference missing on voucher",
                "",
                "waiting",
            ),
            sample_task(
                "W1577",
                "Hotel room list sorts by check-in date",
                "main",
                "planned",
            ),
            sample_task(
                "W1543",
                "Guide pickup email includes flight code",
                "main",
                "waiting",
            ),
            sample_task(
                "W1452",
                "Invoice batch export skips empty credit lines",
                "PPC3 (pp), after W1429 + W1448",
                "waiting",
            ),
            sample_task(
                "W1453",
                "Booking summary PDF keeps hotel phone number",
                "PPC3 (pp), after W1429 + W1448",
                "waiting",
            ),
            sample_task(
                "W1576",
                "Bug: Package transfer vehicle count resets on save",
                "WERP2134",
                "building",
            ),
            sample_task(
                "W1582",
                "Itinerary preview hides empty day notes",
                "WACT9",
                "waiting",
            ),
            sample_task(
                "W1583",
                "Supplier voucher keeps room category",
                "WIDLE9",
                "waiting",
            ),
        ]
    }

    #[test]
    fn waiting_and_planned_who_notes_classify_as_received_while_building_stays_working() {
        let tasks = stage_classification_tasks();
        let pr_lookup = summarize_prs(Vec::new());
        let playbooks = index_playbooks(Vec::new(), &pr_lookup.pr_to_task);
        let agents = vec![
            sample_agent("aaaa1111", "WACT9", "running"),
            sample_agent("bbbb2222", "WIDLE9", "idle"),
        ];
        let (worker_inputs, live_assigned, data) = join_workers_for_test(
            &agents,
            tasks,
            pr_lookup,
            playbooks,
            PrOwnerLookup::default(),
            WaitingTsvLookup::default(),
        );
        assert!(live_assigned.contains("W1582"));
        assert!(!live_assigned.contains("W1583"));

        let inputs = join_inputs(
            data.tasks,
            &data.prs.by_task,
            &data.playbooks,
            &BTreeMap::new(),
            &live_assigned,
        );
        let snapshot = build_staff_status(&inputs, &worker_inputs, 1_797_494_400);
        let by_title: BTreeMap<&str, &str> = snapshot
            .items
            .iter()
            .map(|item| (item.title.as_str(), item.stage_key))
            .collect();

        for title in [
            "Guest meal preference missing on voucher",
            "Hotel room list sorts by check-in date",
            "Guide pickup email includes flight code",
            "Invoice batch export skips empty credit lines",
            "Booking summary PDF keeps hotel phone number",
            "Supplier voucher keeps room category",
        ] {
            assert_eq!(
                by_title.get(title),
                Some(&"received"),
                "{title}: {by_title:?}"
            );
        }
        assert_eq!(
            by_title.get("Package transfer vehicle count resets on save"),
            Some(&"working")
        );
        assert_eq!(
            by_title.get("Itinerary preview hides empty day notes"),
            Some(&"working")
        );
        assert_eq!(snapshot.summary.received, 6);
        assert_eq!(snapshot.summary.working, 2);
    }

    #[tokio::test]
    async fn live_presence_overlay_enriches_workers_sets_swallow_seq_and_leaks_zero_jargon() {
        let dir = tempfile::tempdir().unwrap();
        let db = dir.path().join("coord.sqlite");
        let db_str = db.to_str().unwrap();
        let now = 1_797_500_000_i64;
        let agent_uuid = "72b1a6d9-70d0-4460-a361-ef6bd98337fe";

        let sync = crate::administer(
            db_str,
            &json!({
                "kind": "sync_workboard",
                "project": "royalsilkholidays/rsh-erp",
                "attempt_at": now * 1_000,
                "completed_at": now * 1_000,
                "tasks": [{"id": "W1501", "title": "Booking email layout", "state": "building", "who": "72b1a6d9 pat-dev2-ts", "touched": "2026-12-17T08:00:00Z"}],
                "prs": []
            })
            .to_string(),
        )
        .await;
        assert!(sync.succeeded(), "{}", sync.json());
        let monitor = json!({
            "at": now,
            "observers": {"workers": [{"host": "pat-dev2-ts", "agents": [{"id": agent_uuid, "status": "idle", "label": "WMAIL1 pat-dev2-ts"}]}]}
        });
        fs::write(format!("{db_str}.monitor.json"), monitor.to_string()).unwrap();

        let store = crate::paseo::LivePresenceStore::new();
        assert!(store.apply_session_frame(
            "srv_pat_dev2",
            "agent_stream",
            &json!({
                "agentId": agent_uuid,
                "event": {"type": "timeline", "item": {"type": "tool_call", "name": "multi_replace_file_content", "status": "running", "arguments": {"path": "/Volumes/secret/src/booking.rs"}}}
            }),
            now
        ));

        let writing_reply: Reply = load_staff_status(db_str, now, Some(&store.snapshot_at(now)))
            .await
            .into();
        assert!(writing_reply.succeeded(), "{}", writing_reply.json());
        let raw_writing = writing_reply.json();
        let doc_writing: Value = serde_json::from_str(raw_writing).unwrap();
        assert_eq!(doc_writing["workers_active"], 1);
        assert_eq!(doc_writing["workers"][0]["state"], "working");
        assert_eq!(doc_writing["workers"][0]["live_phase"], "writing");
        assert_eq!(doc_writing["workers"][0]["live_action"], "Writing code");
        assert!(doc_writing.get("swallow_seq").is_none());
        for forbidden in [
            "multi_replace_file_content",
            "/Volumes/secret",
            "booking.rs",
            "pat-dev2",
            "srv_pat_dev2",
            "WMAIL1",
            agent_uuid,
        ] {
            assert!(
                !raw_writing.contains(forbidden),
                "forbidden token {forbidden:?} leaked into staff status: {raw_writing}"
            );
        }

        assert!(store.apply_session_frame(
            "srv_pat_dev2",
            "agent_stream",
            &json!({ "agentId": agent_uuid, "event": { "type": "turn_completed" } }),
            now + 5
        ));
        let done_reply: Reply =
            load_staff_status(db_str, now + 6, Some(&store.snapshot_at(now + 6)))
                .await
                .into();
        assert!(done_reply.succeeded(), "{}", done_reply.json());
        let doc_done: Value = serde_json::from_str(done_reply.json()).unwrap();
        assert_eq!(doc_done["workers_active"], 0);
        assert_eq!(doc_done["workers"][0]["state"], "completed");
        assert_eq!(doc_done["workers"][0]["live_phase"], "completed");
        assert_eq!(doc_done["workers"][0]["live_action"], "Finished a step");
        assert_eq!(doc_done["swallow_seq"], 1);
    }

    #[test]
    fn staff_coordinator_resolves_precedence_live_presence_and_checkpoint_fallback() {
        let dir = tempfile::tempdir().unwrap();
        let coord_uuid = "81a6317a-0000-4000-8000-000000000001";
        let fallback_uuid = "ebc9cd5f-0a78-466a-9c07-6e7caf200936";
        let coord_source = format!("paseo/srv_7tuFhuo86P5u/{coord_uuid}");
        let fallback_source = format!("paseo/srv_old/{fallback_uuid}");
        let pointer = dir.path().join("coordinator-id");
        fs::write(&pointer, format!("{coord_uuid}\n")).unwrap();
        let pointer_str = pointer.to_str().unwrap().to_owned();

        let now = 1_797_600_000_i64;
        let feeds = vec![
            json!({
                "source": coord_source,
                "observed_at": now - 600,
                "state": "idle",
                "signal": "stale"
            }),
            json!({
                "source": fallback_source,
                "observed_at": now - 10,
                "state": "running",
                "signal": "running"
            }),
        ];

        // 1. Live presence wins over stale idle checkpoint and exposes zero jargon/UUIDs.
        let store = crate::paseo::LivePresenceStore::new();
        assert!(store.apply_session_frame(
            "srv_7tuFhuo86P5u",
            "agent_stream",
            &json!({
                "agentId": coord_uuid,
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "run_command", "status": "running" }
                }
            }),
            now - 1,
        ));
        let snap = store.snapshot_at(now);
        let file_env = |name: &str| match name {
            "COORD_COORDINATOR_SERVER" => Some("srv_7tuFhuo86P5u".to_owned()),
            "COORD_COORDINATOR_FILE" => Some(pointer_str.clone()),
            "COORD_PASEO_AGENT" => Some(fallback_uuid.to_owned()),
            _ => None,
        };
        let working =
            resolve_staff_coordinator(file_env, Some(&fallback_source), &feeds, Some(&snap))
                .expect("working coordinator");
        assert_eq!(working.state, "working");
        assert_eq!(working.live_phase, Some(LiveWorkerPhase::Testing));
        assert_eq!(working.live_action.as_deref(), Some("Running checks"));
        let raw_json = serde_json::to_string(&working).unwrap();
        for forbidden in [coord_uuid, "srv_7tuFhuo86P5u", "run_command", "paseo/"] {
            assert!(
                !raw_json.contains(forbidden),
                "leaked {forbidden}: {raw_json}"
            );
        }

        // 2. Permission request flips coordinator to blocked.
        assert!(store.apply_session_frame(
            "srv_7tuFhuo86P5u",
            "agent_stream",
            &json!({ "agentId": coord_uuid, "event": { "type": "permission_request" } }),
            now,
        ));
        let blocked = resolve_staff_coordinator(
            file_env,
            Some(&fallback_source),
            &feeds,
            Some(&store.snapshot_at(now)),
        )
        .expect("blocked coordinator");
        assert_eq!(blocked.state, "blocked");
        assert_eq!(blocked.live_phase, Some(LiveWorkerPhase::Waiting));
        assert_eq!(blocked.live_action.as_deref(), Some("Waiting for approval"));

        // 3. When absent from live presence, falls back to feed_checkpoints row.
        let empty_snap = crate::paseo::LivePresenceSnapshot::default();
        let idle_fallback =
            resolve_staff_coordinator(file_env, Some(&fallback_source), &feeds, Some(&empty_snap))
                .expect("checkpoint fallback");
        assert_eq!(idle_fallback.state, "idle");
        assert_eq!(idle_fallback.live_phase, None);
        assert_eq!(idle_fallback.live_action, None);

        // 4. COORD_PASEO_AGENT fallback when COORD_COORDINATOR_FILE is unset.
        let agent_env = |name: &str| match name {
            "COORD_PASEO_AGENT" => Some(fallback_uuid.to_owned()),
            _ => None,
        };
        let from_paseo_agent = resolve_staff_coordinator(agent_env, None, &feeds, None)
            .expect("COORD_PASEO_AGENT fallback");
        assert_eq!(from_paseo_agent.state, "working");

        // 5. Rotation / live feed fallback when no env vars are configured.
        let from_live_feed =
            resolve_staff_coordinator(|_| None, None, &feeds, None).expect("live feed fallback");
        assert_eq!(from_live_feed.state, "working");
    }
}
