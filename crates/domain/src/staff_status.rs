//! Pure, zero-jargon staff status page projection, timeline builder, and copy sanitizer.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use regex::Regex;
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

use crate::constants::{WorkKind, classify_work_kind};
use crate::github_sync::referenced_task_ids;

/// Window in seconds (7 days) during which recently deployed items stay visible as live.
pub const RECENT_LIVE_WINDOW_SECS: i64 = 7 * 86_400;

/// Window in seconds (24 hours) for highlighting items deployed live today at the top.
pub const LIVE_TODAY_WINDOW_SECS: i64 = 86_400;

/// Maximum number of staff-facing items returned in one snapshot.
pub const MAX_STAFF_ITEMS: usize = 72;

/// Maximum number of sanitized worker badges returned in one snapshot.
pub const MAX_STAFF_WORKERS: usize = 20;

const STAGE_FLOOR_ALMOST_READY: usize = 16;
const STAGE_FLOOR_WORKING: usize = 16;
const STAGE_FLOOR_CHECKING: usize = 12;
const STAGE_FLOOR_RECEIVED: usize = 16;
const MAX_ACTIVE_STAFF_ITEMS: usize =
    STAGE_FLOOR_ALMOST_READY + STAGE_FLOOR_WORKING + STAGE_FLOOR_CHECKING + STAGE_FLOOR_RECEIVED;
const MAX_LIVE_STAFF_ITEMS: usize = MAX_STAFF_ITEMS - MAX_ACTIVE_STAFF_ITEMS;
const MAX_IDLE_STAFF_WORKERS: usize = 2;

/// Maximum age in seconds (14 days) for a PR-less `merged` task to appear as `On staging`.
const STALE_UNLINKED_MERGED_SECS: i64 = 14 * DAY_SECS;

/// Maximum character length for a simplified staff-facing work title.
pub const MAX_STAFF_TITLE_CHARS: usize = 84;

/// Maximum character length for a sanitized staff-facing latest update blurb.
pub const MAX_STAFF_UPDATE_CHARS: usize = 240;

const MIN_STAFF_TITLE_CHARS: usize = 6;
const MIN_CLAUSE_CHARS: usize = 18;
const MIN_CONJUNCTION_CLAUSE_CHARS: usize = 24;
const MIN_STAFF_UPDATE_CHARS: usize = 10;
const MAX_WORKER_ACTIVITY_CHARS: usize = 48;
const JUST_NOW_WINDOW_SECS: i64 = 300;
const HOUR_SECS: i64 = 3_600;
const DAY_SECS: i64 = 86_400;
const MILLIS_CUTOFF: i64 = 10_000_000_000;
const BANGKOK_OFFSET: jiff::tz::Offset = jiff::tz::Offset::constant(7);

/// Caller-supplied hint indicating whether a task represents a bug fix.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BugHint {
    /// Task is explicitly known to be a bug fix.
    Bug,
    /// Task has no explicit bug hint; infer from the raw title.
    Normal,
}

/// Whether a task currently has an open pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrPresence {
    /// At least one linked pull request is currently open.
    Open,
    /// No linked pull request is open.
    None,
}

/// Summarized status of required automated checks on the task's open pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrChecksState {
    /// Required checks are passing.
    Passing,
    /// Checks are pending, failing, or unavailable.
    Other,
}

/// Whether a task's change has already been deployed live to production.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LiveStatus {
    /// Change is deployed live in production.
    Live,
    /// Change is not yet deployed live.
    NotLive,
}

/// Whether a task currently has a worker assigned to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorkerAssignment {
    /// A worker is actively assigned to the task.
    Assigned,
    /// No worker is currently assigned to the task.
    Unassigned,
}

/// Raw tracker task facts joined in memory before staff-safe filtering and simplification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawStaffTaskInput {
    /// Raw task title from the workboard.
    pub title: String,
    /// Tracker task state (`planned`, `untriaged`, `building`, `review`, `waiting`, `waiting-owner`, `merged`, `live`).
    pub state: String,
    /// Explicit bug hint from the tracker or label metadata.
    pub bug_hint: BugHint,
    /// Whether the task has an open pull request.
    pub pr_presence: PrPresence,
    /// Whether automated checks on the open pull request are passing.
    pub pr_checks: PrChecksState,
    /// Whether the task has been deployed live.
    pub live_status: LiveStatus,
    /// Whether a worker is assigned to this task.
    pub worker_assignment: WorkerAssignment,
    /// Creation Unix epoch seconds, if known.
    pub created_secs: Option<i64>,
    /// Last updated Unix epoch seconds, if known.
    pub touched_secs: Option<i64>,
    /// Current playbook step name, if an automation run is active.
    pub playbook_step: String,
    /// Optional curated plain-English title from `staff_copy`.
    pub cached_title: Option<String>,
    /// Optional curated plain-English update blurb from `staff_copy`.
    pub cached_update: Option<String>,
    /// Tracker task identifier (for example `W1526`); used only to merge duplicate cards.
    pub task_id: String,
    /// Pull request numbers linked to this task; used only to merge duplicate cards.
    pub pr_numbers: Vec<i64>,
    /// Titles and branch names of linked pull requests, searched for explicit `W####` task
    /// references so a PR's auto-task and the task it names show as one card.
    pub linked_pr_text: Vec<String>,
}

/// Allowlisted live activity phase observed from Paseo real-time events.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "lowercase")]
#[non_exhaustive]
pub enum LiveWorkerPhase {
    /// Worker is editing or writing files.
    Writing,
    /// Worker is reading files, searching, or inspecting code.
    Inspecting,
    /// Worker is running shell commands, builds, or tests.
    Testing,
    /// Worker is actively thinking between tool calls.
    Thinking,
    /// Worker is paused waiting for approval or attention.
    Waiting,
    /// Worker recently finished a turn or step.
    Completed,
}

impl LiveWorkerPhase {
    /// All allowlisted live activity phases in canonical display order.
    pub const ALL: &[Self] = &[
        Self::Writing,
        Self::Inspecting,
        Self::Testing,
        Self::Thinking,
        Self::Waiting,
        Self::Completed,
    ];

    const fn ordinal(self) -> usize {
        match self {
            Self::Writing => 0,
            Self::Inspecting => 1,
            Self::Testing => 2,
            Self::Thinking => 3,
            Self::Waiting => 4,
            Self::Completed => 5,
        }
    }

    /// Stable lowercase wire key emitted in `StaffWorkerBadge.live_phase`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Writing => "writing",
            Self::Inspecting => "inspecting",
            Self::Testing => "testing",
            Self::Thinking => "thinking",
            Self::Waiting => "waiting",
            Self::Completed => "completed",
        }
    }

    /// Strictly allowlisted plain-English label emitted in `StaffWorkerBadge.live_action`.
    pub const fn plain_english_action(self) -> &'static str {
        match self {
            Self::Writing => "Writing code",
            Self::Inspecting => "Reading files",
            Self::Testing => "Running checks",
            Self::Thinking => "Thinking",
            Self::Waiting => "Waiting for approval",
            Self::Completed => "Finished a step",
        }
    }

    /// True when this phase represents active in-progress work (`writing`, `inspecting`,
    /// `testing`, or `thinking`).
    pub const fn is_working(self) -> bool {
        matches!(
            self,
            Self::Writing | Self::Inspecting | Self::Testing | Self::Thinking
        )
    }
}

const _: () = {
    let mut i = 0;
    while i < LiveWorkerPhase::ALL.len() {
        assert!(
            LiveWorkerPhase::ALL[i].ordinal() == i,
            "LiveWorkerPhase::ALL must stay in exact ordinal order"
        );
        i += 1;
    }
    assert!(
        LiveWorkerPhase::ALL.len() == LiveWorkerPhase::Completed.ordinal() + 1,
        "LiveWorkerPhase::ALL length must match variant count"
    );
};

/// Raw live worker facts joined in memory before staff-safe badge projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawStaffWorkerInput {
    /// Opaque Staff-specific digest of the session, absent for legacy observations.
    pub roster_key: Option<u64>,
    /// Observed worker status (`"running"`, `"initializing"`, `"idle"`, `"waiting"`, etc.).
    pub state: String,
    /// Optional raw or cached task title associated with this worker.
    pub task_title: Option<String>,
    /// Optional fallback title (such as the linked pull request title) tried when `task_title`
    /// fails plain-English sanitization.
    pub fallback_title: Option<String>,
    /// Bug hint for the worker's task, if known.
    pub task_bug_hint: BugHint,
    /// Stage or playbook step hint for the worker's task.
    pub task_stage_hint: String,
    /// Optional live phase from Paseo real-time presence stream.
    pub live_phase: Option<LiveWorkerPhase>,
}

/// Plain-English classification of staff-visible work.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum StaffWorkKind {
    /// User-facing defect or broken behavior being fixed.
    BugFix,
    /// User-facing enhancement or workflow improvement.
    Improvement,
}

impl StaffWorkKind {
    /// Human-friendly label shown to staff.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BugFix => "Bug fix",
            Self::Improvement => "Improvement",
        }
    }
}

/// Sub-state within the `almost_ready` stage distinguishing staging vs final sign-off.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum AlmostReadyKind {
    /// Change is merged and live on staging, lined up for the next production release.
    OnStaging,
    /// Open change has passed all checks and is waiting for final approval before release.
    FinalSignOff,
}

/// Friendly progress stage shown on the staff status page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum StaffStage {
    /// Request has been received and queued for the team.
    Received,
    /// Team is actively working on the item.
    Working,
    /// Change is under verification or review.
    Checking,
    /// Change is either live on staging or awaiting final sign-off before release.
    AlmostReady(AlmostReadyKind),
    /// Change has been shipped to production and is ready to use.
    Live,
}

impl StaffStage {
    /// Plain-English stage label shown to staff.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Received => "Received",
            Self::Working => "Being worked on",
            Self::Checking => "Being checked",
            Self::AlmostReady(AlmostReadyKind::OnStaging) => "On staging",
            Self::AlmostReady(AlmostReadyKind::FinalSignOff) => "Final sign-off",
            Self::Live => "Ready to use",
        }
    }

    /// Plain-English stage label for the given work kind.
    pub const fn label_for(self, _kind: StaffWorkKind) -> &'static str {
        self.label()
    }

    /// Stable machine key used by the staff status UI for styling and filtering.
    pub const fn key(self) -> &'static str {
        match self {
            Self::Received => "received",
            Self::Working => "working",
            Self::Checking => "checking",
            Self::AlmostReady(_) => "almost_ready",
            Self::Live => "live",
        }
    }

    /// Approximate completion percentage shown on the progress bar.
    pub const fn progress(self) -> u8 {
        match self {
            Self::Received => 20,
            Self::Working => 50,
            Self::Checking => 80,
            Self::AlmostReady(_) => 92,
            Self::Live => 100,
        }
    }
}

/// Plain-English product area inferred from a task title.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub enum StaffArea {
    /// Bookings, vouchers, guests, and cancellations.
    Bookings,
    /// Transfers, vehicles, drivers, and airport pickups.
    Transfers,
    /// Hotels, rooms, allotments, and stays.
    Hotels,
    /// Products, packages, contracts, and extras.
    Products,
    /// Invoices, billing, payments, taxes, and exchange rates.
    InvoicesAndBilling,
    /// Guides, dispatch, operations, and suppliers.
    GuidesAndOps,
    /// Reports, exports, and dashboards.
    Reports,
    /// Itineraries, day plans, and trip schedules.
    Itineraries,
    /// General app areas that do not match a specific module.
    General,
}

impl StaffArea {
    /// Plain-English area label shown to staff.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bookings => "Bookings",
            Self::Transfers => "Transfers",
            Self::Hotels => "Hotels",
            Self::Products => "Products",
            Self::InvoicesAndBilling => "Invoices & Billing",
            Self::GuidesAndOps => "Guides & Ops",
            Self::Reports => "Reports",
            Self::Itineraries => "Itineraries",
            Self::General => "General",
        }
    }
}

/// Stage date milestones shown on a staff item detail timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct StaffTimeline {
    /// Formatted Bangkok date label when the item was received.
    pub received: Option<String>,
    /// Formatted Bangkok date label when active work began or progressed.
    pub working: Option<String>,
    /// Formatted Bangkok date label when checks were reached.
    pub checking: Option<String>,
    /// Formatted Bangkok date label when the item went live and became ready to use.
    pub ready: Option<String>,
}

/// One staff-safe, jargon-free item displayed on the staff status page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct StaffItem {
    /// Opaque deterministic short identifier derived from sanitized area and title.
    pub id: String,
    /// Short, plain-English title with zero internal IDs or engineering jargon.
    pub title: String,
    /// Friendly category (`"Bug fix"` or `"Improvement"`).
    pub kind: &'static str,
    /// Friendly application area (for example `"Transfers"` or `"Bookings"`).
    pub area: &'static str,
    /// Friendly progress label (for example `"Being worked on"` or `"Ready to use"`).
    pub stage: &'static str,
    /// Stable stage key (`"received"`, `"working"`, `"checking"`, `"almost_ready"`, `"live"`).
    pub stage_key: &'static str,
    /// Progress bar value (`20`, `50`, `80`, `92`, or `100`).
    pub progress: u8,
    /// Warm, plain-English 1-2 sentence status update with zero engineering jargon.
    pub latest_update: String,
    /// Bangkok-time received date label (`"Today"`, `"Yesterday"`, or `"16 Dec"`).
    pub received_label: String,
    /// Crisp relative update time label (`"Just now"`, `"1h ago"`, `"Yesterday"`, `"2d ago"`).
    pub updated_label: String,
    /// Milestone dates for reached stages (`None` for future stages).
    pub timeline: StaffTimeline,
}

/// One sanitized live team activity badge shown on the staff status page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct StaffWorkerBadge {
    /// Stable public key for matching a worker across snapshots, never a private session ID.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Friendly role (`"fixer"`, `"builder"`, or `"checker"`).
    pub role: &'static str,
    /// Ultra-short sanitized plain-English topic with zero hostnames, UUIDs, or worker codes.
    pub activity: String,
    /// Friendly state (`"working"`, `"idle"`, `"blocked"` or `"completed"`).
    pub state: &'static str,
    /// Allowlisted live phase key when backed by real-time presence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_phase: Option<&'static str>,
    /// Allowlisted plain-English live action label derived strictly from [`LiveWorkerPhase`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_action: Option<&'static str>,
}

/// Aggregate counts displayed at the top of the staff status page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, ToSchema)]
pub struct StaffSummary {
    /// Total number of displayed items (`all == items.len()`).
    pub all: usize,
    /// Items currently in the `"Received"` stage.
    pub received: usize,
    /// Items currently in the `"Being worked on"` stage.
    pub working: usize,
    /// Items currently in the `"Being checked"` stage.
    pub checking: usize,
    /// Items currently in the `"almost_ready"` stage (`"On staging"` or `"Final sign-off"`).
    pub almost_ready: usize,
    /// Items currently in the `"Ready to use"` stage (`ready == live_recently`).
    pub ready: usize,
    /// Items shipped live within the recent window.
    pub live_recently: usize,
}

/// Sanitized live activity status for the main coordinator shown on the staff status page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct StaffCoordinatorStatus {
    /// Friendly coordinator state (`"working"`, `"blocked"`, or `"idle"`).
    pub state: String,
    /// Allowlisted live phase when backed by real-time presence.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_phase: Option<LiveWorkerPhase>,
    /// Allowlisted plain-English live action derived strictly from [`LiveWorkerPhase::plain_english_action`].
    #[serde(skip_serializing_if = "Option::is_none")]
    pub live_action: Option<String>,
}

impl StaffCoordinatorStatus {
    /// Classify a coordinator from real-time Paseo presence (`status` and optional [`LiveWorkerPhase`]).
    pub fn from_live(status: &str, live_phase: Option<LiveWorkerPhase>) -> Self {
        let trimmed = status.trim();
        let state = if trimmed.eq_ignore_ascii_case("permission")
            || live_phase == Some(LiveWorkerPhase::Waiting)
        {
            "blocked"
        } else if trimmed.eq_ignore_ascii_case("running")
            || live_phase.is_some_and(LiveWorkerPhase::is_working)
        {
            "working"
        } else {
            "idle"
        };
        Self {
            state: state.to_owned(),
            live_phase,
            live_action: live_phase.map(|phase| phase.plain_english_action().to_owned()),
        }
    }

    /// Fall back to a coordinator's `feed_checkpoints` state when live presence is absent.
    pub fn from_checkpoint_state(raw_state: &str) -> Option<Self> {
        let state = match raw_state.trim().to_ascii_lowercase().as_str() {
            "running" => "working",
            "permission" => "blocked",
            "idle" => "idle",
            _ => return None,
        };
        Some(Self {
            state: state.to_owned(),
            live_phase: None,
            live_action: None,
        })
    }
}

/// Complete read-only staff status page snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, ToSchema)]
pub struct StaffStatusSnapshot {
    /// Unix epoch seconds when this snapshot was built.
    pub generated_at: i64,
    /// Summary counts across the displayed items.
    pub summary: StaffSummary,
    /// Count of live workers currently in the `"working"` state.
    pub workers_active: usize,
    /// Sanitized live worker activity badges (zero hostnames, UUIDs, or worker codes).
    pub workers: Vec<StaffWorkerBadge>,
    /// Prioritized, sanitized staff-facing items (at most [`MAX_STAFF_ITEMS`]).
    pub items: Vec<StaffItem>,
    /// Monotonic completion celebration sequence incremented on live turn completions (omitted when 0).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub swallow_seq: Option<u64>,
    /// Sanitized live activity status for the main coordinator (omitted when unavailable).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinator: Option<StaffCoordinatorStatus>,
}

/// Parse a stored tracker timestamp (RFC 3339 or Unix epoch digits) into Unix epoch seconds.
pub fn parse_touched_secs(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(ts) = trimmed.parse::<jiff::Timestamp>() {
        let secs = ts.as_second();
        return (secs > 0).then_some(secs);
    }
    if trimmed.bytes().all(|b| b.is_ascii_digit()) {
        let parsed = trimmed.parse::<i64>().ok()?;
        let secs = if parsed >= MILLIS_CUTOFF {
            parsed / 1_000
        } else {
            parsed
        };
        return (secs > 0).then_some(secs);
    }
    None
}

