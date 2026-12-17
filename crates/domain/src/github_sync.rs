//! Pure GitHub workboard reconciliation, PR state transitions, and UTC ISO formatting.

use std::collections::{BTreeMap, BTreeSet};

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
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncReconcileError {
    /// Open PR fetch hit `open_pr_limit`, indicating potential truncation.
    OpenPrLimitReached {
        /// Observed open PR count.
        count: usize,
        /// Configured cap.
        limit: usize,
    },
    /// Invalid PR number (`<= 0`).
    InvalidPrNumber(i64),
    /// Invalid `owner/repo` string.
    InvalidRepository(String),
}

impl std::fmt::Display for SyncReconcileError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::OpenPrLimitReached { count, limit } => {
                write!(
                    f,
                    "gh pr list reached limit {limit} ({count}); refusing partial sync"
                )
            }
            Self::InvalidPrNumber(n) => write!(f, "invalid PR number: {n}"),
            Self::InvalidRepository(repo) => write!(f, "invalid GitHub repository: {repo}"),
        }
    }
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
    let new_tasks_created = apply_open_prs(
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
        new_tasks_created,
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
) -> Result<usize, SyncReconcileError> {
    let mut next_w_num = next_task_sequence(task_by_id);
    let mut new_tasks_created = 0_usize;
    for open in fetched_open {
        if open.number < 1 {
            return Err(SyncReconcileError::InvalidPrNumber(open.number));
        }
        let existing = pr_by_num.get(&open.number);
        let task_id = if let Some(pr) = existing.filter(|pr| !pr.task.is_empty()) {
            pr.task.clone()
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
            new_tasks_created = new_tasks_created.saturating_add(1);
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
            merged_sha: existing.map_or_else(String::new, |p| p.merged_sha.clone()),
            merged_at: existing.map_or_else(String::new, |p| p.merged_at.clone()),
            live: existing.map_or_else(String::new, |p| p.live.clone()),
        };
        pr_by_num.insert(open.number, row.clone());
        updated_prs.insert(open.number, row);
    }
    Ok(new_tasks_created)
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
    let clamped = unix_secs.max(0);
    let days = clamped / 86_400;
    let secs_of_day = clamped % 86_400;
    let hours = secs_of_day / 3_600;
    let minutes = (secs_of_day % 3_600) / 60;
    let seconds = secs_of_day % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}Z")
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

fn civil_from_days(days_since_epoch: i64) -> (i64, i64, i64) {
    let z = days_since_epoch + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    (year, m, d)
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
}
