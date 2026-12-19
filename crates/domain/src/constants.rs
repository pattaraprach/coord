//! Canonical single-source-of-truth constants and pure classifiers shared across Coord.

use std::fmt;

use serde::Serialize;

/// Terminal tracker task states excluded from open-work queues and dropped-work alerts.
pub const TERMINAL_TASK_STATES: &[&str] = &["live", "done", "merged", "dropped", "parked"];

/// Return whether a tracker task state is terminal (trimmed, ASCII case-insensitive).
pub fn is_terminal_task_state(state: &str) -> bool {
    let trimmed = state.trim();
    TERMINAL_TASK_STATES
        .iter()
        .any(|candidate| trimmed.eq_ignore_ascii_case(candidate))
}

/// Normalize legacy tracker state aliases to their canonical lowercase wire name.
///
/// Maps `"active"` (in any ASCII case) to `"building"`, normalizes ASCII case for known
/// canonical task states, and returns unknown states trimmed unchanged.
pub fn normalize_task_state(state: &str) -> &str {
    let trimmed = state.trim();
    if trimmed.eq_ignore_ascii_case("active") || trimmed.eq_ignore_ascii_case("building") {
        "building"
    } else if trimmed.eq_ignore_ascii_case("untriaged") {
        "untriaged"
    } else if trimmed.eq_ignore_ascii_case("planned") {
        "planned"
    } else if trimmed.eq_ignore_ascii_case("review") {
        "review"
    } else if trimmed.eq_ignore_ascii_case("waiting") {
        "waiting"
    } else if trimmed.eq_ignore_ascii_case("waiting-owner") {
        "waiting-owner"
    } else if trimmed.eq_ignore_ascii_case("merged") {
        "merged"
    } else if trimmed.eq_ignore_ascii_case("live") {
        "live"
    } else if trimmed.eq_ignore_ascii_case("done") {
        "done"
    } else if trimmed.eq_ignore_ascii_case("dropped") {
        "dropped"
    } else if trimmed.eq_ignore_ascii_case("parked") {
        "parked"
    } else {
        trimmed
    }
}

/// GitHub Actions check/job conclusions treated as failed CI across Coord and its hooks.
pub const FAILED_CI_CONCLUSIONS: &[&str] = &[
    "failure",
    "timed_out",
    "cancelled",
    "action_required",
    "startup_failure",
];

/// Return whether a GitHub Actions conclusion represents a failed check or job
/// (trimmed, ASCII case-insensitive).
pub fn is_ci_failed(conclusion: &str) -> bool {
    let trimmed = conclusion.trim();
    FAILED_CI_CONCLUSIONS
        .iter()
        .any(|candidate| trimmed.eq_ignore_ascii_case(candidate))
}

/// Canonical choice key reserved for an owner-written manual reply.
pub const MANUAL_CHOICE_KEY: &str = "manual";

/// Schema version discriminator required on structured owner question explainers.
pub const EXPLAINER_SCHEMA_VERSION: &str = "coord.question_explainer.v1";

/// Maximum raw UTF-8 byte size for a structured explainer payload (24 KiB).
pub const EXPLAINER_MAX_BYTES: usize = 24 * 1024;

/// Minimum number of top-level blocks required in a structured explainer payload.
pub const EXPLAINER_MIN_BLOCKS: usize = 1;

/// Maximum number of top-level blocks allowed in a structured explainer payload.
pub const EXPLAINER_MAX_BLOCKS: usize = 8;

/// Maximum JSON container nesting depth allowed in a structured explainer payload.
pub const EXPLAINER_MAX_DEPTH: usize = 8;

/// Maximum logical node count across top-level blocks and nested items/nodes/options/steps.
pub const EXPLAINER_MAX_NODES: usize = 40;

/// Allowlist of declarative block primitives supported by [`EXPLAINER_SCHEMA_VERSION`].
pub const EXPLAINER_BLOCK_TYPES: &[&str] = &[
    "SummaryCallout",
    "MetricStrip",
    "FlowDiagram",
    "OptionMatrix",
    "BeforeAfter",
    "StepTimeline",
    "RiskList",
    "EvidenceDrawer",
    "FileRef",
    "ScreenshotCompare",
];