/// Sanitize a raw tracker title into a short, plain-English staff title.
///
/// Returns `None` for purely internal/engineering tasks or if any technical
/// identifier, file extension, or internal path survives cleanup.
pub fn simplify_staff_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let without_tech_parens = TECH_PAREN_RE.replace_all(trimmed, " ");
    if is_internal_jargon(&without_tech_parens) {
        return None;
    }

    let stripped = strip_technical_tokens(&without_tech_parens);
    let cleaned = clean_edges_and_spaces(&stripped);
    if cleaned.len() < MIN_STAFF_TITLE_CHARS || !cleaned.chars().any(char::is_alphabetic) {
        return None;
    }

    let tightened = tighten_staff_phrases(&cleaned);
    let capitalized = capitalize_first(&tightened);
    let bounded = condense_to_limit(&capitalized, MAX_STAFF_TITLE_CHARS);
    if bounded.chars().count() < MIN_STAFF_TITLE_CHARS || has_surviving_jargon(&bounded) {
        return None;
    }
    Some(bounded)
}

/// Validate and normalize a curated plain-English staff title for `staff_copy`.
///
/// Unlike [`simplify_staff_title`], this rejects any input that contains raw ticket IDs,
/// worker codes, hostnames, UUIDs, file paths, or engineering jargon instead of silently
/// stripping them.
pub fn sanitize_staff_cached_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || contains_forbidden_staff_jargon(trimmed) {
        return None;
    }
    let cleaned = clean_edges_and_spaces(&strip_branch_leak(trimmed));
    if cleaned.chars().count() < MIN_STAFF_TITLE_CHARS || !cleaned.chars().any(char::is_alphabetic)
    {
        return None;
    }
    let capitalized = capitalize_first(&cleaned);
    let bounded = condense_to_limit(&capitalized, MAX_STAFF_TITLE_CHARS);
    if bounded.chars().count() < MIN_STAFF_TITLE_CHARS || contains_forbidden_staff_jargon(&bounded)
    {
        return None;
    }
    Some(bounded)
}

/// Validate and normalize a curated plain-English `latest_update` blurb for `staff_copy`.
///
/// Rejects empty, overly short, or jargon/ID-bearing text so internal markers can never
/// be persisted or displayed on the staff status page.
pub fn sanitize_staff_update(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || contains_forbidden_staff_jargon(trimmed) {
        return None;
    }
    let collapsed = MULTISPACE_RE.replace_all(trimmed, " ");
    let tightened = SPACE_BEFORE_PUNCT_RE.replace_all(collapsed.trim(), "$1");
    let clean = tightened.trim();
    let count = clean.chars().count();
    if !(MIN_STAFF_UPDATE_CHARS..=MAX_STAFF_UPDATE_CHARS).contains(&count)
        || !clean.chars().any(char::is_alphabetic)
    {
        return None;
    }
    let capitalized = capitalize_first(clean);
    if contains_forbidden_staff_jargon(&capitalized) {
        return None;
    }
    Some(capitalized)
}

/// Infer the plain-English application area from a task title.
pub fn infer_staff_area(title: &str) -> StaffArea {
    if AREA_PRODUCT_SCREEN_RE.is_match(title) {
        StaffArea::Products
    } else if AREA_TRANSFERS_RE.is_match(title) {
        StaffArea::Transfers
    } else if AREA_HOTELS_RE.is_match(title) {
        StaffArea::Hotels
    } else if AREA_BILLING_RE.is_match(title) {
        StaffArea::InvoicesAndBilling
    } else if AREA_GUIDES_RE.is_match(title) {
        StaffArea::GuidesAndOps
    } else if AREA_REPORTS_RE.is_match(title) {
        StaffArea::Reports
    } else if AREA_BOOKINGS_RE.is_match(title) {
        StaffArea::Bookings
    } else if AREA_ITINERARIES_RE.is_match(title) {
        StaffArea::Itineraries
    } else if AREA_PRODUCTS_RE.is_match(title) {
        StaffArea::Products
    } else {
        StaffArea::General
    }
}

/// Build the prioritized, sanitized staff status snapshot from joined tracker tasks and workers.
pub fn build_staff_status(
    inputs: &[RawStaffTaskInput],
    workers: &[RawStaffWorkerInput],
    now_secs: i64,
) -> StaffStatusSnapshot {
    let ranked: Vec<RankedItem> = inputs
        .iter()
        .filter_map(|input| project_item(input, now_secs))
        .collect();

    let mut merged = merge_duplicate_items(ranked, now_secs);
    merged.sort_by(compare_ranked_items);

    let items = select_balanced_items(merged);
    let summary = summarize_items(&items);
    let (projected_workers, workers_active) = project_workers(workers);

    StaffStatusSnapshot {
        generated_at: now_secs,
        summary,
        workers_active,
        workers: projected_workers,
        items,
        swallow_seq: None,
        coordinator: None,
    }
}

/// Collapse cards that describe the same work into one, keeping the furthest-along stage.
///
/// Two cards are the same work when they share a task or PR reference, when their titles
/// match after dropping punctuation and case, or, in the same or a neighbouring stage and with
/// the same numbers, when their title stems overlap strongly (Jaccard at least 0.70) or one
/// title's stems are all inside the other's. The kept card takes the freshest update time of the group.
fn merge_duplicate_items(ranked: Vec<RankedItem>, now_secs: i64) -> Vec<RankedItem> {
    let mut parent: Vec<usize> = (0..ranked.len()).collect();
    for left in 0..ranked.len() {
        for right in (left + 1)..ranked.len() {
            if same_work(&ranked[left], &ranked[right]) {
                union_groups(&mut parent, left, right);
            }
        }
    }

    let mut groups: BTreeMap<usize, Vec<RankedItem>> = BTreeMap::new();
    for (idx, entry) in ranked.into_iter().enumerate() {
        let root = find_group(&mut parent, idx);
        groups.entry(root).or_default().push(entry);
    }

    groups
        .into_values()
        .filter_map(|group| {
            let freshest = group.iter().map(|entry| entry.touched_secs).max()?;
            let mut keep = group.into_iter().max_by(|a, b| {
                a.stage
                    .progress()
                    .cmp(&b.stage.progress())
                    .then_with(|| {
                        Reverse(almost_ready_subrank(a.stage))
                            .cmp(&Reverse(almost_ready_subrank(b.stage)))
                    })
                    .then_with(|| a.touched_secs.cmp(&b.touched_secs))
                    .then_with(|| compare_ranked_items(b, a))
            })?;
            if freshest > keep.touched_secs {
                keep.touched_secs = freshest;
                keep.item.updated_label = format_relative_time(Some(freshest), now_secs);
                keep.priority_bucket = stage_priority_bucket(
                    keep.stage,
                    keep.kind,
                    keep.copy_source,
                    Some(freshest),
                    now_secs,
                );
            }
            Some(keep)
        })
        .collect()
}

fn find_group(parent: &mut [usize], idx: usize) -> usize {
    let mut root = idx;
    while parent[root] != root {
        root = parent[root];
    }
    let mut node = idx;
    while parent[node] != root {
        let next = parent[node];
        parent[node] = root;
        node = next;
    }
    root
}

fn union_groups(parent: &mut [usize], left: usize, right: usize) {
    let left_root = find_group(parent, left);
    let right_root = find_group(parent, right);
    if left_root != right_root {
        parent[right_root.max(left_root)] = right_root.min(left_root);
    }
}

fn same_work(left: &RankedItem, right: &RankedItem) -> bool {
    if !left.dedup.task_refs.is_disjoint(&right.dedup.task_refs)
        || !left.dedup.pr_refs.is_disjoint(&right.dedup.pr_refs)
        || left.dedup.title_key == right.dedup.title_key
    {
        return true;
    }
    let stage_gap = stage_rank(left.stage).abs_diff(stage_rank(right.stage));
    stage_gap <= 1
        && left.dedup.numbers == right.dedup.numbers
        && similar_stems(&left.dedup.stems, &right.dedup.stems)
}

const fn stage_rank(stage: StaffStage) -> u8 {
    match stage {
        StaffStage::Received => 0,
        StaffStage::Working => 1,
        StaffStage::Checking => 2,
        StaffStage::AlmostReady(_) => 3,
        StaffStage::Live => 4,
    }
}

const fn almost_ready_subrank(stage: StaffStage) -> u8 {
    match stage {
        StaffStage::AlmostReady(AlmostReadyKind::FinalSignOff) => 1,
        StaffStage::Received
        | StaffStage::Working
        | StaffStage::Checking
        | StaffStage::AlmostReady(AlmostReadyKind::OnStaging)
        | StaffStage::Live => 0,
    }
}

const MIN_DEDUP_STEMS: usize = 3;
const MIN_SUBSET_STEMS: usize = 4;
const DEDUP_JACCARD_NUM: usize = 7;
const DEDUP_JACCARD_DEN: usize = 10;

fn similar_stems(left: &BTreeSet<String>, right: &BTreeSet<String>) -> bool {
    let (short, long) = if left.len() <= right.len() {
        (left, right)
    } else {
        (right, left)
    };
    if short.len() < MIN_DEDUP_STEMS {
        return false;
    }
    let shared = short.intersection(long).count();
    let union = short.len() + long.len() - shared;
    let jaccard_ok = shared * DEDUP_JACCARD_DEN >= union * DEDUP_JACCARD_NUM;
    let subset_ok = short.len() >= MIN_SUBSET_STEMS && shared == short.len();
    jaccard_ok || subset_ok
}

/// Punctuation-free, lowercase, single-spaced title used to spot duplicate cards.
fn normalized_title_key(title: &str) -> String {
    title
        .to_lowercase()
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
}

/// Meaningful word stems (four or more letters, light suffix stripping) of a title.
fn title_stems(title_key: &str) -> BTreeSet<String> {
    title_key
        .split(' ')
        .filter_map(|word| {
            let word = match word {
                "twice" | "double" | "both" => "two",
                other => other,
            };
            if word == "two" {
                return Some(word.to_owned());
            }
            if word.chars().count() < 4 || DEDUP_STOP_WORDS.contains(&word) {
                return None;
            }
            Some(stem_word(word))
        })
        .collect()
}

fn stem_word(word: &str) -> String {
    for suffix in ["ing", "ed", "s"] {
        if let Some(base) = word.strip_suffix(suffix)
            && base.chars().count() >= 3
            && !(suffix == "s" && base.ends_with('s'))
        {
            return base.to_owned();
        }
    }
    word.to_owned()
}

const DEDUP_STOP_WORDS: &[&str] = &[
    "with", "from", "that", "when", "into", "onto", "this", "than", "then", "they", "them", "have",
    "been", "were", "also", "only", "just", "still", "every", "each", "does", "after", "before",
    "without", "while", "your", "their", "there", "what", "which",
];

/// Explicit references and title fingerprints used to merge duplicate cards.
struct DedupKeys {
    task_refs: BTreeSet<String>,
    pr_refs: BTreeSet<i64>,
    title_key: String,
    stems: BTreeSet<String>,
    numbers: BTreeSet<String>,
}

fn dedup_keys(input: &RawStaffTaskInput, title: &str) -> DedupKeys {
    let mut task_refs: BTreeSet<String> = std::iter::once(input.title.as_str())
        .chain(input.linked_pr_text.iter().map(String::as_str))
        .flat_map(referenced_task_ids)
        .collect();
    let own_id = input.task_id.trim();
    if !own_id.is_empty() {
        task_refs.insert(own_id.to_ascii_uppercase());
    }
    let title_key = normalized_title_key(title);
    DedupKeys {
        task_refs,
        pr_refs: input
            .pr_numbers
            .iter()
            .copied()
            .filter(|n| *n > 0)
            .collect(),
        stems: title_stems(&title_key),
        numbers: title_key
            .split(' ')
            .filter(|word| word.bytes().all(|b| b.is_ascii_digit()))
            .map(str::to_owned)
            .collect(),
        title_key,
    }
}

fn compare_ranked_items(left: &RankedItem, right: &RankedItem) -> std::cmp::Ordering {
    left.priority_bucket
        .cmp(&right.priority_bucket)
        .then_with(|| {
            if left.stage == StaffStage::Received && right.stage == StaffStage::Received {
                Reverse(left.touched_secs)
                    .cmp(&Reverse(right.touched_secs))
                    .then_with(|| left.kind_rank.cmp(&right.kind_rank))
            } else {
                almost_ready_subrank(left.stage)
                    .cmp(&almost_ready_subrank(right.stage))
                    .then_with(|| left.kind_rank.cmp(&right.kind_rank))
                    .then_with(|| Reverse(left.touched_secs).cmp(&Reverse(right.touched_secs)))
            }
        })
        .then_with(|| left.item.title.cmp(&right.item.title))
}

