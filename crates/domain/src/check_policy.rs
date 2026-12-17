//! Status-age clock evaluation, workboard check policy, and missing-task restoration.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

use crate::freshness::parse_iso_utc_millis;

/// Maximum permitted threshold window in minutes (one non-leap year).
pub const MAX_THRESHOLD_MINUTES: i64 = 525_600;

/// Milliseconds per minute used to compute `warn_at` and `due_at`.
const MS_PER_MINUTE: i64 = 60_000;

/// Maximum number of prior state intervals retained in [`TaskClock::history`].
const MAX_HISTORY_ENTRIES: usize = 6;

/// Default next-action text assigned when a previously open task disappears from the workboard.
const MISSING_TASK_NEXT: &str =
    "Check the source for a move, deletion or sync error before reassigning.";

/// Error returned when a status threshold override is invalid.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum ThresholdError {
    /// Key does not match any recognized status threshold name.
    UnknownKey(String),
    /// Minute bounds violate `0 <= warn_min < red_min <= 525_600`.
    InvalidRange {
        /// Threshold key being configured.
        key: String,
        /// Requested warning threshold in minutes.
        warn_min: i64,
        /// Requested red/due threshold in minutes.
        red_min: i64,
    },
}

impl fmt::Display for ThresholdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnknownKey(key) => write!(f, "invalid status threshold key: {key}"),
            Self::InvalidRange {
                key,
                warn_min,
                red_min,
            } => write!(
                f,
                "invalid status threshold range for {key}: warn={warn_min}, red={red_min}"
            ),
        }
    }
}

impl std::error::Error for ThresholdError {}

/// Warning and due minute thresholds `(warn_min, red_min)` for every status check rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Thresholds {
    /// Untriaged tasks and missing assignee or next-action checks.
    pub triage: (i64, i64),
    /// Active tasks with no observed progress.
    pub progress: (i64, i64),
    /// Waiting tasks with no observed progress.
    pub waiting: (i64, i64),
    /// Planned tasks awaiting pickup.
    pub planning: (i64, i64),
    /// Waiting-worker tasks or idle building workers.
    pub pickup: (i64, i64),
    /// Tasks in review state.
    pub review: (i64, i64),
    /// Draft PR age spanning waiting, review, and ready states.
    pub draft: (i64, i64),
    /// Approved draft PRs waiting to advance.
    pub approved: (i64, i64),
    /// Open PRs with queued CI checks.
    pub queued: (i64, i64),
    /// Open PRs with failed CI checks.
    pub failure: (i64, i64),
    /// Tasks whose dependency or prerequisite PR has resolved.
    pub resolved: (i64, i64),
    /// Tasks waiting on an owner decision.
    pub owner: (i64, i64),
}

impl Thresholds {
    /// Construct the default threshold table matching `scripts/check-policy.mjs`.
    pub const fn new() -> Self {
        Self {
            triage: (15, 30),
            progress: (60, 120),
            waiting: (180, 360),
            planning: (60, 180),
            pickup: (15, 30),
            review: (30, 60),
            draft: (90, 180),
            approved: (5, 15),
            queued: (15, 30),
            failure: (10, 20),
            resolved: (5, 15),
            owner: (180, 1440),
        }
    }

    /// Look up the `(warn_min, red_min)` pair for a named threshold key.
    pub fn get(&self, key: &str) -> Option<(i64, i64)> {
        match key {
            "triage" => Some(self.triage),
            "progress" => Some(self.progress),
            "waiting" => Some(self.waiting),
            "planning" => Some(self.planning),
            "pickup" => Some(self.pickup),
            "review" => Some(self.review),
            "draft" => Some(self.draft),
            "approved" => Some(self.approved),
            "queued" => Some(self.queued),
            "failure" => Some(self.failure),
            "resolved" => Some(self.resolved),
            "owner" => Some(self.owner),
            _ => None,
        }
    }

    /// Apply a validated `(warn_min, red_min)` override for one threshold key.
    ///
    /// # Errors
    ///
    /// Returns [`ThresholdError::UnknownKey`] if `key` is unrecognized, or
    /// [`ThresholdError::InvalidRange`] if `warn_min < 0`, `red_min <= warn_min`,
    /// or `red_min > MAX_THRESHOLD_MINUTES`.
    pub fn with_override(
        &mut self,
        key: &str,
        warn_min: i64,
        red_min: i64,
    ) -> Result<(), ThresholdError> {
        let slot = match key {
            "triage" => &mut self.triage,
            "progress" => &mut self.progress,
            "waiting" => &mut self.waiting,
            "planning" => &mut self.planning,
            "pickup" => &mut self.pickup,
            "review" => &mut self.review,
            "draft" => &mut self.draft,
            "approved" => &mut self.approved,
            "queued" => &mut self.queued,
            "failure" => &mut self.failure,
            "resolved" => &mut self.resolved,
            "owner" => &mut self.owner,
            _ => return Err(ThresholdError::UnknownKey(key.to_owned())),
        };
        if warn_min < 0 || red_min <= warn_min || red_min > MAX_THRESHOLD_MINUTES {
            return Err(ThresholdError::InvalidRange {
                key: key.to_owned(),
                warn_min,
                red_min,
            });
        }
        *slot = (warn_min, red_min);
        Ok(())
    }
}

impl Default for Thresholds {
    fn default() -> Self {
        Self::new()
    }
}

/// Responsible actor for a status check condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CheckActor {
    /// Coordinator check that appears in coordinator queues when due.
    Coordinator,
    /// Owner hold that remains with the owner instead of the coordinator queue.
    Owner,
}

impl CheckActor {
    /// Wire representation matching `scripts/check-policy.mjs`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Coordinator => "coordinator",
            Self::Owner => "owner",
        }
    }
}

/// Priority tier used when choosing the winning due condition on a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConditionPriority {
    /// Priority condition (`now`, `resolved`, `approved`, `failure`, `queued`, `pickup`) that preempts older routine checks once due.
    Priority,
    /// Routine age condition (`triage`, `progress`, `waiting`, `planning`, `review`, `draft`, `owner`).
    Routine,
}