/// Maximum body length (in Unicode scalar values) allowed on an actionable owner decision
/// without an attached structured explainer or mockup.
pub const MAX_UNSTRUCTURED_BODY_CHARS: usize = 350;

/// Schema version discriminator required on structured study visual payloads.
pub const STUDY_VISUAL_SCHEMA_VERSION: &str = "coord.study_visual.v1";

/// Maximum raw UTF-8 byte size for a structured study visual payload (48 KiB).
pub const STUDY_VISUAL_MAX_BYTES: usize = 48 * 1024;

/// Minimum number of top-level blocks required in a structured study visual payload.
pub const STUDY_VISUAL_MIN_BLOCKS: usize = 2;

/// Maximum number of top-level blocks allowed in a structured study visual payload.
pub const STUDY_VISUAL_MAX_BLOCKS: usize = 12;

/// Maximum JSON nesting depth allowed in a structured study visual payload.
pub const STUDY_VISUAL_MAX_DEPTH: usize = 5;

/// Maximum logical node count across top-level blocks and their primary item collections
/// (`items`, `nodes`, `options`, `steps`, `phases`, and `BeforeAfter`/`ScreenshotCompare` pairs).
pub const STUDY_VISUAL_MAX_NODES: usize = 80;

/// Maximum character count (Unicode scalar values) for a study title.
pub const STUDY_TITLE_MAX_CHARS: usize = 160;

/// Maximum character count (Unicode scalar values) for a study executive summary.
pub const STUDY_SUMMARY_MAX_CHARS: usize = 280;

/// Maximum character count (Unicode scalar values) for a study recommendation.
pub const STUDY_RECOMMENDATION_MAX_CHARS: usize = 220;

/// Maximum character count (Unicode scalar values) for open narrative fields outside `EvidenceDrawer`.
pub const STUDY_NARRATIVE_MAX_CHARS: usize = 420;

/// Maximum character count (Unicode scalar values) for a study finding title.
pub const STUDY_FINDING_TITLE_MAX_CHARS: usize = 140;

/// Maximum character count (Unicode scalar values) for a study finding evidence field.
pub const STUDY_FINDING_EVIDENCE_MAX_CHARS: usize = 320;

/// Maximum character count (Unicode scalar values) for a study finding proposed fix field.
pub const STUDY_FINDING_FIX_MAX_CHARS: usize = 320;

/// Allowlist of declarative block primitives supported by [`STUDY_VISUAL_SCHEMA_VERSION`]
/// (all 10 shared [`EXPLAINER_BLOCK_TYPES`] plus 4 study-specific primitives).
pub const STUDY_VISUAL_BLOCK_TYPES: &[&str] = &[
    "SummaryCallout",
    "MetricStrip",
    "FlowDiagram",
    "OptionMatrix",
    "BeforeAfter",
    "StepTimeline",
    "RiskList",
    "EvidenceDrawer",
    "FileRef",
    "ScreenshotCompare",
    "ArchitectureDiagram",
    "BenchmarkCompare",
    "PhaseRoadmap",
    "FindingCards",
];

/// High-level classification of engineering work items and pull requests.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum WorkKind {
    /// Defect, regression, or hotfix repairing broken behavior.
    BugFix,
    /// New capability or user-facing enhancement.
    Feature,
    /// Maintenance, refactoring, CI/tooling, docs, or dependency work.
    Chore,
}

impl WorkKind {
    /// Stable lowercase wire identifier (`"bug_fix"`, `"feature"`, or `"chore"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::BugFix => "bug_fix",
            Self::Feature => "feature",
            Self::Chore => "chore",
        }
    }

    /// Plain-English label suitable for owner and staff surfaces.
    pub const fn label(self) -> &'static str {
        match self {
            Self::BugFix => "Bug fix",
            Self::Feature => "Feature",
            Self::Chore => "Maintenance",
        }
    }
}