fn select_balanced_items(merged: Vec<RankedItem>) -> Vec<StaffItem> {
    let mut almost_ready = Vec::new();
    let mut working = Vec::new();
    let mut checking = Vec::new();
    let mut received = Vec::new();
    let mut live = Vec::new();

    for entry in merged {
        match entry.stage {
            StaffStage::AlmostReady(_) => almost_ready.push(entry),
            StaffStage::Working => working.push(entry),
            StaffStage::Checking => checking.push(entry),
            StaffStage::Received => received.push(entry),
            StaffStage::Live => live.push(entry),
        }
    }

    let total_active = almost_ready.len() + working.len() + checking.len() + received.len();
    let live_reserve = live.len().min(MAX_LIVE_STAFF_ITEMS);
    let active_budget = MAX_STAFF_ITEMS
        .saturating_sub(live_reserve)
        .min(total_active);
    let live_budget = MAX_STAFF_ITEMS
        .saturating_sub(active_budget)
        .min(MAX_LIVE_STAFF_ITEMS)
        .min(live.len());

    let mut kept_active = Vec::with_capacity(active_budget);
    let mut overflow = Vec::new();
    for (bucket, floor) in [
        (almost_ready, STAGE_FLOOR_ALMOST_READY),
        (working, STAGE_FLOOR_WORKING),
        (checking, STAGE_FLOOR_CHECKING),
        (received, STAGE_FLOOR_RECEIVED),
    ] {
        let mut iter = bucket.into_iter();
        kept_active.extend(iter.by_ref().take(floor));
        overflow.extend(iter);
    }

    let remaining_active = active_budget.saturating_sub(kept_active.len());
    if remaining_active > 0 {
        overflow.sort_by(compare_ranked_items);
        kept_active.extend(overflow.into_iter().take(remaining_active));
    }

    kept_active.sort_by(compare_ranked_items);

    let mut items = Vec::with_capacity(kept_active.len() + live_budget);
    items.extend(kept_active.into_iter().map(|entry| entry.item));
    items.extend(live.into_iter().take(live_budget).map(|entry| entry.item));
    items
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CopySource {
    Curated,
    Generated,
}

struct RankedItem {
    priority_bucket: u8,
    kind_rank: u8,
    touched_secs: i64,
    stage: StaffStage,
    kind: StaffWorkKind,
    copy_source: CopySource,
    dedup: DedupKeys,
    item: StaffItem,
}

fn project_item(input: &RawStaffTaskInput, now_secs: i64) -> Option<RankedItem> {
    let stage = classify_stage(input, now_secs)?;
    let curated_title = input
        .cached_title
        .as_deref()
        .and_then(sanitize_staff_cached_title);
    let curated_update = input
        .cached_update
        .as_deref()
        .and_then(sanitize_staff_update);
    let copy_source = if curated_title.is_some() || curated_update.is_some() {
        CopySource::Curated
    } else {
        CopySource::Generated
    };
    let title = curated_title.or_else(|| simplify_staff_title(&input.title))?;
    let kind = classify_kind(input.bug_hint, &input.title);
    let area = infer_staff_area(&title);
    let latest_update =
        curated_update.unwrap_or_else(|| generate_latest_update(stage, kind, area, &title));
    let received_label = input.created_secs.or(input.touched_secs).map_or_else(
        || "Recently".to_owned(),
        |ts| format_bkk_date_label(ts, now_secs),
    );
    let updated_label = format_relative_time(input.touched_secs, now_secs);
    let timeline = build_timeline(stage, input.created_secs, input.touched_secs, now_secs);
    let priority_bucket =
        stage_priority_bucket(stage, kind, copy_source, input.touched_secs, now_secs);
    let kind_rank = match kind {
        StaffWorkKind::BugFix => 0,
        StaffWorkKind::Improvement => 1,
    };

    let dedup = dedup_keys(input, &title);
    Some(RankedItem {
        priority_bucket,
        kind_rank,
        touched_secs: input.touched_secs.unwrap_or(0),
        stage,
        kind,
        copy_source,
        dedup,
        item: StaffItem {
            id: opaque_item_id(area, &title),
            title,
            kind: kind.as_str(),
            area: area.as_str(),
            stage: stage.label_for(kind),
            stage_key: stage.key(),
            progress: stage.progress(),
            latest_update,
            received_label,
            updated_label,
            timeline,
        },
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum WorkerActivitySource {
    Named,
    Generic,
    Idle,
}

struct ProjectedWorker {
    roster_key: Option<u64>,
    role: &'static str,
    activity: String,
    state: &'static str,
    live_phase: Option<LiveWorkerPhase>,
    source: WorkerActivitySource,
}

fn project_workers(inputs: &[RawStaffWorkerInput]) -> (Vec<StaffWorkerBadge>, usize) {
    let mut projected: Vec<ProjectedWorker> = inputs.iter().filter_map(project_worker).collect();
    let workers_active = projected
        .iter()
        .filter(|worker| worker.state == "working")
        .count();

    projected.sort_by(|left, right| {
        (left.state != "working", worker_source_rank(left.source))
            .cmp(&(right.state != "working", worker_source_rank(right.source)))
            .then_with(|| worker_role_rank(left.role).cmp(&worker_role_rank(right.role)))
            .then_with(|| left.activity.cmp(&right.activity))
    });

    let badges = collect_worker_badges(projected);
    (badges, workers_active)
}

fn collect_worker_badges(projected: Vec<ProjectedWorker>) -> Vec<StaffWorkerBadge> {
    let mut badges = Vec::with_capacity(projected.len().min(MAX_STAFF_WORKERS));
    let mut seen_generic = BTreeSet::new();
    let mut idle_emitted = 0_usize;

    for worker in projected {
        if badges.len() >= MAX_STAFF_WORKERS {
            break;
        }
        let activity = match worker.source {
            WorkerActivitySource::Named => worker.activity,
            WorkerActivitySource::Idle => {
                if worker.roster_key.is_none() {
                    if idle_emitted >= MAX_IDLE_STAFF_WORKERS {
                        continue;
                    }
                    idle_emitted += 1;
                }
                worker.activity
            }
            WorkerActivitySource::Generic if worker.state == "blocked" => {
                "Waiting for help".to_owned()
            }
            WorkerActivitySource::Generic if worker.state == "completed" => {
                "Work complete".to_owned()
            }
            WorkerActivitySource::Generic => {
                match next_distinct_generic_activity(worker.role, &mut seen_generic) {
                    Some(message) => message.to_owned(),
                    None if worker.roster_key.is_some() => "Working on an update".to_owned(),
                    None => continue,
                }
            }
        };
        badges.push(StaffWorkerBadge {
            key: worker.roster_key.map(|key| format!("{key:016x}")),
            role: worker.role,
            activity,
            state: worker.state,
            live_phase: worker.live_phase.map(LiveWorkerPhase::as_str),
            live_action: worker.live_phase.map(LiveWorkerPhase::plain_english_action),
        });
    }
    badges
}

fn project_worker(input: &RawStaffWorkerInput) -> Option<ProjectedWorker> {
    let raw_state = input.state.trim().to_ascii_lowercase();
    let base_state = match raw_state.as_str() {
        "running" | "initializing" | "working" | "active" => "working",
        "idle" | "waiting" => "idle",
        "blocked" | "waiting-owner" | "error" | "failed" => "blocked",
        "completed" | "done" => "completed",
        _ => return None,
    };
    let state = match input.live_phase {
        Some(LiveWorkerPhase::Waiting) => "blocked",
        Some(LiveWorkerPhase::Completed) => "completed",
        Some(
            LiveWorkerPhase::Writing
            | LiveWorkerPhase::Inspecting
            | LiveWorkerPhase::Testing
            | LiveWorkerPhase::Thinking,
        ) => "working",
        None => base_state,
    };
    let stage_hint = input.task_stage_hint.trim().to_ascii_lowercase();
    let role = if matches!(
        stage_hint.as_str(),
        "review" | "checking" | "almost_ready" | "merged"
    ) || is_checking_step(&stage_hint)
        || is_finalizing_step(&stage_hint)
    {
        "checker"
    } else if input.task_bug_hint == BugHint::Bug
        || input
            .task_title
            .as_deref()
            .is_some_and(title_signals_worker_bug)
        || input
            .fallback_title
            .as_deref()
            .is_some_and(title_signals_worker_bug)
    {
        "fixer"
    } else {
        "builder"
    };

    if state == "idle" {
        return Some(ProjectedWorker {
            roster_key: input.roster_key,
            role,
            activity: "Ready for next task".to_owned(),
            state,
            live_phase: None,
            source: WorkerActivitySource::Idle,
        });
    }

    let named =
        resolve_worker_activity(input.task_title.as_deref(), input.fallback_title.as_deref());

    match named {
        Some(activity) => Some(ProjectedWorker {
            roster_key: input.roster_key,
            role,
            activity,
            state,
            live_phase: input.live_phase,
            source: WorkerActivitySource::Named,
        }),
        None => Some(ProjectedWorker {
            roster_key: input.roster_key,
            role,
            activity: String::new(),
            state,
            live_phase: input.live_phase,
            source: WorkerActivitySource::Generic,
        }),
    }
}

fn title_signals_worker_bug(title: &str) -> bool {
    BUG_SIGNAL_RE.is_match(title) || WORKER_DEFECT_SIGNAL_RE.is_match(title)
}

/// Produce a plain-English worker badge activity from primary and optional fallback titles.
///
/// Tries strict `simplify_staff_title` across primary then fallback first so a clean PR title
/// wins over a stale internal task title; falls back to the technical-to-plain-English worker
/// rewriter when both titles contain engineering terms. Every returned string is strictly verified
/// against [`contains_forbidden_staff_jargon`].
fn resolve_worker_activity(primary: Option<&str>, fallback: Option<&str>) -> Option<String> {
    let candidates = [primary, fallback];
    for candidate in candidates.into_iter().flatten() {
        if let Some(clean) = simplify_staff_title(candidate) {
            let polished = polish_worker_activity(&clean, candidate);
            if let Some(valid) = finalize_worker_activity(&polished) {
                return Some(valid);
            }
        }
    }
    for candidate in candidates.into_iter().flatten() {
        if let Some(rewritten) = rewrite_technical_worker_title(candidate)
            && let Some(valid) = finalize_worker_activity(&rewritten)
        {
            return Some(valid);
        }
    }
    None
}

fn finalize_worker_activity(candidate: &str) -> Option<String> {
    let cleaned = clean_edges_and_spaces(candidate);
    let capitalized = capitalize_first(&cleaned);
    let short = condense_to_limit(&capitalized, MAX_WORKER_ACTIVITY_CHARS);
    (short.chars().count() >= MIN_STAFF_TITLE_CHARS
        && short.chars().any(char::is_alphabetic)
        && !contains_forbidden_staff_jargon(&short))
    .then_some(short)
}

fn polish_worker_activity(clean: &str, raw: &str) -> String {
    if let Some(rewritten) =
        match_known_worker_phrase(raw).or_else(|| match_known_worker_phrase(clean))
    {
        return rewritten.to_owned();
    }
    let without_version = VERSION_TAG_RE.replace_all(clean, " ");
    clean_edges_and_spaces(&without_version)
}

fn rewrite_technical_worker_title(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }

    let without_truncated_paren = TRUNCATED_PAREN_RE.replace(trimmed, "");
    let without_tech_parens = TECH_PAREN_RE.replace_all(&without_truncated_paren, " ");
    let scope = extract_conventional_scope(&without_tech_parens);

    if let Some(known) = match_known_worker_phrase(&without_tech_parens) {
        return Some(known.to_owned());
    }

    let without_pr_slice = PR_SLICE_TAG_RE.replace_all(&without_tech_parens, " ");
    let without_version = VERSION_TAG_RE.replace_all(&without_pr_slice, " ");
    let stripped = clean_edges_and_spaces(&strip_technical_tokens(&without_version));

    if let Some(known) = match_known_worker_phrase(&stripped) {
        return Some(known.to_owned());
    }

    if WORKER_PERF_JARGON_RE.is_match(&without_tech_parens) {
        if let Some(subject) = extract_perf_subject(&stripped) {
            return Some(format!(
                "Speeding up {}",
                lowercase_leading_unless_acronym(&subject)
            ));
        }
        if let Some(area_scope) = scope.as_deref().and_then(staff_scope_label) {
            return Some(format!("Speeding up {area_scope}"));
        }
        return None;
    }

    if stripped.chars().count() >= MIN_STAFF_TITLE_CHARS {
        let tightened = tighten_staff_phrases(&stripped);
        let capitalized = capitalize_first(&tightened);
        if !contains_forbidden_staff_jargon(&capitalized) {
            return Some(capitalized);
        }
    }
    None
}

fn match_known_worker_phrase(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    if (lower.contains("sell price")
        && (lower.contains("re-read")
            || lower.contains("reread")
            || lower.contains("whole booking")
            || lower.contains("checks")))
        || lower.contains("sell-only save")
    {
        return Some("Faster sell-price saves on bookings");
    }
    if (lower.contains("booking item edit") || lower.contains("booking line edit"))
        && (lower.contains("sql")
            || lower.contains("statement")
            || lower.contains("quer")
            || lower.contains("budget")
            || lower.contains("round trip")
            || lower.contains("n+1"))
    {
        return Some("Speeding up booking line edits");
    }
    if (lower.contains("architecture test") || lower.contains("test suite"))
        && (lower.contains("memory")
            || lower.contains("gib")
            || lower.contains("mib")
            || lower.contains("oom")
            || lower.contains("peak")
            || lower.contains("faster")
            || lower.contains("speed")
            || lower.contains("slow"))
    {
        return Some("Faster, lighter quality checks");
    }
    if lower.contains("itinerary")
        && lower.contains("print")
        && lower.contains("day")
        && lower.contains("text")
    {
        return Some("Itinerary printing and day text");
    }
    if lower.contains("extra protection") && lower.contains("line") {
        return Some("Protecting extras on booking lines");
    }
    None
}

fn extract_conventional_scope(raw: &str) -> Option<String> {
    let caps = CONVENTIONAL_SCOPE_RE.captures(raw.trim())?;
    let scope = caps.get(1)?.as_str().trim();
    (!scope.is_empty()).then(|| scope.to_ascii_lowercase())
}

fn staff_scope_label(scope: &str) -> Option<&'static str> {
    match scope {
        "booking" | "bookings" => Some("bookings"),
        "transfer" | "transfers" => Some("transfers"),
        "hotel" | "hotels" => Some("hotels"),
        "product" | "products" => Some("products"),
        "invoice" | "invoices" | "billing" => Some("invoices and billing"),
        "guide" | "guides" | "ops" => Some("guides and ops"),
        "report" | "reports" => Some("reports"),
        "itinerary" | "itineraries" => Some("itineraries"),
        "pricing" | "price" | "rates" => Some("pricing"),
        "voucher" | "vouchers" => Some("vouchers"),
        _ => None,
    }
}

fn extract_perf_subject(stripped: &str) -> Option<String> {
    let head = stripped
        .split([':', '—', '–'])
        .next()
        .map_or(stripped, str::trim);

    if let Some(matched) = PERF_PREDICATE_RE.find(head) {
        let before = clean_perf_subject_phrase(&head[..matched.start()]);
        if is_clean_worker_subject(&before) {
            return Some(before);
        }
    }

    if let Some(caps) = PERF_TARGET_PREPOSITION_RE.captures(head)
        && let Some(target) = caps.get(1)
    {
        let cleaned = clean_perf_subject_phrase(target.as_str());
        if is_clean_worker_subject(&cleaned) {
            return Some(cleaned);
        }
    }

    None
}

fn clean_perf_subject_phrase(raw: &str) -> String {
    let without_tech = PERF_NOISE_WORDS_RE.replace_all(raw, " ");
    let without_article = strip_leading_article(&clean_edges_and_spaces(&without_tech));
    strip_dangling_tail(&without_article)
}

fn is_clean_worker_subject(subject: &str) -> bool {
    if subject.chars().count() < 4
        || !subject.chars().any(char::is_alphabetic)
        || contains_forbidden_staff_jargon(subject)
    {
        return false;
    }
    subject.split_whitespace().any(|word| {
        let clean = word.trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
        clean.len() >= 3
            && !matches!(
                clean.to_ascii_lowercase().as_str(),
                "the"
                    | "and"
                    | "for"
                    | "with"
                    | "from"
                    | "database"
                    | "query"
                    | "queries"
                    | "memory"
                    | "cache"
                    | "backend"
                    | "frontend"
                    | "api"
                    | "server"
                    | "client"
                    | "code"
                    | "app"
                    | "system"
                    | "optimize"
                    | "reduce"
                    | "avoid"
                    | "cut"
                    | "remove"
                    | "keep"
                    | "stay"
                    | "under"
                    | "too"
                    | "many"
                    | "extra"
                    | "duplicate"
                    | "slow"
                    | "fast"
                    | "load"
                    | "loading"
                    | "reads"
                    | "read"
            )
    })
}

fn lowercase_leading_unless_acronym(text: &str) -> String {
    let mut chars = text.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let rest = chars.as_str();
    let second_is_upper = rest.chars().next().is_some_and(char::is_uppercase);
    if !first.is_uppercase() || second_is_upper {
        return text.to_owned();
    }
    let mut out = String::with_capacity(text.len());
    for ch in first.to_lowercase() {
        out.push(ch);
    }
    out.push_str(rest);
    out
}

fn next_distinct_generic_activity(
    role: &'static str,
    seen: &mut BTreeSet<&'static str>,
) -> Option<&'static str> {
    let pool: &[&'static str] = match role {
        "checker" => &[
            "Checking recent updates",
            "Checking quality",
            "Reviewing changes",
        ],
        "fixer" => &[
            "Fixing an app issue",
            "Tracking down a bug",
            "Verifying a fix",
        ],
        _ => &[
            "Improving the app",
            "Preparing updates",
            "Checking quality",
            "Keeping things fast",
        ],
    };
    pool.iter().copied().find(|msg| seen.insert(msg))
}

const fn worker_source_rank(source: WorkerActivitySource) -> u8 {
    match source {
        WorkerActivitySource::Named => 0,
        WorkerActivitySource::Generic => 1,
        WorkerActivitySource::Idle => 2,
    }
}

fn worker_role_rank(role: &str) -> u8 {
    match role {
        "fixer" => 0,
        "builder" => 1,
        "checker" => 2,
        _ => 3,
    }
}

fn classify_stage(input: &RawStaffTaskInput, now_secs: i64) -> Option<StaffStage> {
    let state = input.state.trim().to_ascii_lowercase();
    if input.live_status == LiveStatus::Live || state == "live" {
        let touched = input.touched_secs?;
        let age = now_secs.saturating_sub(touched);
        return (age <= RECENT_LIVE_WINDOW_SECS).then_some(StaffStage::Live);
    }

    let step = input.playbook_step.trim().to_ascii_lowercase();
    match state.as_str() {
        "merged" => {
            if input.pr_numbers.is_empty()
                && input.created_secs.is_some_and(|created| {
                    now_secs.saturating_sub(created) > STALE_UNLINKED_MERGED_SECS
                })
            {
                None
            } else {
                Some(StaffStage::AlmostReady(AlmostReadyKind::OnStaging))
            }
        }
        "review" => {
            if input.pr_presence == PrPresence::Open
                && input.pr_checks == PrChecksState::Passing
                && is_finalizing_step(&step)
            {
                Some(StaffStage::AlmostReady(AlmostReadyKind::FinalSignOff))
            } else {
                Some(StaffStage::Checking)
            }
        }
        "building" => {
            if input.pr_presence == PrPresence::Open || is_checking_step(&step) {
                Some(StaffStage::Checking)
            } else {
                Some(StaffStage::Working)
            }
        }
        "waiting-owner" => {
            if input.pr_presence == PrPresence::Open && input.pr_checks == PrChecksState::Passing {
                Some(StaffStage::AlmostReady(AlmostReadyKind::FinalSignOff))
            } else if input.pr_presence == PrPresence::Open || is_checking_step(&step) {
                Some(StaffStage::Checking)
            } else if input.worker_assignment == WorkerAssignment::Assigned {
                Some(StaffStage::Working)
            } else {
                Some(StaffStage::Received)
            }
        }
        "waiting" => {
            if input.pr_presence == PrPresence::Open || is_checking_step(&step) {
                Some(StaffStage::Checking)
            } else if input.worker_assignment == WorkerAssignment::Assigned {
                Some(StaffStage::Working)
            } else {
                Some(StaffStage::Received)
            }
        }
        "planned" | "untriaged" => {
            if input.pr_presence == PrPresence::Open || is_checking_step(&step) {
                Some(StaffStage::Checking)
            } else if input.worker_assignment == WorkerAssignment::Assigned || !step.is_empty() {
                Some(StaffStage::Working)
            } else {
                Some(StaffStage::Received)
            }
        }
        _ => None,
    }
}

fn is_finalizing_step(step: &str) -> bool {
    step.contains("merge") || step.contains("deploy") || step.contains("ready")
}

fn is_checking_step(step: &str) -> bool {
    step.contains("verify")
        || step.contains("review")
        || step.contains("check")
        || step.contains("qa")
        || step.contains("test")
}

fn classify_kind(bug_hint: BugHint, raw_title: &str) -> StaffWorkKind {
    if bug_hint == BugHint::Bug
        || classify_work_kind(raw_title, None) == WorkKind::BugFix
        || BUG_SIGNAL_RE.is_match(raw_title)
    {
        StaffWorkKind::BugFix
    } else {
        StaffWorkKind::Improvement
    }
}

fn stage_priority_bucket(
    stage: StaffStage,
    kind: StaffWorkKind,
    copy_source: CopySource,
    touched_secs: Option<i64>,
    now_secs: i64,
) -> u8 {
    match stage {
        StaffStage::AlmostReady(_) => 0,
        StaffStage::Working => match kind {
            StaffWorkKind::BugFix => 1,
            StaffWorkKind::Improvement => 4,
        },
        StaffStage::Checking => match kind {
            StaffWorkKind::BugFix => 2,
            StaffWorkKind::Improvement => 3,
        },
        StaffStage::Received => match copy_source {
            CopySource::Curated => 5,
            CopySource::Generated => 6,
        },
        StaffStage::Live => {
            let is_today = touched_secs
                .is_some_and(|ts| now_secs.saturating_sub(ts) <= LIVE_TODAY_WINDOW_SECS);
            if is_today { 7 } else { 8 }
        }
    }
}

fn summarize_items(items: &[StaffItem]) -> StaffSummary {
    let mut summary = StaffSummary {
        all: items.len(),
        ..StaffSummary::default()
    };
    for item in items {
        match item.stage_key {
            "received" => summary.received += 1,
            "working" => summary.working += 1,
            "checking" => summary.checking += 1,
            "almost_ready" => summary.almost_ready += 1,
            "live" => {
                summary.live_recently += 1;
                summary.ready += 1;
            }
            _ => {}
        }
    }
    summary
}

fn opaque_item_id(area: StaffArea, title: &str) -> String {
    const FNV_OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0000_0100_0000_01b3;

    let mut hash = FNV_OFFSET_BASIS;
    for byte in area.as_str().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    hash ^= u64::from(b'\0');
    hash = hash.wrapping_mul(FNV_PRIME);
    for byte in title.to_ascii_lowercase().as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(FNV_PRIME);
    }
    let [b0, b1, b2, b3, b4, b5, b6, b7] = hash.to_be_bytes();
    let folded = u32::from_be_bytes([b0 ^ b4, b1 ^ b5, b2 ^ b6, b3 ^ b7]);
    format!("item-{folded:08x}")
}

