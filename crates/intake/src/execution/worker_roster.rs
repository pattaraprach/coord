//! Canonical server-side worker roster resolver shared by Owner Board and Staff Page.
//!
//! Combines `SQLite` workboard rows (`tracker_tasks`, `tracker_prs`, `playbook_runs`,
//! `staff_copy`, `pr_owners`, `ledger_entries`), `pr-owners.tsv`, `waiting.tsv`, the fresh
//! host-observer monitor JSON, and real-time Paseo WebSocket [`LivePresenceSnapshot`] into
//! one [`ResolvedWorkerRoster`].
//!
//! Resolution order for each live non-closed worker:
//! 1. Direct task or playbook match (`playbook_runs.worker`, `tracker_tasks.who`).
//! 2. Explicit PR-owner claim (`pr_owners` table and `pr-owners.tsv`, including
//!    `agent <8-hex>` and `note <CODE>` patterns inside `note`).
//! 3. Known PR number embedded in the worker label (`W3042e`, `R2847p`, `R3046`, `W2817f`).
//! 4. Recent `ledger_entries` (`SQLite`) and `waiting.tsv` claims in both route directions
//!    (`from`, `to`, `agent <8-hex>`, `note <CODE>`, and col-5 `extra`/ref column).
//! 5. Unclaimed playbook run for a generic `RSH` running session.
//! 6. Clean summary extracted from the `LAUNCH` / `GO` / `PR-OWNER` line when the task or PR
//!    has not synced to `SQLite` yet.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::{self, Read as _, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use coord_domain::{
    BugHint, LiveStatus, LiveWorkerPhase, PrChecksState, PrPresence, RawStaffWorkerInput,
    parse_touched_secs, parse_waiting_tsv,
};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use sqlx::SqliteConnection;

use crate::{
    db,
    error::AppError,
    paseo::{LivePresenceSnapshot, staff_roster_key},
};

use super::legacy_import::DEFAULT_PROJECT;

/// Minimum schema version containing `tracker_tasks` and `tracker_prs`.
pub(crate) const MIN_TRACKER_SCHEMA_VERSION: i64 = 10;
/// Minimum schema version containing `playbook_runs`.
pub(crate) const MIN_PLAYBOOK_SCHEMA_VERSION: i64 = 13;
/// Minimum schema version containing `staff_copy`.
pub(crate) const MIN_STAFF_COPY_SCHEMA_VERSION: i64 = 15;
/// Minimum schema version containing `pr_owners` and `ledger_entries`.
pub(crate) const MIN_LEDGER_SCHEMA_VERSION: i64 = 18;
/// Maximum age in seconds for a host row inside `monitor.json` to count as fresh.
pub const WORKER_FRESH_SECS: i64 = 240;
/// Maximum age in seconds for a `monitor.json` document timestamp to count as fresh.
pub const MONITOR_STALE_LIMIT_SECS: i64 = 300;

const MILLIS_CUTOFF: i64 = 10_000_000_000;
const MAX_WAITING_TSV_TAIL_BYTES: u64 = 64 * 1024;
pub(crate) const MAX_WAITING_TSV_TAIL_LINES: usize = 250;
const MAX_LEDGER_ROWS: i64 = 250;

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

/// One live non-closed worker resolved canonically for both Owner Board and Staff Page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedWorker {
    /// Host reporting this worker (e.g. `"pat-dev2-ts"`), or empty when omitted in fixtures.
    pub host: String,
    /// Raw Paseo agent identifier (internal/owner use only; never emitted to Staff JSON).
    pub agent_id: String,
    /// Opaque Staff-specific digest of the session, absent for non-UUID legacy observations.
    pub roster_key: Option<u64>,
    /// Raw trimmed worker label from Paseo (e.g. `"WPRO1"`, `"R3046"`, `"RSH"`).
    pub label: Option<String>,
    /// Provider identifier (e.g. `"codex"`, `"claude"`, `"opencode"`).
    pub provider: String,
    /// Canonical live status after overlaying [`LivePresenceSnapshot`] and task state:
    /// `"running"`, `"idle"`, `"blocked"`, `"completed"`, or `"error"`.
    pub status: String,
    /// Optional allowlisted live activity phase from Paseo WebSocket presence.
    pub live_phase: Option<LiveWorkerPhase>,
    /// Optional plain-English live activity label corresponding to `live_phase`.
    pub live_action: Option<&'static str>,
    /// Resolved tracker task ID (e.g. `"W1591"`), if linked.
    pub task_id: Option<String>,
    /// Resolved GitHub pull request number (e.g. `3041`), if linked.
    pub pr_number: Option<i64>,
    /// Exact task/PR/launch headline for Owner Board.
    pub owner_title: Option<String>,
    /// Secondary detail (PR number, next step, or brief note) for Owner Board.
    pub owner_detail: Option<String>,
    /// Task or PR title fed into [`coord_domain::build_staff_status`] for Staff Page.
    pub staff_task_title: Option<String>,
    /// Fallback title (such as linked PR title) fed into [`coord_domain::build_staff_status`].
    pub staff_fallback_title: Option<String>,
    /// Bug hint for Staff Page role classification.
    pub task_bug_hint: BugHint,
    /// Stage or playbook step hint for Staff Page role classification.
    pub task_stage_hint: String,
}

impl ResolvedWorker {
    /// Wire key for `live_phase` (e.g. `"writing"`, `"testing"`), if present.
    #[must_use]
    pub fn live_phase_str(&self) -> Option<&'static str> {
        self.live_phase.map(LiveWorkerPhase::as_str)
    }

    /// Convert this resolved worker into the [`RawStaffWorkerInput`] consumed by
    /// [`coord_domain::build_staff_status`].
    #[must_use]
    pub fn to_staff_worker_input(&self) -> RawStaffWorkerInput {
        RawStaffWorkerInput {
            roster_key: self.roster_key,
            state: self.status.clone(),
            task_title: self.staff_task_title.clone(),
            fallback_title: self.staff_fallback_title.clone(),
            task_bug_hint: self.task_bug_hint,
            task_stage_hint: self.task_stage_hint.clone(),
            live_phase: self.live_phase,
        }
    }
}

/// Canonical live worker roster shared by Owner Board and Staff Page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ResolvedWorkerRoster {
    /// All live non-closed workers resolved canonically.
    pub workers: Vec<ResolvedWorker>,
    /// Tracker task IDs actively worked on by at least one running worker.
    pub assigned_task_ids: BTreeSet<String>,
}

impl ResolvedWorkerRoster {
    /// Count of workers currently in the canonical `"running"` state.
    #[must_use]
    pub fn running_count(&self) -> usize {
        self.workers
            .iter()
            .filter(|w| w.status == "running")
            .count()
    }

    /// Count of workers currently in the canonical `"idle"` state.
    #[must_use]
    pub fn idle_count(&self) -> usize {
        self.workers.iter().filter(|w| w.status == "idle").count()
    }

    /// Convert all resolved workers into [`RawStaffWorkerInput`] entries for
    /// [`coord_domain::build_staff_status`].
    #[must_use]
    pub fn to_staff_worker_inputs(&self) -> Vec<RawStaffWorkerInput> {
        self.workers
            .iter()
            .map(ResolvedWorker::to_staff_worker_input)
            .collect()
    }
}

