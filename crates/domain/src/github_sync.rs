//! Pure GitHub workboard reconciliation, PR state transitions, and UTC ISO formatting.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;

/// Default GitHub open PR fetch cap; reaching this count refuses partial sync.
pub const DEFAULT_OPEN_PR_LIMIT: usize = 500;

/// Stored PR state loaded from `coord.sqlite` before reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredPrSnapshot {
    /// Pull request number.
    pub n: i64,
    /// Linked tracker task identifier (empty when unlinked).
    pub task: String,
    /// Pull request title.
    pub title: String,
    /// Stored state (`open`, `merged`, `closed`).
    pub state: String,
    /// Whether the PR is a draft.
    pub draft: DraftStatus,
    /// GitHub merge state status (`CLEAN`, `DIRTY`, `BLOCKED`, etc.).
    pub merge_state: String,
    /// Summarized required check state (`success`, `failure`, `pending`, etc.).
    pub checks: String,
    /// Head branch name.
    pub branch: String,
    /// Base branch name.
    pub base: String,
    /// Last updated ISO-8601 timestamp.
    pub pushed: String,
    /// Current PR head commit SHA (`headRefOid`) when open.
    pub head_sha: String,
    /// Merge commit SHA when merged.
    pub merged_sha: String,
    /// Merge ISO-8601 timestamp when merged.
    pub merged_at: String,
    /// Live deployed commit short SHA, if deployed.
    pub live: String,
}

/// Stored task state loaded from `coord.sqlite` before reconciliation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StoredTaskSnapshot {
    /// Tracker task identifier (for example `W1526`).
    pub id: String,
    /// Task title.
    pub title: String,
    /// Lane assignment (`main`, `pp`, `acct`, `-`).
    pub lane: String,
    /// Assigned worker or owner.
    pub who: String,
    /// Next step description.
    pub next: String,
    /// Explicit waits string.
    pub waits: String,
    /// Current tracker state (`untriaged`, `building`, `review`, `merged`, `live`, etc.).
    pub state: String,
    /// Optional ETA text.
    pub eta: String,
    /// Creation ISO-8601 timestamp.
    pub created: String,
    /// Last touched ISO-8601 timestamp.
    pub touched: String,
}

/// Explicit draft status enum (avoids boolean parameters per workspace clippy policy).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum DraftStatus {
    /// Pull request is marked as draft.
    Draft,
    /// Pull request is ready for review.
    Ready,
}

impl DraftStatus {
    /// Convert to boolean for `SQLite`/JSON serialization.
    pub const fn is_draft(self) -> bool {
        matches!(self, Self::Draft)
    }

    /// Construct from a `SQLite` integer column (`0` = ready, non-zero = draft).
    pub const fn from_sqlite_int(value: i64) -> Self {
        if value != 0 { Self::Draft } else { Self::Ready }
    }
}

impl From<bool> for DraftStatus {
    fn from(value: bool) -> Self {
        if value { Self::Draft } else { Self::Ready }
    }
}

/// One open PR fetched from `gh pr list`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedOpenPr {
    /// Pull request number.
    pub number: i64,
    /// Pull request title.
    pub title: String,
    /// Draft flag.
    pub draft: DraftStatus,
    /// GitHub `mergeStateStatus`.
    pub merge_state: String,
    /// Required check (`ci-required`) conclusion or status, lowercased.
    pub checks: String,
    /// Head branch name.
    pub branch: String,
    /// Base branch name.
    pub base: String,
    /// Current PR head commit SHA (`headRefOid`).
    pub head_sha: String,
    /// GitHub `updatedAt` ISO-8601 string.
    pub updated_at: String,
}

/// One closed or merged PR fetched from `gh pr view`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FetchedClosedPr {
    /// Pull request number.
    pub number: i64,
    /// Lowercased GitHub state (`merged` or `closed`).
    pub state: String,
    /// Pull request title.
    pub title: String,
    /// Merge commit OID when merged.
    pub merged_sha: String,
    /// Merge timestamp ISO-8601 string when merged.
    pub merged_at: String,
    /// Head branch name.
    pub branch: String,
    /// Base branch name.
    pub base: String,
    /// GitHub `updatedAt` ISO-8601 string.
    pub updated_at: String,
}

/// Validation or truncation error preventing workboard sync writes.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SyncReconcileError {
    /// Open PR fetch hit `open_pr_limit`, indicating potential truncation.
    #[error("gh pr list reached limit {limit} ({count}); refusing partial sync")]
    OpenPrLimitReached {
        /// Observed open PR count.
        count: usize,
        /// Configured cap.
        limit: usize,
    },
    /// Invalid PR number (`<= 0`).
    #[error("invalid PR number: {0}")]
    InvalidPrNumber(i64),
    /// Invalid `owner/repo` string.
    #[error("invalid GitHub repository: {0}")]
    InvalidRepository(String),
}

/// Pure reconciliation result ready to persist in one O(1)-statement batch transaction.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconciledSyncBatch {
    /// PR rows to upsert in one `json_each(?)` statement.
    pub prs: Vec<StoredPrSnapshot>,
    /// New or state-promoted tasks to upsert in one `json_each(?)` statement.
    pub tasks: Vec<StoredTaskSnapshot>,
    /// Number of newly created untriaged tasks.
    pub new_tasks_created: usize,
    /// Number of tasks promoted to `merged`.
    pub tasks_promoted_merged: usize,
    /// Number of tasks updated with closed-without-merge next step.
    pub tasks_marked_closed_pr: usize,
    /// Number of auto-minted duplicate tasks dropped after their PR moved to the task it names.
    pub duplicate_tasks_retired: usize,
}