fn generate_latest_update(
    stage: StaffStage,
    kind: StaffWorkKind,
    area: StaffArea,
    title: &str,
) -> String {
    let topic = area_topic_phrase(area, title);
    match (stage, kind) {
        (StaffStage::Received, StaffWorkKind::BugFix) => format!(
            "We have received this report about {topic} and queued it for the team. We will post an update once work starts."
        ),
        (StaffStage::Received, StaffWorkKind::Improvement) => format!(
            "We have noted this request for {topic} and added it to the queue. We will share an update when the team begins."
        ),
        (StaffStage::Working, StaffWorkKind::BugFix) => format!(
            "The team is actively fixing this issue with {topic}. We will move it to final checks as soon as the fix is ready."
        ),
        (StaffStage::Working, StaffWorkKind::Improvement) => format!(
            "The team is actively building this improvement for {topic}. We will check everything carefully before releasing it."
        ),
        (StaffStage::Checking, StaffWorkKind::BugFix) => format!(
            "A fix for {topic} is ready and is now being carefully checked. It will go live once everything looks right."
        ),
        (StaffStage::Checking, StaffWorkKind::Improvement) => format!(
            "This improvement for {topic} is built and is now being checked for quality. It will be ready to use shortly."
        ),
        (StaffStage::AlmostReady(AlmostReadyKind::OnStaging), StaffWorkKind::BugFix) => format!(
            "This fix for {topic} is live on staging to preview and lined up for the next production release."
        ),
        (StaffStage::AlmostReady(AlmostReadyKind::OnStaging), StaffWorkKind::Improvement) => {
            format!(
                "This improvement for {topic} is live on staging to preview and lined up for the next production release."
            )
        }
        (StaffStage::AlmostReady(AlmostReadyKind::FinalSignOff), StaffWorkKind::BugFix) => format!(
            "This fix for {topic} passed all checks and is waiting for final approval before release."
        ),
        (StaffStage::AlmostReady(AlmostReadyKind::FinalSignOff), StaffWorkKind::Improvement) => {
            format!(
                "This improvement for {topic} passed all checks and is waiting for final approval before release."
            )
        }
        (StaffStage::Live, StaffWorkKind::BugFix) => format!(
            "This issue with {topic} is now fixed and ready to use in the app. Refresh your page if you still see the old behavior."
        ),
        (StaffStage::Live, StaffWorkKind::Improvement) => {
            format!("This improvement for {topic} is now live and ready to use in the app.")
        }
    }
}

fn area_topic_phrase(area: StaffArea, title: &str) -> &'static str {
    let lower = title.to_ascii_lowercase();
    match area {
        StaffArea::Transfers => {
            if lower.contains("airport") {
                "airport transfers"
            } else if lower.contains("vehicle") {
                "transfer vehicles"
            } else if lower.contains("driver") {
                "driver assignments"
            } else {
                "Transfers"
            }
        }
        StaffArea::Hotels => {
            if lower.contains("check-in") || lower.contains("check-out") {
                "hotel check-in details"
            } else if lower.contains("allotment") {
                "hotel allotments"
            } else if lower.contains("room") {
                "hotel rooms"
            } else {
                "Hotels"
            }
        }
        StaffArea::Bookings => {
            if lower.contains("voucher") {
                "booking vouchers"
            } else if lower.contains("cancel") {
                "booking cancellations"
            } else if lower.contains("guest") {
                "guest details"
            } else {
                "Bookings"
            }
        }
        StaffArea::InvoicesAndBilling => {
            if lower.contains("tax") || lower.contains("vat") {
                "invoice tax details"
            } else if lower.contains("exchange") || lower.contains("currenc") {
                "exchange rates and billing"
            } else if lower.contains("credit") || lower.contains("refund") {
                "credits and refunds"
            } else {
                "Invoices & Billing"
            }
        }
        StaffArea::GuidesAndOps => {
            if lower.contains("airport rep") {
                "airport rep assignments"
            } else if lower.contains("roster") || lower.contains("manifest") {
                "guide schedules"
            } else {
                "Guides & Ops"
            }
        }
        StaffArea::Reports => {
            if lower.contains("export") {
                "report exports"
            } else {
                "Reports"
            }
        }
        StaffArea::Itineraries => "Itineraries",
        StaffArea::Products => {
            if lower.contains("package") {
                "packages"
            } else if lower.contains("coupon") || lower.contains("prepaid") {
                "prepaid extras"
            } else {
                "Products"
            }
        }
        StaffArea::General => "the app",
    }
}

fn build_timeline(
    stage: StaffStage,
    created_secs: Option<i64>,
    touched_secs: Option<i64>,
    now_secs: i64,
) -> StaffTimeline {
    let received_label = created_secs.or(touched_secs).map_or_else(
        || "Recently".to_owned(),
        |ts| format_bkk_date_label(ts, now_secs),
    );
    let latest_label = touched_secs.or(created_secs).map_or_else(
        || "Recently".to_owned(),
        |ts| format_bkk_date_label(ts, now_secs),
    );

    match stage {
        StaffStage::Received => StaffTimeline {
            received: Some(received_label),
            working: None,
            checking: None,
            ready: None,
        },
        StaffStage::Working => StaffTimeline {
            received: Some(received_label),
            working: Some(latest_label),
            checking: None,
            ready: None,
        },
        StaffStage::Checking | StaffStage::AlmostReady(_) => StaffTimeline {
            received: Some(received_label.clone()),
            working: Some(received_label),
            checking: Some(latest_label),
            ready: None,
        },
        StaffStage::Live => StaffTimeline {
            received: Some(received_label.clone()),
            working: Some(received_label),
            checking: Some(latest_label.clone()),
            ready: Some(latest_label),
        },
    }
}

fn format_bkk_date_label(unix_secs: i64, now_secs: i64) -> String {
    let Some(date) = bkk_date(unix_secs) else {
        return "Recently".to_owned();
    };
    if let Some(today) = bkk_date(now_secs) {
        if date == today {
            return "Today".to_owned();
        }
        if today.yesterday().ok() == Some(date) {
            return "Yesterday".to_owned();
        }
    }
    format!("{} {}", date.day(), month_short_name(date.month()))
}

fn bkk_date(unix_secs: i64) -> Option<jiff::civil::Date> {
    let ts = jiff::Timestamp::from_second(unix_secs).ok()?;
    Some(BANGKOK_OFFSET.to_datetime(ts).date())
}

const fn month_short_name(month: i8) -> &'static str {
    match month {
        1 => "Jan",
        2 => "Feb",
        3 => "Mar",
        4 => "Apr",
        5 => "May",
        6 => "Jun",
        7 => "Jul",
        8 => "Aug",
        9 => "Sep",
        10 => "Oct",
        11 => "Nov",
        12 => "Dec",
        _ => "???",
    }
}

fn format_relative_time(touched_secs: Option<i64>, now_secs: i64) -> String {
    let Some(touched) = touched_secs else {
        return "Recently".to_owned();
    };
    let age = now_secs.saturating_sub(touched);
    if age < JUST_NOW_WINDOW_SECS {
        "Just now".to_owned()
    } else if age < HOUR_SECS {
        let mins = (age / 60).max(1);
        format!("{mins}m ago")
    } else if age < DAY_SECS {
        format!("{}h ago", age / HOUR_SECS)
    } else if age < 2 * DAY_SECS {
        "Yesterday".to_owned()
    } else {
        format!("{}d ago", age / DAY_SECS)
    }
}

fn contains_forbidden_staff_jargon(text: &str) -> bool {
    is_internal_jargon(text)
        || has_surviving_jargon(text)
        || TECH_ID_RE.is_match(text)
        || TECH_PAREN_RE.is_match(text)
}

fn is_internal_jargon(raw: &str) -> bool {
    let lower = raw.to_ascii_lowercase();
    if INTERNAL_SUBSTRINGS
        .iter()
        .any(|needle| lower.contains(needle))
    {
        return true;
    }
    INTERNAL_WORD_RE.is_match(raw) || INTERNAL_RELEASE_RE.is_match(raw)
}

fn strip_technical_tokens(raw: &str) -> String {
    let without_branch = strip_branch_leak(raw);
    let without_prove = PROVE_SUFFIX_RE.replace(&without_branch, "");
    let without_tech_parens = TECH_PAREN_RE.replace_all(&without_prove, " ");
    let without_booking_hex = BOOKING_HEX_RE.replace_all(&without_tech_parens, " ");
    let without_ids = TECH_ID_RE.replace_all(&without_booking_hex, " ");
    let without_shas = HEX_SHA_RE.replace_all(&without_ids, |caps: &regex::Captures<'_>| {
        let token = &caps[0];
        if token.bytes().any(|b| b.is_ascii_digit()) {
            " ".to_owned()
        } else {
            token.to_owned()
        }
    });
    let without_empty_parens = EMPTY_WRAPPER_RE.replace_all(&without_shas, " ");
    strip_leading_prefixes(&without_empty_parens)
}

/// Drop a git branch leak such as `... on main: labels` or `... on main` from a title.
fn strip_branch_leak(raw: &str) -> String {
    ON_MAIN_RE.replace_all(raw, "$1").into_owned()
}

fn strip_leading_prefixes(input: &str) -> String {
    let mut current = input.trim();
    loop {
        let trimmed = current.trim_start_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, ':' | '-' | '—' | '–' | '/' | '|')
        });
        if let Some(matched) = LEADING_PREFIX_RE.find(trimmed) {
            current = &trimmed[matched.end()..];
        } else {
            return trimmed.to_owned();
        }
    }
}

fn clean_edges_and_spaces(input: &str) -> String {
    let collapsed = MULTISPACE_RE.replace_all(input, " ");
    let trimmed = collapsed
        .trim()
        .trim_matches(|ch: char| matches!(ch, ':' | '-' | '—' | '–' | '/' | '|' | ',' | ';'));
    let tightened = SPACE_BEFORE_PUNCT_RE.replace_all(trimmed, "$1");
    tightened.trim().to_owned()
}

fn capitalize_first(input: &str) -> String {
    let mut chars = input.chars();
    let Some(first) = chars.next() else {
        return String::new();
    };
    let mut out = String::with_capacity(input.len());
    for ch in first.to_uppercase() {
        out.push(ch);
    }
    out.push_str(chars.as_str());
    out
}

fn tighten_staff_phrases(input: &str) -> String {
    let mut current = strip_leading_article(input);
    for (pattern, replacement) in PHRASE_TIGHTENINGS.iter() {
        if pattern.is_match(&current) {
            current = pattern.replace_all(&current, *replacement).into_owned();
        }
    }
    clean_edges_and_spaces(&current)
}

fn strip_leading_article(input: &str) -> String {
    let trimmed = input.trim();
    let Some(rest) = trimmed
        .strip_prefix("a ")
        .or_else(|| trimmed.strip_prefix("A "))
        .or_else(|| trimmed.strip_prefix("an "))
        .or_else(|| trimmed.strip_prefix("An "))
    else {
        return trimmed.to_owned();
    };
    let rest_trimmed = rest.trim_start();
    if rest_trimmed.chars().count() >= MIN_STAFF_TITLE_CHARS
        && rest_trimmed.split_whitespace().count() >= 3
    {
        rest_trimmed.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn condense_to_limit(input: &str, max_chars: usize) -> String {
    let balanced = strip_unclosed_paren(input);
    let source = if balanced == input {
        balanced
    } else {
        strip_dangling_tail(&balanced)
    };
    if source.chars().count() <= max_chars {
        return source;
    }
    let without_aside = strip_trailing_parenthetical(&source);
    if without_aside.chars().count() <= max_chars {
        return without_aside;
    }
    if let Some(clause) = split_primary_clause(&without_aside, max_chars) {
        return clause;
    }
    if let Some(without_category) = strip_category_prefix(&without_aside) {
        if without_category.chars().count() <= max_chars {
            return without_category;
        }
        if let Some(clause) = split_primary_clause(&without_category, max_chars) {
            return clause;
        }
        if let Some(clause) = split_secondary_clause(&without_category, max_chars) {
            return clause;
        }
    }
    if let Some(clause) = split_secondary_clause(&without_aside, max_chars) {
        return clause;
    }
    trim_clean_words(&without_aside, max_chars)
}

fn strip_trailing_parenthetical(input: &str) -> String {
    let trimmed = input.trim_end();
    if !trimmed.ends_with(')') {
        return trimmed.to_owned();
    }
    let Some(open_idx) = trimmed.rfind(" (") else {
        return trimmed.to_owned();
    };
    let candidate = trimmed[..open_idx].trim_end();
    if candidate.chars().count() >= MIN_CLAUSE_CHARS {
        candidate.to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn strip_category_prefix(input: &str) -> Option<String> {
    let matched = CATEGORY_PREFIX_RE.find(input)?;
    let rest = input[matched.end()..].trim();
    if rest.chars().count() >= MIN_CLAUSE_CHARS && rest.split_whitespace().count() >= 3 {
        Some(capitalize_first(rest))
    } else {
        None
    }
}

fn split_primary_clause(input: &str, max_chars: usize) -> Option<String> {
    const PRIMARY_DELIMS: &[&str] = &[
        "; ",
        " — ",
        " – ",
        ", and ",
        ", without ",
        ", including ",
        ", while ",
        ", when ",
        ", ",
    ];
    split_clause_by_delimiters(input, PRIMARY_DELIMS, MIN_CLAUSE_CHARS, max_chars)
}

fn split_secondary_clause(input: &str, max_chars: usize) -> Option<String> {
    const PREPOSITION_DELIMS: &[&str] = &[
        " without ",
        " including ",
        " instead of ",
        " because ",
        " while ",
        " when ",
        " before ",
        " after ",
        " during ",
        " where ",
    ];
    const CONJUNCTION_DELIMS: &[&str] = &[" and ", " or "];
    split_clause_by_delimiters(input, PREPOSITION_DELIMS, MIN_CLAUSE_CHARS, max_chars).or_else(
        || {
            split_clause_by_delimiters(
                input,
                CONJUNCTION_DELIMS,
                MIN_CONJUNCTION_CLAUSE_CHARS,
                max_chars,
            )
        },
    )
}

fn split_clause_by_delimiters(
    input: &str,
    delimiters: &[&str],
    min_chars: usize,
    max_chars: usize,
) -> Option<String> {
    for delim in delimiters {
        let mut best: Option<String> = None;
        for (idx, _) in input.match_indices(delim) {
            let candidate = clean_clause_tail(&input[..idx]);
            let len = candidate.chars().count();
            if len < min_chars || len > max_chars {
                continue;
            }
            if candidate
                .split_whitespace()
                .last()
                .is_some_and(is_dangling_stop_word)
            {
                continue;
            }
            best = Some(candidate);
        }
        if best.is_some() {
            return best;
        }
    }
    None
}

fn trim_clean_words(input: &str, max_chars: usize) -> String {
    let mut out = String::new();
    let mut char_len = 0_usize;
    for word in input.split_whitespace() {
        let word_len = word.chars().count();
        let added = if out.is_empty() {
            word_len
        } else {
            word_len + 1
        };
        if char_len + added > max_chars {
            break;
        }
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(word);
        char_len += added;
    }
    if out.is_empty() {
        out = input.chars().take(max_chars).collect();
    }
    strip_dangling_tail(&out)
}

fn strip_dangling_tail(input: &str) -> String {
    let mut current = clean_clause_tail(input);
    loop {
        let Some((head, tail)) = current.rsplit_once(char::is_whitespace) else {
            return current;
        };
        let cleaned_head = clean_clause_tail(head);
        if is_dangling_stop_word(tail) && cleaned_head.chars().count() >= MIN_STAFF_TITLE_CHARS {
            current = cleaned_head;
        } else {
            return current;
        }
    }
}

fn clean_clause_tail(input: &str) -> String {
    let balanced = strip_unclosed_paren(input.trim_end());
    let mut current = strip_unclosed_quote(&balanced);
    current = current
        .trim_end_matches(|ch: char| {
            ch.is_whitespace() || matches!(ch, ':' | '-' | '—' | '–' | ',' | ';' | '.' | '/' | '(')
        })
        .to_owned();
    current
}

fn strip_unclosed_paren(input: &str) -> String {
    let mut open_positions: Vec<usize> = Vec::new();
    for (idx, ch) in input.char_indices() {
        match ch {
            '(' => open_positions.push(idx),
            ')' => {
                open_positions.pop();
            }
            _ => {}
        }
    }
    if let Some(&first_unclosed) = open_positions.first() {
        let before = input[..first_unclosed].trim_end();
        if before.chars().count() >= MIN_STAFF_TITLE_CHARS {
            return before.to_owned();
        }
    }
    input.to_owned()
}

fn strip_unclosed_quote(input: &str) -> String {
    for quote in ['\'', '"'] {
        if quote == '\'' && input.contains("'s") {
            let non_possessive = input
                .match_indices('\'')
                .filter(|&(idx, _)| !input[idx..].starts_with("'s"))
                .count();
            if non_possessive % 2 == 0 {
                continue;
            }
        }
        if input.chars().filter(|&ch| ch == quote).count() % 2 == 1
            && let Some(pos) = input.rfind(quote)
        {
            let before = input[..pos].trim_end();
            if before.chars().count() >= MIN_STAFF_TITLE_CHARS {
                return before.to_owned();
            }
        }
    }
    input.to_owned()
}

const DANGLING_STOP_WORDS: &[&str] = &[
    "in",
    "on",
    "of",
    "to",
    "for",
    "a",
    "an",
    "the",
    "and",
    "or",
    "with",
    "after",
    "from",
    "is",
    "are",
    "as",
    "by",
    "not",
    "that",
    "when",
    "while",
    "its",
    "their",
    "his",
    "her",
    "one",
    "every",
    "this",
    "these",
    "those",
    "at",
    "into",
    "onto",
    "than",
    "be",
    "can",
    "will",
    "would",
    "could",
    "should",
    "has",
    "have",
    "had",
    "was",
    "were",
    "but",
    "if",
    "so",
    "about",
    "under",
    "over",
    "between",
    "without",
    "including",
    "some",
    "any",
    "each",
    "all",
    "both",
    "my",
    "our",
    "your",
    "very",
    "still",
    "also",
    "only",
    "just",
    "which",
    "who",
    "whose",
    "where",
    "during",
    "before",
    "until",
    "through",
    "per",
    "outside",
    "inside",
    "within",
    "across",
    "around",
    "behind",
    "below",
    "above",
    "against",
    "among",
    "along",
    "toward",
    "towards",
    "via",
    "plus",
    "maybe",
    "whether",
    "because",
    "unless",
    "although",
    "though",
];

fn is_dangling_stop_word(raw_word: &str) -> bool {
    let trimmed = raw_word.trim_matches(|ch: char| !ch.is_ascii_alphanumeric());
    if trimmed.is_empty() {
        return true;
    }
    let lower = trimmed.to_ascii_lowercase();
    DANGLING_STOP_WORDS.contains(&lower.as_str())
}

fn has_surviving_jargon(title: &str) -> bool {
    if SURVIVING_JARGON_RE.is_match(title) || UUID_RE.is_match(title) {
        return true;
    }
    HEX_SHA_RE
        .find_iter(title)
        .any(|m| m.as_str().bytes().any(|b| b.is_ascii_digit()))
}

const INTERNAL_SUBSTRINGS: &[&str] = &[
    "sql",
    "worktree",
    "guard:",
    "mapperly",
    "marten",
    "wolverine",
    "playwright",
    "telemetry",
    "docker",
    "dotnet",
    "paseo",
    "red-team",
    "red team",
    "ef core",
    "efcore",
    "test suite",
    "debug access",
    "openapi",
    "orval",
    "drizzle",
    "launchd",
    "workboard",
    "playbook",
    "subagent",
    "release notes",
    "do not review",
    "main red",
    "lock-order",
    "key-ring",
    "query count",
    "reads on",
    "reads its",
    "reads the ",
    "reads from ",
    "warm-up",
    "workspace recovery",
    "4.5:1",
    "round trips",
    "read models",
    "verify flags",
    "cannot migrate",
    "saved-quote check",
    "under the lock",
    "owner module",
    "shrink-only",
    "seed bundle",
    "smoke test",
    "unit test",
    "regression test",
    "snapshot test",
    "integration test",
    "typecheck",
    "lockfile",
    "deadlock",
    "stack slot",
    "n+1",
    "verify:",
    "--waive",
    "capture ui",
    "cli flag",
    "registry:",
    "ui standard:",
    "release 0.",
    "release to production",
];

static INTERNAL_RELEASE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\brelease\s+v?\d+\.\d+(?:\.\d+)?\b").expect("valid internal release regex")
});

static INTERNAL_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:ci|runners?|migrations?|adrs?|adr-?\d+|guardrails?|(?:es|ox)?lint(?:er|ers|ing|s)?|clippy|rustfmt|cargo|architecture|pr-[a-z0-9]+|neon|railway|budgets?|compilers?|refactor(?:s|ed|ing)?|otel|opentelemetry|bench(?:mark|marks|ing)?|hosts?|bun|coord(?:inator)?|bypass(?:es|ed|ing)?|schemas?|cutover|analyzers?|backfill|middleware|endpoints?|e2e|tests?|statements?|patch|replicas?|slices?|fixtures?|seeds?|seeding|dtos?|webhooks?|serializers?|deserializers?|payloads?|hydrat(?:e|es|ed|ion)|re-?renders?|refetch(?:es|ing)?)\b",
    )
    .expect("valid internal word regex")
});

