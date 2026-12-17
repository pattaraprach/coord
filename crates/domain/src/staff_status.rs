//! Pure, zero-jargon staff status page projection, timeline builder, and copy sanitizer.

use std::cmp::Reverse;
use std::collections::BTreeSet;
use std::sync::LazyLock;

use regex::Regex;
use serde::Serialize;

/// Window in seconds (7 days) during which recently deployed items stay visible as live.
pub const RECENT_LIVE_WINDOW_SECS: i64 = 7 * 86_400;

/// Window in seconds (24 hours) for highlighting items deployed live today at the top.
pub const LIVE_TODAY_WINDOW_SECS: i64 = 86_400;

/// Maximum number of staff-facing items returned in one snapshot.
pub const MAX_STAFF_ITEMS: usize = 24;

/// Maximum number of sanitized worker badges returned in one snapshot.
pub const MAX_STAFF_WORKERS: usize = 16;

const MAX_ACTIVE_STAFF_ITEMS: usize = 14;
const MAX_LIVE_STAFF_ITEMS: usize = 10;

/// Maximum character length for a simplified staff-facing work title.
pub const MAX_STAFF_TITLE_CHARS: usize = 56;

/// Maximum character length for a sanitized staff-facing latest update blurb.
pub const MAX_STAFF_UPDATE_CHARS: usize = 240;

const MIN_STAFF_TITLE_CHARS: usize = 6;
const MIN_STAFF_UPDATE_CHARS: usize = 10;
const MAX_WORKER_ACTIVITY_CHARS: usize = 36;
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
}