/// One evaluated status condition on a task clock.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CheckCondition {
    /// Short summary reason surfaced in coordinator checks and notices.
    pub reason: String,
    /// Action guidance for the responsible actor.
    pub action: String,
    /// Responsible actor for this condition.
    pub actor: CheckActor,
    /// Priority tier of this condition.
    pub priority: ConditionPriority,
    /// Unix epoch milliseconds when this condition began.
    pub since: i64,
    /// Unix epoch milliseconds when the warning threshold is reached.
    pub warn_at: i64,
    /// Unix epoch milliseconds when the condition becomes due.
    pub due_at: i64,
    /// Whether this condition reflects a reconciled state transition.
    pub reconciled: bool,
    /// Whether this condition is eligible for follow-up stall escalation.
    pub recheck: bool,
}

/// One historical state interval recorded when a task changes state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateInterval {
    /// Previous task state name.
    pub state: String,
    /// Unix epoch milliseconds when the task entered the previous state.
    pub since: i64,
    /// Unix epoch milliseconds of the last scan before the state change, if known.
    pub until: Option<i64>,
}

/// First-observed timestamp for an open draft PR attached to a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DraftClock {
    /// Pull request number.
    pub number: i64,
    /// Unix epoch milliseconds when the draft was first observed in `waiting`, `review`, or `ready`.
    pub since: i64,
}

/// First-observed timestamp for an approved draft PR at a specific head commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewClock {
    /// Commit SHA covered by the recorded approval evidence.
    pub head: String,
    /// Unix epoch milliseconds when approval for `head` was first observed.
    pub since: i64,
}

/// Observed task activity marker and timestamp when it last changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivityMarker {
    /// Canonical deterministic marker of task state, next action, waits, and PR activity.
    pub marker: String,
    /// Unix epoch milliseconds when this marker was first observed unchanged.
    pub since: i64,
}

/// Metadata retained for non-ended tasks so vanished tasks can be restored as `missing`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenTaskSnapshot {
    /// Task title when last seen on the workboard.
    pub title: Option<String>,
    /// Task assignee when last seen on the workboard.
    pub who: Option<String>,
    /// First scan timestamp when the task disappeared, if already missing.
    pub missing_since: Option<i64>,
}

/// Evaluated status-age clock state for one tracker task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskClock {
    /// Current task state name.
    pub state: String,
    /// Unix epoch milliseconds when the task entered `state`.
    pub since: i64,
    /// Most recent prior state intervals, newest first, capped at 6 entries.
    pub history: Vec<StateInterval>,
    /// Open draft PR clocks tracked across `waiting`, `review`, and `ready`.
    pub drafts: Vec<DraftClock>,
    /// Approved draft PR review clocks keyed by PR number.
    pub reviews: BTreeMap<i64, ReviewClock>,
    /// Latest activity marker for non-missing active tasks.
    pub activity: Option<ActivityMarker>,
    /// Open task metadata retained for missing-task detection; `None` for ended tasks.
    pub open: Option<OpenTaskSnapshot>,
    /// All active conditions evaluated for this task.
    pub conditions: Vec<CheckCondition>,
    /// Winning condition selected by priority-due rules and earliest `due_at`.
    pub check: Option<CheckCondition>,
}

/// Observed worker session matched to a task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssignedAgent {
    /// Short worker session identifier (for example `aabbccdd`).
    pub id: String,
    /// Observed worker status (for example `running` or `idle`).
    pub status: String,
}

/// Revision-pinned review and check evidence attached to a PR.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrReviewEvidence {
    /// Commit SHA that matches the PR head.
    pub head: String,
    /// Whether this exact head revision has recorded approval evidence.
    pub approved: bool,
    /// Whether identical check inputs ran repeatedly on this head.
    pub repeat: bool,
}

/// Pull request input observed on a tracker task.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockPrInput {
    /// Pull request number.
    pub number: i64,
    /// Derived PR display state (for example `draft`, `merged on main`, or `deployed`).
    pub state: String,
    /// Raw tracker PR state (`open`, `closed`, or `merged`), if available.
    pub raw_state: Option<String>,
    /// Whether GitHub marks the PR as a draft.
    pub draft: bool,
    /// CI check rollup status (`queued`, `failure`, `skipped`, etc.), if any.
    pub checks: Option<String>,
    /// Last pushed timestamp or commit marker, if any.
    pub pushed: Option<String>,
    /// Optional revision-pinned review and repeat-check evidence.
    pub evidence: Option<PrReviewEvidence>,
}

/// One tracker task input for status-clock evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClockTaskInput {
    /// Tracker task identifier (for example `W1`).
    pub id: String,
    /// Optional task title.
    pub title: Option<String>,
    /// Current tracker task state.
    pub state: String,
    /// Optional assignee string.
    pub who: Option<String>,
    /// Optional next-action text.
    pub next: Option<String>,
    /// Optional wait clause text.
    pub waits: Option<String>,
    /// Optional ISO-8601 deadline timestamp.
    pub eta: Option<String>,
    /// First scan timestamp when this task went missing, if currently `missing`.
    pub missing_since: Option<i64>,
    /// Recorded owner-decision review reference, if an answer was logged against a hold.
    pub decision_review_ref: Option<String>,
    /// Matched worker agent observation, if any.
    pub agent: Option<AssignedAgent>,
    /// Pull requests linked to this task.
    pub prs: Vec<ClockPrInput>,
}

/// Extract a prerequisite PR number from a waiting task's `waits` clause.
///
/// Matches `#<n>`, `#<n> lands`, `#<n> merges`, and `#<n> lands|merges; then ...`
/// case-insensitively with positive non-zero PR numbers, mirroring `adapters/identifiers.mjs`.
pub fn waiting_pr(waits: Option<&str>) -> Option<i64> {
    let trimmed = waits?.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (number, rest) = parse_pr_ref_prefix(trimmed)?;
    if rest.is_empty() {
        return Some(number);
    }
    let after_ws = strip_required_whitespace(rest)?;
    let after_verb = strip_ascii_prefix_ci(after_ws, "lands")
        .or_else(|| strip_ascii_prefix_ci(after_ws, "merges"))?;
    if after_verb.is_empty() {
        return Some(number);
    }
    let after_semi = after_verb.strip_prefix(';')?;
    let after_opt_ws = after_semi.trim_start();
    let after_then = strip_ascii_prefix_ci(after_opt_ws, "then")?;
    let after_then_ws = strip_required_whitespace(after_then)?;
    if after_then_ws.is_empty() || after_then_ws.contains(['\n', '\r']) {
        return None;
    }
    Some(number)
}