static ON_MAIN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s+on\s+(?:the\s+)?main(?:\s+branch)?(\s*[:;,)]|\s*$|\s+[—–-]\s)")
        .expect("valid on-main regex")
});

static PROVE_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*(?:—|–|--|-)\s*(?:prove|verify|repro|tested)\b.*$")
        .expect("valid prove suffix regex")
});

static TECH_PAREN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*\([^)]*(?:\bpr\b|pat-dev|#\d+|\berp-\d+|\broy-\d+|\bw\d+\b|\br\d+[a-z0-9]*\b|\b[a-z]{2,10}\d+[a-z0-9]*\b|\b[0-9a-f]{7,40}\b|\.(?:ts|tsx|cs|sql|rs|js|json|yml|yaml)\b|(?-i:\b[A-Z]{2,6}[_-][A-Z0-9-]+\b)|(?-i:\b[a-z]{2,}[A-Z][A-Za-z0-9]*\b)|\b(?:true|false|null)\b|\bprod\b|\bmain\s+fix\b|\bowner\b|\binherited\b|\bfound\s+by\b|\bit\s+was\s+there\s+before\b|\bfixture\b|\brepro\b|\bstaging\b|\blocal\b|->)[^)]*\)",
    )
    .expect("valid tech paren regex")
});

static TRUNCATED_PAREN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\s*\([^)]*(?:\.{2,3}|…)?\s*$").expect("valid truncated paren regex")
});

static PR_SLICE_TAG_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\bPR-[a-z0-9]+(?:\.\.PR-[a-z0-9]+)?:?").expect("valid pr slice regex")
});

static VERSION_TAG_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\bv\d+(?:\.\d+)?\b").expect("valid version tag regex"));

static CONVENTIONAL_SCOPE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(?:fix|feat|chore|perf|docs|refactor|hotfix|bug)\(([^)]+)\)\s*(?::|—|–|-)")
        .expect("valid conventional scope regex")
});

static WORKER_PERF_JARGON_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:\bsql\b|\bstatements?\b|\bquer(?:y|ies)\b|\bround\s+trips?\b|\bn\+1\b|\bre-?reads?\b|\breads\s+(?:on|its|the|from)\b|\bread\s+models?\b|\brefetch(?:es|ing)?\b|\bre-?renders?\b|\bquery\s+count\b)",
    )
    .expect("valid worker perf jargon regex")
});

static PERF_PREDICATE_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:runs?\s+too\s+many|stays?\s+under|makes?\s+too\s+many|uses?\s+too\s+many|re-?reads?|avoids?\s+(?:duplicate|redundant|extra)?\s*(?:sql|db|database|n\+1|queries|reads|round\s+trips)|cuts?\s+(?:sql|db|database|n\+1|queries|reads|round\s+trips)|reduces?\s+(?:sql|db|database|n\+1|queries|reads|round\s+trips))\b",
    )
    .expect("valid perf predicate regex")
});

static PERF_TARGET_PREPOSITION_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:when\s+loading|when\s+opening|when\s+saving|during|on|for|in)\s+([a-z0-9][a-z0-9\s'-]{2,48})$",
    )
    .expect("valid perf target preposition regex")
});

static PERF_NOISE_WORDS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:sql|db|database|ef\s+core|efcore|ef|n\+1|statements?|budgets?|queries|query|round\s+trips?|reads?)\b",
    )
    .expect("valid perf noise words regex")
});

static BOOKING_HEX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*\bon\s+booking\s+[0-9a-f]{6,40}\b").expect("valid booking hex regex")
});

static TECH_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:\b(?:ERP|ROY|erp|roy)-\d+:?|\b(?:PR|pr)\s*#\d+:?|\b[WRV]\d+[a-z0-9]*:?|#\d+\b|\bS\d+(?:/\d+)?:?|\b[A-Z]{2,10}\d+[a-z0-9]*:?)",
    )
    .expect("valid tech id regex")
});

static HEX_SHA_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[0-9a-fA-F]{7,40}\b").expect("valid hex sha regex"));

static UUID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b")
        .expect("valid uuid regex")
});

static EMPTY_WRAPPER_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\(\s*(?:\.{2,3})?\s*\)|\[\s*\]").expect("valid empty wrapper regex")
});

static CATEGORY_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:manual\s+service|packages?|transfers?|hotels?|bookings?|guides?|invoices?|reports?|itinerar(?:y|ies)|products?|pricing)\s*:\s*",
    )
    .expect("valid category prefix regex")
});

static PHRASE_TIGHTENINGS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (
            r"(?i)\bsays\s+the\s+workspace\s+could\s+not\s+be\s+refreshed\b",
            "fails to refresh booking",
        ),
        (
            r"(?i)\bthe\s+workspace\s+could\s+not\s+be\s+refreshed\b",
            "booking could not be refreshed",
        ),
        (
            r"(?i)^after\s+a\s+colleague\s+changes\s+.{1,60}?,\s*save\s+(.+)$",
            "Save $1 after a colleague's edit",
        ),
        (r"(?i)\bthe\s+booking\s+workspace\b", "bookings"),
        (
            r"(?i)\bthe\s+booking\s+line['’]s\s+supplier\s+assignment\b",
            "booking assignment",
        ),
        (r"(?i)\bthe\s+booking\s+line['’]s\s+", "booking "),
        (
            r"(?i)\bfrom\s+the\s+transfer\s+line\s+menu\b",
            "from transfer menu",
        ),
        (
            r"(?i)\bairport\s+rep\s+assignment\s+missing\b",
            "airport rep missing",
        ),
        (
            r"(?i)\bsupplier\s+added\s+later\s+to\s+a\s+transfer\b",
            "new transfer supplier",
        ),
        (r"(?i)\badded\s+later\s+to\s+", "added to "),
        (r"(?i)\bis\s+not\s+offered\s+in\b", "is missing from"),
        (r"(?i)\bthe\s+entire\s+screen\b", "the screen"),
        (
            r"(?i)\bputs\s+the\s+row\s+back\s+in\s+server\s+order\b",
            "restores row order",
        ),
        (r"(?i)\bin\s+server\s+order\b", "to original order"),
        (
            r"(?i)\bcan\s+load\s+(.+?)\s+and\s+delay\b",
            "loads $1 and delays",
        ),
        (r"(?i)\bcan\s+load\s+", "loads "),
        (
            r"(?i)\bevery\s+confirmed\s+transfer\b",
            "confirmed transfers",
        ),
        (r#"(?i)\bas\s+['"]change\s+not\s+sent['"]"#, "as unsent"),
    ]
    .into_iter()
    .map(|(pat, rep)| (Regex::new(pat).expect("valid phrase tightening regex"), rep))
    .collect()
});

static LEADING_PREFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)^(?:\[\s*(?:bug|fix|hotfix|main\s+fix|feat|feature|ops|task|wip)\s*:?\s*\]|(?:fix|feat|chore|perf|docs|refactor|hotfix|bug)\([^)]*\)\s*(?::|—|–|-)\s*|(?:main\s+fix|bug\s+fix|bugfix|hotfix|bug|fix|feat|feature|chore|ops|task|follow-?up|regression|wip|pr)\s*(?::|—|–|-)\s*|(?:make\s+sure|ensure\s+that|ensure)\s+)",
    )
    .expect("valid leading prefix regex")
});

static MULTISPACE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+").expect("valid multispace regex"));

static SPACE_BEFORE_PUNCT_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\s+([,.;:!?])").expect("valid punctuation spacing regex"));

static SURVIVING_JARGON_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:\b[WRV]\d+[a-z0-9]*\b|\b[A-Z]{2,10}\d+[a-z0-9]*\b|(?i)\b(?:erp|roy)-\d+|(?i)\brsh(?:[-_a-z0-9]*)?\b|#\d+|(?i)\b(?:oom|gib|mib|kib|ef|pr)\b|(?i)\bpat-dev[a-z0-9-]*\b|(?i)\b[a-z0-9-]+-ts\b|(?i)\blocalhost\b|\b127\.0\.0\.1\b|(?i)\bsha\b|(?i)\.(?:ts|tsx|cs|sql|rs|js|jsx|json|yml|yaml|sh|md)\b|(?i)(?:^|[\s(])(?:src|app|backend|crates|scripts|docs|tests|migrations|tools)/|/Users/|~/)",
    )
    .expect("valid surviving jargon regex")
});

static WORKER_DEFECT_SIGNAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:too\s+many|re-?reads?|tests?\s+red|main\s+red|oom)\b")
        .expect("valid worker defect signal regex")
});

static BUG_SIGNAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?:\b(?:bug|bugfix|hotfix|fix|fixes|fixed|broken|error|errors|crash|crashes|crashing|fails|failing|failed|missing|wrong|cannot|can't|unable|stuck|duplicate|duplicates|blank|freeze|frozen|timeout|mismatch|incorrect|regression|prevent|overlapping|misaligned|2x)\b|\b(?:loads?|prints?|saves?|fires?|runs?|sends?|opens?|renders?|calls?|fetches?|submits?|appears?|shows?)\s+twice\b|\b(?:does\s+not|doesn['’]t|do\s+not|don['’]t)\s+(?:line\s+up|work|save|load|open|show|update|match|sync|refresh|clear|close)\b|\bnot\s+lin(?:e|ing)\s+up\b|\blists?\s+every\b.{0,80}\bas\s+needs\s+approval\b)",
    )
    .expect("valid bug signal regex")
});

static AREA_TRANSFERS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:transfers?|vehicles?|drivers?|pick-?ups?|drop-?offs?|airports?|flights?|shuttles?|transport|point-to-point|day\s+hire|vans?|cars?)\b",
    )
    .expect("valid transfers area regex")
});

static AREA_HOTELS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:hotels?|rooms?|accommodations?|resorts?|check-?in|check-?out|board\s+basis|allotments?|nights?|beds?)\b",
    )
    .expect("valid hotels area regex")
});

static AREA_BILLING_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:invoices?|billing|payments?|credits?|refunds?|receipts?|tax(?:es)?|vat|exchange\s+rates?|currenc(?:y|ies)|commissions?|accounting|payouts?|deposits?|balances?|payables?|receivables?|folios?|pricing|prices?|rates?|tariffs?|margins?|costs?)\b",
    )
    .expect("valid billing area regex")
});

static AREA_GUIDES_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:guides?|tour\s+leaders?|dispatch|operations?|ops|rosters?|manifests?|suppliers?|excursions?|activities|sightseeing)\b",
    )
    .expect("valid guides area regex")
});

static AREA_REPORTS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:reports?|exports?|analytics|dashboards?|statements?|excel|csv)\b")
        .expect("valid reports area regex")
});

static AREA_BOOKINGS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:bookings?|reservations?|guests?|passengers?|pax|cancel(?:lation|lations|led|s)?|vouchers?|confirm(?:ation|ations|ed)?|quot(?:e|es|ation|ations))\b",
    )
    .expect("valid bookings area regex")
});

static AREA_ITINERARIES_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:itinerar(?:y|ies)|day\s+plans?|program(?:me)?s?|trips?)\b")
        .expect("valid itineraries area regex")
});

/// A title about the product screens themselves belongs to Products even when it also
/// mentions prices or rates.
static AREA_PRODUCT_SCREEN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\bproducts?\s+(?:screens?|pages?|lists?|editors?|forms?|details?|search|catalog(?:ue)?s?)\b",
    )
    .expect("valid product screen area regex")
});

static AREA_PRODUCTS_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:products?|catalog(?:ue)?s?|packages?|extras?|coupons?|prepaid|stock|inventory|contracts?|promotions?|promos?|services?)\b",
    )
    .expect("valid products area regex")
});

#[cfg(test)]
mod tests {
    use super::*;

    // 2026-12-17T08:00:00Z = 2026-12-17 15:00:00 +07:00 (Bangkok)
    const NOW: i64 = 1_797_494_400;

    fn sample_input(title: &str, state: &str) -> RawStaffTaskInput {
        RawStaffTaskInput {
            title: title.to_owned(),
            state: state.to_owned(),
            bug_hint: BugHint::Normal,
            pr_presence: PrPresence::None,
            pr_checks: PrChecksState::Other,
            live_status: LiveStatus::NotLive,
            worker_assignment: WorkerAssignment::Unassigned,
            created_secs: Some(NOW - DAY_SECS),
            touched_secs: Some(NOW - 1_200),
            playbook_step: String::new(),
            cached_title: None,
            cached_update: None,
            task_id: String::new(),
            pr_numbers: Vec::new(),
            linked_pr_text: Vec::new(),
        }
    }

    #[test]
    fn filters_out_internal_ci_sql_fixture_and_architecture_tasks() {
        let internal_titles = [
            "CI runner pool memory cap and retry",
            "Optimize EF Core StoredCopySql query budget",
            "Add ADR 0152 for Marten projection schema",
            "Fix clippy lint warnings across worktree scripts",
            "Refactor Mapperly target mapping baseline",
            "Wolverine outbox telemetry and OTel spans",
            "Neon branch migration for Railway staging",
            "Playwright test suite flaky timeout fix",
            "guard: shared-mechanism bypass check",
            "PR-2c compiler bench and dotnet build cache",
            "PR-4 red-team debug access on docker host",
            "Update bun paseo coord architecture rules",
            "Fix src/components/booking.tsx crash on save",
            "Update sha verification for bookings",
            "Tour group fixture breaks booking preview",
            "Booking editor reads the tour group on open",
        ];

        for title in internal_titles {
            assert_eq!(
                simplify_staff_title(title),
                None,
                "expected internal title to be filtered out: {title}"
            );
        }
    }

    #[test]
    fn simplifies_real_bug_title_with_opaque_id_update_and_timeline() {
        let raw = "Bug: ERP-161 Package transfers can set the smallest vehicle (#2837)";
        let simplified = simplify_staff_title(raw).expect("clean staff title");
        assert_eq!(simplified, "Package transfers can set the smallest vehicle");

        let input = sample_input(raw, "building");
        let snapshot = build_staff_status(&[input], &[], NOW);
        assert_eq!(snapshot.items.len(), 1);
        let item = &snapshot.items[0];
        assert!(item.id.starts_with("item-"));
        assert_eq!(item.id.len(), 13);
        assert!(!item.id.contains("ERP"));
        assert_eq!(item.title, "Package transfers can set the smallest vehicle");
        assert_eq!(item.kind, "Bug fix");
        assert_eq!(item.area, "Transfers");
        assert_eq!(item.stage, "Being worked on");
        assert_eq!(item.stage_key, "working");
        assert_eq!(item.progress, 50);
        assert_eq!(item.received_label, "Yesterday");
        assert_eq!(item.updated_label, "20m ago");
        assert!(item.latest_update.contains("transfer vehicles"));
        assert_eq!(
            item.timeline,
            StaffTimeline {
                received: Some("Yesterday".to_owned()),
                working: Some("Today".to_owned()),
                checking: None,
                ready: None,
            }
        );
    }