#[derive(sqlx::FromRow)]
pub(crate) struct StaffTaskRow {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) who: String,
    pub(crate) next: String,
    pub(crate) state: String,
    pub(crate) created: String,
    pub(crate) touched: String,
}

#[derive(sqlx::FromRow)]
pub(crate) struct StaffPrRow {
    pub(crate) n: i64,
    pub(crate) task: String,
    pub(crate) title: String,
    pub(crate) branch: String,
    pub(crate) state: String,
    pub(crate) draft: i64,
    pub(crate) checks: String,
    pub(crate) pushed: String,
    pub(crate) live: String,
}

#[derive(sqlx::FromRow)]
pub(crate) struct StaffPlaybookRow {
    pub(crate) pr_number: Option<i64>,
    pub(crate) task_id: String,
    pub(crate) worker: String,
    pub(crate) current_step: String,
    pub(crate) updated_at: i64,
}

#[derive(sqlx::FromRow)]
struct StaffPrOwnerRow {
    pr: i64,
    owner: String,
    session_id: String,
    updated_at: i64,
    note: String,
}

#[derive(sqlx::FromRow)]
struct LedgerEntryRow {
    ts_epoch: i64,
    from_agent: String,
    to_agent: String,
    status: String,
    text: String,
    pr: Option<i64>,
    extra: String,
}

#[derive(sqlx::FromRow, Serialize)]
pub(crate) struct StaffCopyRow {
    pub(crate) task_id: String,
    pub(crate) source_hash: String,
    pub(crate) staff_title: String,
    pub(crate) staff_update: String,
    pub(crate) updated_at: i64,
}

pub(crate) struct TaskPrSummary {
    pub(crate) pr_presence: PrPresence,
    pub(crate) has_draft_pr: bool,
    pub(crate) pr_checks: PrChecksState,
    pub(crate) live_status: LiveStatus,
    pub(crate) latest_pushed_secs: Option<i64>,
    pub(crate) pr_numbers: Vec<i64>,
    pub(crate) open_pr_number: Option<i64>,
    pub(crate) pr_text: Vec<String>,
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
            open_pr_number: None,
            pr_text: Vec::new(),
        }
    }
}

pub(crate) struct PrLookup {
    pub(crate) by_task: BTreeMap<String, TaskPrSummary>,
    pub(crate) pr_to_task: BTreeMap<i64, String>,
    pub(crate) pr_title_by_num: BTreeMap<i64, String>,
}

impl PrLookup {
    fn contains_pr(&self, pr: i64) -> bool {
        self.pr_title_by_num.contains_key(&pr) || self.pr_to_task.contains_key(&pr)
    }
}

pub(crate) struct PrOwnerClaim {
    pr: i64,
    owner_ids: Vec<String>,
    note: String,
    at_secs: i64,
}

#[derive(Clone)]
pub(crate) struct PrOwnerEntry {
    pub(crate) pr: i64,
    pub(crate) note: String,
}

#[derive(Default)]
pub(crate) struct PrOwnerLookup {
    pub(crate) by_session: BTreeMap<String, PrOwnerEntry>,
    pub(crate) by_worker: BTreeMap<String, PrOwnerEntry>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct WaitingClaim {
    pub(crate) task_id: Option<String>,
    pub(crate) pr: Option<i64>,
    pub(crate) summary: Option<String>,
}

#[derive(Default)]
pub(crate) struct WaitingTsvLookup {
    pub(crate) by_session: BTreeMap<String, WaitingClaim>,
    pub(crate) by_worker: BTreeMap<String, WaitingClaim>,
}

struct LedgerClaimRow {
    at_secs: i64,
    seq: usize,
    sender: String,
    recipients: Vec<String>,
    status: String,
    text: String,
    pr: Option<i64>,
    extra: String,
}

pub(crate) struct UnmatchedRun {
    worker_key: String,
    task_id: String,
    step: String,
    pr_number: Option<i64>,
}

pub(crate) struct PlaybookLookup {
    pub(crate) by_task: BTreeMap<String, String>,
    pub(crate) by_pr: BTreeMap<i64, String>,
    pub(crate) updated_by_task: BTreeMap<String, i64>,
    pub(crate) updated_by_pr: BTreeMap<i64, i64>,
    pub(crate) worker_task: BTreeMap<String, (String, String)>,
    pub(crate) unmatched_runs: Vec<UnmatchedRun>,
}

#[derive(Clone)]
pub(crate) struct ObservedAgent {
    pub(crate) host: String,
    pub(crate) agent_id: String,
    pub(crate) raw_id: Option<String>,
    pub(crate) roster_key: Option<u64>,
    pub(crate) id_prefix: Option<String>,
    pub(crate) label: Option<String>,
    pub(crate) label_key: Option<String>,
    pub(crate) label_tokens: Vec<String>,
    pub(crate) provider: String,
    pub(crate) status: String,
}

/// All `SQLite` and TSV workboard data needed to project both Staff items and live workers.
pub(crate) struct LoadedWorkboardData {
    pub(crate) tasks: Vec<StaffTaskRow>,
    pub(crate) prs: PrLookup,
    pub(crate) playbooks: PlaybookLookup,
    pub(crate) owners: PrOwnerLookup,
    pub(crate) waiting: WaitingTsvLookup,
    pub(crate) copies: BTreeMap<String, StaffCopyRow>,
}

/// Auxiliary ledger/owner files read by the canonical resolver so callers (such as
/// `/api/board` caching) can invalidate whenever those files change.
#[must_use]
pub fn roster_auxiliary_paths() -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(path) = pr_owners_tsv_path() {
        paths.push(path);
    }
    if let Some(path) = waiting_tsv_path() {
        paths.push(path);
    }
    paths
}

/// Resolve the canonical live worker roster from `coord.sqlite`, the fresh monitor JSON,
/// `pr_owners` / `pr-owners.tsv`, `ledger_entries` / `waiting.tsv`, and the live Paseo
/// WebSocket presence snapshot.
///
/// Both Owner Board (`GET /api/board`) and Staff Page (`staff-status.json`) consume this
/// single resolver so counts, states, live phases, and task/PR titles stay in exact lockstep.
///
/// # Errors
///
/// Returns an error message if `now_secs` is negative or opening/reading `db_path` fails.
pub async fn resolve_live_worker_roster(
    db_path: &str,
    monitor_json_path: Option<&str>,
    project: Option<&str>,
    now_secs: i64,
    presence: Option<&LivePresenceSnapshot>,
) -> Result<ResolvedWorkerRoster, String> {
    resolve_live_worker_roster_inner(db_path, monitor_json_path, project, now_secs, presence)
        .await
        .map_err(|err| err.message())
}

async fn resolve_live_worker_roster_inner(
    db_path: &str,
    monitor_json_path: Option<&str>,
    project: Option<&str>,
    now_secs: i64,
    presence: Option<&LivePresenceSnapshot>,
) -> Result<ResolvedWorkerRoster, AppError> {
    if now_secs < 0 {
        return Err(AppError::Invalid(
            "expected nonnegative Unix seconds".into(),
        ));
    }
    let project_slug = project
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_PROJECT);
    let data = if Path::new(db_path).try_exists()? {
        let mut conn = db::open_reader(db_path).await?;
        let version = db::version(&mut conn).await?;
        load_workboard_data(&mut conn, version, project_slug).await?
    } else {
        load_tsv_only_workboard_data().await
    };
    let mut agents = load_fresh_live_agents(db_path, monitor_json_path, now_secs).await;
    Ok(resolve_agents_with_data(&mut agents, &data, presence))
}