/// Extract a prerequisite PR number for a waiting task, including the `next`-action fallback.
///
/// When `state` is `"waiting"` and `waits` is empty, searches `next` for a single unambiguous
/// `waits [on|for] #<n> merge|merges|lands` clause.
pub fn waiting_pr_for_task(state: &str, waits: Option<&str>, next: Option<&str>) -> Option<i64> {
    if state != "waiting" {
        return None;
    }
    if waits.is_some_and(|text| !text.trim().is_empty()) {
        return waiting_pr(waits);
    }
    waiting_pr_from_next(next?)
}

/// Restore previously open tasks that disappeared from the current workboard scan as `missing`.
///
/// Ended tasks (`open == None`) are never resurrected.
pub fn restore_missing_tasks(
    prior: &BTreeMap<String, TaskClock>,
    present_ids: &BTreeSet<String>,
    read_at: i64,
) -> Vec<ClockTaskInput> {
    let mut restored = Vec::new();
    for (id, old) in prior {
        let Some(open) = &old.open else {
            continue;
        };
        if present_ids.contains(id) {
            continue;
        }
        restored.push(ClockTaskInput {
            id: id.clone(),
            title: open.title.clone(),
            state: "missing".to_owned(),
            who: open.who.clone(),
            next: Some(MISSING_TASK_NEXT.to_owned()),
            waits: None,
            eta: None,
            missing_since: Some(open.missing_since.unwrap_or(read_at)),
            decision_review_ref: None,
            agent: None,
            prs: Vec::new(),
        });
    }
    restored
}

/// Evaluate status-age clocks and active check conditions for all tasks in one scan.
///
/// Pre-indexes tasks and pull requests once in `O(N log N)` before evaluating each task.
pub fn evaluate_status_clocks(
    prior: &BTreeMap<String, TaskClock>,
    previous_at: Option<i64>,
    tasks: &[ClockTaskInput],
    read_at: i64,
    limits: &Thresholds,
) -> BTreeMap<String, TaskClock> {
    let mut tasks_by_id: BTreeMap<&str, &ClockTaskInput> = BTreeMap::new();
    let mut prs_by_number: BTreeMap<i64, &ClockPrInput> = BTreeMap::new();
    for task in tasks {
        tasks_by_id.insert(task.id.as_str(), task);
        for pr in &task.prs {
            prs_by_number.insert(pr.number, pr);
        }
    }
    let index = ScanIndex {
        tasks: tasks_by_id,
        prs: prs_by_number,
    };

    let mut after = BTreeMap::new();
    for task in tasks {
        let prior_clock = prior.get(&task.id);
        let clock = evaluate_single_task(task, prior_clock, previous_at, &index, read_at, limits);
        after.insert(task.id.clone(), clock);
    }
    after
}

struct ScanIndex<'a> {
    tasks: BTreeMap<&'a str, &'a ClockTaskInput>,
    prs: BTreeMap<i64, &'a ClockPrInput>,
}

#[derive(Clone, Copy)]
enum ReconciledFlag {
    No,
    Yes,
}

struct ConditionCollector<'a> {
    prior: Option<&'a TaskClock>,
    now: i64,
    limits: &'a Thresholds,
    conditions: Vec<CheckCondition>,
    priority_due: Vec<CheckCondition>,
}

impl<'a> ConditionCollector<'a> {
    const fn new(prior: Option<&'a TaskClock>, now: i64, limits: &'a Thresholds) -> Self {
        Self {
            prior,
            now,
            limits,
            conditions: Vec::new(),
            priority_due: Vec::new(),
        }
    }

    fn push(
        &mut self,
        key: &str,
        reason: String,
        action: String,
        from: Option<i64>,
        actor: CheckActor,
        reconciled_flag: ReconciledFlag,
    ) {
        let (warn_min, red_min) = self.limits.get(key).unwrap_or((0, 0));
        let since = from
            .or_else(|| {
                self.prior
                    .and_then(|clock| clock.conditions.iter().find(|c| c.reason == reason))
                    .map(|c| c.since)
            })
            .unwrap_or(self.now);
        let warn_at = since.saturating_add(warn_min.saturating_mul(MS_PER_MINUTE));
        let due_at = since.saturating_add(red_min.saturating_mul(MS_PER_MINUTE));
        let priority = if is_priority_key(key) {
            ConditionPriority::Priority
        } else {
            ConditionPriority::Routine
        };
        let reconciled = key == "resolved" || matches!(reconciled_flag, ReconciledFlag::Yes);
        let recheck = matches!(
            key,
            "pickup" | "progress" | "resolved" | "approved" | "failure"
        ) || reason.starts_with("Worker ");
        let condition = CheckCondition {
            reason,
            action,
            actor,
            priority,
            since,
            warn_at,
            due_at,
            reconciled,
            recheck,
        };
        if priority == ConditionPriority::Priority && condition.due_at <= self.now {
            self.priority_due.push(condition.clone());
        }
        self.conditions.push(condition);
    }

    fn add(&mut self, key: &str, reason: String, action: String, from: Option<i64>) {
        self.push(
            key,
            reason,
            action,
            from,
            CheckActor::Coordinator,
            ReconciledFlag::No,
        );
    }

    fn add_reconciled(&mut self, key: &str, reason: String, action: String, from: Option<i64>) {
        self.push(
            key,
            reason,
            action,
            from,
            CheckActor::Coordinator,
            ReconciledFlag::Yes,
        );
    }

    fn finish(self) -> (Vec<CheckCondition>, Option<CheckCondition>) {
        let pool = if self.priority_due.is_empty() {
            &self.conditions
        } else {
            &self.priority_due
        };
        let winning = first_earliest_condition(pool);
        (self.conditions, winning)
    }
}

struct TaskEvalContext<'a> {
    index: &'a ScanIndex<'a>,
    prior: Option<&'a TaskClock>,
    read_at: i64,
}

fn evaluate_single_task(
    task: &ClockTaskInput,
    prior: Option<&TaskClock>,
    previous_at: Option<i64>,
    index: &ScanIndex<'_>,
    read_at: i64,
    limits: &Thresholds,
) -> TaskClock {
    let since = prior
        .filter(|clock| clock.state == task.state)
        .map_or(read_at, |clock| clock.since);
    let history = build_history(prior, previous_at, task.state.as_str());
    let drafts = build_draft_clocks(task, prior, read_at);
    let reviews = build_review_clocks(task, prior, read_at);
    let open = (!is_ended_state(task.state.as_str())).then(|| OpenTaskSnapshot {
        title: task.title.clone(),
        who: task.who.clone(),
        missing_since: task.missing_since,
    });

    let ctx = TaskEvalContext {
        index,
        prior,
        read_at,
    };
    let mut collector = ConditionCollector::new(prior, read_at, limits);
    let activity = collect_task_conditions(task, since, &drafts, &reviews, &ctx, &mut collector);
    let (conditions, check) = collector.finish();

    TaskClock {
        state: task.state.clone(),
        since,
        history,
        drafts,
        reviews,
        activity,
        open,
        conditions,
        check,
    }
}