impl fmt::Display for WorkKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// Source that determined a recognized explicit work-kind classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum WorkKindSource {
    /// Classified from an explicit title prefix (`fix:`, `feat:`, `ci:`, `Bug · ...`).
    Title,
    /// Classified from an explicit branch prefix (`fix/...`, `ci/...`, `main-ci/...`).
    Branch,
    /// No explicit prefix matched.
    Fallback,
}

impl WorkKindSource {
    /// Owner-board display label (`"Title"`, `"Branch"`, or `"Fallback"`).
    pub const fn label(self) -> &'static str {
        match self {
            Self::Title => "Title",
            Self::Branch => "Branch",
            Self::Fallback => "Fallback",
        }
    }
}

/// Recognized explicit work-kind category, preserving distinct `Ci` vs `Maintenance` for owner views.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[non_exhaustive]
pub enum ExplicitWorkKind {
    /// Defect, regression, or hotfix (`fix`, `bug`, `bugfix`, `hotfix`).
    Bug,
    /// New capability or user-facing enhancement (`feat`, `feature`).
    Feature,
    /// Continuous integration or workflow tooling (`ci`).
    Ci,
    /// Maintenance, refactoring, docs, perf, tests, build, style, deps, or cleanup.
    Maintenance,
}

impl ExplicitWorkKind {
    /// Owner-board display label (`"Bug"`, `"Feature"`, `"CI"`, or `"Maintenance"`).
    pub const fn owner_label(self) -> &'static str {
        match self {
            Self::Bug => "Bug",
            Self::Feature => "Feature",
            Self::Ci => "CI",
            Self::Maintenance => "Maintenance",
        }
    }

    /// Coarse [`WorkKind`] corresponding to this explicit category.
    pub const fn work_kind(self) -> WorkKind {
        match self {
            Self::Bug => WorkKind::BugFix,
            Self::Feature => WorkKind::Feature,
            Self::Ci | Self::Maintenance => WorkKind::Chore,
        }
    }
}

/// Parse an explicit work-kind prefix from `title` (`fix(scope)!: ...`, `ci: ...`, `Bug · ...`)
/// and return the recognized [`ExplicitWorkKind`] together with the trimmed title remainder.
pub fn parse_explicit_work_prefix(title: &str) -> Option<(ExplicitWorkKind, &str)> {
    let trimmed = title.trim();
    if let Some((head, rest)) = trimmed.split_once(" · ") {
        let rest = rest.trim();
        if !rest.is_empty()
            && let Some(kind) = explicit_kind_from_prefix(head)
        {
            return Some((kind, rest));
        }
    }
    let (head, rest) = trimmed.split_once(':')?;
    let rest = rest.trim();
    if rest.is_empty() {
        return None;
    }
    let head = head.trim().trim_end_matches('!');
    let prefix = head.split_once('(').map_or(head, |(label, _)| label).trim();
    Some((explicit_kind_from_prefix(prefix)?, rest))
}

/// Classify explicit title or branch work-kind prefixes and report which source matched.
///
/// Precedence: explicit title prefix -> explicit branch prefix (supporting both `ci/foo` and
/// `main-ci/foo` hyphenated prefixes) -> `(None, WorkKindSource::Fallback)`.
pub fn classify_explicit_work_kind(
    title: &str,
    branch: Option<&str>,
) -> (Option<ExplicitWorkKind>, WorkKindSource) {
    if let Some((kind, _)) = parse_explicit_work_prefix(title) {
        return (Some(kind), WorkKindSource::Title);
    }
    if let Some(branch_name) = branch
        && let Some(kind) = classify_explicit_branch_prefix(branch_name)
    {
        return (Some(kind), WorkKindSource::Branch);
    }
    (None, WorkKindSource::Fallback)
}