async fn load_tsv_only_workboard_data() -> LoadedWorkboardData {
    let owners = index_pr_owners(load_pr_owner_tsv_claims().await);
    let waiting = index_ledger_claims(load_waiting_tsv_rows().await);
    LoadedWorkboardData {
        tasks: Vec::new(),
        prs: summarize_prs(Vec::new()),
        playbooks: index_playbooks(Vec::new(), &BTreeMap::new()),
        owners,
        waiting,
        copies: BTreeMap::new(),
    }
}

pub(crate) async fn load_workboard_data(
    conn: &mut SqliteConnection,
    version: i64,
    project: &str,
) -> Result<LoadedWorkboardData, AppError> {
    let tasks = if version >= MIN_TRACKER_SCHEMA_VERSION {
        fetch_tasks(conn, project).await?
    } else {
        Vec::new()
    };
    let prs = if version >= MIN_TRACKER_SCHEMA_VERSION {
        fetch_prs(conn, project).await?
    } else {
        Vec::new()
    };
    let playbooks = if version >= MIN_PLAYBOOK_SCHEMA_VERSION {
        fetch_playbooks(conn).await?
    } else {
        Vec::new()
    };
    let copies = if version >= MIN_STAFF_COPY_SCHEMA_VERSION {
        fetch_staff_copy(conn, project).await?
    } else {
        Vec::new()
    };
    let mut owner_claims = if version >= MIN_LEDGER_SCHEMA_VERSION {
        fetch_pr_owner_claims(conn).await?
    } else {
        Vec::new()
    };
    owner_claims.extend(load_pr_owner_tsv_claims().await);

    let mut ledger_rows = if version >= MIN_LEDGER_SCHEMA_VERSION {
        fetch_ledger_rows(conn).await?
    } else {
        Vec::new()
    };
    let offset = ledger_rows.len();
    for (idx, mut row) in load_waiting_tsv_rows().await.into_iter().enumerate() {
        row.seq = offset + idx;
        ledger_rows.push(row);
    }

    let pr_lookup = summarize_prs(prs);
    let playbook_lookup = index_playbooks(playbooks, &pr_lookup.pr_to_task);
    let owner_lookup = index_pr_owners(owner_claims);
    let waiting_lookup = index_ledger_claims(ledger_rows);
    let copy_map = index_staff_copy(copies);

    Ok(LoadedWorkboardData {
        tasks,
        prs: pr_lookup,
        playbooks: playbook_lookup,
        owners: owner_lookup,
        waiting: waiting_lookup,
        copies: copy_map,
    })
}

pub(crate) async fn fetch_staff_copy(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Vec<StaffCopyRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffCopyRow>(
        "SELECT task_id, source_hash, staff_title, staff_update, updated_at \
         FROM staff_copy \
         WHERE project = ? \
         ORDER BY updated_at DESC, task_id ASC",
    )
    .bind(project)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn fetch_tasks(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Vec<StaffTaskRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffTaskRow>(
        "SELECT id, title, who, next, state, created, touched \
         FROM tracker_tasks \
         WHERE project = ? \
           AND state NOT IN ('dropped', 'parked') \
         ORDER BY touched DESC \
         LIMIT 200",
    )
    .bind(project)
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows)
}