/// Validate a GitHub `owner/repo` slug without shell metacharacters.
///
/// # Errors
///
/// Returns [`SyncReconcileError::InvalidRepository`] when `raw` is not a clean `owner/repo` slug.
pub fn validate_github_repo(raw: &str) -> Result<String, SyncReconcileError> {
    let trimmed = raw.trim();
    let Some((owner, repo)) = trimmed.split_once('/') else {
        return Err(SyncReconcileError::InvalidRepository(trimmed.to_owned()));
    };
    if owner.is_empty()
        || repo.is_empty()
        || repo.contains('/')
        || !is_valid_slug_part(owner)
        || !is_valid_slug_part(repo)
    {
        return Err(SyncReconcileError::InvalidRepository(trimmed.to_owned()));
    }
    Ok(trimmed.to_owned())
}

/// Classify a PR branch into its coordinator lane (matching `work.py::lane_of`).
pub fn lane_of_branch(branch: &str) -> &'static str {
    for (prefix, lane) in [
        ("pp/", "pp"),
        ("accounting/", "acct"),
        ("itinerary/", "main"),
        ("main-", "main"),
        ("dependabot/", "main"),
    ] {
        if branch.starts_with(prefix) {
            return lane;
        }
    }
    "-"
}

/// Pending GitHub Actions workflow run statuses matching `train_ci.py`.
pub const REQUIRED_CI_PENDING_STATUSES: [&str; 5] =
    ["in_progress", "pending", "queued", "requested", "waiting"];

/// Completed GitHub Actions workflow run conclusions matching `train_ci.py`.
pub const REQUIRED_CI_COMPLETED_CONCLUSIONS: [&str; 10] = [
    "success",
    "failure",
    "error",
    "timed_out",
    "action_required",
    "cancelled",
    "stale",
    "startup_failure",
    "neutral",
    "skipped",
];

/// One `ci-required.yml` workflow run returned by `gh run list --commit <head>`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RequiredCiRun {
    /// GitHub Actions workflow run database ID.
    pub database_id: i64,
    /// Monotonically increasing workflow run number.
    pub number: i64,
    /// Attempt number within this run.
    pub attempt: i64,
    /// Workflow run status (`completed`, `in_progress`, `queued`, ...).
    pub status: String,
    /// Workflow run conclusion (`success`, `failure`, `cancelled`, `skipped`, or `""` when pending).
    pub conclusion: String,
    /// 40-char lowercase hex head SHA of the run.
    pub head_sha: String,
}

/// Select the newest non-skipped, non-cancelled `ci-required.yml` run at `expected_head`.
///
/// Mirrors `~/coord/bin/train_ci.py::latest_run` (`evidence()`):
/// - validates exact 40-hex `expected_head` and rejects mismatched heads, invalid status/conclusion
///   pairs, non-positive IDs/numbers/attempts, or conflicting run identities/attempts;
/// - per run `number`, takes the newest attempt; if that attempt is `cancelled`, falls back to
///   that same run's newest non-cancelled attempt (so a cancelled re-run never hides an earlier
///   failed attempt of the same run);
/// - runs whose attempts are all `cancelled` yield no evidence;
/// - ignores `skipped` runs and returns the remaining run with the highest `number`.
///
/// # Errors
///
/// Returns an error string when `expected_head` or any run record contains invalid or conflicting evidence.
pub fn select_latest_required_ci_run(
    runs: &[RequiredCiRun],
    expected_head: &str,
) -> Result<Option<RequiredCiRun>, String> {
    if !is_sha40(expected_head) {
        return Err("invalid CI head".to_owned());
    }
    let mut seen_attempts: BTreeMap<(i64, i64), &RequiredCiRun> = BTreeMap::new();
    let mut newest_attempts: BTreeMap<i64, &RequiredCiRun> = BTreeMap::new();
    let mut numbers_by_id: BTreeMap<i64, i64> = BTreeMap::new();

    for row in runs {
        if row.head_sha != expected_head {
            return Err("PR CI returned an invalid or different head".to_owned());
        }
        if row.database_id <= 0 || row.number <= 0 || row.attempt <= 0 {
            return Err("invalid PR CI run number or attempt".to_owned());
        }
        let valid_pair = (row.status == "completed"
            && REQUIRED_CI_COMPLETED_CONCLUSIONS.contains(&row.conclusion.as_str()))
            || (REQUIRED_CI_PENDING_STATUSES.contains(&row.status.as_str())
                && row.conclusion.is_empty());
        if !valid_pair {
            return Err("invalid PR CI status or conclusion".to_owned());
        }
        if let Some(&existing_num) = numbers_by_id.get(&row.database_id) {
            if existing_num != row.number {
                return Err("conflicting PR CI run identity".to_owned());
            }
        } else {
            numbers_by_id.insert(row.database_id, row.number);
        }
        if let Some(prev) = newest_attempts.get(&row.number)
            && prev.database_id != row.database_id
        {
            return Err("conflicting PR CI run numbers".to_owned());
        }
        if let Some(&duplicate) = seen_attempts.get(&(row.number, row.attempt)) {
            if duplicate != row {
                return Err("conflicting PR CI attempt results".to_owned());
            }
        } else {
            seen_attempts.insert((row.number, row.attempt), row);
        }
        let replace = newest_attempts
            .get(&row.number)
            .is_none_or(|prev| row.attempt > prev.attempt);
        if replace {
            newest_attempts.insert(row.number, row);
        }
    }

    let effective = newest_attempts.into_iter().filter_map(|(number, row)| {
        if row.conclusion != "cancelled" {
            return Some(row);
        }
        seen_attempts
            .range((number, 1)..=(number, i64::MAX))
            .map(|(_, attempt_row)| *attempt_row)
            .filter(|attempt_row| attempt_row.conclusion != "cancelled")
            .max_by_key(|attempt_row| attempt_row.attempt)
    });

    Ok(effective
        .filter(|row| row.conclusion != "skipped")
        .max_by_key(|row| row.number)
        .cloned())
}