fn build_history(
    prior: Option<&TaskClock>,
    previous_at: Option<i64>,
    current_state: &str,
) -> Vec<StateInterval> {
    let Some(prev) = prior else {
        return Vec::new();
    };
    if prev.state == current_state {
        return prev.history.clone();
    }
    let mut history = Vec::with_capacity(MAX_HISTORY_ENTRIES);
    history.push(StateInterval {
        state: prev.state.clone(),
        since: prev.since,
        until: previous_at,
    });
    history.extend(prev.history.iter().take(MAX_HISTORY_ENTRIES - 1).cloned());
    history
}

fn build_draft_clocks(
    task: &ClockTaskInput,
    prior: Option<&TaskClock>,
    read_at: i64,
) -> Vec<DraftClock> {
    if !matches!(task.state.as_str(), "waiting" | "review" | "ready") {
        return Vec::new();
    }
    let mut drafts = Vec::new();
    for pr in &task.prs {
        let is_draft = pr.state == "draft" || (pr.raw_state.as_deref() == Some("open") && pr.draft);
        if !is_draft {
            continue;
        }
        let existing = prior
            .and_then(|clock| clock.drafts.iter().find(|d| d.number == pr.number))
            .copied();
        drafts.push(existing.unwrap_or(DraftClock {
            number: pr.number,
            since: read_at,
        }));
    }
    drafts.sort_by_key(|draft| (draft.since, draft.number));
    drafts
}

fn build_review_clocks(
    task: &ClockTaskInput,
    prior: Option<&TaskClock>,
    read_at: i64,
) -> BTreeMap<i64, ReviewClock> {
    if matches!(
        task.state.as_str(),
        "waiting-owner" | "done" | "live" | "merged" | "parked" | "dropped"
    ) {
        return BTreeMap::new();
    }
    let mut reviews = BTreeMap::new();
    for pr in &task.prs {
        if pr.raw_state.as_deref() != Some("open") || !pr.draft {
            continue;
        }
        let Some(evidence) = &pr.evidence else {
            continue;
        };
        if !evidence.approved {
            continue;
        }
        let last = prior.and_then(|clock| clock.reviews.get(&pr.number));
        let entry = match last {
            Some(prev) if prev.head == evidence.head => prev.clone(),
            _ => ReviewClock {
                head: evidence.head.clone(),
                since: read_at,
            },
        };
        reviews.insert(pr.number, entry);
    }
    reviews
}

fn collect_task_conditions(
    task: &ClockTaskInput,
    clock_since: i64,
    drafts: &[DraftClock],
    reviews: &BTreeMap<i64, ReviewClock>,
    ctx: &TaskEvalContext<'_>,
    collector: &mut ConditionCollector<'_>,
) -> Option<ActivityMarker> {
    let state = task.state.as_str();
    if let Some(decision_ref) = &task.decision_review_ref
        && (state == "waiting-owner" || is_owner_hold(task))
    {
        collector.add_reconciled(
            "now",
            format!("Answer recorded · {decision_ref}"),
            "Check the answer against this hold. Update the workboard or identify the remaining decision before asking again.".to_owned(),
            None,
        );
        return None;
    }
    if state == "waiting-owner" {
        collector.push(
            "owner",
            "Owner decision".to_owned(),
            "Keep the decision with the owner. Check for an answer before asking again.".to_owned(),
            Some(clock_since),
            CheckActor::Owner,
            ReconciledFlag::No,
        );
        return None;
    }
    if is_ended_state(state) {
        return None;
    }

    evaluate_worker_and_holds(task, clock_since, collector);
    evaluate_prerequisites_and_drafts(task, drafts, ctx.index, collector);
    evaluate_state_conditions(task, clock_since, collector);
    evaluate_open_pr_conditions(task, reviews, collector);
    evaluate_activity_and_deadline(task, ctx.prior, ctx.read_at, collector)
}

fn evaluate_worker_and_holds(
    task: &ClockTaskInput,
    clock_since: i64,
    collector: &mut ConditionCollector<'_>,
) {
    let state = task.state.as_str();
    if state == "building"
        && let Some(agent) = &task.agent
        && agent.status != "running"
    {
        let key = if agent.status == "idle" {
            "pickup"
        } else {
            "now"
        };
        collector.add(
            key,
            format!("Worker {} {}", agent.id, agent.status),
            "Check the worker report and unblock or update the task before considering a retry."
                .to_owned(),
            None,
        );
    }
    if state == "missing" {
        collector.add(
            "now",
            "Missing from workboard".to_owned(),
            task.next.clone().unwrap_or_default(),
            Some(clock_since),
        );
    }
    if is_owner_hold(task) {
        collector.add(
            "now",
            "Unrouted decision".to_owned(),
            "Resolve within scope or move one question and recommendation to Needs you.".to_owned(),
            None,
        );
    }
}