async fn fetch_prs(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Vec<StaffPrRow>, AppError> {
    let rows = sqlx::query_as::<_, StaffPrRow>(
        "SELECT n, task, title, branch, state, draft, checks, pushed, live \
         FROM tracker_prs \
         WHERE project = ? \
         ORDER BY n DESC \
         LIMIT 500",
    )
    .bind(project)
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

async fn fetch_ledger_rows(conn: &mut SqliteConnection) -> Result<Vec<LedgerClaimRow>, AppError> {
    let mut rows = sqlx::query_as::<_, LedgerEntryRow>(
        "SELECT ts_epoch, from_agent, to_agent, status, text, pr, extra \
         FROM ledger_entries \
         ORDER BY id DESC \
         LIMIT ?",
    )
    .bind(MAX_LEDGER_ROWS)
    .fetch_all(&mut *conn)
    .await?;
    rows.reverse();
    Ok(rows
        .into_iter()
        .enumerate()
        .map(|(seq, row)| LedgerClaimRow {
            at_secs: normalize_unix_secs(row.ts_epoch).unwrap_or(0),
            seq,
            sender: row.from_agent,
            recipients: row
                .to_agent
                .split(',')
                .map(str::trim)
                .filter(|part| !part.is_empty())
                .map(str::to_owned)
                .collect(),
            status: row.status,
            text: row.text,
            pr: row.pr.filter(|&n| n > 0),
            extra: row.extra,
        })
        .collect())
}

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

pub(crate) fn parse_pr_owners_tsv(raw: &str) -> Vec<PrOwnerClaim> {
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
///
/// Handles both legacy `owner`/`session_id` columns and embedded `agent <8-hex>` /
/// `note <CODE>` markers inside `note` (e.g. `owner="main", session_id="", note="#3041 agent 3cc29087 note WPRO1 ..."`).
pub(crate) fn index_pr_owners(mut claims: Vec<PrOwnerClaim>) -> PrOwnerLookup {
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
        for prefix in extract_agent_session_prefixes(&entry.note) {
            lookup.by_session.insert(prefix, entry.clone());
        }
        for code in extract_note_worker_codes(&entry.note) {
            lookup
                .by_worker
                .insert(code.to_ascii_lowercase(), entry.clone());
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

async fn load_waiting_tsv_rows() -> Vec<LedgerClaimRow> {
    let Some(path) = waiting_tsv_path() else {
        return Vec::new();
    };
    let read_path = path.clone();
    match tokio::task::spawn_blocking(move || read_tail_lines(&read_path)).await {
        Ok(Ok(tail)) => waiting_tsv_to_ledger_rows(&tail),
        Ok(Err(err)) => {
            if err.kind() == io::ErrorKind::PermissionDenied {
                let _ = writeln!(
                    io::stderr().lock(),
                    "coord-intake: permission denied reading waiting.tsv {}: {err}",
                    path.display()
                );
            }
            Vec::new()
        }
        Err(_) => Vec::new(),
    }
}

pub(crate) fn read_tail_lines(path: &Path) -> io::Result<String> {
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

fn waiting_tsv_to_ledger_rows(raw: &str) -> Vec<LedgerClaimRow> {
    parse_waiting_tsv(raw)
        .into_iter()
        .enumerate()
        .map(|(seq, row)| LedgerClaimRow {
            at_secs: row.at_secs,
            seq,
            sender: row.sender,
            recipients: row.recipients,
            status: row.status,
            text: row.text,
            pr: None,
            extra: row.artifact.unwrap_or_default(),
        })
        .collect()
}

#[cfg(test)]
pub(crate) fn parse_waiting_tsv_claims(raw: &str) -> WaitingTsvLookup {
    index_ledger_claims(waiting_tsv_to_ledger_rows(raw))
}

fn index_ledger_claims(mut rows: Vec<LedgerClaimRow>) -> WaitingTsvLookup {
    rows.sort_by_key(|row| (row.at_secs, row.seq));
    let mut lookup = WaitingTsvLookup::default();
    for row in rows {
        if row.status.eq_ignore_ascii_case("PASS") {
            continue;
        }
        let task_id = extract_task_ids_in_text(&row.text)
            .into_iter()
            .next()
            .or_else(|| extract_task_ids_in_text(&row.extra).into_iter().next());
        let pr = row
            .pr
            .or_else(|| extract_pr_number_in_text(&row.text))
            .or_else(|| extract_pr_number_in_text(&row.extra));
        if task_id.is_none() && pr.is_none() {
            continue;
        }
        let summary = extract_clean_summary(&row.text);
        let claim = WaitingClaim {
            task_id,
            pr,
            summary,
        };
        record_ledger_row_claim(&mut lookup, &row, &claim);
    }
    lookup
}

fn record_ledger_row_claim(
    lookup: &mut WaitingTsvLookup,
    row: &LedgerClaimRow,
    claim: &WaitingClaim,
) {
    let sender = row.sender.trim();
    let mut matched_actor = false;
    if let Some(prefix) = owner_session_prefix(sender) {
        upsert_waiting_claim(&mut lookup.by_session, prefix, claim);
        matched_actor = true;
    } else if is_worker_code(sender) {
        upsert_waiting_claim(&mut lookup.by_worker, sender.to_ascii_lowercase(), claim);
        matched_actor = true;
    } else if is_coordinator_actor(sender) {
        for recipient in &row.recipients {
            let recipient = recipient.trim();
            if let Some(prefix) = owner_session_prefix(recipient) {
                upsert_waiting_claim(&mut lookup.by_session, prefix, claim);
                matched_actor = true;
            } else if is_worker_code(recipient) {
                upsert_waiting_claim(&mut lookup.by_worker, recipient.to_ascii_lowercase(), claim);
                matched_actor = true;
            }
        }
        for code in extract_explicit_note_worker_codes(&row.text) {
            upsert_waiting_claim(&mut lookup.by_worker, code.to_ascii_lowercase(), claim);
            matched_actor = true;
        }
        for prefix in extract_agent_session_prefixes(&row.text) {
            upsert_waiting_claim(&mut lookup.by_session, prefix, claim);
            matched_actor = true;
        }
        if !matched_actor {
            let text_workers = extract_text_worker_codes(&row.text);
            if text_workers.len() == 1 {
                upsert_waiting_claim(
                    &mut lookup.by_worker,
                    text_workers[0].to_ascii_lowercase(),
                    claim,
                );
                matched_actor = true;
            }
        }
    }

    if matched_actor || is_coordinator_actor(sender) {
        let single_worker_line = matched_actor || extract_text_worker_codes(&row.text).len() <= 1;
        if single_worker_line {
            for prefix in extract_text_session_prefixes(&row.text) {
                upsert_waiting_claim(&mut lookup.by_session, prefix, claim);
            }
        }
    }
}

fn upsert_waiting_claim(
    map: &mut BTreeMap<String, WaitingClaim>,
    key: String,
    incoming: &WaitingClaim,
) {
    let merged = match map.get(&key) {
        Some(prev) if same_claim_subject(prev, incoming) => WaitingClaim {
            task_id: incoming.task_id.clone().or_else(|| prev.task_id.clone()),
            pr: incoming.pr.or(prev.pr),
            summary: incoming.summary.clone().or_else(|| prev.summary.clone()),
        },
        _ => incoming.clone(),
    };
    map.insert(key, merged);
}

fn same_claim_subject(prev: &WaitingClaim, next: &WaitingClaim) -> bool {
    let same_task = prev
        .task_id
        .as_deref()
        .zip(next.task_id.as_deref())
        .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b));
    let same_pr = prev.pr.zip(next.pr).is_some_and(|(a, b)| a == b);
    same_task || same_pr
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

/// First eight characters of a Paseo session id; `LINE`, `HOLD` and worker codes yield `None`.
fn owner_session_prefix(owner_id: &str) -> Option<String> {
    let head = owner_id.trim().get(..8)?;
    head.bytes()
        .all(|b| b.is_ascii_hexdigit())
        .then(|| head.to_ascii_lowercase())
}

/// A worker code such as `WMF6b`, `R3026p0`, `WPRO1`, `WPR4` or `WTRLANG1`: starts with a letter,
/// holds a digit, and is not a raw hex session id.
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

fn extract_task_ids_in_text(text: &str) -> Vec<String> {
    let mut ids = Vec::new();
    for raw_token in text.split(|ch: char| !ch.is_ascii_alphanumeric()) {
        if is_task_id(raw_token) && !ids.iter().any(|existing| existing == raw_token) {
            ids.push(raw_token.to_owned());
        }
    }
    ids
}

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

/// Extract 8-hex session prefixes immediately following `agent` or `session` keywords.
fn extract_agent_session_prefixes(text: &str) -> Vec<String> {
    let mut prefixes = Vec::new();
    let words: Vec<&str> = text.split_whitespace().collect();
    for pair in words.windows(2) {
        let kw = pair[0].trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        if !(kw.eq_ignore_ascii_case("agent") || kw.eq_ignore_ascii_case("session")) {
            continue;
        }
        let raw_val = pair[1].trim_matches(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-'));
        let Some(prefix) = owner_session_prefix(raw_val) else {
            continue;
        };
        let valid_len = raw_val.len() == 8
            || (raw_val.len() > 8 && raw_val.as_bytes()[8] == b'-')
            || (raw_val.len() >= 8 && raw_val.bytes().all(|b| b.is_ascii_hexdigit()));
        if valid_len && !prefixes.iter().any(|existing| existing == &prefix) {
            prefixes.push(prefix);
        }
    }
    prefixes
}

/// Extract worker codes explicitly tagged after a `note` keyword (e.g. `note WPRO1`, `note R3046`).
fn extract_explicit_note_worker_codes(text: &str) -> Vec<String> {
    let mut codes = Vec::new();
    let words: Vec<&str> = text.split_whitespace().collect();
    for pair in words.windows(2) {
        let kw = pair[0].trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        if !kw.eq_ignore_ascii_case("note") {
            continue;
        }
        let val = pair[1].trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        if is_worker_code(val)
            && !is_task_id(val)
            && !codes
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(val))
        {
            codes.push(val.to_owned());
        }
    }
    codes
}

/// Worker codes referenced in a `pr_owners.note`: `note <CODE>`, head word, or other unique code.
fn extract_note_worker_codes(note: &str) -> Vec<String> {
    let mut codes = extract_explicit_note_worker_codes(note);
    if let Some(head) = note
        .split_whitespace()
        .next()
        .map(|word| word.trim_matches(|ch: char| !ch.is_ascii_alphanumeric()))
        .filter(|word| is_worker_code(word) && !is_task_id(word))
        && !codes
            .iter()
            .any(|existing| existing.eq_ignore_ascii_case(head))
    {
        codes.push(head.to_owned());
    }
    codes
}

fn note_worker_code(note: &str) -> Option<&str> {
    let words: Vec<&str> = note.split_whitespace().collect();
    for pair in words.windows(2) {
        let kw = pair[0].trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        if kw.eq_ignore_ascii_case("note") {
            let val = pair[1].trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
            if is_worker_code(val) && !is_task_id(val) {
                return Some(val);
            }
        }
    }
    let head = words
        .first()?
        .trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
    (is_worker_code(head) && !is_task_id(head)).then_some(head)
}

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

#[derive(Clone, Copy, PartialEq, Eq)]
enum SummaryPosition {
    Leading,
    Interior,
}

/// Extract a clean plain-English summary from a `LAUNCH`, `GO`, or `PR-OWNER` line by stripping
/// routing metadata (`#NNNN`, `W####`, `agent <hex>`, `note <CODE>`, parenthesized session IDs,
/// hostnames, and pure duty labels). Returns `None` when nothing descriptive remains.
fn extract_clean_summary(raw: &str) -> Option<String> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    let mut kept = Vec::new();
    let mut idx = 0_usize;
    while idx < tokens.len() {
        let token = tokens[idx];
        let clean = token.trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        if (clean.eq_ignore_ascii_case("agent") || clean.eq_ignore_ascii_case("session"))
            && tokens
                .get(idx + 1)
                .and_then(|next| {
                    owner_session_prefix(
                        next.trim_matches(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-')),
                    )
                })
                .is_some()
        {
            idx += 2;
            continue;
        }
        if clean.eq_ignore_ascii_case("note")
            && tokens.get(idx + 1).is_some_and(|next| {
                let n = next.trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
                is_worker_code(n) && !is_task_id(n)
            })
        {
            idx += 2;
            continue;
        }
        if clean.eq_ignore_ascii_case("push")
            && tokens.get(idx + 1).is_some_and(|next| {
                let n = next.trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
                n.len() >= 7 && n.bytes().all(|b| b.is_ascii_hexdigit())
            })
        {
            idx += 2;
            continue;
        }
        let pos = if kept.is_empty() {
            SummaryPosition::Leading
        } else {
            SummaryPosition::Interior
        };
        if should_skip_summary_token(token, clean, pos) {
            idx += 1;
            continue;
        }
        kept.push(token);
        idx += 1;
    }

    while kept.last().is_some_and(|last| {
        last.trim_matches(|ch: char| !ch.is_ascii_alphanumeric())
            .is_empty()
    }) {
        kept.pop();
    }
    let joined = kept.join(" ");
    let trimmed = joined
        .trim_matches(|ch: char| matches!(ch, ':' | '-' | '—' | '–' | '·' | ',' | ';'))
        .trim();
    if trimmed.chars().count() < 6 || !trimmed.chars().any(char::is_alphabetic) {
        return None;
    }
    if is_boilerplate_summary(trimmed) {
        return None;
    }
    Some(trimmed.to_owned())
}

fn should_skip_summary_token(raw: &str, clean: &str, position: SummaryPosition) -> bool {
    if raw.starts_with('(') && raw.ends_with(')') {
        let inner = &raw[1..raw.len() - 1];
        let inner_clean = inner.trim_matches(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-'));
        if owner_session_prefix(inner_clean).is_some()
            || is_host_token(inner_clean)
            || is_worker_code(inner_clean)
        {
            return true;
        }
    }
    if owner_session_prefix(clean).is_some() && clean.len() >= 8 {
        return true;
    }
    if is_host_token(raw.trim_matches(|ch: char| !(ch.is_ascii_alphanumeric() || ch == '-'))) {
        return true;
    }
    if position == SummaryPosition::Leading {
        if raw.starts_with('#') && clean.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
        if is_task_id(clean) || is_worker_code(clean) {
            return true;
        }
        if matches!(
            clean.to_ascii_lowercase().as_str(),
            "implementer" | "reviewer" | "verifier" | "queued"
        ) {
            return true;
        }
    }
    false
}

fn is_host_token(token: &str) -> bool {
    let lower = token.to_ascii_lowercase();
    lower.starts_with("pat-dev") || lower.ends_with("-ts")
}

fn is_boilerplate_summary(text: &str) -> bool {
    let words: Vec<String> = text
        .split_whitespace()
        .map(|w| {
            w.trim_matches(|ch: char| !ch.is_ascii_alphanumeric())
                .to_ascii_lowercase()
        })
        .filter(|w| !w.is_empty())
        .collect();
    !words.is_empty()
        && words.iter().all(|w| {
            matches!(
                w.as_str(),
                "implementer"
                    | "reviewer"
                    | "verifier"
                    | "queued"
                    | "ready"
                    | "at"
                    | "on"
                    | "push"
                    | "ok"
                    | "done"
                    | "note"
            )
        })
}

pub(crate) fn summarize_prs(rows: Vec<StaffPrRow>) -> PrLookup {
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
            entry.open_pr_number.get_or_insert(row.n);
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

pub(crate) fn index_playbooks(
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

pub(crate) fn index_staff_copy(rows: Vec<StaffCopyRow>) -> BTreeMap<String, StaffCopyRow> {
    rows.into_iter()
        .map(|row| (row.task_id.clone(), row))
        .collect()
}

pub(crate) fn matching_copy<'a>(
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

pub(crate) fn task_title_hash(raw_title: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw_title.as_bytes());
    hex::encode(hasher.finalize())
}

pub(crate) fn monitor_candidate_paths(db_path: &str, explicit_path: Option<&str>) -> Vec<String> {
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

pub(crate) async fn load_fresh_live_agents(
    db_path: &str,
    explicit_monitor_path: Option<&str>,
    now_secs: i64,
) -> Vec<ObservedAgent> {
    let mut dedup: BTreeMap<String, ObservedAgent> = BTreeMap::new();
    for path in monitor_candidate_paths(db_path, explicit_monitor_path) {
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
        collect_agents_from_doc(&doc, now_secs, &mut dedup);
        break;
    }
    clear_ambiguous_prefixes(&mut dedup);
    dedup.into_values().collect()
}

fn clear_ambiguous_prefixes(dedup: &mut BTreeMap<String, ObservedAgent>) {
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

fn host_entry_is_fresh(host_entry: &Value, now_secs: i64) -> bool {
    if let Some(status) = host_entry.get("status").and_then(Value::as_str)
        && !status.eq_ignore_ascii_case("ok")
    {
        return false;
    }
    if let Some(raw_at) = host_entry.get("at").and_then(Value::as_i64) {
        let at_secs = if raw_at >= MILLIS_CUTOFF {
            raw_at / 1_000
        } else {
            raw_at
        };
        return now_secs >= at_secs && now_secs.saturating_sub(at_secs) < WORKER_FRESH_SECS;
    }
    true
}

fn collect_agents_from_doc(
    doc: &Value,
    now_secs: i64,
    dedup: &mut BTreeMap<String, ObservedAgent>,
) {
    let Some(workers) = doc
        .get("observers")
        .and_then(|o| o.get("workers"))
        .and_then(Value::as_array)
    else {
        return;
    };
    for host_entry in workers {
        if !host_entry_is_fresh(host_entry, now_secs) {
            continue;
        }
        let host = host_entry
            .get("host")
            .and_then(Value::as_str)
            .map_or("", str::trim)
            .to_owned();
        let Some(agents) = host_entry.get("agents").and_then(Value::as_array) else {
            continue;
        };
        for agent in agents {
            let Some((dedup_key, candidate)) = parse_observed_agent(&host, agent) else {
                continue;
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

fn parse_observed_agent(host: &str, agent: &Value) -> Option<(String, ObservedAgent)> {
    let status = agent
        .get("status")
        .and_then(Value::as_str)
        .map_or("", str::trim);
    if status.is_empty() || status.eq_ignore_ascii_case("closed") {
        return None;
    }
    let raw_session = agent
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let session_lower = raw_session.map(str::to_ascii_lowercase);
    let id_prefix = session_lower
        .as_ref()
        .map(|id| id.chars().take(8).collect());
    let roster_key = session_lower.as_deref().and_then(staff_roster_key);
    let raw_label = agent
        .get("label")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let label_key = raw_label.map(str::to_ascii_lowercase);
    let label_tokens = raw_label.map_or_else(Vec::new, extract_worker_tokens);
    let provider = agent
        .get("provider")
        .and_then(Value::as_str)
        .map_or("", str::trim)
        .to_owned();
    let dedup_key = session_lower.clone().or_else(|| label_key.clone())?;
    let agent_id = raw_session.or(raw_label).unwrap_or_default().to_owned();
    Some((
        dedup_key,
        ObservedAgent {
            host: host.to_owned(),
            agent_id,
            raw_id: session_lower,
            roster_key,
            id_prefix,
            label: raw_label.map(str::to_owned),
            label_key,
            label_tokens,
            provider,
            status: status.to_ascii_lowercase(),
        },
    ))
}

fn is_working_agent_status(status: &str) -> bool {
    matches!(status, "running" | "initializing" | "working" | "active")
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
                match phase {
                    p if p.is_working() => "running".clone_into(&mut agent.status),
                    LiveWorkerPhase::Waiting => "blocked".clone_into(&mut agent.status),
                    LiveWorkerPhase::Completed => "completed".clone_into(&mut agent.status),
                    _ => agent.status.clone_from(&live.status),
                }
                return Some(phase);
            }
            agent.status.clone_from(&live.status);
            None
        })
        .collect()
}

fn canonicalize_status(
    raw_status: &str,
    live_phase: Option<LiveWorkerPhase>,
    task_state: Option<&str>,
) -> String {
    if let Some(phase) = live_phase {
        return match phase {
            p if p.is_working() => "running".to_owned(),
            LiveWorkerPhase::Waiting => "blocked".to_owned(),
            LiveWorkerPhase::Completed => "completed".to_owned(),
            _ => raw_status.to_owned(),
        };
    }
    let lower = raw_status.trim().to_ascii_lowercase();
    match lower.as_str() {
        "running" | "initializing" | "working" | "active" => "running".to_owned(),
        "idle" | "waiting" => match task_state.unwrap_or("") {
            "waiting-owner" | "blocked" => "blocked".to_owned(),
            "live" | "done" | "completed" => "completed".to_owned(),
            _ => "idle".to_owned(),
        },
        "blocked" | "waiting-owner" => "blocked".to_owned(),
        "completed" | "done" => "completed".to_owned(),
        "error" | "failed" => "error".to_owned(),
        _ => lower,
    }
}

enum WorkerTopic<'a> {
    Task {
        task: &'a StaffTaskRow,
        step: String,
        pr_number: Option<i64>,
        fallback_pr_title: Option<&'a str>,
    },
    Pr {
        pr_number: i64,
        title: &'a str,
        step: String,
    },
    LedgerSummary {
        task_id: Option<String>,
        pr_number: Option<i64>,
        summary: String,
    },
}

impl WorkerTopic<'_> {
    fn with_step(mut self, run_step: &str) -> Self {
        if !run_step.is_empty() {
            match &mut self {
                Self::Task { step, .. } | Self::Pr { step, .. } => run_step.clone_into(step),
                Self::LedgerSummary { .. } => {}
            }
        }
        self
    }

    fn task_state(&self) -> Option<&str> {
        match self {
            Self::Task { task, .. } => Some(task.state.as_str()),
            Self::Pr { .. } | Self::LedgerSummary { .. } => None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AgentDuty {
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
                            pr_number: Some(pr),
                            fallback_pr_title: Some(title),
                        });
                    }
                    return Some(WorkerTopic::Pr {
                        pr_number: pr,
                        title,
                        step,
                    });
                }
            }
            return Some(WorkerTopic::Task {
                task,
                step,
                pr_number: Some(pr),
                fallback_pr_title: pr_title,
            });
        }
        pr_title.map(|title| WorkerTopic::Pr {
            pr_number: pr,
            title,
            step,
        })
    }

    fn waiting_synced_topic(&self, claim: &WaitingClaim) -> Option<WorkerTopic<'a>> {
        if let Some(task_id) = claim.task_id.as_deref()
            && let Some(task) = self.tasks_by_id.get(task_id).copied()
        {
            let fallback_pr_title = claim
                .pr
                .and_then(|pr| self.prs.pr_title_by_num.get(&pr).map(String::as_str));
            return Some(WorkerTopic::Task {
                task,
                step: String::new(),
                pr_number: claim.pr,
                fallback_pr_title,
            });
        }
        claim.pr.and_then(|pr| self.pr_topic(pr))
    }

    fn note_task_topic(&self, claim: &PrOwnerEntry) -> Option<WorkerTopic<'a>> {
        extract_task_ids_in_text(&claim.note)
            .into_iter()
            .find_map(|id| self.tasks_by_id.get(id.as_str()).copied())
            .map(|task| WorkerTopic::Task {
                task,
                step: self
                    .playbooks
                    .by_pr
                    .get(&claim.pr)
                    .cloned()
                    .unwrap_or_default(),
                pr_number: Some(claim.pr),
                fallback_pr_title: self.prs.pr_title_by_num.get(&claim.pr).map(String::as_str),
            })
    }

    fn resolve_synced(
        &self,
        agent: &ObservedAgent,
        claim: Option<&PrOwnerEntry>,
        waiting_claim: Option<&WaitingClaim>,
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
            pr_number: None,
            fallback_pr_title: None,
        })
        .or_else(|| {
            claim.and_then(|entry| {
                self.pr_topic(entry.pr)
                    .or_else(|| self.note_task_topic(entry))
            })
        })
        .or_else(|| {
            agent
                .label
                .as_deref()
                .and_then(|label| embedded_label_pr(label, self.prs))
                .and_then(|pr| self.pr_topic(pr))
        })
        .or_else(|| waiting_claim.and_then(|entry| self.waiting_synced_topic(entry)))
    }

    fn resolve_unsynced_fallback(
        claim: Option<&PrOwnerEntry>,
        waiting_claim: Option<&WaitingClaim>,
    ) -> Option<WorkerTopic<'a>> {
        if let Some(entry) = waiting_claim
            && let Some(summary) = entry.summary.as_ref()
        {
            return Some(WorkerTopic::LedgerSummary {
                task_id: entry.task_id.clone(),
                pr_number: entry.pr,
                summary: summary.clone(),
            });
        }
        if let Some(entry) = claim
            && let Some(summary) = extract_clean_summary(&entry.note)
        {
            let task_id = extract_task_ids_in_text(&entry.note).into_iter().next();
            return Some(WorkerTopic::LedgerSummary {
                task_id,
                pr_number: Some(entry.pr),
                summary,
            });
        }
        None
    }
}

