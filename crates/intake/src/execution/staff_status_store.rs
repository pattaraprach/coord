//! `SQLite` store for the zero-jargon staff status page and curated `staff_copy` cache.
//!
//! Runs bounded, flat set-based SELECT queries (zero N+1 loops) and joins
//! task, pull request, playbook, PR-owner, cached staff copy, and fresh live fleet
//! worker state in memory before delegating projection to
//! [`coord_domain::build_staff_status`].
//!
//! A live worker's topic resolves in this order: its task or playbook run, its PR-owner
//! claim (`pr_owners` table and `pr-owners.tsv`), a known PR number inside its label, a
//! recent `waiting.tsv` claim, and finally an unclaimed playbook run for a generic session label.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use coord_domain::{
    BugHint, LiveStatus, LiveWorkerPhase, PrChecksState, PrPresence, RawStaffTaskInput,
    RawStaffWorkerInput, StaffStatusSnapshot, WorkerAssignment, build_staff_status,
    parse_touched_secs, parse_waiting_tsv, sanitize_staff_cached_title, sanitize_staff_update,
};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::SqliteConnection;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
    paseo::{LivePresenceSnapshot, staff_roster_key},
};

use super::legacy_import::DEFAULT_PROJECT;

const MIN_TRACKER_SCHEMA_VERSION: i64 = 10;
const MIN_PLAYBOOK_SCHEMA_VERSION: i64 = 13;
const MIN_STAFF_COPY_SCHEMA_VERSION: i64 = 15;
const MIN_PR_OWNER_SCHEMA_VERSION: i64 = 18;
const MONITOR_STALE_LIMIT_SECS: i64 = 300;
const MILLIS_CUTOFF: i64 = 10_000_000_000;
const MAX_WAITING_TSV_TAIL_BYTES: u64 = 64 * 1024;
const MAX_WAITING_TSV_TAIL_LINES: usize = 250;
static SNAPSHOT_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(sqlx::FromRow)]
struct StaffTaskRow {
    id: String,
    title: String,
    who: String,
    state: String,
    created: String,
    touched: String,
}

#[derive(sqlx::FromRow)]
struct StaffPrRow {
    n: i64,
    task: String,
    title: String,
    branch: String,
    state: String,
    draft: i64,
    checks: String,
    pushed: String,
    live: String,
}

#[derive(sqlx::FromRow)]
struct StaffPlaybookRow {
    pr_number: Option<i64>,
    task_id: String,
    worker: String,
    current_step: String,
    updated_at: i64,
}

#[derive(sqlx::FromRow)]
struct StaffPrOwnerRow {
    pr: i64,
    owner: String,
    session_id: String,
    updated_at: i64,
    note: String,
}

#[derive(sqlx::FromRow, Serialize)]
struct StaffCopyRow {
    task_id: String,
    source_hash: String,
    staff_title: String,
    staff_update: String,
    updated_at: i64,
}

struct TaskPrSummary {
    pr_presence: PrPresence,
    has_draft_pr: bool,
    pr_checks: PrChecksState,
    live_status: LiveStatus,
    latest_pushed_secs: Option<i64>,
    pr_numbers: Vec<i64>,
    pr_text: Vec<String>,
}

impl Default for TaskPrSummary {
    fn default() -> Self {
        Self {
            pr_presence: PrPresence::None,
            has_draft_pr: false,
            pr_checks: PrChecksState::Other,
            live_status: LiveStatus::NotLive,
            latest_pushed_secs: None,
            pr_numbers: Vec::new(),
            pr_text: Vec::new(),
        }
    }
}

struct PrLookup {
    by_task: BTreeMap<String, TaskPrSummary>,
    pr_to_task: BTreeMap<i64, String>,
    /// Every fetched PR's title, including PRs with no linked task.
    pr_title_by_num: BTreeMap<i64, String>,
}

/// One PR claim read from `pr_owners` or `pr-owners.tsv`, before newest-wins indexing.
struct PrOwnerClaim {
    pr: i64,
    owner_ids: Vec<String>,
    note: String,
    at_secs: i64,
}

#[derive(Clone)]
struct PrOwnerEntry {
    pr: i64,
    note: String,
}

/// Newest PR claim per session prefix and per worker code (both lowercase).
#[derive(Default)]
struct PrOwnerLookup {
    by_session: BTreeMap<String, PrOwnerEntry>,
    by_worker: BTreeMap<String, PrOwnerEntry>,
}

/// Newest task or PR claim extracted from recent `waiting.tsv` rows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WaitingClaim {
    task_id: Option<String>,
    pr: Option<i64>,
}

/// Newest recent `waiting.tsv` claim per 8-char session prefix and per worker code (lowercase).
#[derive(Default)]
struct WaitingTsvLookup {
    by_session: BTreeMap<String, WaitingClaim>,
    by_worker: BTreeMap<String, WaitingClaim>,
}

struct UnmatchedRun {
    worker_key: String,
    task_id: String,
    step: String,
    pr_number: Option<i64>,
}

struct PlaybookLookup {
    by_task: BTreeMap<String, String>,
    by_pr: BTreeMap<i64, String>,
    updated_by_task: BTreeMap<String, i64>,
    updated_by_pr: BTreeMap<i64, i64>,
    worker_task: BTreeMap<String, (String, String)>,
    unmatched_runs: Vec<UnmatchedRun>,
}

struct ObservedAgent {
    raw_id: Option<String>,
    roster_key: Option<u64>,
    id_prefix: Option<String>,
    /// Trimmed label with its case kept: `R3028` and `VPP6` mark checkers, `W…` implementers.
    label: Option<String>,
    label_key: Option<String>,
    label_tokens: Vec<String>,
    status: String,
}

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
        return serialize_snapshot(&snapshot);
    }

    let mut conn = db::open_reader(db_path).await?;
    let version = db::version(&mut conn).await?;
    if version < MIN_TRACKER_SCHEMA_VERSION {
        let mut snapshot = build_staff_status(&[], &[], now_secs);
        apply_snapshot_swallow_seq(&mut snapshot, presence);
        return serialize_snapshot(&snapshot);
    }

    let tasks = fetch_tasks(&mut conn).await?;
    let prs = fetch_prs(&mut conn).await?;
    let playbooks = if version >= MIN_PLAYBOOK_SCHEMA_VERSION {
        fetch_playbooks(&mut conn).await?
    } else {
        Vec::new()
    };
    let copies = if version >= MIN_STAFF_COPY_SCHEMA_VERSION {
        fetch_staff_copy(&mut conn).await?
    } else {
        Vec::new()
    };

    let mut owner_claims = if version >= MIN_PR_OWNER_SCHEMA_VERSION {
        fetch_pr_owner_claims(&mut conn).await?
    } else {
        Vec::new()
    };
    owner_claims.extend(load_pr_owner_tsv_claims().await);

    let pr_lookup = summarize_prs(prs);
    let playbook_lookup = index_playbooks(playbooks, &pr_lookup.pr_to_task);
    let owner_lookup = index_pr_owners(owner_claims);
    let waiting_lookup = load_waiting_tsv_lookup().await;
    let copy_map = index_staff_copy(copies);
    let mut live_agents = load_fresh_live_agents(db_path, now_secs).await;
    let live_phases = overlay_live_presence(&mut live_agents, presence);
    let (mut worker_inputs, live_assigned_tasks) = join_workers(
        &live_agents,
        &tasks,
        &pr_lookup,
        &playbook_lookup,
        &owner_lookup,
        &waiting_lookup,
        &copy_map,
    );
    for (worker, phase) in worker_inputs.iter_mut().zip(live_phases) {
        worker.live_phase = phase;
    }
    let inputs = join_inputs(
        tasks,
        &pr_lookup.by_task,
        &playbook_lookup,
        &copy_map,
        &live_assigned_tasks,
    );
    let mut snapshot = build_staff_status(&inputs, &worker_inputs, now_secs);
    apply_snapshot_swallow_seq(&mut snapshot, presence);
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