fn evaluate_prerequisites_and_drafts(
    task: &ClockTaskInput,
    drafts: &[DraftClock],
    index: &ScanIndex<'_>,
    collector: &mut ConditionCollector<'_>,
) {
    let state = task.state.as_str();
    let dependency = if state == "waiting" {
        task.waits
            .as_deref()
            .map(str::trim)
            .and_then(|dep_id| index.tasks.get(dep_id).copied())
    } else {
        None
    };
    let reference = waiting_pr_for_task(state, task.waits.as_deref(), task.next.as_deref());
    let prerequisite = reference.and_then(|pr_num| index.prs.get(&pr_num).copied());

    if let Some(dep) = dependency
        && matches!(dep.state.as_str(), "done" | "merged" | "live")
    {
        collector.add(
            "resolved",
            format!("{} marked {}", dep.id, dep.state),
            "Verify the prerequisite and advance or name the remaining blocker.".to_owned(),
            None,
        );
    }
    if let (Some(pr_num), Some(pre)) = (reference, prerequisite) {
        if matches!(pre.state.as_str(), "merged on main" | "deployed") {
            collector.add(
                "resolved",
                format!("#{pr_num} {}", pre.state),
                "Verify the prerequisite and any deployment requirement before advancing."
                    .to_owned(),
                None,
            );
        }
        if pre.raw_state.as_deref() == Some("closed") {
            collector.add_reconciled(
                "now",
                format!("#{pr_num} closed without merge"),
                "Check for a replacement PR or record the remaining blocker.".to_owned(),
                None,
            );
        }
    }
    if let Some(draft) = drafts.first().copied() {
        let name = format!("Draft #{}", draft.number);
        if let Some(dep) = dependency
            && is_owner_hold(dep)
        {
            collector.add(
                "now",
                format!("{name} · decision on {}", dep.id),
                "Check the linked hold and resolve the decision once for both tasks.".to_owned(),
                None,
            );
        }
        let waits_empty = task
            .waits
            .as_deref()
            .is_none_or(|value| value.trim().is_empty());
        if state == "waiting" && reference.is_none() && waits_empty {
            collector.add(
                "now",
                format!("{name} · no recorded hold"),
                "Verify review and scope. Advance or record the exact hold.".to_owned(),
                None,
            );
        }
        collector.add(
            "draft",
            name,
            "Verify review and hold. Advance within scope or name the blocker, next actor and recheck time.".to_owned(),
            Some(draft.since),
        );
    }
}

fn evaluate_state_conditions(
    task: &ClockTaskInput,
    clock_since: i64,
    collector: &mut ConditionCollector<'_>,
) {
    let state = task.state.as_str();
    let review_ended = state == "review"
        && !task.prs.is_empty()
        && task.prs.iter().all(|pr| {
            pr.raw_state.as_deref() == Some("closed")
                || matches!(pr.state.as_str(), "merged on main" | "deployed")
        });
    if review_ended {
        let landed: Vec<String> = task
            .prs
            .iter()
            .filter(|pr| matches!(pr.state.as_str(), "merged on main" | "deployed"))
            .map(|pr| format!("#{}", pr.number))
            .collect();
        let closed: Vec<String> = task
            .prs
            .iter()
            .filter(|pr| pr.raw_state.as_deref() == Some("closed"))
            .map(|pr| format!("#{}", pr.number))
            .collect();
        let mut outcomes = Vec::new();
        if !landed.is_empty() {
            outcomes.push(format!("merged {}", landed.join(", ")));
        }
        if !closed.is_empty() {
            outcomes.push(format!("closed {}", closed.join(", ")));
        }
        let action = if !landed.is_empty() && !closed.is_empty() {
            "Check whether these PRs belong to the same work. A sibling merge cannot resolve a closed PR."
        } else {
            "Compare the PR outcome with the workboard before requesting another review."
        };
        collector.add_reconciled(
            "now",
            format!("Review ended · {}", outcomes.join(" · ")),
            action.to_owned(),
            None,
        );
    } else if state == "review" {
        collector.add(
            "review",
            "Review".to_owned(),
            "Check the review outcome and assign the next action.".to_owned(),
            Some(clock_since),
        );
    }
    if state == "untriaged" {
        collector.add(
            "triage",
            "Triage".to_owned(),
            "Check scope and assign a responsible person.".to_owned(),
            Some(clock_since),
        );
    }
    if state == "waiting-worker" {
        collector.add(
            "pickup",
            "Worker pickup".to_owned(),
            "Confirm assignment and capacity before retrying.".to_owned(),
            Some(clock_since),
        );
    }
}

fn evaluate_open_pr_conditions(
    task: &ClockTaskInput,
    reviews: &BTreeMap<i64, ReviewClock>,
    collector: &mut ConditionCollector<'_>,
) {
    for pr in &task.prs {
        if pr.raw_state.as_deref() != Some("open") {
            continue;
        }
        let id = format!("#{}", pr.number);
        if pr.checks.as_deref() == Some("queued") {
            collector.add(
                "queued",
                format!("CI queued {id}"),
                "Check runner availability before retrying.".to_owned(),
                None,
            );
        }
        if pr.checks.as_deref() == Some("failure") {
            collector.add(
                "failure",
                format!("CI failed {id}"),
                "Identify the failed check and its owner.".to_owned(),
                None,
            );
        }
        if pr.draft
            && pr
                .evidence
                .as_ref()
                .is_some_and(|evidence| evidence.approved)
        {
            let review_since = reviews.get(&pr.number).map(|review| review.since);
            collector.add(
                "approved",
                format!("Reviewed draft {id}"),
                "Check current approval and authorization. Advance or name the hold.".to_owned(),
                review_since,
            );
        }
        if pr.evidence.as_ref().is_some_and(|evidence| evidence.repeat) {
            collector.add(
                "now",
                format!("Repeated check {id}"),
                "Check why the same inputs ran again before scheduling more work.".to_owned(),
                None,
            );
        }
    }
}

fn evaluate_activity_and_deadline(
    task: &ClockTaskInput,
    prior: Option<&TaskClock>,
    read_at: i64,
    collector: &mut ConditionCollector<'_>,
) -> Option<ActivityMarker> {
    if task.state == "missing" {
        return None;
    }
    let marker = canonical_activity_marker(task);
    let activity_since = match prior.and_then(|clock| clock.activity.as_ref()) {
        Some(prev) if prev.marker == marker => prev.since,
        _ => read_at,
    };
    if collector.conditions.is_empty() {
        let has_who = task.who.as_deref().is_some_and(|s| !s.trim().is_empty());
        let has_next = task.next.as_deref().is_some_and(|s| !s.trim().is_empty());
        if !has_who || !has_next {
            let reason = if has_who {
                "Missing next action"
            } else {
                "Missing assignee"
            };
            collector.add(
                "triage",
                reason.to_owned(),
                "Name the next actor and action. Check existing work before assigning.".to_owned(),
                None,
            );
        } else if task.state == "waiting" {
            collector.add(
                "waiting",
                "Waiting without progress".to_owned(),
                "Verify the dependency and set the next check.".to_owned(),
                Some(activity_since),
            );
        } else if task.state == "planned" {
            collector.add(
                "planning",
                "Plan awaiting pickup".to_owned(),
                "Check scope, priority and available capacity.".to_owned(),
                Some(activity_since),
            );
        } else {
            collector.add(
                "progress",
                "No observed progress".to_owned(),
                "Check for output or a blocker. Do not start a duplicate worker.".to_owned(),
                Some(activity_since),
            );
        }
    }
    if let Some(deadline_ms) = task.eta.as_deref().and_then(parse_deadline_millis) {
        collector.add(
            "now",
            "Recorded deadline".to_owned(),
            "Confirm delivery or record a blocker and a revised estimate.".to_owned(),
            Some(deadline_ms),
        );
    }
    Some(ActivityMarker {
        marker,
        since: activity_since,
    })
}