/// Raw live worker facts joined in memory before staff-safe badge projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawStaffWorkerInput {
    /// Observed worker status (`"running"`, `"initializing"`, `"idle"`, `"waiting"`, etc.).
    pub state: String,
    /// Optional raw or cached task title associated with this worker.
    pub task_title: Option<String>,
    /// Bug hint for the worker's task, if known.
    pub task_bug_hint: BugHint,
    /// Stage or playbook step hint for the worker's task.
    pub task_stage_hint: String,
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
    /// Change is approved or merged and about to go live.
    AlmostReady,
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
            Self::AlmostReady => "Almost ready",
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
            Self::AlmostReady => "almost_ready",
            Self::Live => "live",
        }
    }

    /// Approximate completion percentage shown on the progress bar.
    pub const fn progress(self) -> u8 {
        match self {
            Self::Received => 20,
            Self::Working => 50,
            Self::Checking => 80,
            Self::AlmostReady => 92,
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct StaffWorkerBadge {
    /// Friendly role (`"fixer"`, `"builder"`, or `"checker"`).
    pub role: &'static str,
    /// Ultra-short sanitized plain-English topic with zero hostnames, UUIDs, or worker codes.
    pub activity: String,
    /// Friendly state (`"working"` or `"idle"`).
    pub state: &'static str,
}

/// Aggregate counts displayed at the top of the staff status page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct StaffSummary {
    /// Total number of displayed items (`all == items.len()`).
    pub all: usize,
    /// Items currently in the `"Received"` stage.
    pub received: usize,
    /// Items currently in the `"Being worked on"` stage.
    pub working: usize,
    /// Items currently in the `"Being checked"` stage.
    pub checking: usize,
    /// Items currently in the `"Almost ready"` stage.
    pub almost_ready: usize,
    /// Items currently in the `"Ready to use"` stage (`ready == live_recently`).
    pub ready: usize,
    /// Items shipped live within the recent window.
    pub live_recently: usize,
}

/// Complete read-only staff status page snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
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
    if trimmed.is_empty() || is_internal_jargon(trimmed) {
        return None;
    }

    let stripped = strip_technical_tokens(trimmed);
    let cleaned = clean_edges_and_spaces(&stripped);
    if cleaned.len() < MIN_STAFF_TITLE_CHARS || !cleaned.chars().any(char::is_alphabetic) {
        return None;
    }

    let capitalized = capitalize_first(&cleaned);
    let bounded = trim_to_word_boundary(&capitalized, MAX_STAFF_TITLE_CHARS);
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
    let cleaned = clean_edges_and_spaces(trimmed);
    if cleaned.chars().count() < MIN_STAFF_TITLE_CHARS || !cleaned.chars().any(char::is_alphabetic)
    {
        return None;
    }
    let capitalized = capitalize_first(&cleaned);
    let bounded = trim_to_word_boundary(&capitalized, MAX_STAFF_TITLE_CHARS);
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
    if AREA_TRANSFERS_RE.is_match(title) {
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
    let mut ranked: Vec<RankedItem> = inputs
        .iter()
        .filter_map(|input| project_item(input, now_secs))
        .collect();

    ranked.sort_by(compare_ranked_items);

    let mut seen_titles = BTreeSet::new();
    let mut active = Vec::new();
    let mut live = Vec::new();
    for entry in ranked {
        let dedup_key = entry.item.title.to_ascii_lowercase();
        if !seen_titles.insert(dedup_key) {
            continue;
        }
        if entry.item.stage_key == StaffStage::Live.key() {
            live.push(entry.item);
        } else {
            active.push(entry.item);
        }
    }

    let items = merge_balanced_buckets(active, live);
    let summary = summarize_items(&items);
    let projected_workers = project_workers(workers);
    let workers_active = projected_workers
        .iter()
        .filter(|worker| worker.state == "working")
        .count();

    StaffStatusSnapshot {
        generated_at: now_secs,
        summary,
        workers_active,
        workers: projected_workers,
        items,
    }
}

fn compare_ranked_items(left: &RankedItem, right: &RankedItem) -> std::cmp::Ordering {
    left.priority_bucket
        .cmp(&right.priority_bucket)
        .then_with(|| left.kind_rank.cmp(&right.kind_rank))
        .then_with(|| Reverse(left.touched_secs).cmp(&Reverse(right.touched_secs)))
        .then_with(|| left.item.title.cmp(&right.item.title))
}

fn merge_balanced_buckets(active: Vec<StaffItem>, live: Vec<StaffItem>) -> Vec<StaffItem> {
    let live_reserve = live.len().min(MAX_LIVE_STAFF_ITEMS);
    let active_limit = MAX_STAFF_ITEMS
        .saturating_sub(live_reserve)
        .max(MAX_ACTIVE_STAFF_ITEMS)
        .min(active.len());
    let live_limit = MAX_STAFF_ITEMS.saturating_sub(active_limit).min(live.len());

    let mut items = Vec::with_capacity(active_limit + live_limit);
    items.extend(active.into_iter().take(active_limit));
    items.extend(live.into_iter().take(live_limit));
    items
}

struct RankedItem {
    priority_bucket: u8,
    kind_rank: u8,
    touched_secs: i64,
    item: StaffItem,
}

fn project_item(input: &RawStaffTaskInput, now_secs: i64) -> Option<RankedItem> {
    let stage = classify_stage(input, now_secs)?;
    let title = input
        .cached_title
        .as_deref()
        .and_then(sanitize_staff_cached_title)
        .or_else(|| simplify_staff_title(&input.title))?;
    let kind = classify_kind(input.bug_hint, &input.title);
    let area = infer_staff_area(&title);
    let latest_update = input
        .cached_update
        .as_deref()
        .and_then(sanitize_staff_update)
        .unwrap_or_else(|| generate_latest_update(stage, kind, area, &title));
    let received_label = input.created_secs.or(input.touched_secs).map_or_else(
        || "Recently".to_owned(),
        |ts| format_bkk_date_label(ts, now_secs),
    );
    let updated_label = format_relative_time(input.touched_secs, now_secs);
    let timeline = build_timeline(stage, input.created_secs, input.touched_secs, now_secs);
    let priority_bucket = stage_priority_bucket(stage, kind, input.touched_secs, now_secs);
    let kind_rank = match kind {
        StaffWorkKind::BugFix => 0,
        StaffWorkKind::Improvement => 1,
    };

    Some(RankedItem {
        priority_bucket,
        kind_rank,
        touched_secs: input.touched_secs.unwrap_or(0),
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

fn project_workers(inputs: &[RawStaffWorkerInput]) -> Vec<StaffWorkerBadge> {
    let mut badges: Vec<StaffWorkerBadge> = inputs.iter().filter_map(project_worker).collect();
    badges.sort_by(|left, right| {
        worker_state_rank(left.state)
            .cmp(&worker_state_rank(right.state))
            .then_with(|| worker_role_rank(left.role).cmp(&worker_role_rank(right.role)))
            .then_with(|| left.activity.cmp(&right.activity))
    });
    badges.truncate(MAX_STAFF_WORKERS);
    badges
}

fn project_worker(input: &RawStaffWorkerInput) -> Option<StaffWorkerBadge> {
    let raw_state = input.state.trim().to_ascii_lowercase();
    let state = match raw_state.as_str() {
        "running" | "initializing" | "working" | "active" => "working",
        "idle" | "waiting" => "idle",
        _ => return None,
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
            .is_some_and(|title| BUG_SIGNAL_RE.is_match(title))
    {
        "fixer"
    } else {
        "builder"
    };

    let activity = if state == "idle" {
        "Ready for next task".to_owned()
    } else {
        input
            .task_title
            .as_deref()
            .and_then(simplify_staff_title)
            .map(|clean| trim_to_word_boundary(&clean, MAX_WORKER_ACTIVITY_CHARS))
            .filter(|short| !contains_forbidden_staff_jargon(short))
            .unwrap_or_else(|| fallback_worker_activity(role).to_owned())
    };

    Some(StaffWorkerBadge {
        role,
        activity,
        state,
    })
}

fn fallback_worker_activity(role: &'static str) -> &'static str {
    match role {
        "checker" => "Checking recent updates",
        "fixer" => "Fixing an app issue",
        _ => "Improving the app",
    }
}

fn worker_state_rank(state: &str) -> u8 {
    match state {
        "working" => 0,
        _ => 1,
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
        "merged" => Some(StaffStage::AlmostReady),
        "review" => {
            if input.pr_presence == PrPresence::Open
                && input.pr_checks == PrChecksState::Passing
                && is_finalizing_step(&step)
            {
                Some(StaffStage::AlmostReady)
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
                Some(StaffStage::AlmostReady)
            } else if input.pr_presence == PrPresence::Open || is_checking_step(&step) {
                Some(StaffStage::Checking)
            } else {
                Some(StaffStage::Working)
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
        "planned" | "untriaged" => Some(StaffStage::Received),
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
    if bug_hint == BugHint::Bug || BUG_SIGNAL_RE.is_match(raw_title) {
        StaffWorkKind::BugFix
    } else {
        StaffWorkKind::Improvement
    }
}

fn stage_priority_bucket(
    stage: StaffStage,
    kind: StaffWorkKind,
    touched_secs: Option<i64>,
    now_secs: i64,
) -> u8 {
    match stage {
        StaffStage::AlmostReady => 0,
        StaffStage::Working => match kind {
            StaffWorkKind::BugFix => 1,
            StaffWorkKind::Improvement => 4,
        },
        StaffStage::Checking => match kind {
            StaffWorkKind::BugFix => 2,
            StaffWorkKind::Improvement => 3,
        },
        StaffStage::Received => match kind {
            StaffWorkKind::BugFix => 5,
            StaffWorkKind::Improvement => 6,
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
        (StaffStage::AlmostReady, StaffWorkKind::BugFix) => format!(
            "This fix for {topic} has passed its checks and is lined up for the next update. Staff will see it very soon."
        ),
        (StaffStage::AlmostReady, StaffWorkKind::Improvement) => format!(
            "This improvement for {topic} has passed its checks and is lined up for the next update. It will appear very soon."
        ),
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
        StaffStage::Checking | StaffStage::AlmostReady => StaffTimeline {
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
    INTERNAL_WORD_RE.is_match(raw)
}

fn strip_technical_tokens(raw: &str) -> String {
    let without_prove = PROVE_SUFFIX_RE.replace(raw, "");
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

fn trim_to_word_boundary(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_owned();
    }
    let limit = max_chars.saturating_sub(1);
    let prefix: String = input.chars().take(limit).collect();
    let cut = prefix
        .rfind(char::is_whitespace)
        .filter(|&idx| idx >= MIN_STAFF_TITLE_CHARS)
        .map_or(prefix.as_str(), |idx| &prefix[..idx]);
    let clean = cut.trim_end_matches(|ch: char| {
        ch.is_whitespace() || matches!(ch, ':' | '-' | '—' | '–' | ',' | ';' | '.')
    });
    format!("{clean}…")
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
];

static INTERNAL_WORD_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:ci|runners?|migrations?|adrs?|adr-?\d+|guardrails?|(?:es|ox)?lint(?:er|ers|ing|s)?|clippy|rustfmt|cargo|architecture|pr-[a-z0-9]+|neon|railway|budgets?|compilers?|refactor(?:s|ed|ing)?|otel|opentelemetry|bench(?:mark|marks|ing)?|hosts?|bun|coord(?:inator)?|bypass(?:es|ed|ing)?|schemas?|cutover|analyzers?|backfill|middleware|endpoints?|e2e|tests?|statements?|patch|replicas?|slices?|fixtures?|seeds?|seeding|dtos?|webhooks?|serializers?|deserializers?|payloads?|hydrat(?:e|es|ed|ion)|re-?renders?|refetch(?:es|ing)?)\b",
    )
    .expect("valid internal word regex")
});

static PROVE_SUFFIX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*(?:—|–|--|-)\s*(?:prove|verify|repro|tested)\b.*$")
        .expect("valid prove suffix regex")
});

static TECH_PAREN_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\s*\([^)]*(?:\bpr\b|pat-dev|#\d+|\berp-\d+|\broy-\d+|\bw\d+\b|\b[a-z]{2,6}\d+[a-z]?\b|\b[0-9a-f]{7,40}\b|\.(?:ts|tsx|cs|sql|rs|js|json|yml|yaml)\b|(?-i:\b[A-Z]{2,6}[_-][A-Z0-9-]+\b)|\bprod\b|\bmain\s+fix\b|\bowner\b|\binherited\b|\bfound\s+by\b|\bit\s+was\s+there\s+before\b|\bfixture\b|\brepro\b|\bstaging\b|\blocal\b|->)[^)]*\)",
    )
    .expect("valid tech paren regex")
});

static BOOKING_HEX_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\s*\bon\s+booking\s+[0-9a-f]{6,40}\b").expect("valid booking hex regex")
});

static TECH_ID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?:\b(?:ERP|ROY|erp|roy)-\d+:?|\b(?:PR|pr)\s*#\d+:?|\bW\d+:?|\bV\d+[a-z]?:?|#\d+\b|\bS\d+(?:/\d+)?:?|\b[A-Z]{2,6}\d+[a-z]?:?)",
    )
    .expect("valid tech id regex")
});