fn overlay_live_presence(
    agents: &mut [ObservedAgent],
    presence: Option<&LivePresenceSnapshot>,
) -> Vec<Option<LiveWorkerPhase>> {
    agents
        .iter_mut()
        .map(|agent| {
            let live = presence.and_then(|snap| {
                snap.lookup(
                    agent.raw_id.as_deref(),
                    agent.roster_key,
                    agent.id_prefix.as_deref(),
                )
            })?;
            if let Some(phase) = live.live_phase {
                if phase.is_working() {
                    "running".clone_into(&mut agent.status);
                } else {
                    agent.status.clone_from(&live.status);
                }
                return Some(phase);
            }
            agent.status.clone_from(&live.status);
            None
        })
        .collect()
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

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let write_res = upsert_staff_copy(
        &mut conn,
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
                "project": DEFAULT_PROJECT,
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
    task_id: &str,
    staff_title: &str,
    staff_update: &str,
    now_secs: i64,
) -> Result<String, AppError> {
    let raw_title: Option<String> =
        sqlx::query_scalar("SELECT title FROM tracker_tasks WHERE project = ? AND id = ?")
            .bind(DEFAULT_PROJECT)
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
    .bind(DEFAULT_PROJECT)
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
    let rows = fetch_staff_copy(&mut conn).await?;
    CommandReply::ok(&json!({ "items": rows }))
}

async fn fetch_tasks(conn: &mut SqliteConnection) -> Result<Vec<StaffTaskRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffTaskRow>(
        "SELECT id, title, who, state, created, touched \
         FROM tracker_tasks \
         WHERE project = 'royalsilkholidays/rsh-erp' \
           AND state NOT IN ('dropped', 'parked') \
         ORDER BY touched DESC \
         LIMIT 200",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn fetch_prs(conn: &mut SqliteConnection) -> Result<Vec<StaffPrRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffPrRow>(
        "SELECT n, task, title, branch, state, draft, checks, pushed, live \
         FROM tracker_prs \
         WHERE project = 'royalsilkholidays/rsh-erp' \
         ORDER BY n DESC \
         LIMIT 500",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn fetch_playbooks(conn: &mut SqliteConnection) -> Result<Vec<StaffPlaybookRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffPlaybookRow>(
        "SELECT pr_number, task_id, worker, current_step, updated_at \
         FROM playbook_runs \
         WHERE status IN ('running', 'waiting')",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn fetch_pr_owner_claims(conn: &mut SqliteConnection) -> Result<Vec<PrOwnerClaim>, AppError> {
    let rows = sqlx::query_as::<_, StaffPrOwnerRow>(
        "SELECT pr, owner, session_id, updated_at, note \
         FROM pr_owners \
         ORDER BY updated_at DESC, pr DESC \
         LIMIT 1000",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows
        .into_iter()
        .map(|row| PrOwnerClaim {
            pr: row.pr,
            owner_ids: vec![row.owner, row.session_id],
            note: row.note,
            at_secs: normalize_unix_secs(row.updated_at).unwrap_or(0),
        })
        .collect())
}

/// `COORD_PR_OWNERS_TSV`, else `~/coord/pr-owners.tsv`, the same file the workflow reader uses.
fn pr_owners_tsv_path() -> Option<PathBuf> {
    let non_empty = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|val| val.trim().to_owned())
            .filter(|val| !val.is_empty())
    };
    non_empty("COORD_PR_OWNERS_TSV")
        .map(PathBuf::from)
        .or_else(|| non_empty("HOME").map(|home| Path::new(&home).join("coord/pr-owners.tsv")))
}

async fn load_pr_owner_tsv_claims() -> Vec<PrOwnerClaim> {
    let Some(path) = pr_owners_tsv_path() else {
        return Vec::new();
    };
    match tokio::fs::read_to_string(&path).await {
        Ok(raw) => parse_pr_owners_tsv(&raw),
        Err(err) => {
            if err.kind() == io::ErrorKind::PermissionDenied {
                let _ = writeln!(
                    io::stderr().lock(),
                    "coord-intake: permission denied reading PR owners {}: {err}",
                    path.display()
                );
            }
            Vec::new()
        }
    }
}

/// Parse `pr<TAB>session_id_or_LINE<TAB>note<TAB>ts` rows. The file is append-only, so a
/// later row never counts as older than an earlier one, even when its timestamp is missing.
fn parse_pr_owners_tsv(raw: &str) -> Vec<PrOwnerClaim> {
    let mut last_at = 0_i64;
    let mut claims = Vec::new();
    for line in raw.lines() {
        let line = line.trim_end_matches('\r');
        if line.trim().is_empty() || line.trim_start().starts_with('#') {
            continue;
        }
        let mut cols = line.split('\t');
        let Some(pr) = cols
            .next()
            .and_then(|raw_pr| raw_pr.trim().trim_start_matches('#').parse::<i64>().ok())
            .filter(|pr| *pr > 0)
        else {
            continue;
        };
        let owner = cols.next().map_or("", str::trim);
        let note = cols.next().map_or("", str::trim);
        let at_secs = cols
            .next()
            .and_then(parse_touched_secs)
            .unwrap_or(last_at)
            .max(last_at);
        last_at = at_secs;
        claims.push(PrOwnerClaim {
            pr,
            owner_ids: vec![owner.to_owned()],
            note: note.to_owned(),
            at_secs,
        });
    }
    claims
}

/// Index claims oldest first so the newest claim per session and per worker code wins.
fn index_pr_owners(mut claims: Vec<PrOwnerClaim>) -> PrOwnerLookup {
    claims.sort_by_key(|claim| claim.at_secs);
    let mut lookup = PrOwnerLookup::default();
    for claim in claims {
        let entry = PrOwnerEntry {
            pr: claim.pr,
            note: claim.note,
        };
        for owner_id in &claim.owner_ids {
            if let Some(prefix) = owner_session_prefix(owner_id) {
                lookup.by_session.insert(prefix, entry.clone());
            } else if is_worker_code(owner_id.trim()) {
                lookup
                    .by_worker
                    .insert(owner_id.trim().to_ascii_lowercase(), entry.clone());
            }
        }
        if let Some(code) = note_worker_code(&entry.note) {
            lookup.by_worker.insert(code.to_ascii_lowercase(), entry);
        }
    }
    lookup
}

impl PrOwnerLookup {
    fn claim_for(&self, agent: &ObservedAgent) -> Option<&PrOwnerEntry> {
        if let Some(entry) = agent
            .id_prefix
            .as_ref()
            .and_then(|prefix| self.by_session.get(prefix))
        {
            return Some(entry);
        }
        agent
            .label_key
            .iter()
            .chain(agent.label_tokens.iter())
            .find_map(|key| self.by_worker.get(key).or_else(|| self.by_session.get(key)))
    }
}

/// First eight characters of a Paseo session id; `LINE`, `HOLD` and worker codes yield `None`.
fn owner_session_prefix(owner_id: &str) -> Option<String> {
    let head = owner_id.trim().get(..8)?;
    head.bytes()
        .all(|b| b.is_ascii_hexdigit())
        .then(|| head.to_ascii_lowercase())
}

/// A worker code such as `WMF6b`, `R3026p0` or `WTRLANG1`: starts with a letter, holds a digit.
fn is_worker_code(token: &str) -> bool {
    (3..=16).contains(&token.len())
        && token.bytes().all(|b| b.is_ascii_alphanumeric())
        && token
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_alphabetic())
        && token.bytes().any(|b| b.is_ascii_digit())
        && !is_hex_id(token)
}

fn is_hex_id(token: &str) -> bool {
    token.len() >= 8 && token.bytes().all(|b| b.is_ascii_hexdigit())
}

/// The claimant's worker code: the note's first word, as the workflow reader reads it.
fn note_worker_code(note: &str) -> Option<&str> {
    let head = note
        .split_whitespace()
        .next()?
        .trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
    is_worker_code(head).then_some(head)
}

/// `COORD_WAITING_TSV`, else `~/coord/waiting.tsv`.
fn waiting_tsv_path() -> Option<PathBuf> {
    let non_empty = |name: &str| {
        std::env::var(name)
            .ok()
            .map(|val| val.trim().to_owned())
            .filter(|val| !val.is_empty())
    };
    non_empty("COORD_WAITING_TSV")
        .map(PathBuf::from)
        .or_else(|| non_empty("HOME").map(|home| Path::new(&home).join("coord/waiting.tsv")))
}

async fn load_waiting_tsv_lookup() -> WaitingTsvLookup {
    let Some(path) = waiting_tsv_path() else {
        return WaitingTsvLookup::default();
    };
    let read_path = path.clone();
    match tokio::task::spawn_blocking(move || read_tail_lines(&read_path)).await {
        Ok(Ok(tail)) => parse_waiting_tsv_claims(&tail),
        Ok(Err(err)) => {
            if err.kind() == io::ErrorKind::PermissionDenied {
                let _ = writeln!(
                    io::stderr().lock(),
                    "coord-intake: permission denied reading waiting.tsv {}: {err}",
                    path.display()
                );
            }
            WaitingTsvLookup::default()
        }
        Err(_) => WaitingTsvLookup::default(),
    }
}

/// Read at most the tail [`MAX_WAITING_TSV_TAIL_BYTES`] and last [`MAX_WAITING_TSV_TAIL_LINES`]
/// lines from `path` without loading the entire file.
fn read_tail_lines(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let len = file.metadata()?.len();
    let trimmed_head = len > MAX_WAITING_TSV_TAIL_BYTES;
    if trimmed_head {
        file.seek(SeekFrom::Start(len - MAX_WAITING_TSV_TAIL_BYTES))?;
    }
    let mut buf = Vec::new();
    file.take(MAX_WAITING_TSV_TAIL_BYTES)
        .read_to_end(&mut buf)?;
    let text = String::from_utf8_lossy(&buf);
    let body = if trimmed_head {
        text.split_once('\n').map_or("", |(_, rest)| rest)
    } else {
        text.as_ref()
    };
    let lines: Vec<&str> = body.lines().collect();
    let keep_from = lines.len().saturating_sub(MAX_WAITING_TSV_TAIL_LINES);
    Ok(lines[keep_from..].join("\n"))
}

/// Extract recent worker-code and 8-char session claims from `waiting.tsv` rows.
///
/// Rows are processed in chronological order so the newest claim per worker wins. Multi-item
/// `PASS` summary broadcasts are ignored so unrelated workers and tasks never cross-link.
fn parse_waiting_tsv_claims(raw: &str) -> WaitingTsvLookup {
    let mut lookup = WaitingTsvLookup::default();
    for row in parse_waiting_tsv(raw) {
        if row.status.eq_ignore_ascii_case("PASS") {
            continue;
        }
        let task_id = extract_task_ids_in_text(&row.text).into_iter().next();
        let pr = extract_pr_number_in_text(&row.text);
        if task_id.is_none() && pr.is_none() {
            continue;
        }
        let claim = WaitingClaim { task_id, pr };

        let sender = row.sender.trim();
        let mut matched_actor = false;
        let mut text_workers_count: Option<usize> = None;
        if let Some(prefix) = owner_session_prefix(sender) {
            lookup.by_session.insert(prefix, claim.clone());
            matched_actor = true;
        } else if is_worker_code(sender) {
            lookup
                .by_worker
                .insert(sender.to_ascii_lowercase(), claim.clone());
            matched_actor = true;
        } else if is_coordinator_actor(sender) {
            for recipient in &row.recipients {
                let recipient = recipient.trim();
                if let Some(prefix) = owner_session_prefix(recipient) {
                    lookup.by_session.insert(prefix, claim.clone());
                    matched_actor = true;
                } else if is_worker_code(recipient) {
                    lookup
                        .by_worker
                        .insert(recipient.to_ascii_lowercase(), claim.clone());
                    matched_actor = true;
                }
            }
            if !matched_actor {
                let text_workers = extract_text_worker_codes(&row.text);
                text_workers_count = Some(text_workers.len());
                if text_workers.len() == 1 {
                    lookup
                        .by_worker
                        .insert(text_workers[0].to_ascii_lowercase(), claim.clone());
                    matched_actor = true;
                }
            }
        }

        if matched_actor || is_coordinator_actor(sender) {
            let count =
                text_workers_count.unwrap_or_else(|| extract_text_worker_codes(&row.text).len());
            if matched_actor || count <= 1 {
                for prefix in extract_text_session_prefixes(&row.text) {
                    lookup.by_session.insert(prefix, claim.clone());
                }
            }
        }
    }
    lookup
}

impl WaitingTsvLookup {
    fn claim_for(&self, agent: &ObservedAgent) -> Option<&WaitingClaim> {
        if let Some(claim) = agent
            .id_prefix
            .as_ref()
            .and_then(|prefix| self.by_session.get(prefix))
        {
            return Some(claim);
        }
        agent
            .label_key
            .iter()
            .chain(agent.label_tokens.iter())
            .find_map(|key| self.by_worker.get(key).or_else(|| self.by_session.get(key)))
    }
}

fn is_coordinator_actor(token: &str) -> bool {
    matches!(
        token.to_ascii_lowercase().as_str(),
        "main" | "pp" | "coord" | "owner" | "monitor"
    )
}

/// True for a tracker task ID such as `W1553` or `W1269` (uppercase `W` + 2..=6 digits only).
fn is_task_id(token: &str) -> bool {
    let Some(digits) = token.strip_prefix('W') else {
        return false;
    };
    (2..=6).contains(&digits.len()) && digits.bytes().all(|b| b.is_ascii_digit())
}

/// Extract distinct `W####` task IDs mentioned in text, preserving order of appearance.
fn extract_task_ids_in_text(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for raw_token in text.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        if is_task_id(raw_token) && !ids.iter().any(|existing| existing == raw_token) {
            ids.push(raw_token.to_owned());
        }
    }
    ids
}