fn canonical_activity_marker(task: &ClockTaskInput) -> String {
    let mut out = String::new();
    push_tagged_str(&mut out, Some(task.state.as_str()));
    push_tagged_str(&mut out, task.next.as_deref());
    push_tagged_str(&mut out, task.waits.as_deref());
    let _ = write!(out, "P{}:", task.prs.len());
    for pr in &task.prs {
        let _ = write!(out, "#{}:", pr.number);
        push_tagged_str(&mut out, pr.pushed.as_deref());
        push_tagged_str(&mut out, pr.raw_state.as_deref());
    }
    out
}

fn push_tagged_str(out: &mut String, value: Option<&str>) {
    match value {
        Some(text) => {
            let _ = write!(out, "S{}:{text};", text.len());
        }
        None => out.push_str("N;"),
    }
}

fn parse_deadline_millis(raw: &str) -> Option<i64> {
    let eta = raw.trim();
    if !eta.is_ascii() {
        return None;
    }
    let bytes = eta.as_bytes();
    if bytes.len() < 17
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
    {
        return None;
    }
    let (normalized, tz) = if bytes.get(16) == Some(&b':') {
        if bytes.len() < 20 {
            return None;
        }
        let tz_part = &eta[19..];
        (eta.to_owned(), tz_part)
    } else {
        let tz_part = &eta[16..];
        (format!("{}:00{tz_part}", &eta[..16]), tz_part)
    };
    if !is_explicit_deadline_tz(tz) {
        return None;
    }
    parse_iso_utc_millis(&normalized)
}

fn is_explicit_deadline_tz(tz: &str) -> bool {
    if tz == "Z" {
        return true;
    }
    let bytes = tz.as_bytes();
    bytes.len() == 6
        && matches!(bytes[0], b'+' | b'-')
        && bytes[1].is_ascii_digit()
        && bytes[2].is_ascii_digit()
        && bytes[3] == b':'
        && bytes[4].is_ascii_digit()
        && bytes[5].is_ascii_digit()
}

fn is_ended_state(state: &str) -> bool {
    matches!(state, "merged" | "live" | "done" | "parked" | "dropped")
}

fn is_priority_key(key: &str) -> bool {
    matches!(
        key,
        "now" | "resolved" | "approved" | "failure" | "queued" | "pickup"
    )
}

fn is_owner_hold(task: &ClockTaskInput) -> bool {
    if task.state != "waiting" {
        return false;
    }
    let Some(trimmed) = task.waits.as_deref().map(str::trim) else {
        return false;
    };
    let Some(rest) = strip_ascii_prefix_ci(trimmed, "owner") else {
        return false;
    };
    rest.trim_start().starts_with(':')
}

fn first_earliest_condition(pool: &[CheckCondition]) -> Option<CheckCondition> {
    let mut best: Option<&CheckCondition> = None;
    for candidate in pool {
        if best.is_none_or(|current| candidate.due_at < current.due_at) {
            best = Some(candidate);
        }
    }
    best.cloned()
}

fn parse_pr_ref_prefix(input: &str) -> Option<(i64, &str)> {
    let after_hash = input.strip_prefix('#')?;
    let bytes = after_hash.as_bytes();
    let first = *bytes.first()?;
    if !matches!(first, b'1'..=b'9') {
        return None;
    }
    let digits = bytes.iter().take_while(|b| b.is_ascii_digit()).count();
    let number = after_hash[..digits].parse::<i64>().ok()?;
    Some((number, &after_hash[digits..]))
}

fn strip_required_whitespace(input: &str) -> Option<&str> {
    let trimmed = input.trim_start();
    (trimmed.len() < input.len()).then_some(trimmed)
}

fn strip_ascii_prefix_ci<'a>(input: &'a str, prefix: &str) -> Option<&'a str> {
    let head = input.get(..prefix.len())?;
    head.eq_ignore_ascii_case(prefix)
        .then_some(&input[prefix.len()..])
}

fn waiting_pr_from_next(next: &str) -> Option<i64> {
    let mut found: Option<i64> = None;
    let mut idx = 0;
    while idx < next.len() {
        let candidate_start = if idx == 0 {
            Some(0)
        } else {
            let slice = &next[idx..];
            if slice.starts_with(['.', ';']) {
                let after_punct = &slice[1..];
                let trimmed = after_punct.trim_start();
                if trimmed.len() < after_punct.len() {
                    Some(next.len() - trimmed.len())
                } else {
                    None
                }
            } else {
                None
            }
        };
        if let Some(start) = candidate_start
            && let Some(pr_num) = parse_next_wait_clause(&next[start..])
        {
            if found.is_some() {
                return None;
            }
            found = Some(pr_num);
        }
        let step = next[idx..].chars().next().map_or(1, char::len_utf8);
        idx += step;
    }
    found
}

fn parse_next_wait_clause(slice: &str) -> Option<i64> {
    let after_waits = strip_ascii_prefix_ci(slice, "waits ")?;
    let after_prep = strip_ascii_prefix_ci(after_waits, "on ")
        .or_else(|| strip_ascii_prefix_ci(after_waits, "for "))
        .unwrap_or(after_waits);
    let (number, after_pr) = parse_pr_ref_prefix(after_prep)?;
    let after_space = after_pr.strip_prefix(' ')?;
    let tail = strip_ascii_prefix_ci(after_space, "merges")
        .or_else(|| strip_ascii_prefix_ci(after_space, "merge"))
        .or_else(|| strip_ascii_prefix_ci(after_space, "lands"))?;
    if is_valid_next_wait_tail(tail) {
        Some(number)
    } else {
        None
    }
}

fn is_valid_next_wait_tail(tail: &str) -> bool {
    if tail.is_empty() || tail.starts_with(['.', ';']) {
        return true;
    }
    let Some(after_ws) = strip_required_whitespace(tail) else {
        return false;
    };
    let Some(inside) = after_ws.strip_prefix('(') else {
        return false;
    };
    let Some((content, after_close)) = inside.split_once(')') else {
        return false;
    };
    if content.contains(['#', '(', ')']) {
        return false;
    }
    after_close.is_empty() || after_close == "."
}