    #[test]
    fn hotel_titles_are_not_falsely_dropped_by_otel_filter() {
        let raw = "Hotfix: Hotel room check-in date shows wrong timezone (pat-dev-1234)";
        let simplified = simplify_staff_title(raw).expect("hotel title must survive");
        assert_eq!(simplified, "Hotel room check-in date shows wrong timezone");
        assert_eq!(infer_staff_area(&simplified), StaffArea::Hotels);
    }

    #[test]
    fn strips_worker_codes_shas_prefixes_and_prove_clauses() {
        let raw = "W1526 Main fix: WDBL1 ROY-44 S2/4 V2837b Booking voucher PDF missing guest name 36bc962a (PR #2910) — prove staff can download voucher";
        let simplified = simplify_staff_title(raw).expect("clean voucher title");
        assert_eq!(simplified, "Booking voucher PDF missing guest name");
        assert_eq!(infer_staff_area(&simplified), StaffArea::Bookings);
    }

    #[test]
    fn zero_technical_markers_survive_across_diverse_inputs() {
        let dirty_inputs = [
            sample_input(
                "Bug: ERP-161 Package transfers can set the smallest vehicle (#2837)",
                "building",
            ),
            sample_input(
                "Main fix: W1442 WTRR1 Hotel allotment calendar wrong room count (pat-dev-99) 4f9a2c1e",
                "review",
            ),
            sample_input(
                "Hotfix: ROY-88 Invoice tax rate rounds Thai Baht incorrectly (#2901) — prove staff see exact VAT",
                "merged",
            ),
            sample_input(
                "W1501 Guide roster export skips afternoon excursion V2837b",
                "live",
            ),
            sample_input("Fix: Booking cancellation fee keeps frozen terms", "live"),
            sample_input("Add itinerary day copy shortcut", "building"),
            sample_input(
                "Update backend/src/Bookings.cs for voucher numbering",
                "building",
            ),
        ];

        let snapshot = build_staff_status(&dirty_inputs, &[], NOW);
        assert_eq!(snapshot.items.len(), 6);
        let forbidden = Regex::new(
            r"(?:\bW\d+\b|\bV\d+[a-z]?\b|\b[A-Z]{2,6}\d+[a-z]?\b|(?i)erp-\d+|(?i)roy-\d+|#\d+|(?i)pat-dev|(?i)\bsha\b|\.(?:ts|cs|sql))",
        )
        .unwrap();
        for item in &snapshot.items {
            assert!(
                !forbidden.is_match(&item.title),
                "technical marker survived in staff title: {}",
                item.title
            );
            assert!(
                !forbidden.is_match(&item.latest_update),
                "technical marker survived in latest_update: {}",
                item.latest_update
            );
            assert!(
                item.title.chars().count() <= MAX_STAFF_TITLE_CHARS,
                "title exceeded max length: {}",
                item.title
            );
        }
    }

    #[test]
    fn includes_received_and_recent_live_items_drops_stale_live_and_sorts_by_priority() {
        let mut live_today = sample_input("Bug: Hotel room pricing shows duplicate tax", "live");
        live_today.live_status = LiveStatus::Live;
        live_today.touched_secs = Some(NOW - 3_600);

        let mut live_stale = sample_input("Bug: Old transfer pickup alert", "live");
        live_stale.live_status = LiveStatus::Live;
        live_stale.touched_secs = Some(NOW - RECENT_LIVE_WINDOW_SECS - 10);

        let mut live_three_days = sample_input("Add itinerary summary export", "live");
        live_three_days.live_status = LiveStatus::Live;
        live_three_days.created_secs = Some(NOW - 4 * DAY_SECS);
        live_three_days.touched_secs = Some(NOW - 3 * DAY_SECS);

        let almost_ready = sample_input("Invoice PDF shows exchange rate", "merged");
        let mut working_bug = sample_input("Bug: Booking guest list freezes on edit", "building");
        working_bug.touched_secs = Some(NOW - 600);

        let mut checking_pr = sample_input("Product extra coupon search speed", "building");
        checking_pr.pr_presence = PrPresence::Open;
        checking_pr.touched_secs = Some(NOW - 120);

        let dropped = sample_input("Bug: Dropped feature request", "dropped");
        let planned = sample_input("Planned booking note shortcut", "planned");
        let waiting_unassigned = sample_input("Guide manifest print layout", "waiting");

        let snapshot = build_staff_status(
            &[
                live_three_days,
                checking_pr,
                working_bug,
                almost_ready,
                live_stale,
                live_today,
                dropped,
                planned,
                waiting_unassigned,
            ],
            &[],
            NOW,
        );

        let titles: Vec<&str> = snapshot.items.iter().map(|i| i.title.as_str()).collect();
        assert_eq!(
            titles,
            vec![
                "Invoice PDF shows exchange rate",
                "Booking guest list freezes on edit",
                "Product extra coupon search speed",
                "Guide manifest print layout",
                "Planned booking note shortcut",
                "Hotel room pricing shows duplicate tax",
                "Add itinerary summary export",
            ]
        );
        assert_eq!(snapshot.items[0].stage, "On staging");
        assert_eq!(snapshot.items[0].progress, 92);
        assert_eq!(snapshot.items[1].stage, "Being worked on");
        assert_eq!(snapshot.items[1].progress, 50);
        assert_eq!(snapshot.items[2].stage, "Being checked");
        assert_eq!(snapshot.items[2].progress, 80);
        assert_eq!(snapshot.items[3].stage, "Received");
        assert_eq!(snapshot.items[3].progress, 20);
        assert_eq!(snapshot.items[5].stage, "Ready to use");
        assert_eq!(snapshot.items[5].updated_label, "1h ago");
        assert_eq!(snapshot.items[6].updated_label, "3d ago");
        assert_eq!(snapshot.items[6].received_label, "13 Dec");
        assert_eq!(
            snapshot.summary,
            StaffSummary {
                all: 7,
                received: 2,
                working: 1,
                checking: 1,
                almost_ready: 1,
                ready: 2,
                live_recently: 2,
            }
        );
    }

    #[test]
    fn active_bugs_are_not_crowded_out_by_many_recent_live_items() {
        let mut inputs = Vec::new();
        for idx in 1..=(MAX_STAFF_ITEMS + 8) {
            let mut live_item =
                sample_input(&format!("Bug: Hotel voucher print bug {idx}"), "live");
            live_item.live_status = LiveStatus::Live;
            live_item.touched_secs = Some(NOW - 1_800 - i64::try_from(idx).unwrap());
            inputs.push(live_item);
        }
        inputs.push(sample_input(
            "Bug: Transfer report shows wrong vehicle count (RSH26-0014)",
            "building",
        ));
        inputs.push(sample_input(
            "Airport rep missing from transfer menu on booking 3f825274 (it was there before)",
            "merged",
        ));

        let snapshot = build_staff_status(&inputs, &[], NOW);
        assert_eq!(snapshot.items.len(), 2 + MAX_LIVE_STAFF_ITEMS);
        assert_eq!(snapshot.summary.all, 2 + MAX_LIVE_STAFF_ITEMS);
        assert_eq!(snapshot.summary.almost_ready, 1);
        assert_eq!(snapshot.summary.working, 1);
        assert_eq!(snapshot.summary.live_recently, MAX_LIVE_STAFF_ITEMS);
        assert_eq!(snapshot.summary.ready, MAX_LIVE_STAFF_ITEMS);
        assert_eq!(
            snapshot.items[0].title,
            "Airport rep missing from transfer menu"
        );
        assert_eq!(
            snapshot.items[1].title,
            "Transfer report shows wrong vehicle count"
        );
    }

    #[test]
    fn waiting_owner_without_pr_or_live_worker_stays_in_received() {
        let mut unassigned = sample_input(
            "Pinned locations at the top of every location list",
            "waiting-owner",
        );
        unassigned.worker_assignment = WorkerAssignment::Unassigned;

        let mut active = sample_input(
            "Active hotel check-out repricing awaiting owner check",
            "waiting-owner",
        );
        active.worker_assignment = WorkerAssignment::Assigned;

        let snapshot = build_staff_status(&[unassigned, active], &[], NOW);
        assert_eq!(snapshot.summary.received, 1);
        assert_eq!(snapshot.summary.working, 1);
        assert_eq!(
            snapshot
                .items
                .iter()
                .find(|item| item.title.contains("Pinned locations"))
                .map(|item| item.stage_key),
            Some("received")
        );
        assert_eq!(
            snapshot
                .items
                .iter()
                .find(|item| item.title.contains("check-out repricing"))
                .map(|item| item.stage_key),
            Some("working")
        );
    }

    #[test]
    fn cached_copy_overrides_title_and_update_and_rejects_jargon() {
        let mut clean = sample_input("Bug: W1526 Package transfers vehicle size", "building");
        clean.cached_title = Some("Transfer vehicle size selection".to_owned());
        clean.cached_update = Some(
            "We are updating package transfers so the smallest vehicle can be selected easily."
                .to_owned(),
        );

        let mut dirty_cache =
            sample_input("Hotel room check-in date shows wrong timezone", "review");
        dirty_cache.cached_title = Some("Fix W1528 pat-dev2-ts SQL bug".to_owned());
        dirty_cache.cached_update = Some(
            "Merged PR #2901 on pat-dev3-ts with 8a2931f9-0000-0000-0000-000000000000.".to_owned(),
        );

        let snapshot = build_staff_status(&[clean, dirty_cache], &[], NOW);
        assert_eq!(snapshot.items.len(), 2);
        assert_eq!(snapshot.items[0].title, "Transfer vehicle size selection");
        assert_eq!(
            snapshot.items[0].latest_update,
            "We are updating package transfers so the smallest vehicle can be selected easily."
        );
        assert_eq!(
            snapshot.items[1].title,
            "Hotel room check-in date shows wrong timezone"
        );
        assert!(!snapshot.items[1].latest_update.contains("pat-dev"));
        assert!(!snapshot.items[1].latest_update.contains("2901"));

        assert!(sanitize_staff_cached_title("W1526 Transfer fix").is_none());
        assert!(sanitize_staff_cached_title("RSH-ERP SQL query").is_none());
        assert!(sanitize_staff_update("Fixed WDBL1 on pat-dev2-ts").is_none());
        assert!(sanitize_staff_update("short").is_none());
    }

    #[test]
    fn projects_sanitized_workers_with_zero_codes_hosts_or_uuids() {
        let raw_workers = [
            RawStaffWorkerInput {
                roster_key: None,
                state: "running".to_owned(),
                task_title: Some(
                    "Bug: W1526 Package transfers vehicle picker on pat-dev2-ts".to_owned(),
                ),
                fallback_title: None,
                task_bug_hint: BugHint::Bug,
                task_stage_hint: "building".to_owned(),
                live_phase: None,
            },
            RawStaffWorkerInput {
                roster_key: None,
                state: "initializing".to_owned(),
                task_title: Some("Optimize EF Core SQL query budget for RSH".to_owned()),
                fallback_title: None,
                task_bug_hint: BugHint::Normal,
                task_stage_hint: "review".to_owned(),
                live_phase: None,
            },
            RawStaffWorkerInput {
                roster_key: None,
                state: "idle".to_owned(),
                task_title: Some(
                    "WDBL1 pat-dev3-ts 8a2931f9-0000-0000-0000-000000000000".to_owned(),
                ),
                fallback_title: None,
                task_bug_hint: BugHint::Normal,
                task_stage_hint: String::new(),
                live_phase: None,
            },
            RawStaffWorkerInput {
                roster_key: None,
                state: "closed".to_owned(),
                task_title: Some("Closed worker".to_owned()),
                fallback_title: None,
                task_bug_hint: BugHint::Normal,
                task_stage_hint: String::new(),
                live_phase: None,
            },
        ];

        let snapshot = build_staff_status(&[], &raw_workers, NOW);
        assert_eq!(snapshot.workers_active, 2);
        assert_eq!(snapshot.workers.len(), 3);
        assert_eq!(snapshot.workers[0].role, "fixer");
        assert_eq!(snapshot.workers[0].state, "working");
        assert_eq!(snapshot.workers[1].role, "checker");
        assert_eq!(snapshot.workers[1].activity, "Checking recent updates");
        assert_eq!(snapshot.workers[2].state, "idle");
        assert_eq!(snapshot.workers[2].activity, "Ready for next task");

        for badge in &snapshot.workers {
            assert!(!contains_forbidden_staff_jargon(&badge.activity));
            assert!(!badge.activity.contains("WDBL1"));
            assert!(!badge.activity.contains("pat-dev"));
            assert!(!badge.activity.contains("RSH"));
            assert!(!badge.activity.contains("8a2931f9"));
        }
    }

    #[test]
    fn every_generated_update_passes_sanitizer_without_jargon() {
        let stages = [
            StaffStage::Received,
            StaffStage::Working,
            StaffStage::Checking,
            StaffStage::AlmostReady(AlmostReadyKind::OnStaging),
            StaffStage::AlmostReady(AlmostReadyKind::FinalSignOff),
            StaffStage::Live,
        ];
        let kinds = [StaffWorkKind::BugFix, StaffWorkKind::Improvement];
        let areas = [
            StaffArea::Bookings,
            StaffArea::Transfers,
            StaffArea::Hotels,
            StaffArea::Products,
            StaffArea::InvoicesAndBilling,
            StaffArea::GuidesAndOps,
            StaffArea::Reports,
            StaffArea::Itineraries,
            StaffArea::General,
        ];
        for stage in stages {
            for kind in kinds {
                for area in areas {
                    let blurb = generate_latest_update(stage, kind, area, "Sample staff item");
                    assert!(
                        sanitize_staff_update(&blurb).is_some(),
                        "generated update tripped sanitizer: {blurb}"
                    );
                }
            }
        }
    }

    #[test]
    fn maps_review_waiting_assigned_and_playbook_steps_to_expected_stages() {
        let mut in_verify =
            sample_input("Transfer pickup time picker shows wrong hour", "building");
        in_verify.playbook_step = "verify".to_owned();

        let mut in_review_merge = sample_input("Hotel room board basis badge spacing", "review");
        in_review_merge.pr_presence = PrPresence::Open;
        in_review_merge.pr_checks = PrChecksState::Passing;
        in_review_merge.playbook_step = "merge_pr".to_owned();

        let mut waiting_owner_ready =
            sample_input("Invoice credit note total calculation", "waiting-owner");
        waiting_owner_ready.pr_presence = PrPresence::Open;
        waiting_owner_ready.pr_checks = PrChecksState::Passing;

        let waiting_unassigned = sample_input("Guide manifest print layout", "waiting");

        let mut waiting_assigned = sample_input("Voucher PDF guest header spacing", "waiting");
        waiting_assigned.worker_assignment = WorkerAssignment::Assigned;

        let snapshot = build_staff_status(
            &[
                in_verify,
                in_review_merge,
                waiting_owner_ready,
                waiting_unassigned,
                waiting_assigned,
            ],
            &[],
            NOW,
        );
        let by_title: std::collections::BTreeMap<&str, (&str, &str, u8)> = snapshot
            .items
            .iter()
            .map(|item| {
                (
                    item.title.as_str(),
                    (item.stage, item.stage_key, item.progress),
                )
            })
            .collect();

        assert_eq!(
            by_title.get("Transfer pickup time picker shows wrong hour"),
            Some(&("Being checked", "checking", 80))
        );
        assert_eq!(
            by_title.get("Hotel room board basis badge spacing"),
            Some(&("Final sign-off", "almost_ready", 92))
        );
        assert_eq!(
            by_title.get("Invoice credit note total calculation"),
            Some(&("Final sign-off", "almost_ready", 92))
        );
        assert_eq!(
            by_title.get("Guide manifest print layout"),
            Some(&("Received", "received", 20))
        );
        assert_eq!(
            by_title.get("Voucher PDF guest header spacing"),
            Some(&("Being worked on", "working", 50))
        );
    }

    #[test]
    fn formats_bangkok_dates_condenses_long_titles_and_parses_timestamps() {
        assert_eq!(
            parse_touched_secs("2026-12-17T02:30:00Z"),
            Some(1_797_474_600)
        );
        assert_eq!(parse_touched_secs("1797474600"), Some(1_797_474_600));
        assert_eq!(parse_touched_secs("1797474600000"), Some(1_797_474_600));
        assert_eq!(parse_touched_secs(""), None);
        assert_eq!(parse_touched_secs("not-a-timestamp"), None);

        // 2026-12-16T18:00:00Z is 2026-12-17 01:00:00 +07:00 => Today in Bangkok!
        assert_eq!(format_bkk_date_label(1_797_444_000, NOW), "Today");
        // 2026-12-16T16:00:00Z is 2026-12-16 23:00:00 +07:00 => Yesterday in Bangkok!
        assert_eq!(format_bkk_date_label(1_797_436_800, NOW), "Yesterday");
        // 2026-12-15T10:00:00Z => 15 Dec
        assert_eq!(format_bkk_date_label(1_797_328_800, NOW), "15 Dec");

        let raw = "Bug: ERP-220 Booking confirmation voucher email sometimes clips long hotel room descriptions and guest meal preferences";
        let simplified = simplify_staff_title(raw).expect("condensed title");
        assert!(simplified.chars().count() <= MAX_STAFF_TITLE_CHARS);
        assert!(!simplified.contains('…'));
        assert!(!simplified.contains("ERP-220"));
    }