/// Extract the first `#NNNN` pull request number mentioned in text.
fn extract_pr_number_in_text(text: &str) -> Option<i64> {
    let bytes = text.as_bytes();
    let mut idx = 0_usize;
    while idx < bytes.len() {
        if bytes[idx] == b'#' {
            let preceded_by_alnum = idx > 0 && bytes[idx - 1].is_ascii_alphanumeric();
            if !preceded_by_alnum {
                let start = idx + 1;
                let mut end = start;
                while end < bytes.len() && bytes[end].is_ascii_digit() {
                    end += 1;
                }
                let digit_len = end - start;
                let followed_by_alpha = end < bytes.len() && bytes[end].is_ascii_alphabetic();
                if (2..=6).contains(&digit_len)
                    && !followed_by_alpha
                    && let Ok(num) = text[start..end].parse::<i64>()
                    && num > 0
                {
                    return Some(num);
                }
            }
        }
        idx += 1;
    }
    None
}

/// Extract distinct non-task worker codes (such as `WITFX1`, `WMAN9`, `R3028`) from ledger text.
fn extract_text_worker_codes(text: &str) -> Vec<String> {
    let mut codes = Vec::new();
    for token in text.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        if is_worker_code(token)
            && !is_task_id(token)
            && !codes
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(token))
        {
            codes.push(token.to_owned());
        }
    }
    codes
}