#[cfg(test)]
mod tests {
    use super::*;

    const HOUR: i64 = 3_600_000;
    const MINUTE: i64 = 60_000;
    const START: i64 = 1_797_249_600_000; // 2026-12-14T19:00:00+07:00

    fn base_pr(number: i64) -> ClockPrInput {
        ClockPrInput {
            number,
            state: "draft".to_owned(),
            raw_state: Some("open".to_owned()),
            draft: true,
            checks: None,
            pushed: None,
            evidence: None,
        }
    }

    fn base_task(id: &str, state: &str) -> ClockTaskInput {
        ClockTaskInput {
            id: id.to_owned(),
            title: Some("Example".to_owned()),
            state: state.to_owned(),
            who: Some("Worker".to_owned()),
            next: Some("Check".to_owned()),
            waits: Some("W2".to_owned()),
            eta: None,
            missing_since: None,
            decision_review_ref: None,
            agent: None,
            prs: vec![base_pr(101)],
        }
    }

    fn due_coordinator_checks(
        clocks: &BTreeMap<String, TaskClock>,
        now: i64,
    ) -> Vec<(&str, &CheckCondition)> {
        let mut out: Vec<_> = clocks
            .iter()
            .filter_map(|(id, clock)| {
                let check = clock.check.as_ref()?;
                (check.actor != CheckActor::Owner && check.due_at <= now)
                    .then_some((id.as_str(), check))
            })
            .collect();
        out.sort_by_key(|(_, check)| check.due_at);
        out
    }

    #[test]
    fn thresholds_validate_defaults_and_overrides() {
        let mut limits = Thresholds::new();
        assert_eq!(limits.triage, (15, 30));
        assert_eq!(limits.owner, (180, 1440));
        limits.with_override("draft", 60, 120).unwrap();
        assert_eq!(limits.draft, (60, 120));
        assert!(matches!(
            limits.with_override("unknown", 5, 10),
            Err(ThresholdError::UnknownKey(_))
        ));
        assert!(matches!(
            limits.with_override("draft", -1, 10),
            Err(ThresholdError::InvalidRange { .. })
        ));
        assert!(matches!(
            limits.with_override("draft", 20, 20),
            Err(ThresholdError::InvalidRange { .. })
        ));
        assert!(matches!(
            limits.with_override("draft", 10, MAX_THRESHOLD_MINUTES + 1),
            Err(ThresholdError::InvalidRange { .. })
        ));
    }

    #[test]
    fn waiting_pr_parses_valid_clauses_and_rejects_unrelated_text() {
        assert_eq!(waiting_pr(Some("#123")), Some(123));
        assert_eq!(waiting_pr(Some("#123 lands")), Some(123));
        assert_eq!(waiting_pr(Some("#123 merges")), Some(123));
        assert_eq!(
            waiting_pr(Some("#123 lands; then review changes")),
            Some(123)
        );
        for unrelated in [
            "#0",
            "#123 and #124",
            "#123 merges after approval",
            "#123 lands; also #124",
            "review #123",
            "",
        ] {
            assert_eq!(waiting_pr(Some(unrelated)), None, "input {unrelated:?}");
        }
        assert_eq!(
            waiting_pr_for_task(
                "waiting",
                Some(""),
                Some("Work is #101; waits #122 merge (watch for success).")
            ),
            Some(122)
        );
        assert_eq!(
            waiting_pr_for_task(
                "waiting",
                Some(""),
                Some("Work is #101; waits #122 merge and #125 merge.")
            ),
            None
        );
    }