pub(crate) fn resolve_agents_with_data(
    agents: &mut [ObservedAgent],
    data: &LoadedWorkboardData,
    presence: Option<&LivePresenceSnapshot>,
) -> ResolvedWorkerRoster {
    let live_phases = overlay_live_presence(agents, presence);
    resolve_with_phases(agents, &live_phases, data)
}

pub(crate) fn resolve_with_phases(
    agents: &[ObservedAgent],
    live_phases: &[Option<LiveWorkerPhase>],
    data: &LoadedWorkboardData,
) -> ResolvedWorkerRoster {
    let index = TopicIndex {
        tasks_by_id: data
            .tasks
            .iter()
            .map(|task| (task.id.as_str(), task))
            .collect(),
        tasks_by_worker: index_tasks_by_worker(&data.tasks),
        prs: &data.prs,
        playbooks: &data.playbooks,
        owners: &data.owners,
        waiting: &data.waiting,
    };
    let mut assigned_task_ids = BTreeSet::new();
    let mut workers = Vec::with_capacity(agents.len());
    let mut used_playbook_workers = BTreeSet::new();

    for (idx, agent) in agents.iter().enumerate() {
        let live_phase = live_phases.get(idx).copied().flatten();
        let resolved = resolve_one_worker(
            agent,
            live_phase,
            &index,
            &data.copies,
            &mut used_playbook_workers,
            &mut assigned_task_ids,
        );
        workers.push(resolved);
    }

    ResolvedWorkerRoster {
        workers,
        assigned_task_ids,
    }
}