/// Extract 8-char hex session prefixes from ledger text (standalone 8-hex or UUID prefixes).
fn extract_text_session_prefixes(text: &str) -> Vec<String> {
    let mut prefixes = Vec::new();
    for token in text.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-')) {
        let trimmed = token.trim_matches('-');
        let Some(prefix) = owner_session_prefix(trimmed) else {
            continue;
        };
        let valid_len = trimmed.len() == 8 || (trimmed.len() > 8 && trimmed.as_bytes()[8] == b'-');
        if valid_len && !prefixes.iter().any(|existing| existing == &prefix) {
            prefixes.push(prefix);
        }
    }
    prefixes
}

async fn fetch_staff_copy(conn: &mut SqliteConnection) -> Result<Vec<StaffCopyRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffCopyRow>(
        "SELECT task_id, source_hash, staff_title, staff_update, updated_at \
         FROM staff_copy \
         WHERE project = 'royalsilkholidays/rsh-erp' \
         ORDER BY updated_at DESC, task_id ASC",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

fn summarize_prs(rows: Vec<StaffPrRow>) -> PrLookup {
    let mut by_task: BTreeMap<String, TaskPrSummary> = BTreeMap::new();
    let mut pr_to_task: BTreeMap<i64, String> = BTreeMap::new();
    let mut pr_title_by_num: BTreeMap<i64, String> = BTreeMap::new();
    for row in rows {
        let title = row.title.trim();
        if !title.is_empty() {
            pr_title_by_num
                .entry(row.n)
                .or_insert_with(|| title.to_owned());
        }
        let task_id = row.task.trim();
        if task_id.is_empty() {
            continue;
        }
        pr_to_task
            .entry(row.n)
            .or_insert_with(|| task_id.to_owned());
        let entry = by_task.entry(task_id.to_owned()).or_default();
        entry.pr_numbers.push(row.n);
        entry.pr_text.extend(
            [row.title, row.branch]
                .into_iter()
                .filter(|text| !text.trim().is_empty()),
        );
        if let Some(pushed_secs) = parse_touched_secs(&row.pushed) {
            entry.latest_pushed_secs = Some(
                entry
                    .latest_pushed_secs
                    .map_or(pushed_secs, |prev| prev.max(pushed_secs)),
            );
        }
        if row.state.trim().eq_ignore_ascii_case("open") {
            if row.draft != 0 {
                entry.has_draft_pr = true;
            } else {
                entry.pr_presence = PrPresence::Open;
                if is_passing_check(row.checks.trim()) {
                    entry.pr_checks = PrChecksState::Passing;
                }
            }
        }
        if !row.live.trim().is_empty() {
            entry.live_status = LiveStatus::Live;
        }
    }
    PrLookup {
        by_task,
        pr_to_task,
        pr_title_by_num,
    }
}

fn is_passing_check(raw: &str) -> bool {
    raw.eq_ignore_ascii_case("success")
        || raw.eq_ignore_ascii_case("passing")
        || raw.eq_ignore_ascii_case("passed")
}

fn index_playbooks(
    rows: Vec<StaffPlaybookRow>,
    pr_to_task: &BTreeMap<i64, String>,
) -> PlaybookLookup {
    let mut by_task = BTreeMap::new();
    let mut by_pr = BTreeMap::new();
    let mut updated_by_task = BTreeMap::new();
    let mut updated_by_pr = BTreeMap::new();
    let mut worker_task = BTreeMap::new();
    let mut unmatched_runs = Vec::new();
    for row in rows {
        let step = row.current_step.trim();
        let resolved_task = if row.task_id.trim().is_empty() {
            row.pr_number
                .and_then(|n| pr_to_task.get(&n))
                .map_or("", String::as_str)
        } else {
            row.task_id.trim()
        };
        let worker = row.worker.trim();
        let updated_secs = normalize_unix_secs(row.updated_at);
        if !resolved_task.is_empty() {
            if !step.is_empty() {
                by_task
                    .entry(resolved_task.to_owned())
                    .or_insert_with(|| step.to_owned());
            }
            if let Some(ts) = updated_secs {
                updated_by_task
                    .entry(resolved_task.to_owned())
                    .and_modify(|prev: &mut i64| *prev = (*prev).max(ts))
                    .or_insert(ts);
            }
        }
        if let Some(pr_number) = row.pr_number {
            if !step.is_empty() {
                by_pr.entry(pr_number).or_insert_with(|| step.to_owned());
            }
            if let Some(ts) = updated_secs {
                updated_by_pr
                    .entry(pr_number)
                    .and_modify(|prev: &mut i64| *prev = (*prev).max(ts))
                    .or_insert(ts);
            }
        }
        if !worker.is_empty() && !resolved_task.is_empty() {
            for key in collect_worker_index_keys(worker) {
                worker_task
                    .entry(key)
                    .or_insert_with(|| (resolved_task.to_owned(), step.to_owned()));
            }
        }
        if !worker.is_empty() {
            unmatched_runs.push(UnmatchedRun {
                worker_key: worker.to_ascii_lowercase(),
                task_id: resolved_task.to_owned(),
                step: step.to_owned(),
                pr_number: row.pr_number,
            });
        }
    }
    PlaybookLookup {
        by_task,
        by_pr,
        updated_by_task,
        updated_by_pr,
        worker_task,
        unmatched_runs,
    }
}

fn normalize_unix_secs(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    Some(if raw >= MILLIS_CUTOFF {
        raw / 1_000
    } else {
        raw
    })
}

fn index_staff_copy(rows: Vec<StaffCopyRow>) -> BTreeMap<String, StaffCopyRow> {
    rows.into_iter()
        .map(|row| (row.task_id.clone(), row))
        .collect()
}

fn matching_copy<'a>(
    task: &StaffTaskRow,
    copy_map: &'a BTreeMap<String, StaffCopyRow>,
) -> Option<&'a StaffCopyRow> {
    let copy = copy_map.get(&task.id)?;
    if copy.source_hash.is_empty() || copy.source_hash == task_title_hash(&task.title) {
        Some(copy)
    } else {
        None
    }
}