    #[test]
    fn review_survives_edits_and_draft_clock_spans_review_to_waiting() {
        let limits = Thresholds::new();
        let mut task = base_task("W1", "review");
        let c0 = evaluate_status_clocks(
            &BTreeMap::new(),
            None,
            std::slice::from_ref(&task),
            START,
            &limits,
        );
        assert!(due_coordinator_checks(&c0, START).is_empty());

        task.who = Some("New worker".to_owned());
        task.title = Some("Updated".to_owned());
        let c1 = evaluate_status_clocks(
            &c0,
            Some(START),
            std::slice::from_ref(&task),
            START + HOUR,
            &limits,
        );
        assert_eq!(c1["W1"].since, START);

        task.state = "waiting".to_owned();
        let c2 = evaluate_status_clocks(
            &c1,
            Some(START + HOUR),
            std::slice::from_ref(&task),
            START + 2 * HOUR,
            &limits,
        );
        let wait = &c2["W1"];
        assert_eq!(wait.since, START + 2 * HOUR);
        assert_eq!(
            wait.history,
            vec![StateInterval {
                state: "review".to_owned(),
                since: START,
                until: Some(START + HOUR),
            }]
        );
        assert_eq!(wait.drafts[0].since, START);

        let c3 = evaluate_status_clocks(
            &c2,
            Some(START + 2 * HOUR),
            std::slice::from_ref(&task),
            START + 3 * HOUR - 1,
            &limits,
        );
        assert!(due_coordinator_checks(&c3, START + 3 * HOUR - 1).is_empty());

        let c4 = evaluate_status_clocks(
            &c3,
            Some(START + 3 * HOUR - 1),
            std::slice::from_ref(&task),
            START + 3 * HOUR,
            &limits,
        );
        let due = due_coordinator_checks(&c4, START + 3 * HOUR);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1.reason, "Draft #101");
        assert_eq!(due[0].1.due_at, START + 3 * HOUR);
    }

    #[test]
    fn resolved_dependency_and_merged_pr_take_priority_over_older_draft() {
        let limits = Thresholds::new();
        let mut w1 = base_task("W1", "waiting");
        w1.waits = Some("#123 lands; then review changes".to_owned());
        let mut w2 = base_task("W2", "done");
        w2.prs = vec![ClockPrInput {
            number: 123,
            state: "open".to_owned(),
            raw_state: Some("open".to_owned()),
            draft: false,
            checks: None,
            pushed: None,
            evidence: None,
        }];
        let c0 = evaluate_status_clocks(
            &BTreeMap::new(),
            None,
            &[w1.clone(), w2.clone()],
            START,
            &limits,
        );

        w2.prs[0].state = "merged on main".to_owned();
        w2.prs[0].raw_state = Some("merged".to_owned());
        let c1 = evaluate_status_clocks(
            &c0,
            Some(START),
            &[w1.clone(), w2.clone()],
            START + 4 * HOUR,
            &limits,
        );
        assert_eq!(
            due_coordinator_checks(&c1, START + 4 * HOUR)[0].1.reason,
            "Draft #101"
        );

        let t2 = START + 4 * HOUR + 15 * MINUTE;
        let c2 = evaluate_status_clocks(&c1, Some(START + 4 * HOUR), &[w1, w2], t2, &limits);
        let due = due_coordinator_checks(&c2, t2);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].0, "W1");
        assert_eq!(due[0].1.reason, "#123 merged on main");
        assert!(due[0].1.recheck);
        assert!(due[0].1.reconciled);
        assert_eq!(due[0].1.due_at, t2);

        // Resolved task dependency also triggers `resolved` check.
        let dep_wait = base_task("W3", "waiting");
        let dep_done = ClockTaskInput {
            id: "W2".to_owned(),
            state: "merged".to_owned(),
            prs: vec![],
            ..base_task("W2", "merged")
        };
        let c3 = evaluate_status_clocks(
            &BTreeMap::new(),
            None,
            &[dep_wait, dep_done],
            START,
            &limits,
        );
        let check = c3["W3"].check.as_ref().unwrap();
        assert_eq!(check.reason, "W2 marked merged");
        assert_eq!(check.due_at, START + 15 * MINUTE);
    }

    #[test]
    fn closed_pr_blocker_and_idle_building_worker_and_owner_hold() {
        let limits = Thresholds::new();
        let mut w1 = base_task("W1", "waiting");
        w1.waits = Some("#123".to_owned());
        let mut w2 = base_task("W2", "done");
        w2.prs = vec![ClockPrInput {
            number: 123,
            state: "closed".to_owned(),
            raw_state: Some("closed".to_owned()),
            draft: false,
            checks: None,
            pushed: None,
            evidence: None,
        }];
        let c0 = evaluate_status_clocks(&BTreeMap::new(), None, &[w1, w2], START, &limits);
        let closed_due = due_coordinator_checks(&c0, START);
        assert_eq!(closed_due[0].1.reason, "#123 closed without merge");
        assert!(closed_due[0].1.reconciled);

        let mut building = base_task("W3", "building");
        building.prs.clear();
        building.agent = Some(AssignedAgent {
            id: "aabbccdd".to_owned(),
            status: "idle".to_owned(),
        });
        let b0 = evaluate_status_clocks(
            &BTreeMap::new(),
            None,
            std::slice::from_ref(&building),
            START,
            &limits,
        );
        assert!(due_coordinator_checks(&b0, START).is_empty());
        let b1 = evaluate_status_clocks(
            &b0,
            Some(START),
            std::slice::from_ref(&building),
            START + 30 * MINUTE,
            &limits,
        );
        assert_eq!(
            due_coordinator_checks(&b1, START + 30 * MINUTE)[0].1.reason,
            "Worker aabbccdd idle"
        );

        let owner_wait = base_task("W4", "waiting-owner");
        let o0 = evaluate_status_clocks(
            &BTreeMap::new(),
            None,
            std::slice::from_ref(&owner_wait),
            START,
            &limits,
        );
        let owner_check = o0["W4"].check.as_ref().unwrap();
        assert_eq!(owner_check.actor, CheckActor::Owner);
        assert_eq!(owner_check.due_at, START + 24 * HOUR);
        assert!(due_coordinator_checks(&o0, START + 25 * HOUR).is_empty());

        let mut unrouted = base_task("W5", "waiting");
        unrouted.prs.clear();
        unrouted.waits = Some("Owner: promote?".to_owned());
        let u0 = evaluate_status_clocks(&BTreeMap::new(), None, &[unrouted], START, &limits);
        assert_eq!(
            due_coordinator_checks(&u0, START)[0].1.reason,
            "Unrouted decision"
        );
    }

    #[test]
    fn explicit_deadline_and_missing_task_restoration_never_resurrect_closed() {
        let limits = Thresholds::new();
        let mut active = base_task("W1", "building");
        active.prs.clear();
        active.eta = Some("2026-12-14T22:30:00+07:00".to_owned());
        let closed = ClockTaskInput {
            prs: vec![],
            ..base_task("W2", "done")
        };

        let c0 = evaluate_status_clocks(
            &BTreeMap::new(),
            None,
            &[active, closed],
            START + 4 * HOUR,
            &limits,
        );
        let due = due_coordinator_checks(&c0, START + 4 * HOUR);
        assert_eq!(due.len(), 1);
        assert_eq!(due[0].1.reason, "Recorded deadline");
        assert!(c0["W1"].open.is_some());
        assert!(c0["W2"].open.is_none());

        let present = BTreeSet::new();
        let restored = restore_missing_tasks(&c0, &present, START + 5 * HOUR);
        assert_eq!(restored.len(), 1);
        assert_eq!(restored[0].id, "W1");
        assert_eq!(restored[0].state, "missing");
        assert_eq!(restored[0].missing_since, Some(START + 5 * HOUR));

        let c1 = evaluate_status_clocks(
            &c0,
            Some(START + 4 * HOUR),
            &restored,
            START + 5 * HOUR,
            &limits,
        );
        assert_eq!(
            due_coordinator_checks(&c1, START + 5 * HOUR)[0].1.reason,
            "Missing from workboard"
        );
    }

    #[test]
    fn evaluates_500_tasks_linearly() {
        let limits = Thresholds::new();
        let mut tasks = Vec::with_capacity(500);
        for i in 1..=500_i64 {
            let mut task = base_task(&format!("W{i}"), "waiting");
            task.waits = Some(if i > 1 {
                format!("W{}", i - 1)
            } else {
                "#1001 lands".to_owned()
            });
            task.prs = vec![ClockPrInput {
                number: 1000 + i,
                state: if i == 1 {
                    "merged on main".to_owned()
                } else {
                    "draft".to_owned()
                },
                raw_state: Some(if i == 1 { "merged" } else { "open" }.to_owned()),
                draft: i != 1,
                checks: None,
                pushed: None,
                evidence: None,
            }];
            tasks.push(task);
        }
        let started = std::time::Instant::now();
        let first = evaluate_status_clocks(&BTreeMap::new(), None, &tasks, START, &limits);
        let second = evaluate_status_clocks(&first, Some(START), &tasks, START + HOUR, &limits);
        assert_eq!(second.len(), 500);
        assert!(
            started.elapsed().as_millis() < 2_000,
            "500-task clock evaluation took {:?}",
            started.elapsed()
        );
    }
}