fn resolve_one_worker(
    agent: &ObservedAgent,
    live_phase: Option<LiveWorkerPhase>,
    index: &TopicIndex<'_>,
    copy_map: &BTreeMap<String, StaffCopyRow>,
    used_playbook_workers: &mut BTreeSet<String>,
    assigned_task_ids: &mut BTreeSet<String>,
) -> ResolvedWorker {
    let pr_claim = index.owners.claim_for(agent);
    let waiting_claim = index.waiting.claim_for(agent);
    let duty = agent_duty(agent, pr_claim);
    let mut topic = index.resolve_synced(agent, pr_claim, waiting_claim);
    if topic.is_none()
        && is_working_agent_status(&agent.status)
        && agent.label_key.as_deref() == Some("rsh")
    {
        topic = claim_next_playbook_task(index, used_playbook_workers);
    }
    if topic.is_none() {
        topic = TopicIndex::resolve_unsynced_fallback(pr_claim, waiting_claim);
    }

    let status = canonicalize_status(
        &agent.status,
        live_phase,
        topic.as_ref().and_then(WorkerTopic::task_state),
    );
    if status == "running"
        && let Some(WorkerTopic::Task { task, .. }) = &topic
    {
        assigned_task_ids.insert(task.id.clone());
    }
    let projection = index.project_topic(topic, duty, pr_claim, copy_map);

    ResolvedWorker {
        host: agent.host.clone(),
        agent_id: agent.agent_id.clone(),
        roster_key: agent.roster_key,
        label: agent.label.clone(),
        provider: agent.provider.clone(),
        status,
        live_phase,
        live_action: live_phase.map(LiveWorkerPhase::plain_english_action),
        task_id: projection.task_id,
        pr_number: projection.pr_number,
        owner_title: projection.owner_title,
        owner_detail: projection.owner_detail,
        staff_task_title: projection.staff_task_title,
        staff_fallback_title: projection.staff_fallback_title,
        task_bug_hint: projection.task_bug_hint,
        task_stage_hint: projection.task_stage_hint,
    }
}