fn task_title_hash(raw_title: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_title.as_bytes());
    hex::encode(hasher.finalize())
}

async fn load_fresh_live_agents(db_path: &str, now_secs: i64) -> Vec<ObservedAgent> {
    let primary = format!("{db_path}.monitor.json");
    let sibling = format!("{db_path}.rust-monitor.json");
    let mut dedup: BTreeMap<String, ObservedAgent> = BTreeMap::new();
    for path in [primary, sibling] {
        let raw = match tokio::fs::read_to_string(&path).await {
            Ok(raw) => raw,
            Err(err) => {
                if err.kind() == io::ErrorKind::PermissionDenied {
                    let _ = writeln!(
                        io::stderr().lock(),
                        "coord-intake: permission denied reading monitor snapshot {path}: {err}"
                    );
                }
                continue;
            }
        };
        let Ok(doc) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        if !is_fresh_monitor_doc(&doc, now_secs) {
            continue;
        }
        collect_agents_from_doc(&doc, &mut dedup);
    }
    let mut prefixes = BTreeMap::<String, usize>::new();
    for prefix in dedup.values().filter_map(|agent| agent.id_prefix.as_ref()) {
        *prefixes.entry(prefix.clone()).or_default() += 1;
    }
    for agent in dedup.values_mut() {
        if agent
            .id_prefix
            .as_ref()
            .is_some_and(|prefix| prefixes[prefix] > 1)
        {
            agent.id_prefix = None;
        }
    }
    dedup.into_values().collect()
}

fn is_fresh_monitor_doc(doc: &Value, now_secs: i64) -> bool {
    let Some(raw_at) = doc.get("at").and_then(Value::as_i64) else {
        return false;
    };
    let at_secs = if raw_at >= MILLIS_CUTOFF {
        raw_at / 1_000
    } else {
        raw_at
    };
    at_secs > 0 && now_secs.saturating_sub(at_secs) <= MONITOR_STALE_LIMIT_SECS
}

fn collect_agents_from_doc(doc: &Value, dedup: &mut BTreeMap<String, ObservedAgent>) {
    let Some(workers) = doc
        .get("observers")
        .and_then(|o| o.get("workers"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for host_entry in workers {
        let Some(agents) = host_entry.get("agents").and_then(Value::as_array) else {
            continue;
        };
        for agent in agents {
            let status = agent
                .get("status")
                .and_then(Value::as_str)
                .map_or("", str::trim);
            if status.is_empty() || status.eq_ignore_ascii_case("closed") {
                continue;
            }
            let session = agent
                .get("id")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_ascii_lowercase);
            let id_prefix = session.as_ref().map(|id| id.chars().take(8).collect());
            let roster_key = session.as_deref().and_then(staff_roster_key);
            let raw_label = agent
                .get("label")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty());
            let label_key = raw_label.map(str::to_ascii_lowercase);
            let label_tokens = raw_label.map_or_else(Vec::new, extract_worker_tokens);
            let raw_id = session.clone();
            let Some(dedup_key) = session.or_else(|| label_key.clone()) else {
                continue;
            };
            let candidate = ObservedAgent {
                raw_id,
                roster_key,
                id_prefix,
                label: raw_label.map(str::to_owned),
                label_key,
                label_tokens,
                status: status.to_ascii_lowercase(),
            };
            match dedup.get(&dedup_key) {
                Some(existing) if is_working_agent_status(&existing.status) => {}
                _ => {
                    dedup.insert(dedup_key, candidate);
                }
            }
        }
    }
}

fn is_working_agent_status(status: &str) -> bool {
    matches!(status, "running" | "initializing" | "working" | "active")
}

/// What a live worker is on: a tracked task (with optional linked PR fallback title),
/// or a PR that has no matching task in view.
enum WorkerTopic<'a> {
    Task {
        task: &'a StaffTaskRow,
        step: String,
        fallback_pr_title: Option<&'a str>,
    },
    Pr {
        title: &'a str,
        step: String,
    },
}

impl WorkerTopic<'_> {
    fn with_step(mut self, run_step: &str) -> Self {
        if !run_step.is_empty() {
            match &mut self {
                Self::Task { step, .. } | Self::Pr { step, .. } => run_step.clone_into(step),
            }
        }
        self
    }
}

/// The worker's own duty, read from its label or its PR-owner note.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AgentDuty {
    Checker,
    Implementer,
    Unknown,
}

struct TopicIndex<'a> {
    tasks_by_id: BTreeMap<&'a str, &'a StaffTaskRow>,
    tasks_by_worker: BTreeMap<String, &'a StaffTaskRow>,
    prs: &'a PrLookup,
    playbooks: &'a PlaybookLookup,
    owners: &'a PrOwnerLookup,
    waiting: &'a WaitingTsvLookup,
}