/// Deterministically classify a task or PR into a [`WorkKind`] from its title and optional branch.
///
/// Precedence:
/// 1. Explicit title prefix (e.g. `fix(auth): ...`, `feat!: ...`, `chore: ...`, `Bug · ...`)
/// 2. Explicit branch prefix (e.g. `fix/...`, `main-fix/...`, `feat/...`, `chore/...`)
/// 3. Whole-word keyword signals in the title (bug signals before chore signals)
/// 4. Fallback to [`WorkKind::Feature`]
pub fn classify_work_kind(title: &str, branch: Option<&str>) -> WorkKind {
    if let (Some(explicit), _) = classify_explicit_work_kind(title, branch) {
        return explicit.work_kind();
    }
    classify_title_keywords(title)
}

fn explicit_kind_from_prefix(raw: &str) -> Option<ExplicitWorkKind> {
    let lower = raw.trim().to_ascii_lowercase();
    match lower.as_str() {
        "fix" | "bug" | "bugfix" | "hotfix" => Some(ExplicitWorkKind::Bug),
        "feat" | "feature" => Some(ExplicitWorkKind::Feature),
        "ci" => Some(ExplicitWorkKind::Ci),
        "chore" | "maintenance" | "refactor" | "docs" | "doc" | "perf" | "performance" | "test"
        | "tests" | "testing" | "build" | "style" | "deps" | "cleanup" => {
            Some(ExplicitWorkKind::Maintenance)
        }
        _ => None,
    }
}

fn classify_explicit_branch_prefix(branch: &str) -> Option<ExplicitWorkKind> {
    let trimmed = branch.trim();
    let (segment, _) = trimmed.split_once('/')?;
    if let Some(kind) = explicit_kind_from_prefix(segment) {
        return Some(kind);
    }
    segment
        .rsplit_once('-')
        .and_then(|(_, suffix)| explicit_kind_from_prefix(suffix))
}

fn classify_title_keywords(title: &str) -> WorkKind {
    const BUG_WORDS: &[&str] = &[
        "bug",
        "bugfix",
        "hotfix",
        "fix",
        "fixes",
        "fixed",
        "broken",
        "crash",
        "crashes",
        "crashing",
        "regression",
        "error",
        "errors",
        "fails",
        "failing",
        "failed",
        "mismatch",
        "incorrect",
    ];
    const CHORE_WORDS: &[&str] = &[
        "chore",
        "maintenance",
        "refactor",
        "cleanup",
        "lint",
        "clippy",
        "ci",
        "workflow",
        "workflows",
        "deps",
        "dependency",
        "dependencies",
        "docs",
        "documentation",
        "test",
        "tests",
        "testing",
        "upgrade",
        "bump",
        "tooling",
        "guard",
        "guards",
        "hook",
        "hooks",
    ];

    let mut saw_chore = false;
    for token in title
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|tok| !tok.is_empty())
    {
        if BUG_WORDS
            .iter()
            .any(|word| token.eq_ignore_ascii_case(word))
        {
            return WorkKind::BugFix;
        }
        if CHORE_WORDS
            .iter()
            .any(|word| token.eq_ignore_ascii_case(word))
        {
            saw_chore = true;
        }
    }
    if saw_chore {
        WorkKind::Chore
    } else {
        WorkKind::Feature
    }
}

/// Fixed UTC offset in seconds for the owner briefing schedule (`Asia/Bangkok`, `UTC+07:00`).
pub const BRIEFING_TZ_OFFSET_SECS: i64 = 7 * 3_600;

/// Specification of one scheduled daily owner briefing slot in `Asia/Bangkok` (`UTC+07:00`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct BriefingSlotSpec {
    /// Canonical `HH:MM` slot label (for example `"06:00"`).
    pub label: &'static str,
    /// Compact `HHMM` token used in default edition identifiers (for example `"0600"`).
    pub compact: &'static str,
    /// Display string shown on the owner summary page (for example `"06:00 AM"`).
    pub display: &'static str,
    /// Lowercase edition kind tag (`"morning"`, `"midday"`, or `"evening"`).
    pub kind: &'static str,
    /// Default plain-English edition title (for example `"Morning Briefing"`).
    pub default_title: &'static str,
    /// Local hour in `0..=23` (`Asia/Bangkok`).
    pub hour: u8,
    /// Local minute in `0..=59` (`Asia/Bangkok`).
    pub minute: u8,
}