struct TaskTopicInput<'a> {
    task: &'a StaffTaskRow,
    step_override: String,
    explicit_pr: Option<i64>,
    fallback_pr_title: Option<&'a str>,
    duty: AgentDuty,
    pr_claim: Option<&'a PrOwnerEntry>,
}

struct TopicProjection {
    task_id: Option<String>,
    pr_number: Option<i64>,
    owner_title: Option<String>,
    owner_detail: Option<String>,
    staff_task_title: Option<String>,
    staff_fallback_title: Option<String>,
    task_bug_hint: BugHint,
    task_stage_hint: String,
}

impl TopicIndex<'_> {
    fn project_topic(
        &self,
        topic: Option<WorkerTopic<'_>>,
        duty: AgentDuty,
        pr_claim: Option<&PrOwnerEntry>,
        copy_map: &BTreeMap<String, StaffCopyRow>,
    ) -> TopicProjection {
        match topic {
            Some(WorkerTopic::Task {
                task,
                step,
                pr_number,
                fallback_pr_title,
            }) => self.project_task_topic(
                TaskTopicInput {
                    task,
                    step_override: step,
                    explicit_pr: pr_number,
                    fallback_pr_title,
                    duty,
                    pr_claim,
                },
                copy_map,
            ),
            Some(WorkerTopic::Pr {
                pr_number,
                title,
                step,
            }) => {
                let owner_title = Some(title.to_owned());
                let owner_detail = build_owner_detail(
                    Some(pr_number),
                    None,
                    pr_claim.and_then(|c| extract_clean_summary(&c.note)),
                    owner_title.as_deref(),
                );
                TopicProjection {
                    task_id: None,
                    pr_number: Some(pr_number),
                    owner_title,
                    owner_detail,
                    staff_task_title: Some(title.to_owned()),
                    staff_fallback_title: None,
                    task_bug_hint: worker_bug_hint(duty, std::iter::once(title)),
                    task_stage_hint: worker_stage_hint(duty, step, PrPresence::None, "building"),
                }
            }
            Some(WorkerTopic::LedgerSummary {
                task_id,
                pr_number,
                summary,
            }) => {
                let owner_title = match task_id.as_deref() {
                    Some(tid)
                        if !summary
                            .to_ascii_uppercase()
                            .starts_with(&tid.to_ascii_uppercase()) =>
                    {
                        Some(format!("{tid} {summary}"))
                    }
                    _ => Some(summary.clone()),
                };
                let owner_detail =
                    build_owner_detail(pr_number, None, None, owner_title.as_deref());
                TopicProjection {
                    task_id,
                    pr_number,
                    owner_title,
                    owner_detail,
                    staff_task_title: Some(capitalize_first(&summary)),
                    staff_fallback_title: None,
                    task_bug_hint: worker_bug_hint(duty, std::iter::once(summary.as_str())),
                    task_stage_hint: worker_stage_hint(
                        duty,
                        String::new(),
                        PrPresence::None,
                        "building",
                    ),
                }
            }
            None => TopicProjection {
                task_id: None,
                pr_number: pr_claim.map(|c| c.pr),
                owner_title: None,
                owner_detail: build_owner_detail(pr_claim.map(|c| c.pr), None, None, None),
                staff_task_title: None,
                staff_fallback_title: None,
                task_bug_hint: BugHint::Normal,
                task_stage_hint: worker_stage_hint(duty, String::new(), PrPresence::None, ""),
            },
        }
    }

    fn project_task_topic(
        &self,
        input: TaskTopicInput<'_>,
        copy_map: &BTreeMap<String, StaffCopyRow>,
    ) -> TopicProjection {
        let TaskTopicInput {
            task,
            step_override,
            explicit_pr,
            fallback_pr_title,
            duty,
            pr_claim,
        } = input;
        let pr_summary = self.prs.by_task.get(&task.id);
        let pr_number = explicit_pr.or_else(|| {
            pr_summary.and_then(|s| s.open_pr_number.or_else(|| s.pr_numbers.first().copied()))
        });
        let staff_title = matching_copy(task, copy_map)
            .map_or_else(|| task.title.clone(), |copy| copy.staff_title.clone());
        let step = if step_override.is_empty() {
            resolve_playbook_step(&task.id, pr_summary, self.playbooks)
        } else {
            step_override
        };
        let pr_presence = pr_summary.map_or(PrPresence::None, |pr| pr.pr_presence);
        let fallback = fallback_pr_title
            .or_else(|| {
                pr_summary
                    .into_iter()
                    .flat_map(|pr| pr.pr_numbers.iter())
                    .find_map(|n| self.prs.pr_title_by_num.get(n).map(String::as_str))
            })
            .map(str::to_owned);
        let pr_titles = fallback_pr_title.into_iter().chain(
            pr_summary
                .into_iter()
                .flat_map(|pr| pr.pr_numbers.iter())
                .filter_map(|n| self.prs.pr_title_by_num.get(n))
                .map(String::as_str),
        );
        let bug_hint = worker_bug_hint(duty, std::iter::once(task.title.as_str()).chain(pr_titles));
        let owner_title = non_empty_trimmed(&task.title)
            .map(str::to_owned)
            .or_else(|| fallback.clone());
        let owner_detail = build_owner_detail(
            pr_number,
            non_empty_trimmed(&task.next),
            pr_claim.and_then(|c| extract_clean_summary(&c.note)),
            owner_title.as_deref(),
        );
        TopicProjection {
            task_id: Some(task.id.clone()),
            pr_number,
            owner_title,
            owner_detail,
            staff_task_title: Some(staff_title),
            staff_fallback_title: fallback,
            task_bug_hint: bug_hint,
            task_stage_hint: worker_stage_hint(duty, step, pr_presence, &task.state),
        }
    }
}