impl<'a> TopicIndex<'a> {
    /// The PR's task when it is in view (with the PR title as fallback), else the PR's own title.
    ///
    /// When the PR title explicitly names a different `W####` task than the stale `SQLite` link,
    /// prefer that named task or the PR's own title so a stale task attachment cannot override it.
    fn pr_topic(&self, pr: i64) -> Option<WorkerTopic<'a>> {
        let step = self.playbooks.by_pr.get(&pr).cloned().unwrap_or_default();
        let pr_title = self.prs.pr_title_by_num.get(&pr).map(String::as_str);
        if let Some(task) = self
            .prs
            .pr_to_task
            .get(&pr)
            .and_then(|task_id| self.tasks_by_id.get(task_id.as_str()).copied())
        {
            if let Some(title) = pr_title {
                let named_tasks = extract_task_ids_in_text(title);
                if !named_tasks.is_empty()
                    && !named_tasks
                        .iter()
                        .any(|id| id.eq_ignore_ascii_case(&task.id))
                {
                    if let Some(named_task) = named_tasks
                        .iter()
                        .find_map(|id| self.tasks_by_id.get(id.as_str()).copied())
                    {
                        return Some(WorkerTopic::Task {
                            task: named_task,
                            step,
                            fallback_pr_title: Some(title),
                        });
                    }
                    return Some(WorkerTopic::Pr { title, step });
                }
            }
            return Some(WorkerTopic::Task {
                task,
                step,
                fallback_pr_title: pr_title,
            });
        }
        pr_title.map(|title| WorkerTopic::Pr { title, step })
    }

    fn waiting_topic(&self, claim: &WaitingClaim) -> Option<WorkerTopic<'a>> {
        if let Some(task_id) = claim.task_id.as_deref()
            && let Some(task) = self.tasks_by_id.get(task_id).copied()
        {
            let fallback_pr_title = claim
                .pr
                .and_then(|pr| self.prs.pr_title_by_num.get(&pr).map(String::as_str));
            return Some(WorkerTopic::Task {
                task,
                step: String::new(),
                fallback_pr_title,
            });
        }
        claim.pr.and_then(|pr| self.pr_topic(pr))
    }

    fn resolve(
        &self,
        agent: &ObservedAgent,
        claim: Option<&PrOwnerEntry>,
    ) -> Option<WorkerTopic<'a>> {
        resolve_agent_task(
            agent,
            &self.tasks_by_worker,
            &self.tasks_by_id,
            self.playbooks,
        )
        .map(|(task, step)| WorkerTopic::Task {
            task,
            step,
            fallback_pr_title: None,
        })
        .or_else(|| claim.and_then(|entry| self.pr_topic(entry.pr)))
        .or_else(|| {
            agent
                .label
                .as_deref()
                .and_then(|label| embedded_label_pr(label, &self.prs.pr_title_by_num))
                .and_then(|pr| self.pr_topic(pr))
        })
        .or_else(|| {
            self.waiting
                .claim_for(agent)
                .and_then(|entry| self.waiting_topic(entry))
        })
    }
}

fn join_workers(
    agents: &[ObservedAgent],
    tasks: &[StaffTaskRow],
    prs: &PrLookup,
    playbooks: &PlaybookLookup,
    owners: &PrOwnerLookup,
    waiting: &WaitingTsvLookup,
    copy_map: &BTreeMap<String, StaffCopyRow>,
) -> (Vec<RawStaffWorkerInput>, BTreeSet<String>) {
    let index = TopicIndex {
        tasks_by_id: tasks.iter().map(|task| (task.id.as_str(), task)).collect(),
        tasks_by_worker: index_tasks_by_worker(tasks),
        prs,
        playbooks,
        owners,
        waiting,
    };
    let mut live_assigned_tasks = BTreeSet::new();
    let mut worker_inputs = Vec::with_capacity(agents.len());

    let mut used_playbook_workers = BTreeSet::new();
    for agent in agents {
        let claim = owners.claim_for(agent);
        let duty = agent_duty(agent, claim);
        let mut topic = index.resolve(agent, claim);
        if topic.is_none()
            && is_working_agent_status(&agent.status)
            && agent.label_key.as_deref() == Some("rsh")
        {
            topic = claim_next_playbook_task(&index, &mut used_playbook_workers);
        }
        let state = match (&topic, agent.status.as_str()) {
            (Some(WorkerTopic::Task { task, .. }), "idle" | "waiting") => match task.state.as_str()
            {
                "waiting-owner" | "blocked" => "blocked",
                "live" | "done" | "completed" => "completed",
                _ => &agent.status,
            },
            _ => &agent.status,
        };
        let (task_title, fallback_title, task_stage_hint, task_bug_hint) = match topic {
            Some(WorkerTopic::Task {
                task,
                step: step_override,
                fallback_pr_title,
            }) => {
                if is_working_agent_status(&agent.status) {
                    live_assigned_tasks.insert(task.id.clone());
                }
                let title = matching_copy(task, copy_map)
                    .map_or_else(|| task.title.clone(), |copy| copy.staff_title.clone());
                let pr_summary = prs.by_task.get(&task.id);
                let step = if step_override.is_empty() {
                    resolve_playbook_step(&task.id, pr_summary, playbooks)
                } else {
                    step_override
                };
                let pr_presence = pr_summary.map_or(PrPresence::None, |pr| pr.pr_presence);
                let fallback = fallback_pr_title
                    .or_else(|| {
                        pr_summary
                            .into_iter()
                            .flat_map(|pr| pr.pr_numbers.iter())
                            .find_map(|n| prs.pr_title_by_num.get(n).map(String::as_str))
                    })
                    .map(str::to_owned);
                let pr_titles = fallback_pr_title.into_iter().chain(
                    pr_summary
                        .into_iter()
                        .flat_map(|pr| pr.pr_numbers.iter())
                        .filter_map(|n| prs.pr_title_by_num.get(n))
                        .map(String::as_str),
                );
                let bug_hint =
                    worker_bug_hint(duty, std::iter::once(task.title.as_str()).chain(pr_titles));
                (
                    Some(title),
                    fallback,
                    worker_stage_hint(duty, step, pr_presence, &task.state),
                    bug_hint,
                )
            }
            Some(WorkerTopic::Pr { title, step }) => (
                Some(title.to_owned()),
                None,
                worker_stage_hint(duty, step, PrPresence::None, "building"),
                worker_bug_hint(duty, std::iter::once(title)),
            ),
            None => (
                None,
                None,
                worker_stage_hint(duty, String::new(), PrPresence::None, ""),
                BugHint::Normal,
            ),
        };

        worker_inputs.push(RawStaffWorkerInput {
            roster_key: agent.roster_key,
            state: state.to_owned(),
            task_title,
            fallback_title,
            task_bug_hint,
            task_stage_hint,
            live_phase: None,
        });
    }

    (worker_inputs, live_assigned_tasks)
}

/// A checker always reads as reviewing. Otherwise its playbook step decides; an
/// implementer with no step is still building, even after its PR opens.
fn worker_stage_hint(
    duty: AgentDuty,
    step: String,
    pr_presence: PrPresence,
    task_state: &str,
) -> String {
    match duty {
        AgentDuty::Checker => "review".to_owned(),
        _ if !step.is_empty() => step,
        AgentDuty::Implementer => "building".to_owned(),
        AgentDuty::Unknown if pr_presence == PrPresence::Open => "checking".to_owned(),
        AgentDuty::Unknown => task_state.to_owned(),
    }
}

/// Mark a non-checker's work as a bug fix when its task or PR title names a defect.
fn worker_bug_hint<'t>(duty: AgentDuty, titles: impl IntoIterator<Item = &'t str>) -> BugHint {
    if duty != AgentDuty::Checker && titles.into_iter().any(title_signals_bug) {
        BugHint::Bug
    } else {
        BugHint::Normal
    }
}