impl BriefingSlotSpec {
    /// Minutes elapsed since `00:00` local `Asia/Bangkok` time.
    pub fn minutes_of_day(self) -> u16 {
        u16::from(self.hour) * 60 + u16::from(self.minute)
    }
}

/// Canonical daily owner briefing slots in `Asia/Bangkok` (`UTC+07:00`) chronological order.
pub const BRIEFING_SLOTS: &[BriefingSlotSpec] = &[
    BriefingSlotSpec {
        label: "06:00",
        compact: "0600",
        display: "06:00 AM",
        kind: "morning",
        default_title: "Morning Briefing",
        hour: 6,
        minute: 0,
    },
    BriefingSlotSpec {
        label: "12:00",
        compact: "1200",
        display: "12:00 PM",
        kind: "midday",
        default_title: "Midday Pulse",
        hour: 12,
        minute: 0,
    },
    BriefingSlotSpec {
        label: "21:00",
        compact: "2100",
        display: "21:00 PM",
        kind: "evening",
        default_title: "Evening Wrap-Up",
        hour: 21,
        minute: 0,
    },
];

/// Look up a canonical [`BriefingSlotSpec`] by its trimmed `HH:MM` slot label.
pub fn find_briefing_slot(raw: &str) -> Option<BriefingSlotSpec> {
    let trimmed = raw.trim();
    BRIEFING_SLOTS
        .iter()
        .copied()
        .find(|slot| slot.label == trimmed)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn terminal_task_state_and_normalization_cover_canonical_and_legacy_values() {
        for terminal in TERMINAL_TASK_STATES {
            assert!(is_terminal_task_state(terminal), "expected {terminal}");
            assert!(
                is_terminal_task_state(&format!("  {}  ", terminal.to_ascii_uppercase())),
                "expected case-insensitive match for {terminal}"
            );
        }
        for active in [
            "building",
            "active",
            "review",
            "waiting",
            "waiting-owner",
            "planned",
            "",
        ] {
            assert!(
                !is_terminal_task_state(active),
                "unexpected terminal {active}"
            );
        }

        assert_eq!(normalize_task_state("active"), "building");
        assert_eq!(normalize_task_state("  ACTIVE "), "building");
        assert_eq!(normalize_task_state("building"), "building");
        assert_eq!(normalize_task_state("Waiting-Owner"), "waiting-owner");
        assert_eq!(normalize_task_state("  custom-state "), "custom-state");
    }

    #[test]
    fn ci_failure_classifier_matches_failed_conclusions_case_insensitively() {
        for failed in FAILED_CI_CONCLUSIONS {
            assert!(is_ci_failed(failed), "expected {failed} to be failed");
            assert!(
                is_ci_failed(&format!(" {} ", failed.to_ascii_uppercase())),
                "expected trimmed uppercase {failed} to be failed"
            );
        }
        for ok in ["success", "neutral", "skipped", "pending", ""] {
            assert!(!is_ci_failed(ok), "unexpected failed conclusion {ok}");
        }
    }

    #[test]
    fn work_kind_classifier_respects_prefix_branch_and_keyword_precedence() {
        assert_eq!(
            classify_work_kind("fix(auth): handle expired token", None),
            WorkKind::BugFix
        );
        assert_eq!(
            classify_work_kind("feat!: add bulk voucher export", None),
            WorkKind::Feature
        );
        assert_eq!(
            classify_work_kind("chore: fix clippy warnings", Some("fix/ignored")),
            WorkKind::Chore
        );
        assert_eq!(
            classify_work_kind("Bug · Booking calendar freezes", None),
            WorkKind::BugFix
        );
        assert_eq!(
            classify_work_kind("Adjust quote acceptance", Some("main-fix/w1479-quote")),
            WorkKind::BugFix
        );
        assert_eq!(
            classify_work_kind("Update workspace scripts", Some("chore/cleanup-hooks")),
            WorkKind::Chore
        );
        assert_eq!(
            classify_work_kind("Airport transfer pricing grid", Some("feat/pricing-grid")),
            WorkKind::Feature
        );
        assert_eq!(
            classify_work_kind("Fix CI workflow timeout on shard 2", None),
            WorkKind::BugFix
        );
        assert_eq!(
            classify_work_kind("Refactor owner summary queries", None),
            WorkKind::Chore
        );
        assert_eq!(
            classify_work_kind("Add quick filter for confirmed bookings", None),
            WorkKind::Feature
        );

        assert_eq!(WorkKind::BugFix.label(), "Bug fix");
        assert_eq!(WorkKind::Feature.label(), "Feature");
        assert_eq!(WorkKind::Chore.label(), "Maintenance");
        assert_eq!(WorkKind::BugFix.to_string(), "Bug fix");
    }

    #[test]
    fn explicit_work_kind_covers_title_branch_prefixed_branch_ci_and_fallback() {
        assert_eq!(
            parse_explicit_work_prefix("fix(auth)!: tighten token check"),
            Some((ExplicitWorkKind::Bug, "tighten token check"))
        );
        assert_eq!(
            parse_explicit_work_prefix("ci(gha): cache nuget packages"),
            Some((ExplicitWorkKind::Ci, "cache nuget packages"))
        );
        assert_eq!(
            parse_explicit_work_prefix("Bug · Booking calendar freezes"),
            Some((ExplicitWorkKind::Bug, "Booking calendar freezes"))
        );
        assert_eq!(
            parse_explicit_work_prefix("Plain title without prefix"),
            None
        );

        assert_eq!(
            classify_explicit_work_kind("feat: export invoices", Some("ci/ignored")),
            (Some(ExplicitWorkKind::Feature), WorkKindSource::Title)
        );
        assert_eq!(
            classify_explicit_work_kind("Speed up build pipeline", Some("ci/cache-nuget")),
            (Some(ExplicitWorkKind::Ci), WorkKindSource::Branch)
        );
        assert_eq!(
            classify_explicit_work_kind("Speed up build pipeline", Some("main-ci/cache-nuget")),
            (Some(ExplicitWorkKind::Ci), WorkKindSource::Branch)
        );
        assert_eq!(
            classify_explicit_work_kind("Repair quote save", Some("main-fix/w1479-quote")),
            (Some(ExplicitWorkKind::Bug), WorkKindSource::Branch)
        );
        assert_eq!(
            classify_explicit_work_kind("Clean up docs", Some("chore/cleanup-hooks")),
            (Some(ExplicitWorkKind::Maintenance), WorkKindSource::Branch)
        );
        assert_eq!(
            classify_explicit_work_kind("Unprefixed title", Some("topic/misc")),
            (None, WorkKindSource::Fallback)
        );
        assert_eq!(ExplicitWorkKind::Ci.owner_label(), "CI");
        assert_eq!(ExplicitWorkKind::Bug.owner_label(), "Bug");
        assert_eq!(ExplicitWorkKind::Feature.owner_label(), "Feature");
        assert_eq!(ExplicitWorkKind::Maintenance.owner_label(), "Maintenance");
        assert_eq!(WorkKindSource::Title.label(), "Title");
        assert_eq!(WorkKindSource::Branch.label(), "Branch");
        assert_eq!(WorkKindSource::Fallback.label(), "Fallback");
    }

    #[test]
    fn briefing_slots_match_bangkok_schedule_in_order() {
        assert_eq!(BRIEFING_TZ_OFFSET_SECS, 7 * 3_600);
        let labels: Vec<&str> = BRIEFING_SLOTS.iter().map(|s| s.label).collect();
        assert_eq!(labels, ["06:00", "12:00", "21:00"]);
        assert_eq!(
            find_briefing_slot(" 12:00 ").map(BriefingSlotSpec::minutes_of_day),
            Some(12 * 60)
        );
        assert_eq!(find_briefing_slot("15:00"), None);
    }
}