/// Select the decisive `ci-required` check status/conclusion from a PR `statusCheckRollup` slice,
/// ignoring `skipped` and `cancelled` runs, and failing closed to a failing conclusion if both a
/// failure and a success coexist alongside a cancelled run (where rollup order lacks run numbers).
pub fn select_rollup_required_check(checks: &[(&str, &str)]) -> String {
    let normalized: Vec<String> = checks
        .iter()
        .filter(|(name, _)| *name == "ci-required")
        .map(|(_, state)| state.trim().to_ascii_lowercase())
        .filter(|state| !state.is_empty())
        .collect();
    let has_cancelled = normalized.iter().any(|state| state == "cancelled");
    let decisive: Vec<&str> = normalized
        .iter()
        .map(String::as_str)
        .filter(|&state| state != "skipped" && state != "cancelled")
        .collect();
    if has_cancelled
        && let Some(&failing) = decisive.iter().rev().find(|&&state| {
            matches!(
                state,
                "failure" | "error" | "timed_out" | "action_required" | "startup_failure"
            )
        })
    {
        return failing.to_owned();
    }
    decisive.last().copied().unwrap_or_default().to_owned()
}

fn is_sha40(raw: &str) -> bool {
    raw.len() == 40
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Return sorted PR numbers that were previously `open` (or empty-state) but are no longer open.
pub fn missing_open_prs(
    existing_prs: &[StoredPrSnapshot],
    fetched_open: &[FetchedOpenPr],
) -> Vec<i64> {
    let open_now: BTreeSet<i64> = fetched_open.iter().map(|pr| pr.number).collect();
    let mut missing: Vec<i64> = existing_prs
        .iter()
        .filter(|pr| (pr.state.is_empty() || pr.state == "open") && !open_now.contains(&pr.n))
        .map(|pr| pr.n)
        .collect();
    missing.sort_unstable();
    missing.dedup();
    missing
}

/// Reconcile fetched GitHub open & newly-closed PRs against stored workboard state in O(N log N).
///
/// # Errors
///
/// Returns [`SyncReconcileError::OpenPrLimitReached`] when the open PR list hits `open_pr_limit`,
/// or [`SyncReconcileError::InvalidPrNumber`] when any fetched PR number is not positive.
pub fn reconcile_workboard_sync(
    existing_tasks: &[StoredTaskSnapshot],
    existing_prs: &[StoredPrSnapshot],
    fetched_open: &[FetchedOpenPr],
    fetched_closed: &[FetchedClosedPr],
    open_pr_limit: usize,
    now_iso: &str,
) -> Result<ReconciledSyncBatch, SyncReconcileError> {
    if open_pr_limit == 0 || fetched_open.len() >= open_pr_limit {
        return Err(SyncReconcileError::OpenPrLimitReached {
            count: fetched_open.len(),
            limit: open_pr_limit,
        });
    }

    let mut pr_by_num: BTreeMap<i64, StoredPrSnapshot> =
        existing_prs.iter().cloned().map(|pr| (pr.n, pr)).collect();
    let mut task_by_id: BTreeMap<String, StoredTaskSnapshot> = existing_tasks
        .iter()
        .cloned()
        .map(|task| (task.id.clone(), task))
        .collect();

    let mut updated_prs: BTreeMap<i64, StoredPrSnapshot> = BTreeMap::new();
    let mut updated_tasks: BTreeMap<String, StoredTaskSnapshot> = BTreeMap::new();
    let open_counts = apply_open_prs(
        fetched_open,
        now_iso,
        &mut pr_by_num,
        &mut task_by_id,
        &mut updated_prs,
        &mut updated_tasks,
    )?;
    apply_closed_prs(fetched_closed, &mut pr_by_num, &mut updated_prs)?;
    let (tasks_promoted_merged, tasks_marked_closed_pr) =
        promote_completed_tasks(&pr_by_num, &task_by_id, now_iso, &mut updated_tasks);

    Ok(ReconciledSyncBatch {
        prs: updated_prs.into_values().collect(),
        tasks: updated_tasks.into_values().collect(),
        new_tasks_created: open_counts.created,
        duplicate_tasks_retired: open_counts.duplicates_retired,
        tasks_promoted_merged,
        tasks_marked_closed_pr,
    })
}

fn apply_open_prs(
    fetched_open: &[FetchedOpenPr],
    now_iso: &str,
    pr_by_num: &mut BTreeMap<i64, StoredPrSnapshot>,
    task_by_id: &mut BTreeMap<String, StoredTaskSnapshot>,
    updated_prs: &mut BTreeMap<i64, StoredPrSnapshot>,
    updated_tasks: &mut BTreeMap<String, StoredTaskSnapshot>,
) -> Result<OpenPrTaskCounts, SyncReconcileError> {
    let mut next_w_num = next_task_sequence(task_by_id);
    let mut counts = OpenPrTaskCounts::default();
    for open in fetched_open {
        if open.number < 1 {
            return Err(SyncReconcileError::InvalidPrNumber(open.number));
        }
        let existing = pr_by_num.get(&open.number).cloned();
        let named = named_live_tasks(open, task_by_id);
        let linked = existing
            .as_ref()
            .map(|pr| pr.task.clone())
            .filter(|task| !task.is_empty());
        let task_id = if let Some(current) = linked {
            match duplicate_parent(
                &current,
                open,
                existing.as_ref(),
                &named,
                pr_by_num,
                task_by_id,
            ) {
                Some(parent) => {
                    retire_duplicate_task(
                        &current,
                        &parent,
                        open.number,
                        now_iso,
                        task_by_id,
                        updated_tasks,
                    );
                    counts.duplicates_retired = counts.duplicates_retired.saturating_add(1);
                    parent
                }
                None => current,
            }
        } else if let Some(parent) = named.first() {
            parent.clone()
        } else {
            let id = format!("W{next_w_num}");
            next_w_num = next_w_num.saturating_add(1);
            let new_task = StoredTaskSnapshot {
                id: id.clone(),
                title: open.title.clone(),
                lane: lane_of_branch(&open.branch).to_owned(),
                who: String::new(),
                next: "triage: give an owner and next step".to_owned(),
                waits: String::new(),
                state: "untriaged".to_owned(),
                eta: String::new(),
                created: now_iso.to_owned(),
                touched: open.updated_at.clone(),
            };
            task_by_id.insert(id.clone(), new_task.clone());
            updated_tasks.insert(id.clone(), new_task);
            counts.created = counts.created.saturating_add(1);
            id
        };
        let row = StoredPrSnapshot {
            n: open.number,
            task: task_id,
            title: open.title.clone(),
            state: "open".to_owned(),
            draft: open.draft,
            merge_state: open.merge_state.clone(),
            checks: open.checks.clone(),
            branch: open.branch.clone(),
            base: open.base.clone(),
            pushed: open.updated_at.clone(),
            head_sha: open.head_sha.clone(),
            merged_sha: existing
                .as_ref()
                .map_or_else(String::new, |p| p.merged_sha.clone()),
            merged_at: existing
                .as_ref()
                .map_or_else(String::new, |p| p.merged_at.clone()),
            live: existing.map_or_else(String::new, |p| p.live),
        };
        pr_by_num.insert(open.number, row.clone());
        updated_prs.insert(open.number, row);
    }
    Ok(counts)
}

/// Tasks created and duplicate auto-tasks retired while linking open PRs.
#[derive(Debug, Default, Clone, Copy)]
struct OpenPrTaskCounts {
    created: usize,
    duplicates_retired: usize,
}

/// Explicit `W####` task identifiers written in `text`, in order of first appearance.
///
/// Matches are case-insensitive and word-bounded, so `(W1526)`, `feat/w1540-price` and
/// `W1567, resume of #2560` all count while `AW12` or `w12abc` do not.
pub(crate) fn referenced_task_ids(text: &str) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for caps in TASK_REF_RE.captures_iter(text) {
        let Some(num) = caps.get(1).and_then(|m| m.as_str().parse::<u64>().ok()) else {
            continue;
        };
        let id = format!("W{num}");
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    ids
}

static TASK_REF_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\bw(\d{1,9})\b").expect("valid task reference regex"));

/// Existing, non-dropped tasks named by the PR title first, then its branch name.
fn named_live_tasks(
    open: &FetchedOpenPr,
    task_by_id: &BTreeMap<String, StoredTaskSnapshot>,
) -> Vec<String> {
    let mut named: Vec<String> = Vec::new();
    for id in referenced_task_ids(&open.title)
        .into_iter()
        .chain(referenced_task_ids(&open.branch))
    {
        let alive = task_by_id
            .get(&id)
            .is_some_and(|task| task.state != "dropped");
        if alive && !named.contains(&id) {
            named.push(id);
        }
    }
    named
}

/// The task an open PR should move to when its current task is an auto-minted duplicate.
///
/// The current task counts as a duplicate only when it holds just this PR, carries the PR's
/// own title (the shape sync gives a minted task), and is not itself named by the PR, while
/// the PR names another existing, non-dropped task.
fn duplicate_parent(
    current: &str,
    open: &FetchedOpenPr,
    existing: Option<&StoredPrSnapshot>,
    named: &[String],
    pr_by_num: &BTreeMap<i64, StoredPrSnapshot>,
    task_by_id: &BTreeMap<String, StoredTaskSnapshot>,
) -> Option<String> {
    if named.iter().any(|id| id == current) {
        return None;
    }
    let parent = named.first()?;
    let task = task_by_id.get(current)?;
    let title_matches = same_title(&task.title, &open.title)
        || existing.is_some_and(|pr| same_title(&task.title, &pr.title));
    if !title_matches {
        return None;
    }
    let mut linked = pr_by_num.values().filter(|pr| pr.task == current);
    let only_this_pr =
        linked.next().is_some_and(|pr| pr.n == open.number) && linked.next().is_none();
    only_this_pr.then(|| parent.clone())
}

fn same_title(left: &str, right: &str) -> bool {
    let norm = |raw: &str| {
        raw.split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_lowercase()
    };
    !left.trim().is_empty() && norm(left) == norm(right)
}

/// Mark an emptied auto-duplicate task `dropped`, pointing at the task that took its PR.
fn retire_duplicate_task(
    duplicate: &str,
    parent: &str,
    pr_number: i64,
    now_iso: &str,
    task_by_id: &mut BTreeMap<String, StoredTaskSnapshot>,
    updated_tasks: &mut BTreeMap<String, StoredTaskSnapshot>,
) {
    let Some(task) = task_by_id.get_mut(duplicate) else {
        return;
    };
    if task.state == "dropped" {
        return;
    }
    "dropped".clone_into(&mut task.state);
    task.next = format!("duplicate of {parent}: PR #{pr_number} moved there");
    now_iso.clone_into(&mut task.touched);
    updated_tasks.insert(duplicate.to_owned(), task.clone());
}

fn apply_closed_prs(
    fetched_closed: &[FetchedClosedPr],
    pr_by_num: &mut BTreeMap<i64, StoredPrSnapshot>,
    updated_prs: &mut BTreeMap<i64, StoredPrSnapshot>,
) -> Result<(), SyncReconcileError> {
    for closed in fetched_closed {
        if closed.number < 1 {
            return Err(SyncReconcileError::InvalidPrNumber(closed.number));
        }
        let existing = pr_by_num.get(&closed.number);
        let row = StoredPrSnapshot {
            n: closed.number,
            task: existing.map_or_else(String::new, |p| p.task.clone()),
            title: closed.title.clone(),
            state: closed.state.to_ascii_lowercase(),
            draft: existing.map_or(DraftStatus::Ready, |p| p.draft),
            merge_state: existing.map_or_else(String::new, |p| p.merge_state.clone()),
            checks: existing.map_or_else(String::new, |p| p.checks.clone()),
            branch: closed.branch.clone(),
            base: closed.base.clone(),
            pushed: closed.updated_at.clone(),
            head_sha: existing.map_or_else(String::new, |p| p.head_sha.clone()),
            merged_sha: closed.merged_sha.clone(),
            merged_at: closed.merged_at.clone(),
            live: existing.map_or_else(String::new, |p| p.live.clone()),
        };
        pr_by_num.insert(closed.number, row.clone());
        updated_prs.insert(closed.number, row);
    }
    Ok(())
}

fn promote_completed_tasks(
    pr_by_num: &BTreeMap<i64, StoredPrSnapshot>,
    task_by_id: &BTreeMap<String, StoredTaskSnapshot>,
    now_iso: &str,
    updated_tasks: &mut BTreeMap<String, StoredTaskSnapshot>,
) -> (usize, usize) {
    let mut pr_states_by_task: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for pr in pr_by_num.values() {
        if !pr.task.is_empty() {
            pr_states_by_task
                .entry(pr.task.as_str())
                .or_default()
                .push(pr.state.as_str());
        }
    }

    let mut tasks_promoted_merged = 0_usize;
    let mut tasks_marked_closed_pr = 0_usize;

    for (tid, task) in task_by_id {
        if matches!(task.state.as_str(), "merged" | "live" | "dropped") {
            continue;
        }
        let Some(states) = pr_states_by_task.get(tid.as_str()) else {
            continue;
        };
        if states.is_empty() {
            continue;
        }
        if states.iter().all(|s| *s == "merged") {
            let mut promoted = task.clone();
            "merged".clone_into(&mut promoted.state);
            "deploy".clone_into(&mut promoted.next);
            now_iso.clone_into(&mut promoted.touched);
            updated_tasks.insert(tid.clone(), promoted);
            tasks_promoted_merged = tasks_promoted_merged.saturating_add(1);
        } else if states.iter().all(|s| *s == "merged" || *s == "closed")
            && states.contains(&"closed")
            && task.next != "PR closed without merge: decide"
        {
            let mut flagged = task.clone();
            "PR closed without merge: decide".clone_into(&mut flagged.next);
            now_iso.clone_into(&mut flagged.touched);
            updated_tasks.insert(tid.clone(), flagged);
            tasks_marked_closed_pr = tasks_marked_closed_pr.saturating_add(1);
        }
    }
    (tasks_promoted_merged, tasks_marked_closed_pr)
}

/// Format positive Unix epoch seconds as an RFC 3339 UTC timestamp (`YYYY-MM-DDTHH:MM:SSZ`).
pub fn format_unix_iso_utc(unix_secs: i64) -> String {
    let clamped = unix_secs.clamp(0, jiff::Timestamp::MAX.as_second());
    jiff::Timestamp::from_second(clamped)
        .unwrap_or(jiff::Timestamp::UNIX_EPOCH)
        .to_string()
}

fn is_valid_slug_part(part: &str) -> bool {
    !part.is_empty()
        && part.len() <= 100
        && part
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

fn next_task_sequence(tasks: &BTreeMap<String, StoredTaskSnapshot>) -> u64 {
    let max_existing = tasks
        .keys()
        .filter_map(|id| id.strip_prefix('W')?.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    max_existing.saturating_add(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reconciles_new_open_prs_closed_merges_and_lane_classification() {
        let existing_tasks = vec![StoredTaskSnapshot {
            id: "W10".to_owned(),
            title: "Existing merge".to_owned(),
            lane: "main".to_owned(),
            who: "W1".to_owned(),
            next: "review".to_owned(),
            waits: String::new(),
            state: "review".to_owned(),
            eta: String::new(),
            created: "2026-12-16T00:00:00Z".to_owned(),
            touched: "2026-12-16T01:00:00Z".to_owned(),
        }];
        let existing_prs = vec![StoredPrSnapshot {
            n: 100,
            task: "W10".to_owned(),
            title: "Existing merge".to_owned(),
            state: "open".to_owned(),
            draft: DraftStatus::Ready,
            merge_state: "CLEAN".to_owned(),
            checks: "success".to_owned(),
            branch: "main-fix".to_owned(),
            base: "main".to_owned(),
            pushed: "2026-12-16T01:00:00Z".to_owned(),
            head_sha: String::new(),
            merged_sha: String::new(),
            merged_at: String::new(),
            live: String::new(),
        }];
        let fetched_open = vec![FetchedOpenPr {
            number: 101,
            title: "PP speed fix".to_owned(),
            draft: DraftStatus::Draft,
            merge_state: "DIRTY".to_owned(),
            checks: "failure".to_owned(),
            branch: "pp/fast-return".to_owned(),
            base: "main".to_owned(),
            head_sha: "2201ef9d1234567890abcdef1234567890abcdef".to_owned(),
            updated_at: "2026-12-17T03:00:00Z".to_owned(),
        }];

        let missing = missing_open_prs(&existing_prs, &fetched_open);
        assert_eq!(missing, vec![100]);

        let fetched_closed = vec![FetchedClosedPr {
            number: 100,
            state: "MERGED".to_owned(),
            title: "Existing merge".to_owned(),
            merged_sha: "a1b2c3d4e5f60708".to_owned(),
            merged_at: "2026-12-17T03:10:00Z".to_owned(),
            branch: "main-fix".to_owned(),
            base: "main".to_owned(),
            updated_at: "2026-12-17T03:10:00Z".to_owned(),
        }];

        let batch = reconcile_workboard_sync(
            &existing_tasks,
            &existing_prs,
            &fetched_open,
            &fetched_closed,
            DEFAULT_OPEN_PR_LIMIT,
            "2026-12-17T03:15:00Z",
        )
        .expect("reconcile succeeds");

        assert_eq!(batch.new_tasks_created, 1);
        assert_eq!(batch.tasks_promoted_merged, 1);
        assert_eq!(batch.prs.len(), 2);
        assert_eq!(batch.tasks.len(), 2);

        let w10 = batch.tasks.iter().find(|t| t.id == "W10").expect("W10");
        assert_eq!(w10.state, "merged");
        assert_eq!(w10.next, "deploy");

        let w11 = batch.tasks.iter().find(|t| t.id == "W11").expect("W11");
        assert_eq!(w11.lane, "pp");
        assert_eq!(w11.state, "untriaged");
    }

    fn task(id: &str, title: &str, state: &str) -> StoredTaskSnapshot {
        StoredTaskSnapshot {
            id: id.to_owned(),
            title: title.to_owned(),
            lane: "main".to_owned(),
            who: String::new(),
            next: String::new(),
            waits: String::new(),
            state: state.to_owned(),
            eta: String::new(),
            created: "2026-12-16T00:00:00Z".to_owned(),
            touched: "2026-12-16T01:00:00Z".to_owned(),
        }
    }

    fn open_pr(number: i64, title: &str, branch: &str) -> FetchedOpenPr {
        FetchedOpenPr {
            number,
            title: title.to_owned(),
            draft: DraftStatus::Ready,
            merge_state: "CLEAN".to_owned(),
            checks: "success".to_owned(),
            branch: branch.to_owned(),
            base: "main".to_owned(),
            head_sha: String::new(),
            updated_at: "2026-12-17T03:00:00Z".to_owned(),
        }
    }

    fn stored_pr(number: i64, task: &str, title: &str, branch: &str) -> StoredPrSnapshot {
        StoredPrSnapshot {
            n: number,
            task: task.to_owned(),
            title: title.to_owned(),
            state: "open".to_owned(),
            draft: DraftStatus::Ready,
            merge_state: "CLEAN".to_owned(),
            checks: "success".to_owned(),
            branch: branch.to_owned(),
            base: "main".to_owned(),
            pushed: "2026-12-16T01:00:00Z".to_owned(),
            head_sha: String::new(),
            merged_sha: String::new(),
            merged_at: String::new(),
            live: String::new(),
        }
    }

    fn reconcile(
        tasks: &[StoredTaskSnapshot],
        prs: &[StoredPrSnapshot],
        open: &[FetchedOpenPr],
    ) -> ReconciledSyncBatch {
        reconcile_workboard_sync(
            tasks,
            prs,
            open,
            &[],
            DEFAULT_OPEN_PR_LIMIT,
            "2026-12-17T03:15:00Z",
        )
        .expect("reconcile succeeds")
    }

    fn pr_task(batch: &ReconciledSyncBatch, number: i64) -> &str {
        batch
            .prs
            .iter()
            .find(|pr| pr.n == number)
            .map(|pr| pr.task.as_str())
            .expect("PR in batch")
    }

    #[test]
    fn finds_word_bounded_task_ids_in_titles_and_branches() {
        assert_eq!(
            referenced_task_ids("Language names (W1567, resume of #2560)"),
            vec!["W1567"]
        );
        assert_eq!(referenced_task_ids("feat/w1540-price-again"), vec!["W1540"]);
        assert_eq!(referenced_task_ids("fix/w1558-language"), vec!["W1558"]);
        assert_eq!(
            referenced_task_ids("(W1526) and w1526 then W12"),
            vec!["W1526", "W12"]
        );
        assert_eq!(referenced_task_ids("AW12 w12abc #3021 W").len(), 0);
    }

    #[test]
    fn new_pr_naming_an_existing_task_joins_it_instead_of_minting_one() {
        let tasks = vec![
            task("W1526", "Buttons follow the density", "building"),
            task("W1540", "Price search again", "review"),
            task("W1600", "Unrelated", "building"),
        ];
        let open = vec![
            open_pr(
                3021,
                "Buttons: one height per place (W1526)",
                "main-density",
            ),
            open_pr(3022, "Price search", "feat/w1540-price-again"),
        ];
        let batch = reconcile(&tasks, &[], &open);

        assert_eq!(batch.new_tasks_created, 0);
        assert_eq!(batch.duplicate_tasks_retired, 0);
        assert_eq!(pr_task(&batch, 3021), "W1526");
        assert_eq!(pr_task(&batch, 3022), "W1540");
        assert!(
            batch.tasks.iter().all(|t| t.id != "W1601"),
            "no new task minted"
        );
    }

    #[test]
    fn new_pr_naming_a_dropped_or_unknown_task_still_gets_its_own_task() {
        let tasks = vec![task("W1526", "Old density work", "dropped")];
        let open = vec![
            open_pr(3021, "Density again (W1526)", "main-density"),
            open_pr(3022, "Branch names a missing task", "fix/w9999-gone"),
        ];
        let batch = reconcile(&tasks, &[], &open);

        assert_eq!(batch.new_tasks_created, 2);
        assert_eq!(pr_task(&batch, 3021), "W1527");
        assert_eq!(pr_task(&batch, 3022), "W1528");
    }

    #[test]
    fn existing_auto_duplicate_moves_its_pr_to_the_named_task_and_is_dropped() {
        let title = "Language names whole (W1567, resume of #2560)";
        let tasks = vec![
            task("W1567", "Whole language names on rep card", "building"),
            task("W1568", title, "untriaged"),
        ];
        let prs = vec![stored_pr(3026, "W1568", title, "fix/language-names")];
        let open = vec![open_pr(3026, title, "fix/language-names")];
        let batch = reconcile(&tasks, &prs, &open);

        assert_eq!(pr_task(&batch, 3026), "W1567");
        assert_eq!(batch.duplicate_tasks_retired, 1);
        assert_eq!(batch.new_tasks_created, 0);
        let dropped = batch.tasks.iter().find(|t| t.id == "W1568").expect("W1568");
        assert_eq!(dropped.state, "dropped");
        assert_eq!(dropped.next, "duplicate of W1567: PR #3026 moved there");
        assert!(
            batch.tasks.iter().all(|t| t.id != "W1567"),
            "the named task itself is not rewritten"
        );

        // A second sync is a no-op for tasks: the PR already sits on W1567.
        let mut tasks_after = tasks;
        tasks_after[1] = dropped.clone();
        let prs_after: Vec<StoredPrSnapshot> = batch.prs.clone();
        let again = reconcile(&tasks_after, &prs_after, &open);
        assert_eq!(again.duplicate_tasks_retired, 0);
        assert_eq!(again.tasks.len(), 0);
        assert_eq!(pr_task(&again, 3026), "W1567");
    }

    #[test]
    fn real_tasks_are_never_moved_or_dropped() {
        let tasks = vec![
            task("W1540", "Price search parent", "review"),
            // Hand-written title differs from the PR title.
            task("W1700", "Owner wrote this price follow-up", "building"),
            // Carries the PR title but holds a second PR.
            task("W1701", "Price tweak (W1540)", "building"),
            // Named by its own PR.
            task("W1702", "Rate card (W1540, W1702)", "building"),
        ];
        let prs = vec![
            stored_pr(4000, "W1700", "Price follow-up (W1540)", "main-a"),
            stored_pr(4001, "W1701", "Price tweak (W1540)", "main-b"),
            stored_pr(4002, "W1701", "Price tweak part two", "main-c"),
            stored_pr(4003, "W1702", "Rate card (W1540, W1702)", "main-d"),
        ];
        let open = vec![
            open_pr(4000, "Price follow-up (W1540)", "main-a"),
            open_pr(4001, "Price tweak (W1540)", "main-b"),
            open_pr(4002, "Price tweak part two", "main-c"),
            open_pr(4003, "Rate card (W1540, W1702)", "main-d"),
        ];
        let batch = reconcile(&tasks, &prs, &open);

        assert_eq!(batch.duplicate_tasks_retired, 0);
        assert_eq!(batch.new_tasks_created, 0);
        assert!(
            batch.tasks.is_empty(),
            "no task rewritten: {:?}",
            batch.tasks
        );
        assert_eq!(pr_task(&batch, 4000), "W1700");
        assert_eq!(pr_task(&batch, 4001), "W1701");
        assert_eq!(pr_task(&batch, 4002), "W1701");
        assert_eq!(pr_task(&batch, 4003), "W1702");
    }

    #[test]
    fn refuses_truncated_open_pr_list_at_limit() {
        let fetched_open = vec![
            FetchedOpenPr {
                number: 1,
                title: "a".to_owned(),
                draft: DraftStatus::Ready,
                merge_state: String::new(),
                checks: String::new(),
                branch: "main-a".to_owned(),
                base: "main".to_owned(),
                head_sha: String::new(),
                updated_at: "2026-12-17T03:00:00Z".to_owned(),
            },
            FetchedOpenPr {
                number: 2,
                title: "b".to_owned(),
                draft: DraftStatus::Ready,
                merge_state: String::new(),
                checks: String::new(),
                branch: "main-b".to_owned(),
                base: "main".to_owned(),
                head_sha: String::new(),
                updated_at: "2026-12-17T03:00:00Z".to_owned(),
            },
        ];
        let err = reconcile_workboard_sync(&[], &[], &fetched_open, &[], 2, "2026-12-17T03:00:00Z")
            .expect_err("must refuse at limit");
        assert_eq!(
            err,
            SyncReconcileError::OpenPrLimitReached { count: 2, limit: 2 }
        );
    }

    #[test]
    fn formats_unix_iso_utc_and_validates_repo_slug() {
        assert_eq!(format_unix_iso_utc(0), "1970-01-01T00:00:00Z");
        assert_eq!(format_unix_iso_utc(1_797_479_459), "2026-12-17T03:50:59Z");
        assert!(validate_github_repo("royalsilkholidays/rsh-erp").is_ok());
        assert!(validate_github_repo("bad repo/name;rm").is_err());
    }

    fn ci_run(
        id: i64,
        number: i64,
        attempt: i64,
        status: &str,
        conclusion: &str,
        head: &str,
    ) -> RequiredCiRun {
        RequiredCiRun {
            database_id: id,
            number,
            attempt,
            status: status.to_owned(),
            conclusion: conclusion.to_owned(),
            head_sha: head.to_owned(),
        }
    }

    #[test]
    fn cancelled_pr_ci_run_never_hides_completed_run_at_same_head() {
        let head = "eba5dc61e524370a71996bae287262bde8c1c235";

        // Case 1: cancelled (newer review-event run) + success (earlier #3004 run) -> success.
        let green = select_latest_required_ci_run(
            &[
                ci_run(49_983_682_272, 100, 1, "completed", "success", head),
                ci_run(49_984_791_381, 101, 1, "completed", "cancelled", head),
            ],
            head,
        )
        .expect("valid runs")
        .expect("must keep green run");
        assert_eq!(green.database_id, 49_983_682_272);
        assert_eq!(green.conclusion, "success");

        // Case 2: cancelled (newer) + failure (earlier) -> failure.
        let red = select_latest_required_ci_run(
            &[
                ci_run(49_983_682_272, 100, 1, "completed", "failure", head),
                ci_run(49_984_791_381, 101, 1, "completed", "cancelled", head),
            ],
            head,
        )
        .expect("valid runs")
        .expect("must keep failed run");
        assert_eq!(red.conclusion, "failure");

        // Case 3: only cancelled -> None.
        let none = select_latest_required_ci_run(
            &[ci_run(
                49_984_791_381,
                101,
                1,
                "completed",
                "cancelled",
                head,
            )],
            head,
        )
        .expect("valid runs");
        assert!(none.is_none());

        // Case 4 (security fail-closed): run 3 attempt 1 failure + attempt 2 cancelled
        // + run 2 success -> MUST return failure (cancelled re-run keeps run 3's failed attempt 1).
        let fail_closed = select_latest_required_ci_run(
            &[
                ci_run(200, 2, 1, "completed", "success", head),
                ci_run(300, 3, 1, "completed", "failure", head),
                ci_run(300, 3, 2, "completed", "cancelled", head),
            ],
            head,
        )
        .expect("valid runs")
        .expect("must keep run 3 failed attempt 1");
        assert_eq!(fail_closed.number, 3);
        assert_eq!(fail_closed.attempt, 1);
        assert_eq!(fail_closed.conclusion, "failure");

        // Rollup helper mirrors all 4 cases (including fail-closed regardless of order).
        assert_eq!(
            select_rollup_required_check(&[
                ("ci-required", "SUCCESS"),
                ("ci-required", "CANCELLED"),
            ]),
            "success"
        );
        assert_eq!(
            select_rollup_required_check(&[
                ("ci-required", "FAILURE"),
                ("ci-required", "CANCELLED"),
            ]),
            "failure"
        );
        assert_eq!(
            select_rollup_required_check(&[("ci-required", "CANCELLED")]),
            ""
        );
        assert_eq!(
            select_rollup_required_check(&[
                ("ci-required", "FAILURE"),
                ("ci-required", "CANCELLED"),
                ("ci-required", "SUCCESS"),
            ]),
            "failure"
        );
        assert_eq!(
            select_rollup_required_check(&[
                ("ci-required", "SUCCESS"),
                ("ci-required", "FAILURE"),
                ("ci-required", "CANCELLED"),
            ]),
            "failure"
        );
    }
}