fn non_empty_trimmed(raw: &str) -> Option<&str> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then_some(trimmed)
}

fn capitalize_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => {
            let mut out = first.to_uppercase().to_string();
            out.push_str(chars.as_str());
            out
        }
        None => String::new(),
    }
}

fn build_owner_detail(
    pr_number: Option<i64>,
    task_next: Option<&str>,
    note_summary: Option<String>,
    owner_title: Option<&str>,
) -> Option<String> {
    let mut parts = Vec::new();
    if let Some(pr) = pr_number {
        parts.push(format!("#{pr}"));
    }
    if let Some(next) = task_next {
        if owner_title.is_none_or(|title| !title.eq_ignore_ascii_case(next)) {
            parts.push(next.to_owned());
        }
    } else if let Some(note) = note_summary
        && owner_title.is_none_or(|title| !title.eq_ignore_ascii_case(&note))
    {
        parts.push(note);
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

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

fn worker_bug_hint<'t>(duty: AgentDuty, titles: impl IntoIterator<Item = &'t str>) -> BugHint {
    if duty != AgentDuty::Checker && titles.into_iter().any(title_signals_bug) {
        BugHint::Bug
    } else {
        BugHint::Normal
    }
}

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

pub(crate) fn code_duty(code: &str) -> AgentDuty {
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

pub(crate) fn note_duty(note: &str) -> AgentDuty {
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

fn embedded_label_pr(label: &str, prs: &PrLookup) -> Option<i64> {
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
        .find(|pr| prs.contains_pr(*pr))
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
                pr_number: run.pr_number,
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

pub(crate) fn extract_worker_tokens(raw: &str) -> Vec<String> {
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
    if !bytes[..8].iter().all(u8::is_ascii_hexdigit) {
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

pub(crate) fn resolve_playbook_step(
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pr_owner_note_extracts_embedded_agent_hex_and_worker_code() {
        let claims = vec![PrOwnerClaim {
            pr: 3041,
            owner_ids: vec!["main".to_owned(), String::new()],
            note: "#3041 agent 3cc29087 note WPRO1 Combines-with links on product detail"
                .to_owned(),
            at_secs: 1_797_500_000,
        }];
        let lookup = index_pr_owners(claims);
        assert_eq!(lookup.by_session.get("3cc29087").map(|e| e.pr), Some(3041));
        assert_eq!(lookup.by_worker.get("wpro1").map(|e| e.pr), Some(3041));
        assert_eq!(
            note_duty("#3041 agent 3cc29087 note WPRO1 Combines-with links"),
            AgentDuty::Implementer
        );
        assert_eq!(
            note_duty("#3046 agent b7664cc9 note R3046 review booking confirmation"),
            AgentDuty::Checker
        );
    }

    #[test]
    fn ledger_claims_parse_both_directions_and_clean_summaries() {
        let raw = "\
2026-12-18T06:00:00Z\tmain->WWRAP1\tLAUNCH\tW1591 grid text wrap per column + Wrap all (a115edef)\t-\n\
2026-12-18T06:01:00Z\tmain->WPR4\tLAUNCH\tW1568 extra protection check (9823d8a0)\t-\n\
2026-12-18T06:02:00Z\tmain->WPRO1\tGO\tW1452 #3041 Combines-with links on product detail\t-\n\
2026-12-18T06:03:00Z\tmain->main\tPR-OWNER\t#2817 agent 0427855b note W2817f Fix booking date picker\t-\n\
2026-12-18T06:04:00Z\tmain->main\tPR-OWNER\t#3046 agent b7664cc9 note R3046 Review hotel voucher print\t-\n\
2026-12-18T06:05:00Z\tWPR4->main\tPLAN\tW1568\t-\n";
        let lookup = parse_waiting_tsv_claims(raw);

        let wwrap = lookup.by_worker.get("wwrap1").expect("wwrap1");
        assert_eq!(wwrap.task_id.as_deref(), Some("W1591"));
        assert_eq!(
            wwrap.summary.as_deref(),
            Some("grid text wrap per column + Wrap all")
        );
        assert_eq!(lookup.by_session.get("a115edef"), Some(wwrap));

        let wpr4 = lookup.by_worker.get("wpr4").expect("wpr4");
        assert_eq!(wpr4.task_id.as_deref(), Some("W1568"));
        assert_eq!(wpr4.summary.as_deref(), Some("extra protection check"));
        assert_eq!(
            lookup
                .by_session
                .get("9823d8a0")
                .and_then(|c| c.task_id.as_deref()),
            Some("W1568")
        );

        let wpro1 = lookup.by_worker.get("wpro1").expect("wpro1");
        assert_eq!(wpro1.task_id.as_deref(), Some("W1452"));
        assert_eq!(wpro1.pr, Some(3041));

        let w2817 = lookup.by_session.get("0427855b").expect("0427855b");
        assert_eq!(w2817.pr, Some(2817));
        assert_eq!(lookup.by_worker.get("w2817f"), Some(w2817));

        let r3046 = lookup.by_session.get("b7664cc9").expect("b7664cc9");
        assert_eq!(r3046.pr, Some(3046));
        assert_eq!(lookup.by_worker.get("r3046"), Some(r3046));
    }

    #[test]
    fn col5_waits_ref_extracts_task_id_when_body_omits_it() {
        let raw = "2026-12-18T06:10:00Z\tmain->WWRAP1\tLAUNCH\tGrid text wrap per column + Wrap all (a115edef)\tW1591\n";
        let lookup = parse_waiting_tsv_claims(raw);
        let claim = lookup.by_worker.get("wwrap1").expect("wwrap1");
        assert_eq!(claim.task_id.as_deref(), Some("W1591"));
        assert_eq!(
            claim.summary.as_deref(),
            Some("Grid text wrap per column + Wrap all")
        );
    }
}