const BUG_TITLE_WORDS: &[&str] = &[
    "bug",
    "bugs",
    "bugfix",
    "hotfix",
    "fix",
    "fixes",
    "fixed",
    "broken",
    "regression",
    "missing",
    "wrong",
    "stale",
    "fails",
    "failing",
    "failed",
    "error",
    "errors",
    "crash",
    "crashes",
    "cannot",
    "unable",
    "stuck",
    "incorrect",
    "mismatch",
    "duplicate",
    "duplicates",
];

fn title_signals_bug(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    if lower.contains("too many")
        || lower.contains("re-read")
        || lower.contains("reread")
        || lower.contains("tests red")
        || lower.contains("main red")
    {
        return true;
    }
    title
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|word| {
            BUG_TITLE_WORDS
                .iter()
                .any(|bug| word.eq_ignore_ascii_case(bug))
        })
}

fn agent_duty(agent: &ObservedAgent, claim: Option<&PrOwnerEntry>) -> AgentDuty {
    let label_duty = agent
        .label
        .as_deref()
        .and_then(|label| {
            label
                .split(|ch: char| !ch.is_ascii_alphanumeric())
                .find(|s| !s.is_empty())
        })
        .map_or(AgentDuty::Unknown, code_duty);
    if label_duty != AgentDuty::Unknown {
        return label_duty;
    }
    claim.map_or(AgentDuty::Unknown, |entry| note_duty(&entry.note))
}

/// `R3028`, `V2837b` and `VPP6` are checkers; `WMF6b` and `W2968M` are implementers.
fn code_duty(code: &str) -> AgentDuty {
    let mut chars = code.chars();
    let (Some(first), Some(second)) = (chars.next(), chars.next()) else {
        return AgentDuty::Unknown;
    };
    let upper_or_digit = |ch: char| ch.is_ascii_uppercase() || ch.is_ascii_digit();
    match first {
        'R' | 'V' if second.is_ascii_digit() => AgentDuty::Checker,
        'V' if code[1..].chars().all(upper_or_digit)
            && code.bytes().any(|b| b.is_ascii_digit()) =>
        {
            AgentDuty::Checker
        }
        'W' if upper_or_digit(second) => AgentDuty::Implementer,
        _ => AgentDuty::Unknown,
    }
}

fn note_duty(note: &str) -> AgentDuty {
    let head_duty = note_worker_code(note).map_or(AgentDuty::Unknown, code_duty);
    if head_duty != AgentDuty::Unknown {
        return head_duty;
    }
    let lower = note.to_ascii_lowercase();
    if lower.contains("reviewer") || lower.contains("verifier") {
        AgentDuty::Checker
    } else if lower.contains("implementer") {
        AgentDuty::Implementer
    } else {
        AgentDuty::Unknown
    }
}

/// A 3-to-5-digit PR number inside a worker code (`R3028`, `WMIG2813b`, `W2968M`), accepted
/// only when that PR is known, so stray digits and session ids never match.
fn embedded_label_pr(label: &str, known_prs: &BTreeMap<i64, String>) -> Option<i64> {
    label
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter(|token| {
            token
                .bytes()
                .next()
                .is_some_and(|b| b.is_ascii_alphabetic())
        })
        .filter(|token| !is_hex_id(token))
        .flat_map(|token| token.split(|ch: char| !ch.is_ascii_digit()))
        .filter(|digits| (3..=5).contains(&digits.len()))
        .filter_map(|digits| digits.parse::<i64>().ok())
        .find(|pr| known_prs.contains_key(pr))
}

fn claim_next_playbook_task<'a>(
    index: &TopicIndex<'a>,
    used: &mut BTreeSet<String>,
) -> Option<WorkerTopic<'a>> {
    for run in &index.playbooks.unmatched_runs {
        if used.contains(&run.worker_key) {
            continue;
        }
        let topic = (!run.task_id.is_empty())
            .then(|| index.tasks_by_id.get(run.task_id.as_str()).copied())
            .flatten()
            .or_else(|| index.tasks_by_worker.get(&run.worker_key).copied())
            .map(|task| WorkerTopic::Task {
                task,
                step: String::new(),
                fallback_pr_title: run
                    .pr_number
                    .and_then(|pr| index.prs.pr_title_by_num.get(&pr).map(String::as_str)),
            })
            .or_else(|| run.pr_number.and_then(|pr| index.pr_topic(pr)))
            .or_else(|| {
                collect_worker_index_keys(&run.worker_key)
                    .iter()
                    .find_map(|key| index.owners.by_worker.get(key))
                    .and_then(|entry| index.pr_topic(entry.pr))
            });
        if let Some(found) = topic {
            used.insert(run.worker_key.clone());
            return Some(found.with_step(&run.step));
        }
    }
    None
}

fn index_tasks_by_worker(tasks: &[StaffTaskRow]) -> BTreeMap<String, &StaffTaskRow> {
    let mut by_worker: BTreeMap<String, &StaffTaskRow> = BTreeMap::new();
    for task in tasks {
        let who = task.who.trim();
        if who.is_empty() {
            continue;
        }
        for key in collect_worker_index_keys(who) {
            insert_preferred_task(&mut by_worker, key, task);
        }
    }
    by_worker
}

fn collect_worker_index_keys(raw: &str) -> Vec<String> {
    let mut keys = Vec::new();
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return keys;
    }
    push_unique_key(&mut keys, lower.clone());
    if let Some(tail) = lower.rsplit('/').next()
        && tail != lower
        && !tail.is_empty()
        && !is_non_worker_token(tail)
    {
        push_unique_key(&mut keys, tail.to_owned());
    }
    for token in extract_worker_tokens(raw) {
        push_unique_key(&mut keys, token);
    }
    keys
}

fn extract_worker_tokens(raw: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    for part in raw.split(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-' || ch == '_')) {
        let trimmed = part.trim_matches(|ch: char| ch == '-' || ch == '_');
        if trimmed.is_empty() {
            continue;
        }
        let lower = trimmed.to_ascii_lowercase();
        if is_non_worker_token(&lower) {
            continue;
        }
        push_unique_key(&mut tokens, lower.clone());
        if let Some(hex_prefix) = extract_uuid_prefix(&lower) {
            push_unique_key(&mut tokens, hex_prefix);
        }
    }
    tokens
}

fn extract_uuid_prefix(token: &str) -> Option<String> {
    let bytes = token.as_bytes();
    if bytes.len() < 8 {
        return None;
    }
    let first_eight_hex = bytes[..8].iter().all(u8::is_ascii_hexdigit);
    if !first_eight_hex {
        return None;
    }
    let is_uuid_or_long_hex = (bytes.len() > 8 && bytes[8] == b'-')
        || (bytes.len() > 8 && bytes.iter().all(u8::is_ascii_hexdigit));
    is_uuid_or_long_hex.then(|| token[..8].to_owned())
}