static HEX_SHA_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[0-9a-fA-F]{7,40}\b").expect("valid hex sha regex"));

static UUID_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}\b")
        .expect("valid uuid regex")
});

static EMPTY_WRAPPER_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(\s*\)|\[\s*\]").expect("valid empty wrapper regex"));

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
        r"(?:\bW\d+\b|\bV\d+[a-z]?\b|\b[A-Z]{2,6}\d+[a-z]?\b|(?i)\b(?:erp|roy)-\d+|(?i)\brsh(?:[-_a-z0-9]*)?\b|#\d+|(?i)\bpat-dev[a-z0-9-]*\b|(?i)\b[a-z0-9-]+-ts\b|(?i)\blocalhost\b|\b127\.0\.0\.1\b|(?i)\bsha\b|(?i)\.(?:ts|tsx|cs|sql|rs|js|jsx|json|yml|yaml|sh|md)\b|(?i)(?:^|[\s(])(?:src|app|backend|crates|scripts|docs|tests|migrations|tools)/|/Users/|~/)",
    )
    .expect("valid surviving jargon regex")
});

static BUG_SIGNAL_RE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:bug|bugfix|hotfix|fix|fixes|fixed|broken|error|errors|crash|crashes|crashing|fails|failing|failed|missing|wrong|cannot|can't|unable|stuck|duplicate|duplicates|blank|freeze|frozen|timeout|mismatch|incorrect|regression|prevent|overlapping)\b",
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
        assert_eq!(snapshot.items[0].stage, "Almost ready");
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
        for idx in 1..=30 {
            let mut live_item =
                sample_input(&format!("Bug: Hotel voucher print bug {idx}"), "live");
            live_item.live_status = LiveStatus::Live;
            live_item.touched_secs = Some(NOW - 1_800 - i64::from(idx));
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
        assert_eq!(snapshot.items.len(), MAX_STAFF_ITEMS);
        assert_eq!(snapshot.summary.all, MAX_STAFF_ITEMS);
        assert_eq!(snapshot.summary.almost_ready, 1);
        assert_eq!(snapshot.summary.working, 1);
        assert_eq!(snapshot.summary.live_recently, MAX_STAFF_ITEMS - 2);
        assert_eq!(snapshot.summary.ready, MAX_STAFF_ITEMS - 2);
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
                state: "running".to_owned(),
                task_title: Some(
                    "Bug: W1526 Package transfers vehicle picker on pat-dev2-ts".to_owned(),
                ),
                task_bug_hint: BugHint::Bug,
                task_stage_hint: "building".to_owned(),
            },
            RawStaffWorkerInput {
                state: "initializing".to_owned(),
                task_title: Some("Optimize EF Core SQL query budget for RSH".to_owned()),
                task_bug_hint: BugHint::Normal,
                task_stage_hint: "review".to_owned(),
            },
            RawStaffWorkerInput {
                state: "idle".to_owned(),
                task_title: Some(
                    "WDBL1 pat-dev3-ts 8a2931f9-0000-0000-0000-000000000000".to_owned(),
                ),
                task_bug_hint: BugHint::Normal,
                task_stage_hint: String::new(),
            },
            RawStaffWorkerInput {
                state: "closed".to_owned(),
                task_title: Some("Closed worker".to_owned()),
                task_bug_hint: BugHint::Normal,
                task_stage_hint: String::new(),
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
            StaffStage::AlmostReady,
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
        let by_title: std::collections::BTreeMap<&str, (&str, u8)> = snapshot
            .items
            .iter()
            .map(|item| (item.title.as_str(), (item.stage_key, item.progress)))
            .collect();

        assert_eq!(
            by_title.get("Transfer pickup time picker shows wrong hour"),
            Some(&("checking", 80))
        );
        assert_eq!(
            by_title.get("Hotel room board basis badge spacing"),
            Some(&("almost_ready", 92))
        );
        assert_eq!(
            by_title.get("Invoice credit note total calculation"),
            Some(&("almost_ready", 92))
        );
        assert_eq!(
            by_title.get("Guide manifest print layout"),
            Some(&("received", 20))
        );
        assert_eq!(
            by_title.get("Voucher PDF guest header spacing"),
            Some(&("working", 50))
        );
    }

    #[test]
    fn formats_bangkok_dates_truncates_at_56_and_parses_timestamps() {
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
        let simplified = simplify_staff_title(raw).expect("truncated title");
        assert!(simplified.chars().count() <= MAX_STAFF_TITLE_CHARS);
        assert!(simplified.ends_with('…'));
        assert!(!simplified.contains("ERP-220"));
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
    fn caps_output_to_24_and_deduplicates_identical_titles() {
        let mut inputs = Vec::new();
        for idx in 1..=30 {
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
}