    #[test]
    fn real_world_verbose_titles_simplify_without_ellipsis_or_jargon() {
        let cases = [
            (
                "Airport rep assignment missing from the transfer line menu on booking 3f825274 (it was there before)",
                "Airport rep missing from transfer menu",
            ),
            (
                "Transfer report shows 2x Van / Sedan+Van for one booked van, and vehicles in the Pax column (RSH26-0014)",
                "Transfer report shows 2x Van / Sedan+Van for one booked van",
            ),
            (
                "Main fix: after a colleague changes sell, cost and quantity, Save says the workspace could not be refreshed",
                "Save fails to refresh booking after a colleague's edit",
            ),
            (
                "Bug: a same-date trip move marks every confirmed transfer as 'Change not sent' (supplierChangeNotSent true; extra notes)",
                "Same-date trip move marks confirmed transfers as unsent",
            ),
            (
                "fix(guides): airport rep lists only its guide pool, Conversational accepted (W1541)",
                "Airport rep lists only its guide pool, Conversational accepted",
            ),
            (
                "Main fix: Save refreshes the booking workspace after a colleague's change (W1513)",
                "Save refreshes bookings after a colleague's change",
            ),
            (
                "Bug: a supplier added later to a transfer is not offered in the booking line's supplier assignment (...)",
                "New transfer supplier is missing from booking assignment",
            ),
            (
                "Group booking emails by verified party and show automatic replies",
                "Group booking emails by verified party and show automatic replies",
            ),
            (
                "Returning to a booking can load the entire screen twice and delay other screens",
                "Returning to a booking loads the screen twice and delays other screens",
            ),
            (
                "Manual service: staff cannot write a description; service type list is empty",
                "Manual service: staff cannot write a description; service type list is empty",
            ),
            (
                "Add Service and booking lines preselect the service language",
                "Add Service and booking lines preselect the service language",
            ),
            (
                "Add Service hides hotel rooms with no rate again, and the Show all toggle works",
                "Add Service hides hotel rooms with no rate again, and the Show all toggle works",
            ),
            (
                "Print an Extra under review only when the booking accepted it",
                "Print an Extra under review only when the booking accepted it",
            ),
            (
                "A refused itinerary drag puts the row back in server order",
                "Refused itinerary drag restores row order",
            ),
        ];

        for (raw, expected) in cases {
            let simplified = simplify_staff_title(raw)
                .unwrap_or_else(|| panic!("expected clean title for: {raw}"));
            assert_eq!(simplified, expected, "unexpected simplification for: {raw}");
            assert!(
                !simplified.contains('…'),
                "title must never chop with ellipsis: {simplified}"
            );
            assert!(
                simplified.chars().count() <= MAX_STAFF_TITLE_CHARS,
                "title exceeded limit: {simplified}"
            );
            assert!(
                !contains_forbidden_staff_jargon(&simplified),
                "jargon survived in title: {simplified}"
            );
        }
    }

    #[test]
    fn category_prefix_is_dropped_only_when_needed_and_dangling_words_are_stripped() {
        let short_prefixed =
            "Packages: Room rates fail to update when dates change on existing bookings";
        assert_eq!(
            simplify_staff_title(short_prefixed).as_deref(),
            Some("Packages: Room rates fail to update when dates change on existing bookings"),
            "the prefix stays when the title already fits"
        );
        let long_prefixed =
            "Packages: Room rates fail to update when dates change on existing bookings for agents";
        assert_eq!(
            simplify_staff_title(long_prefixed).as_deref(),
            Some("Room rates fail to update when dates change on existing bookings for agents")
        );

        let dangling = "Transfer summary exports show duplicate driver names across every single booking for one";
        let simplified = simplify_staff_title(dangling).expect("clean trimmed title");
        assert!(!simplified.contains('…'));
        assert!(simplified.chars().count() <= MAX_STAFF_TITLE_CHARS);
        let last_word = simplified.split_whitespace().last().unwrap_or("");
        assert!(
            !is_dangling_stop_word(last_word),
            "must not end on dangling stop word: {simplified}"
        );
    }

    #[test]
    fn publishes_twenty_named_assignments_and_counts_every_active_worker() {
        let workers: Vec<_> = (1..=21)
            .map(|day| RawStaffWorkerInput {
                roster_key: None,
                state: "working".to_owned(),
                task_title: Some(format!("Update pickup times for tour day {day}")),
                fallback_title: None,
                task_bug_hint: BugHint::Normal,
                task_stage_hint: "building".to_owned(),
                live_phase: None,
            })
            .collect();

        let snapshot = build_staff_status(&[], &workers, NOW);
        assert_eq!(snapshot.workers_active, 21);
        assert_eq!(snapshot.workers.len(), 20);
    }

    #[test]
    fn deduplicates_and_cycles_generic_guild_worker_badges_without_ellipsis() {
        let generic_only: Vec<RawStaffWorkerInput> = (0..5)
            .map(|_| RawStaffWorkerInput {
                roster_key: None,
                state: "running".to_owned(),
                task_title: None,
                fallback_title: None,
                task_bug_hint: BugHint::Normal,
                task_stage_hint: String::new(),
                live_phase: None,
            })
            .collect();
        let snapshot_generic = build_staff_status(&[], &generic_only, NOW);
        assert_eq!(snapshot_generic.workers_active, 5);
        let activities: Vec<&str> = snapshot_generic
            .workers
            .iter()
            .map(|w| w.activity.as_str())
            .collect();
        assert_eq!(
            activities,
            vec![
                "Improving the app",
                "Preparing updates",
                "Checking quality",
                "Keeping things fast",
            ]
        );

        let mixed = [
            RawStaffWorkerInput {
                roster_key: None,
                state: "running".to_owned(),
                task_title: Some(
                    "Main fix: Save refreshes the booking workspace after a colleague's change (W1513)"
                        .to_owned(),
                ),
                fallback_title: None,
                task_bug_hint: BugHint::Bug,
                task_stage_hint: "building".to_owned(),
                live_phase: None,
            },
            RawStaffWorkerInput {
                roster_key: None,
                state: "running".to_owned(),
                task_title: None,
                fallback_title: None,
                task_bug_hint: BugHint::Normal,
                task_stage_hint: String::new(),
                live_phase: None,
            },
            RawStaffWorkerInput {
                roster_key: None,
                state: "running".to_owned(),
                task_title: None,
                fallback_title: None,
                task_bug_hint: BugHint::Normal,
                task_stage_hint: String::new(),
                live_phase: None,
            },
        ];
        let snapshot_mixed = build_staff_status(&[], &mixed, NOW);
        assert_eq!(snapshot_mixed.workers_active, 3);
        assert_eq!(snapshot_mixed.workers.len(), 3);
        assert_eq!(
            snapshot_mixed.workers[0].activity,
            "Save refreshes bookings"
        );
        assert!(!snapshot_mixed.workers[0].activity.contains('…'));
        assert_eq!(snapshot_mixed.workers[1].activity, "Improving the app");
        assert_eq!(snapshot_mixed.workers[2].activity, "Preparing updates");
    }

    #[test]
    fn strips_conventional_scopes_and_filters_release_notes_and_tests() {
        assert_eq!(
            simplify_staff_title("Fix(pricing): retain child prices after package bracket saves")
                .as_deref(),
            Some("Retain child prices after package bracket saves")
        );
        assert_eq!(
            simplify_staff_title(
                "Manage Airport Rep lists every guide as Needs approval (REP_BKK)"
            )
            .as_deref(),
            Some("Manage Airport Rep lists every guide as Needs approval")
        );
        for noisy in [
            "0.22.0 release notes (do not review)",
            "Fix API key-ring tests during startup warm-up",
            "Product Detail test: the child policy remove case no longer fails",
            "Main red after (main fix)",
            "Row 60 promotion rule model PR-A..PR-D: several booking-date rules",
            "Fix(products): remove duplicate locked Extra PATCH read",
            "Avoid supplier-directory reads on product create",
        ] {
            assert_eq!(
                simplify_staff_title(noisy),
                None,
                "expected noisy title to be filtered out: {noisy}"
            );
        }
    }

    #[test]
    fn caps_output_to_max_and_deduplicates_identical_titles() {
        let mut inputs = Vec::new();
        for idx in 1..=(MAX_STAFF_ITEMS + 10) {
            inputs.push(sample_input(
                &format!("Bug: Booking screen option {idx} stays blank"),
                "building",
            ));
        }
        inputs.push(sample_input(
            "Bug: Booking screen option 1 stays blank",
            "merged",
        ));

        let snapshot = build_staff_status(&inputs, &[], NOW);
        assert_eq!(snapshot.items.len(), MAX_STAFF_ITEMS);
        let option_one_count = snapshot
            .items
            .iter()
            .filter(|i| i.title == "Booking screen option 1 stays blank")
            .count();
        assert_eq!(option_one_count, 1);
        assert_eq!(snapshot.items[0].stage_key, "almost_ready");
    }

    fn linked(title: &str, state: &str, task_id: &str, prs: &[i64]) -> RawStaffTaskInput {
        let mut input = sample_input(title, state);
        input.task_id = task_id.to_owned();
        input.pr_numbers = prs.to_vec();
        input
    }

    fn titles(snapshot: &StaffStatusSnapshot) -> Vec<(&str, &str)> {
        snapshot
            .items
            .iter()
            .map(|item| (item.title.as_str(), item.stage_key))
            .collect()
    }

    #[test]
    fn punctuation_only_title_differences_show_one_card() {
        let inputs = vec![
            linked(
                "Buttons follow the density: one height per place",
                "building",
                "W1",
                &[],
            ),
            linked(
                "Buttons follow the density, one height per place",
                "building",
                "W2",
                &[],
            ),
        ];
        let snapshot = build_staff_status(&inputs, &[], NOW);
        assert_eq!(snapshot.items.len(), 1, "{:?}", titles(&snapshot));
    }

    #[test]
    fn pr_auto_task_and_the_task_it_names_show_one_card_at_the_furthest_stage() {
        let mut parent = linked(
            "Buttons share one height per screen density",
            "building",
            "W1526",
            &[],
        );
        parent.touched_secs = Some(NOW - 7_200);
        let mut auto = linked(
            "Density buttons: single height everywhere (W1526)",
            "merged",
            "W1556",
            &[3021],
        );
        auto.touched_secs = Some(NOW - 600);
        let snapshot = build_staff_status(&[parent, auto], &[], NOW);
        assert_eq!(snapshot.items.len(), 1, "{:?}", titles(&snapshot));
        assert_eq!(snapshot.items[0].stage_key, "almost_ready");
        assert_eq!(snapshot.items[0].updated_label, "10m ago");

        // The reference can also come from a linked PR's title or branch.
        let parent = linked(
            "Whole language names on the rep card",
            "review",
            "W1567",
            &[],
        );
        let mut auto = linked("Rep card languages", "building", "W1568", &[3026]);
        auto.linked_pr_text = vec!["fix/w1567-language".to_owned()];
        let snapshot = build_staff_status(&[parent, auto], &[], NOW);
        assert_eq!(snapshot.items.len(), 1, "{:?}", titles(&snapshot));
    }

    #[test]
    fn cards_sharing_a_pr_number_merge() {
        let inputs = vec![
            linked(
                "Invoice totals round the tax once",
                "review",
                "W10",
                &[3100],
            ),
            linked("Tax rounding on invoice footer", "building", "W11", &[3100]),
        ];
        let snapshot = build_staff_status(&inputs, &[], NOW);
        assert_eq!(snapshot.items.len(), 1, "{:?}", titles(&snapshot));
        assert_eq!(snapshot.items[0].stage_key, "checking");
    }

    #[test]
    fn near_identical_titles_in_neighbouring_stages_merge_and_keep_ready_to_use() {
        let mut almost = linked(
            "Manage Airport Rep assigned card has one border",
            "merged",
            "W1560",
            &[],
        );
        almost.touched_secs = Some(NOW - 300);
        let mut live = linked(
            "Manage Airport Rep assigned card: thick double border",
            "live",
            "W1559",
            &[],
        );
        live.live_status = LiveStatus::Live;
        live.touched_secs = Some(NOW - 3_600);
        let snapshot = build_staff_status(&[almost, live], &[], NOW);
        assert_eq!(snapshot.items.len(), 1, "{:?}", titles(&snapshot));
        assert_eq!(snapshot.items[0].stage_key, "live");
        assert_eq!(snapshot.items[0].stage, "Ready to use");
        assert_eq!(snapshot.summary.almost_ready, 0);
        assert_eq!(snapshot.summary.ready, 1);

        let inputs = vec![
            linked("Product page loads twice on refresh", "building", "W1", &[]),
            linked(
                "Product page refresh shows one loading state, not two",
                "review",
                "W2",
                &[],
            ),
        ];
        let snapshot = build_staff_status(&inputs, &[], NOW);
        assert_eq!(snapshot.items.len(), 1, "{:?}", titles(&snapshot));
    }

    #[test]
    fn distinct_work_with_similar_words_stays_separate() {
        let inputs = vec![
            linked("Booking voucher shows hotel name", "building", "W1", &[]),
            linked("Booking voucher shows guest name", "building", "W2", &[]),
            linked("Booking screen option 1 stays blank", "building", "W3", &[]),
            linked("Booking screen option 2 stays blank", "building", "W4", &[]),
        ];
        let snapshot = build_staff_status(&inputs, &[], NOW);
        assert_eq!(snapshot.items.len(), 4, "{:?}", titles(&snapshot));

        // Similar titles far apart in progress are separate pieces of work.
        let mut shipped = linked(
            "Manage Airport Rep assigned card has one border",
            "live",
            "W5",
            &[],
        );
        shipped.live_status = LiveStatus::Live;
        let fresh = linked(
            "Manage Airport Rep assigned card: thick double border",
            "untriaged",
            "W6",
            &[],
        );
        let snapshot = build_staff_status(&[shipped, fresh], &[], NOW);
        assert_eq!(snapshot.items.len(), 2, "{:?}", titles(&snapshot));
    }

    #[test]
    fn branch_leak_on_main_is_removed_from_titles() {
        assert_eq!(
            simplify_staff_title(
                "Room editor broken at tablet widths 768-1023 on main: labels overlap"
            )
            .as_deref(),
            Some("Room editor broken at tablet widths 768-1023: labels overlap")
        );
        assert_eq!(
            simplify_staff_title("Room editor labels overlap on main").as_deref(),
            Some("Room editor labels overlap")
        );
        assert_eq!(
            sanitize_staff_cached_title("Room editor labels overlap on main").as_deref(),
            Some("Room editor labels overlap")
        );
        assert_eq!(
            simplify_staff_title("Hotel on Main Street shows the wrong map pin").as_deref(),
            Some("Hotel on Main Street shows the wrong map pin")
        );
    }

    #[test]
    fn product_screen_titles_belong_to_products_even_with_price_words() {
        assert_eq!(
            infer_staff_area("Product screens: Needs price search"),
            StaffArea::Products
        );
        assert_eq!(
            infer_staff_area("Product page loads twice on refresh"),
            StaffArea::Products
        );
        assert_eq!(
            infer_staff_area("Price search on invoices"),
            StaffArea::InvoicesAndBilling
        );
    }

    #[test]
    fn rewrites_technical_worker_titles_to_specific_plain_english_without_jargon() {
        let cases = [
            (
                "perf(bookings): booking item edit stays under its SQL statement budget (WMF6)",
                None,
                "building",
                "builder",
                "Speeding up booking line edits",
            ),
            (
                "Booking line edit runs too many SQL statements: 2 main tests red since #2971",
                Some(
                    "perf(bookings): booking item edit stays under its SQL statement budget (WMF6)",
                ),
                "building",
                "fixer",
                "Speeding up booking line edits",
            ),
            (
                "Saving only a sell price re-reads the whole booking and its checks (service edit...",
                Some("fix(bookings): a sell-only save checks for unsettled changes once (WSELL1)"),
                "review",
                "checker",
                "Faster sell-price saves on bookings",
            ),
            (
                "Saving only a sell price re-reads the whole booking and its checks (service edit)",
                None,
                "building",
                "fixer",
                "Faster sell-price saves on bookings",
            ),
            (
                "Architecture tests: peak memory 8.0 GiB -> 2.75 GiB (W1537)",
                None,
                "building",
                "builder",
                "Faster, lighter quality checks",
            ),
            (
                "Itinerary v5 S5: Print from the Days view and Day text to write",
                None,
                "building",
                "builder",
                "Itinerary printing and day text",
            ),
            (
                "W1479 PR-4: Extra protection checks only its own lines",
                None,
                "building",
                "builder",
                "Protecting extras on booking lines",
            ),
            (
                "W1479 PR-4: Extra protection checks only its own lines",
                Some("Buttons follow the density, one height per place (W1567, resume of #2560)"),
                "building",
                "builder",
                "Buttons follow the density, one height per place",
            ),
            (
                "Cut database round trips when loading hotel availability search",
                None,
                "building",
                "builder",
                "Speeding up hotel availability search",
            ),
            (
                "Fix N+1 queries on transfer schedules (WTRLANG1)",
                None,
                "building",
                "fixer",
                "Speeding up transfer schedules",
            ),
        ];

        for (task_title, fallback_title, stage_hint, expected_role, expected_activity) in cases {
            let input = RawStaffWorkerInput {
                roster_key: None,
                state: "running".to_owned(),
                task_title: Some(task_title.to_owned()),
                fallback_title: fallback_title.map(str::to_owned),
                task_bug_hint: BugHint::Normal,
                task_stage_hint: stage_hint.to_owned(),
                live_phase: None,
            };
            let snapshot = build_staff_status(&[], &[input], NOW);
            assert_eq!(snapshot.workers.len(), 1, "for {task_title}");
            let badge = &snapshot.workers[0];
            assert_eq!(badge.role, expected_role, "role mismatch for {task_title}");
            assert_eq!(
                badge.activity, expected_activity,
                "activity mismatch for {task_title}"
            );
            assert!(
                !contains_forbidden_staff_jargon(&badge.activity),
                "jargon leaked for {task_title}: {}",
                badge.activity
            );
        }
    }