fn is_non_worker_token(token: &str) -> bool {
    if token.len() < 3 || token.starts_with("pat-dev") || token.ends_with("-ts") {
        return true;
    }
    matches!(
        token,
        "backend"
            | "frontend"
            | "worker"
            | "workers"
            | "paseo"
            | "local"
            | "main"
            | "host"
            | "codex"
            | "claude"
            | "agent"
            | "ext"
            | "review"
            | "owner"
            | "fix"
            | "bug"
            | "dev"
            | "prod"
            | "staging"
            | "boat"
            | "boon"
    )
}

fn push_unique_key(keys: &mut Vec<String>, candidate: String) {
    if !keys.iter().any(|existing| existing == &candidate) {
        keys.push(candidate);
    }
}

fn insert_preferred_task<'a>(
    map: &mut BTreeMap<String, &'a StaffTaskRow>,
    key: String,
    candidate: &'a StaffTaskRow,
) {
    let replace = match map.get(&key) {
        None => true,
        Some(existing) => {
            task_activity_priority(&candidate.state) < task_activity_priority(&existing.state)
        }
    };
    if replace {
        map.insert(key, candidate);
    }
}

fn task_activity_priority(state: &str) -> u8 {
    match state.trim().to_ascii_lowercase().as_str() {
        "building" | "review" | "waiting-owner" | "waiting" => 0,
        "planned" | "untriaged" => 1,
        "merged" => 2,
        "live" => 3,
        _ => 4,
    }
}

fn resolve_agent_task<'a>(
    agent: &ObservedAgent,
    tasks_by_worker: &BTreeMap<String, &'a StaffTaskRow>,
    tasks_by_id: &BTreeMap<&str, &'a StaffTaskRow>,
    playbooks: &PlaybookLookup,
) -> Option<(&'a StaffTaskRow, String)> {
    let lookup_keys = agent
        .id_prefix
        .iter()
        .chain(agent.label_key.iter())
        .chain(agent.label_tokens.iter());

    for key in lookup_keys {
        if let Some((task_id, step)) = playbooks.worker_task.get(key)
            && let Some(task) = tasks_by_id.get(task_id.as_str())
        {
            return Some((*task, step.clone()));
        }
    }

    if let Some(prefix) = &agent.id_prefix
        && let Some(task) = tasks_by_worker.get(prefix)
    {
        return Some((*task, String::new()));
    }

    for key in agent.label_key.iter().chain(agent.label_tokens.iter()) {
        if let Some(task) = tasks_by_worker.get(key) {
            return Some((*task, String::new()));
        }
    }

    None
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

fn resolve_playbook_step(
    task_id: &str,
    pr_summary: Option<&TaskPrSummary>,
    playbooks: &PlaybookLookup,
) -> String {
    if let Some(step) = playbooks.by_task.get(task_id) {
        return step.clone();
    }
    if let Some(summary) = pr_summary {
        for pr_number in &summary.pr_numbers {
            if let Some(step) = playbooks.by_pr.get(pr_number) {
                return step.clone();
            }
        }
    }
    String::new()
}

fn serialize_snapshot(snapshot: &StaffStatusSnapshot) -> Result<CommandReply, AppError> {
    let value = serde_json::to_value(snapshot)?;
    CommandReply::ok(&value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use coord_domain::StaffWorkerBadge;

    fn sample_task(id: &str, title: &str, who: &str, state: &str) -> StaffTaskRow {
        StaffTaskRow {
            id: id.to_owned(),
            title: title.to_owned(),
            who: who.to_owned(),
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
            raw_id: None,
            roster_key: None,
            id_prefix: (!id_prefix.is_empty()).then(|| id_prefix.to_ascii_lowercase()),
            label: (!label.is_empty()).then(|| label.to_owned()),
            label_key: (!label.is_empty()).then(|| label.to_ascii_lowercase()),
            label_tokens: extract_worker_tokens(label),
            status: status.to_owned(),
        }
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
        let agents = load_fresh_live_agents(db, now).await;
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

        let (worker_inputs, assigned) = join_workers(
            &agents,
            &tasks,
            &pr_lookup,
            &playbooks,
            &PrOwnerLookup::default(),
            &WaitingTsvLookup::default(),
            &BTreeMap::new(),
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

        let (worker_inputs, assigned) = join_workers(
            &agents,
            &tasks,
            &pr_lookup,
            &playbooks,
            &PrOwnerLookup::default(),
            &WaitingTsvLookup::default(),
            &BTreeMap::new(),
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

    /// The live VPS fleet from 2026-12-17: generic `RSH` sessions known only through
    /// `pr-owners.tsv`, and worker codes that embed their PR number.
    const LIVE_PR_OWNERS_TSV: &str = "\
3026\t72b1a6d9\tR3026p0 reviewer: second pass on the arrival flight sheet\t2026-12-17T06:10:00Z
3027\tfacc0700\tW3027p implementer pat-dev: push 1a2b3c4d\t2026-12-17T06:20:00Z
3022\te78e104c\tWMF6b implementer\t2026-12-17T06:30:00Z
3023\t724c5d12\tWCNS1 implementer\t2026-12-17T06:31:00Z
2813\t5afd75be\tWMIG2813b implementer\t2026-12-17T06:32:00Z
3031\tLINE\tWBTN4 queued for the button row\t2026-12-17T06:33:00Z
";

    struct LiveFleet {
        tasks: Vec<StaffTaskRow>,
        prs: PrLookup,
        playbooks: PlaybookLookup,
        owners: PrOwnerLookup,
    }

    fn live_fleet() -> LiveFleet {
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
        LiveFleet {
            tasks,
            prs,
            playbooks,
            owners,
        }
    }

    fn join_live(fleet: &LiveFleet, agents: &[ObservedAgent]) -> Vec<RawStaffWorkerInput> {
        join_workers(
            agents,
            &fleet.tasks,
            &fleet.prs,
            &fleet.playbooks,
            &fleet.owners,
            &WaitingTsvLookup::default(),
            &BTreeMap::new(),
        )
        .0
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
        assert_eq!(
            lookup.by_worker.get("witfx1"),
            Some(&WaitingClaim {
                task_id: Some("W1553".to_owned()),
                pr: None,
            })
        );
        assert_eq!(
            lookup.by_worker.get("wman9"),
            Some(&WaitingClaim {
                task_id: None,
                pr: Some(2847),
            })
        );
        assert_eq!(
            lookup.by_session.get("747014a9"),
            Some(&WaitingClaim {
                task_id: None,
                pr: Some(2847),
            })
        );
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
        let (workers, _) = join_workers(
            &agents,
            &tasks,
            &prs,
            &index_playbooks(Vec::new(), &prs.pr_to_task),
            &owners,
            &WaitingTsvLookup::default(),
            &BTreeMap::new(),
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
        let (worker_inputs, live_assigned) = join_workers(
            &agents,
            &tasks,
            &pr_lookup,
            &playbooks,
            &PrOwnerLookup::default(),
            &WaitingTsvLookup::default(),
            &BTreeMap::new(),
        );
        assert!(live_assigned.contains("W1582"));
        assert!(!live_assigned.contains("W1583"));

        let inputs = join_inputs(
            tasks,
            &pr_lookup.by_task,
            &playbooks,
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
}