    #[test]
    fn forbidden_staff_jargon_rejects_internal_codes_units_and_acronyms() {
        for forbidden in [
            "W1514", "W1554", "#3028", "SQL", "OOM", "8.0 GiB", "PR", "CI", "EF", "Paseo",
            "WSELL1", "WMF6", "R3028", "1a2b3c4d",
        ] {
            assert!(
                contains_forbidden_staff_jargon(forbidden),
                "expected forbidden jargon detector to reject: {forbidden}"
            );
        }
    }

    #[test]
    fn received_items_are_not_starved_by_other_active_stages_and_prioritize_curated_or_fresh() {
        let mut inputs = Vec::new();
        for idx in 1..=15 {
            let mut item = sample_input(
                &format!("Hotel room allotment notice {idx} updated"),
                "merged",
            );
            item.touched_secs = Some(NOW - 600 - i64::from(idx));
            inputs.push(item);
        }
        for idx in 1..=5 {
            let mut item =
                sample_input(&format!("Transfer pickup manifest {idx} checked"), "review");
            item.pr_presence = PrPresence::Open;
            item.touched_secs = Some(NOW - 900 - i64::from(idx));
            inputs.push(item);
        }
        for idx in 1..=5 {
            let mut item = sample_input(
                &format!("Bug: Invoice credit total {idx} miscalculates"),
                "building",
            );
            item.touched_secs = Some(NOW - 1_200 - i64::from(idx));
            inputs.push(item);
        }
        for idx in 1..=10 {
            let mut item = sample_input(
                &format!("Guide schedule export request {idx} logged"),
                "waiting",
            );
            item.touched_secs = Some(NOW - 60 * i64::from(idx));
            if idx <= 3 {
                item.cached_title = Some(format!("Curated guide schedule request {idx}"));
                item.cached_update = Some(
                    "We logged this guide schedule improvement and queued it for the team."
                        .to_owned(),
                );
            }
            inputs.push(item);
        }

        let snapshot = build_staff_status(&inputs, &[], NOW);
        assert_eq!(snapshot.summary.almost_ready, 15);
        assert_eq!(snapshot.summary.checking, 5);
        assert_eq!(snapshot.summary.working, 5);
        assert!(
            snapshot.summary.received >= 10,
            "received items must not be starved: {:?}",
            snapshot.summary
        );
        assert_eq!(snapshot.summary.all, snapshot.items.len());

        let received_titles: Vec<&str> = snapshot
            .items
            .iter()
            .filter(|item| item.stage_key == "received")
            .map(|item| item.title.as_str())
            .collect();
        assert_eq!(received_titles.len(), 10);
        assert_eq!(
            &received_titles[..3],
            &[
                "Curated guide schedule request 1",
                "Curated guide schedule request 2",
                "Curated guide schedule request 3",
            ]
        );
        assert_eq!(received_titles[3], "Guide schedule export request 4 logged");
        assert_eq!(
            received_titles[9],
            "Guide schedule export request 10 logged"
        );
    }

    #[test]
    fn per_stage_floors_prevent_starvation_under_heavy_load_across_all_stages() {
        let mut inputs = Vec::new();
        for idx in 1..=25 {
            inputs.push(sample_input(
                &format!("Voucher header adjustment {idx} ready"),
                "merged",
            ));
            inputs.push(sample_input(
                &format!("Bug: Booking rate editor glitch {idx}"),
                "building",
            ));
            let mut checking =
                sample_input(&format!("Transfer driver note {idx} under check"), "review");
            checking.pr_presence = PrPresence::Open;
            inputs.push(checking);

            let mut received = sample_input(
                &format!("Hotel check-in memo request {idx} logged"),
                "waiting",
            );
            received.touched_secs = Some(NOW - 300 - i64::from(idx) * 60);
            if idx == 25 {
                received.cached_title = Some("Curated hotel check-in memo request".to_owned());
            }
            inputs.push(received);

            let mut live = sample_input(&format!("Itinerary meal badge {idx} shipped"), "live");
            live.live_status = LiveStatus::Live;
            live.touched_secs = Some(NOW - 1_800 - i64::from(idx));
            inputs.push(live);
        }

        let snapshot = build_staff_status(&inputs, &[], NOW);
        assert_eq!(snapshot.items.len(), MAX_STAFF_ITEMS);
        assert_eq!(snapshot.summary.all, MAX_STAFF_ITEMS);
        assert_eq!(snapshot.summary.almost_ready, STAGE_FLOOR_ALMOST_READY);
        assert_eq!(snapshot.summary.working, STAGE_FLOOR_WORKING);
        assert_eq!(snapshot.summary.checking, STAGE_FLOOR_CHECKING);
        assert_eq!(snapshot.summary.received, STAGE_FLOOR_RECEIVED);
        assert_eq!(snapshot.summary.ready, MAX_LIVE_STAFF_ITEMS);
        assert_eq!(
            snapshot.summary.almost_ready
                + snapshot.summary.working
                + snapshot.summary.checking
                + snapshot.summary.received
                + snapshot.summary.ready,
            snapshot.summary.all
        );
        let first_received = snapshot
            .items
            .iter()
            .find(|item| item.stage_key == "received")
            .expect("at least one received item");
        assert_eq!(first_received.title, "Curated hotel check-in memo request");
    }

    #[test]
    fn stale_pr_less_merged_task_does_not_resurrect_into_almost_ready() {
        let mut stale_unlinked = sample_input(
            "Old transfer report column alignment from last month",
            "merged",
        );
        stale_unlinked.created_secs = Some(NOW - 30 * DAY_SECS);
        stale_unlinked.touched_secs = Some(NOW - HOUR_SECS);
        stale_unlinked.pr_numbers = Vec::new();

        let mut recent_unlinked =
            sample_input("Recent voucher print margin fix without link", "merged");
        recent_unlinked.created_secs = Some(NOW - 3 * DAY_SECS);
        recent_unlinked.touched_secs = Some(NOW - HOUR_SECS);
        recent_unlinked.pr_numbers = Vec::new();

        let mut stale_with_unshipped_pr =
            sample_input("Older hotel room allotment fix awaiting deploy", "merged");
        stale_with_unshipped_pr.created_secs = Some(NOW - 30 * DAY_SECS);
        stale_with_unshipped_pr.touched_secs = Some(NOW - HOUR_SECS);
        stale_with_unshipped_pr.pr_numbers = vec![2950];
        stale_with_unshipped_pr.live_status = LiveStatus::NotLive;

        let snapshot = build_staff_status(
            &[stale_unlinked, recent_unlinked, stale_with_unshipped_pr],
            &[],
            NOW,
        );
        let titles: Vec<&str> = snapshot.items.iter().map(|i| i.title.as_str()).collect();
        assert!(
            !titles.contains(&"Old transfer report column alignment from last month"),
            "stale PR-less merged task must not resurrect: {titles:?}"
        );
        assert!(
            titles.contains(&"Recent voucher print margin fix without link"),
            "recent PR-less merged task should stay in almost_ready: {titles:?}"
        );
        assert!(
            titles.contains(&"Older hotel room allotment fix awaiting deploy"),
            "merged task with an unshipped PR should stay in almost_ready: {titles:?}"
        );
        assert_eq!(snapshot.summary.almost_ready, 2);
    }

    #[test]
    fn distinguishes_on_staging_from_final_sign_off_within_almost_ready() {
        let mut merged_bug = sample_input(
            "Bug: Transfer pickup vehicle picker drops van option",
            "merged",
        );
        merged_bug.touched_secs = Some(NOW - 1_800);

        let mut merged_improvement =
            sample_input("Add itinerary daily summary print button", "merged");
        merged_improvement.touched_secs = Some(NOW - 1_500);

        let mut waiting_owner_bug = sample_input(
            "Bug: Hotel room check-in date shifts on edit",
            "waiting-owner",
        );
        waiting_owner_bug.pr_presence = PrPresence::Open;
        waiting_owner_bug.pr_checks = PrChecksState::Passing;
        waiting_owner_bug.touched_secs = Some(NOW - 600);

        let mut review_finalizing_improvement =
            sample_input("Invoice credit note export includes tax summary", "review");
        review_finalizing_improvement.pr_presence = PrPresence::Open;
        review_finalizing_improvement.pr_checks = PrChecksState::Passing;
        review_finalizing_improvement.playbook_step = "merge_pr".to_owned();
        review_finalizing_improvement.touched_secs = Some(NOW - 300);

        let snapshot = build_staff_status(
            &[
                waiting_owner_bug,
                review_finalizing_improvement,
                merged_improvement,
                merged_bug,
            ],
            &[],
            NOW,
        );

        assert_eq!(snapshot.items.len(), 4);
        assert_eq!(snapshot.summary.almost_ready, 4);

        // On staging sorts before Final sign-off, with bug fixes ahead of improvements inside each.
        let ordered_stages: Vec<(&str, &str, u8)> = snapshot
            .items
            .iter()
            .map(|item| (item.stage, item.stage_key, item.progress))
            .collect();
        assert_eq!(
            ordered_stages,
            vec![
                ("On staging", "almost_ready", 92),
                ("On staging", "almost_ready", 92),
                ("Final sign-off", "almost_ready", 92),
                ("Final sign-off", "almost_ready", 92),
            ]
        );

        assert_eq!(
            snapshot.items[0].latest_update,
            "This fix for transfer vehicles is live on staging to preview and lined up for the next production release."
        );
        assert_eq!(
            snapshot.items[1].latest_update,
            "This improvement for Itineraries is live on staging to preview and lined up for the next production release."
        );
        assert_eq!(
            snapshot.items[2].latest_update,
            "This fix for hotel check-in details passed all checks and is waiting for final approval before release."
        );
        assert_eq!(
            snapshot.items[3].latest_update,
            "This improvement for invoice tax details passed all checks and is waiting for final approval before release."
        );

        for item in &snapshot.items {
            assert!(
                sanitize_staff_update(&item.latest_update).is_some(),
                "generated update must pass sanitizer: {}",
                item.latest_update
            );
            assert!(
                !contains_forbidden_staff_jargon(&item.latest_update),
                "generated update must contain zero jargon: {}",
                item.latest_update
            );
        }
    }

    #[test]
    fn duplicate_on_staging_card_wins_over_final_sign_off_card() {
        let mut sign_off = linked(
            "Booking voucher prints guest phone number",
            "waiting-owner",
            "W2001",
            &[3400],
        );
        sign_off.pr_presence = PrPresence::Open;
        sign_off.pr_checks = PrChecksState::Passing;
        sign_off.touched_secs = Some(NOW - 600);

        let mut on_staging = linked(
            "Booking voucher prints guest phone number",
            "merged",
            "W2002",
            &[3400],
        );
        on_staging.touched_secs = Some(NOW - 1_200);

        let snapshot = build_staff_status(&[sign_off, on_staging], &[], NOW);
        assert_eq!(snapshot.items.len(), 1);
        assert_eq!(snapshot.items[0].stage_key, "almost_ready");
        assert_eq!(snapshot.items[0].stage, "On staging");
        assert_eq!(snapshot.items[0].updated_label, "10m ago");
    }

    #[test]
    fn filters_registry_release_and_ui_standard_internal_titles() {
        for raw in [
            "Registry: after merges sync the lookup table",
            "Release 0.27.0 to production",
            "Release 1.4.2 to production",
            "Prepare release to production checklist",
            "UI standard: enforce button token spacing",
        ] {
            assert_eq!(
                simplify_staff_title(raw),
                None,
                "internal engineering title must be hidden from staff: {raw:?}"
            );
            assert_eq!(
                sanitize_staff_cached_title(raw),
                None,
                "cached internal engineering title must be rejected: {raw:?}"
            );
        }
        assert!(
            simplify_staff_title("Release held hotel room allotments automatically").is_some(),
            "normal staff wording using 'release' must stay visible"
        );
    }

    #[test]
    fn strips_unclosed_parenthetical_clauses_when_condensing_titles() {
        let long_title = "Itinerary v5 days for manual custom tour groups (and maybe FIT lines outside standard package templates)";
        assert_eq!(
            simplify_staff_title(long_title).as_deref(),
            Some("Itinerary v5 days for manual custom tour groups")
        );

        let already_cut =
            "Itinerary v5 days for manual custom tour groups (and maybe FIT lines outside";
        assert_eq!(
            simplify_staff_title(already_cut).as_deref(),
            Some("Itinerary v5 days for manual custom tour groups")
        );
    }

    #[test]
    fn detects_expanded_bug_signals_for_staff_kind() {
        for raw in [
            "Booking editor loads twice on initial open",
            "Invoice totals column does not line up on print view",
            "2x hotel pickup charge shown after saving transfer",
            "Approval screen lists every confirmed booking as Needs approval",
        ] {
            assert_eq!(
                classify_kind(BugHint::Normal, raw),
                StaffWorkKind::BugFix,
                "expected BugFix for {raw:?}"
            );
        }
        assert_eq!(
            classify_kind(BugHint::Normal, "Add quick filter for confirmed bookings"),
            StaffWorkKind::Improvement
        );
    }

    #[test]
    fn live_phase_maps_state_and_allowlisted_actions_and_omits_when_absent() {
        let cases = [
            (
                LiveWorkerPhase::Writing,
                "working",
                "writing",
                "Writing code",
            ),
            (
                LiveWorkerPhase::Inspecting,
                "working",
                "inspecting",
                "Reading files",
            ),
            (
                LiveWorkerPhase::Testing,
                "working",
                "testing",
                "Running checks",
            ),
            (LiveWorkerPhase::Thinking, "working", "thinking", "Thinking"),
            (
                LiveWorkerPhase::Waiting,
                "blocked",
                "waiting",
                "Waiting for approval",
            ),
            (
                LiveWorkerPhase::Completed,
                "completed",
                "completed",
                "Finished a step",
            ),
        ];

        for (phase, want_state, want_phase, want_action) in cases {
            let worker = RawStaffWorkerInput {
                roster_key: Some(0x1234_5678_9abc_def0),
                state: "idle".to_owned(),
                task_title: Some("Booking pickup time updates".to_owned()),
                fallback_title: None,
                task_bug_hint: BugHint::Normal,
                task_stage_hint: "building".to_owned(),
                live_phase: Some(phase),
            };
            let snapshot = build_staff_status(&[], &[worker], NOW);
            assert_eq!(snapshot.workers.len(), 1, "phase {phase:?}");
            let badge = &snapshot.workers[0];
            assert_eq!(badge.state, want_state, "phase {phase:?}");
            assert_eq!(badge.live_phase, Some(want_phase), "phase {phase:?}");
            assert_eq!(badge.live_action, Some(want_action), "phase {phase:?}");
            let want_active = usize::from(phase.is_working());
            assert_eq!(snapshot.workers_active, want_active, "phase {phase:?}");
            assert!(!contains_forbidden_staff_jargon(want_action));
        }

        let plain_worker = RawStaffWorkerInput {
            roster_key: Some(42),
            state: "running".to_owned(),
            task_title: Some("Booking pickup time updates".to_owned()),
            fallback_title: None,
            task_bug_hint: BugHint::Normal,
            task_stage_hint: "building".to_owned(),
            live_phase: None,
        };
        let mut snapshot = build_staff_status(&[], &[plain_worker], NOW);
        let json_without = serde_json::to_string(&snapshot).expect("serialize snapshot");
        assert!(!json_without.contains("live_phase"), "{json_without}");
        assert!(!json_without.contains("live_action"), "{json_without}");
        assert!(!json_without.contains("swallow_seq"), "{json_without}");

        snapshot.swallow_seq = Some(7);
        let json_with = serde_json::to_string(&snapshot).expect("serialize snapshot");
        assert!(json_with.contains("\"swallow_seq\":7"), "{json_with}");
        assert!(!json_with.contains("\"coordinator\""), "{json_with}");
    }

    #[test]
    fn staff_coordinator_status_maps_live_phases_checkpoints_and_serializes_lowercase() {
        let working = StaffCoordinatorStatus::from_live("idle", Some(LiveWorkerPhase::Testing));
        assert_eq!(working.state, "working");
        assert_eq!(working.live_phase, Some(LiveWorkerPhase::Testing));
        assert_eq!(working.live_action.as_deref(), Some("Running checks"));
        let serialized = serde_json::to_string(&working).expect("serialize coordinator");
        assert_eq!(
            serialized,
            r#"{"state":"working","live_phase":"testing","live_action":"Running checks"}"#
        );
        let roundtrip: StaffCoordinatorStatus =
            serde_json::from_str(&serialized).expect("deserialize coordinator");
        assert_eq!(roundtrip, working);

        let blocked_perm = StaffCoordinatorStatus::from_live("permission", None);
        assert_eq!(blocked_perm.state, "blocked");
        assert_eq!(blocked_perm.live_phase, None);
        assert_eq!(blocked_perm.live_action, None);
        assert_eq!(
            serde_json::to_string(&blocked_perm).expect("serialize blocked"),
            r#"{"state":"blocked"}"#
        );

        let blocked_wait =
            StaffCoordinatorStatus::from_live("running", Some(LiveWorkerPhase::Waiting));
        assert_eq!(blocked_wait.state, "blocked");
        assert_eq!(
            blocked_wait.live_action.as_deref(),
            Some("Waiting for approval")
        );

        let idle_done = StaffCoordinatorStatus::from_live("idle", Some(LiveWorkerPhase::Completed));
        assert_eq!(idle_done.state, "idle");
        assert_eq!(idle_done.live_phase, Some(LiveWorkerPhase::Completed));
        assert_eq!(idle_done.live_action.as_deref(), Some("Finished a step"));

        assert_eq!(
            StaffCoordinatorStatus::from_checkpoint_state("running").map(|c| c.state),
            Some("working".to_owned())
        );
        assert_eq!(
            StaffCoordinatorStatus::from_checkpoint_state("permission").map(|c| c.state),
            Some("blocked".to_owned())
        );
        assert_eq!(
            StaffCoordinatorStatus::from_checkpoint_state("idle").map(|c| c.state),
            Some("idle".to_owned())
        );
        assert_eq!(StaffCoordinatorStatus::from_checkpoint_state("gap"), None);
        assert_eq!(
            StaffCoordinatorStatus::from_checkpoint_state("unavailable"),
            None
        );
    }
}
