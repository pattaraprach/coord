//! Database-backed deterministic checks for dropped owner work and overdue pending launches.

use std::collections::BTreeSet;

use crate::constants::is_terminal_task_state;
use crate::coordinator_checks::{CoordinatorFinding, FindingSeverity};

/// Maximum seconds an open owner-asked task may go without a note, push, or update (24 hours).
pub const DROPPED_OWNER_WORK_STALE_SECS: i64 = 86_400;

/// Default maximum seconds a queued launch may wait before starting (30 minutes).
pub const DEFAULT_PENDING_LAUNCH_SLA_SECS: i64 = 1_800;

/// Maximum characters preserved from a task's last line in a dropped-work finding.
pub const MAX_LAST_LINE_CHARS: usize = 160;

/// Whether a live running worker or reviewer/verifier is currently active on a task.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WorkerPresence {
    /// At least one running worker, reviewer, or verifier matches the task.
    Live,
    /// No running worker matches the task.
    Absent,
}

/// Whether an open owner question (`oq`) exists for a task waiting on the owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OwnerQuestionPresence {
    /// An open owner question references this task, its PRs, or its wait key.
    Open,
    /// No open owner question matches this task.
    Missing,
}

/// Whether a `waiting` task's named `waits` target (`W<digits>` or `#<digits>`) is still open and fresh.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum WaitTargetStatus {
    /// Task is not in `waiting` state or names no `W<digits>` / `#<digits>` wait target.
    None,
    /// Named wait target is open and the task has recorded activity within 24 hours.
    OpenFresh,
    /// Named wait target is merged/closed or the waiting task has no fresh activity (>= 24 hours).
    ResolvedOrStale,
}

/// Lifecycle state of a structured pending launch record in `coord.sqlite`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LaunchQueueState {
    /// Launch is waiting for host capacity to start.
    Queued,
    /// Worker has started on a host.
    Started,
    /// Launch was explicitly cancelled.
    Cancelled,
}

impl LaunchQueueState {
    /// Parse a stored `SQLite` launch status string.
    pub fn parse_stored(raw: &str) -> Option<Self> {
        match raw {
            "queued" => Some(Self::Queued),
            "started" => Some(Self::Started),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }

    /// Canonical wire/storage representation.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Started => "started",
            Self::Cancelled => "cancelled",
        }
    }
}

/// One structured pending worker launch stored in `coord.sqlite`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingLaunchRecord {
    /// Planned worker label (for example `WDBG2`).
    pub worker_label: String,
    /// Linked tracker work identifier (for example `W1442`).
    pub task_id: String,
    /// Brief path associated with the launch.
    pub brief_path: String,
    /// Unix epoch seconds when the launch was queued.
    pub queued_at_secs: i64,
    /// Allowed wait in seconds before flagging `Owner work not picked` (default 1800s / 30 min).
    pub deadline_secs: i64,
    /// Unix epoch seconds when the worker was observed running, if started.
    pub started_at_secs: Option<i64>,
    /// Current lifecycle state.
    pub state: LaunchQueueState,
}

/// Structured database snapshot of one owner-linked open work item evaluated for abandonment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OwnerWorkWatchInput {
    /// Work identifier (for example `W1442`).
    pub task_id: String,
    /// Task title.
    pub title: String,
    /// Current task state (`building`, `review`, `waiting`, `waiting-owner`, `planned`, ...).
    pub state: String,
    /// Latest Unix epoch seconds across task touch, task notes, and linked PR pushes.
    pub last_activity_secs: Option<i64>,
    /// Most recent note or status line attached to this task.
    pub last_line: String,
    /// Whether a live running worker matches this task.
    pub worker: WorkerPresence,
    /// Whether an open `oq` owner question matches this task.
    pub owner_question: OwnerQuestionPresence,
    /// Whether a `waiting` task's named `waits` target is open and fresh.
    pub wait_target: WaitTargetStatus,
    /// Unix epoch seconds of an active queued launch for this task, if any.
    pub queued_launch_at_secs: Option<i64>,
}

/// Protected repository prefixes that legitimately require a GitHub owner approval gate
/// when no `.github/CODEOWNERS` checkout is available on disk.
///
/// Includes auth/permissions paths, CI/workflow rules, and RSH guard/architecture/tooling gates.
pub const CODE_OWNED_APPROVAL_PREFIXES: [&str; 15] = [
    "src/lib/auth/",
    "scripts/auth/",
    "tests/auth/",
    ".github/workflows/",
    "scripts/ci/",
    "scripts/guards/",
    "tests/architecture/",
    "tests/scripts/guards/",
    "tests/guardrails/",
    "tests/helpers/",
    "scripts/compiler-safety/",
    "tools/scope-detection/",
    ".github/",
    "backend/analyzers/",
    "backend/tools/",
];

/// Exact repository files that legitimately require a GitHub owner approval gate
/// when no `.github/CODEOWNERS` checkout is available on disk.
pub const CODE_OWNED_APPROVAL_FILES: [&str; 7] = [
    "docs/architecture/permission-matrix.md",
    ".github/CODEOWNERS",
    "backend/Directory.Build.props",
    "backend/Directory.Build.targets",
    "package.json",
    "bun.lock",
    "eslint-suppressions.json",
];

/// One parsed rule from a GitHub `.github/CODEOWNERS` file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeownersRule {
    /// Path pattern with any leading `/` stripped.
    pub pattern: String,
    /// Whether the rule lists at least one owner handle or email token (containing `@`).
    pub has_owners: bool,
}

/// Strip surrounding whitespace and any leading `./` or `/` prefixes from a repository path or pattern.
fn clean_repo_path(raw: &str) -> &str {
    let mut s = raw.trim();
    loop {
        if let Some(rest) = s.strip_prefix("./") {
            s = rest;
        } else if let Some(rest) = s.strip_prefix('/') {
            s = rest;
        } else {
            break;
        }
    }
    s
}

/// Parse a GitHub `.github/CODEOWNERS` file into ordered rules.
///
/// Skips blank lines and `#` comment lines, parses the first whitespace-delimited token as the
/// pattern (stripping any leading `/`), and records whether any remaining non-comment token
/// designates an owner (contains `@`).
pub fn parse_codeowners(content: &str) -> Vec<CodeownersRule> {
    let mut rules = Vec::new();
    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let mut tokens = line.split_whitespace();
        let Some(raw_pattern) = tokens.next() else {
            continue;
        };
        let pattern = clean_repo_path(raw_pattern);
        if pattern.is_empty() {
            continue;
        }
        let has_owners = tokens
            .take_while(|tok| !tok.starts_with('#'))
            .any(|tok| tok.contains('@'));
        rules.push(CodeownersRule {
            pattern: pattern.to_owned(),
            has_owners,
        });
    }
    rules
}

/// Return whether a repository `path` matches a GitHub CODEOWNERS `pattern`.
///
/// Handles leading `/` (anchored at repo root), trailing `/` (directory prefix), `/**/`
/// zero-or-more intermediate directory wildcards, single-segment `*` wildcards (matching any
/// characters except `/`), and exact file matches.
pub fn matches_codeowners_pattern(pattern: &str, path: &str) -> bool {
    let trimmed_pattern = pattern.trim();
    let anchored = trimmed_pattern.starts_with('/') || trimmed_pattern.starts_with("./");
    let clean_pattern = clean_repo_path(trimmed_pattern);
    let clean_path = clean_repo_path(path);
    if clean_pattern.is_empty() || clean_path.is_empty() {
        return false;
    }
    let is_dir = clean_pattern.ends_with('/');
    let body = clean_pattern.trim_end_matches('/');
    if body.is_empty() {
        return false;
    }
    let has_internal_slash = body.contains('/');
    let mut rule_segments: Vec<&str> = Vec::new();
    if !anchored && !has_internal_slash && body != "**" {
        rule_segments.push("**");
    }
    rule_segments.extend(body.split('/').filter(|seg| !seg.is_empty()));
    if is_dir {
        // Directory patterns match any file strictly beneath the directory.
        rule_segments.push("*");
        rule_segments.push("**");
    }
    let target_segments: Vec<&str> = clean_path
        .split('/')
        .filter(|seg| !seg.is_empty())
        .collect();
    if target_segments.is_empty() {
        return false;
    }
    match_segments(&rule_segments, &target_segments)
}

fn match_segments(pattern: &[&str], path: &[&str]) -> bool {
    let (mut rule_idx, mut target_idx) = (0_usize, 0_usize);
    let mut glob_rule_idx: Option<usize> = None;
    let mut glob_target_idx = 0_usize;
    while target_idx < path.len() {
        if rule_idx < pattern.len() && pattern[rule_idx] == "**" {
            glob_rule_idx = Some(rule_idx);
            glob_target_idx = target_idx;
            rule_idx += 1;
        } else if rule_idx < pattern.len()
            && match_wildcard_segment(pattern[rule_idx], path[target_idx])
        {
            rule_idx += 1;
            target_idx += 1;
        } else if let Some(saved_rule_idx) = glob_rule_idx {
            glob_target_idx += 1;
            target_idx = glob_target_idx;
            rule_idx = saved_rule_idx + 1;
        } else {
            return false;
        }
    }
    while rule_idx < pattern.len() && pattern[rule_idx] == "**" {
        rule_idx += 1;
    }
    rule_idx == pattern.len()
}

fn match_wildcard_segment(pattern: &str, segment: &str) -> bool {
    let rule_bytes = pattern.as_bytes();
    let text_bytes = segment.as_bytes();
    let (mut rule_idx, mut text_idx) = (0_usize, 0_usize);
    let mut star_rule_idx: Option<usize> = None;
    let mut star_text_idx = 0_usize;
    while text_idx < text_bytes.len() {
        if rule_idx < rule_bytes.len() && rule_bytes[rule_idx] == b'*' {
            star_rule_idx = Some(rule_idx);
            star_text_idx = text_idx;
            rule_idx += 1;
        } else if rule_idx < rule_bytes.len() && rule_bytes[rule_idx] == text_bytes[text_idx] {
            rule_idx += 1;
            text_idx += 1;
        } else if let Some(saved_rule_idx) = star_rule_idx {
            star_text_idx += 1;
            text_idx = star_text_idx;
            rule_idx = saved_rule_idx + 1;
        } else {
            return false;
        }
    }
    while rule_idx < rule_bytes.len() && rule_bytes[rule_idx] == b'*' {
        rule_idx += 1;
    }
    rule_idx == rule_bytes.len()
}

/// Return whether a changed repository path is a legitimate GitHub code-owner approval gate
/// allowed on the owner question page (auth, permissions, CODEOWNERS, or protected CI/workflow rules).
pub fn is_allowed_owner_approval_path(path: &str) -> bool {
    let clean = clean_repo_path(path);
    CODE_OWNED_APPROVAL_FILES.contains(&clean)
        || CODE_OWNED_APPROVAL_PREFIXES
            .iter()
            .any(|prefix| clean.starts_with(prefix))
}

/// Validate a PR approval ask against the PR's changed code-owned paths using the built-in
/// fallback allowlist.
///
/// Returns `Ok(())` when every listed code-owned path belongs to an allowed owner-approval gate
/// (auth/permissions, CODEOWNERS, guard/architecture tooling, or protected CI/workflow rules).
///
/// # Errors
/// Returns an error naming any disallowed paths when a PR approval ask names paths outside
/// allowed owner-approval gates.
pub fn validate_owner_approval_paths(
    pr_number: u64,
    code_owned_paths: &[String],
) -> Result<(), String> {
    let disallowed: Vec<&str> = code_owned_paths
        .iter()
        .map(String::as_str)
        .filter(|path| !is_allowed_owner_approval_path(path))
        .collect();
    if disallowed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "PR #{pr_number} approval ask changes files outside allowed owner-approval gates (auth, permissions, CODEOWNERS, or CI workflows): {}",
            disallowed.join(", ")
        ))
    }
}

/// Validate a PR approval ask against `.github/CODEOWNERS` content when available, falling back
/// to [`validate_owner_approval_paths`] when `codeowners_content` is `None`.
///
/// When `codeowners_content` is `Some`, GitHub CODEOWNERS last-matching-rule-wins semantics
/// apply: a path is allowed only when the last rule matching it lists at least one owner
/// (`rule.has_owners == true`). A standalone unowned rule or a later unowned override
/// (`rule.has_owners == false`) leaves the path unowned and rejects it.
///
/// # Errors
/// Returns an error naming any disallowed paths when a PR approval ask names paths without a
/// matching owner in `.github/CODEOWNERS` (or outside the built-in fallback allowlist when
/// `codeowners_content` is `None`).
pub fn validate_owner_approval_paths_with_codeowners(
    pr_number: u64,
    code_owned_paths: &[String],
    codeowners_content: Option<&str>,
) -> Result<(), String> {
    let Some(content) = codeowners_content else {
        return validate_owner_approval_paths(pr_number, code_owned_paths);
    };
    let rules = parse_codeowners(content);
    let disallowed: Vec<&str> = code_owned_paths
        .iter()
        .map(String::as_str)
        .filter(|path| !is_code_owned_by_rules(&rules, path))
        .collect();
    if disallowed.is_empty() {
        Ok(())
    } else {
        Err(format!(
            "PR #{pr_number} approval ask changes files outside .github/CODEOWNERS approval gates: {}",
            disallowed.join(", ")
        ))
    }
}

fn is_code_owned_by_rules(rules: &[CodeownersRule], path: &str) -> bool {
    rules
        .iter()
        .rev()
        .find(|rule| matches_codeowners_pattern(&rule.pattern, path))
        .is_some_and(|rule| rule.has_owners)
}

/// Check whether a task's `who` field names an active non-Paseo sandbox worker (for example Boat `bx_*`).
pub fn has_external_sandbox_worker(who: &str) -> bool {
    split_identifier_tokens(who)
        .any(|tok| tok.eq_ignore_ascii_case("boat") || (tok.starts_with("bx_") && tok.len() >= 6))
}

/// Match live fleet agents (running or idle non-closed sessions) against a task's `who` field and open PRs.
pub fn match_live_worker(
    who: &str,
    open_prs: &[u64],
    live_labels: &BTreeSet<String>,
    live_id_prefixes: &BTreeSet<String>,
) -> WorkerPresence {
    if !live_labels.is_empty() || !live_id_prefixes.is_empty() {
        for token in split_identifier_tokens(who) {
            if token.len() >= 4 && (live_labels.contains(token) || live_id_prefixes.contains(token))
            {
                return WorkerPresence::Live;
            }
        }
        for &pr in open_prs {
            let pr_str = pr.to_string();
            let matched_pr_agent = live_labels
                .iter()
                .any(|label| matches_pr_agent_label(label, &pr_str));
            if matched_pr_agent {
                return WorkerPresence::Live;
            }
        }
    }
    WorkerPresence::Absent
}

/// Match open `owner_questions` rows against a task's ID, wait text, title, and open PR numbers.
pub fn match_open_owner_question(
    task_id: &str,
    waits: &str,
    title: &str,
    open_prs: &[u64],
    open_oq_refs: &BTreeSet<String>,
    open_oq_task_ids: &BTreeSet<String>,
    open_oq_texts: &[String],
) -> OwnerQuestionPresence {
    if open_oq_task_ids.contains(task_id) {
        return OwnerQuestionPresence::Open;
    }
    for oq_ref in open_oq_refs {
        if oq_ref.len() >= 2 && (contains_token(waits, oq_ref) || contains_token(title, oq_ref)) {
            return OwnerQuestionPresence::Open;
        }
    }
    for text in open_oq_texts {
        if contains_token(text, task_id) {
            return OwnerQuestionPresence::Open;
        }
        for &pr in open_prs {
            let tag = format!("#{pr}");
            if contains_token(text, &tag) {
                return OwnerQuestionPresence::Open;
            }
        }
    }
    OwnerQuestionPresence::Missing
}

/// Evaluate whether a `waiting` task's named `waits` target (`W<digits>` or `#<digits>`) is still
/// open and fresh (last activity < 24 hours old).
pub fn evaluate_wait_target_status(
    state: &str,
    waits: &str,
    open_task_ids: &BTreeSet<String>,
    open_pr_numbers: &BTreeSet<u64>,
    open_pr_branches: &[String],
    last_activity_secs: Option<i64>,
    now_secs: i64,
) -> WaitTargetStatus {
    if !state.eq_ignore_ascii_case("waiting") || waits.trim().is_empty() {
        return WaitTargetStatus::None;
    }
    let (task_refs, pr_refs) = extract_wait_targets(waits);
    if task_refs.is_empty() && pr_refs.is_empty() {
        return WaitTargetStatus::None;
    }
    let has_open_task = task_refs.iter().any(|task_ref| {
        open_task_ids.contains(task_ref) || matches_open_pr_branch(task_ref, open_pr_branches)
    });
    let has_open_pr = pr_refs.iter().any(|pr| open_pr_numbers.contains(pr));
    let is_fresh = last_activity_secs
        .is_some_and(|ts| now_secs.saturating_sub(ts) < DROPPED_OWNER_WORK_STALE_SECS);
    if (has_open_task || has_open_pr) && is_fresh {
        WaitTargetStatus::OpenFresh
    } else {
        WaitTargetStatus::ResolvedOrStale
    }
}

/// Flag open owner-asked work items violating any of the dropped-work rules:
/// - (a) no live worker and no queued launch
/// - (b) `waiting-owner` state without an open owner question in `oq`
/// - (c) no note, push, or task activity for 24 hours
///
/// Tasks in `waiting` state whose named `waits` target is still open and fresh (< 24h) are not
/// flagged; `waiting` tasks whose named `waits` target is merged/closed or stale (>= 24h) are flagged.
pub fn check_dropped_owner_work(
    items: &[OwnerWorkWatchInput],
    now_secs: i64,
) -> Vec<CoordinatorFinding> {
    let mut seen = BTreeSet::new();
    let mut scored: Vec<(i64, CoordinatorFinding)> = Vec::new();
    for item in items {
        if is_terminal_task_state(&item.state) || !seen.insert(item.task_id.clone()) {
            continue;
        }
        if item.state.eq_ignore_ascii_case("waiting")
            && item.wait_target == WaitTargetStatus::OpenFresh
        {
            continue;
        }
        let mut triggers: Vec<String> = Vec::new();
        if item.worker == WorkerPresence::Absent && item.queued_launch_at_secs.is_none() {
            triggers.push("no live worker and no queued launch".to_owned());
        }
        if item.state.eq_ignore_ascii_case("waiting-owner")
            && item.owner_question == OwnerQuestionPresence::Missing
        {
            triggers.push("waiting-owner without open oq question".to_owned());
        }
        match item.last_activity_secs {
            Some(ts) => {
                let age = now_secs.saturating_sub(ts);
                if age >= DROPPED_OWNER_WORK_STALE_SECS {
                    triggers.push(format!("no note/push for {}h", age / 3_600));
                }
            }
            None => triggers.push("no recorded note/push timestamp".to_owned()),
        }
        if item.state.eq_ignore_ascii_case("waiting")
            && item.wait_target == WaitTargetStatus::ResolvedOrStale
            && triggers.is_empty()
        {
            triggers.push("waits target merged/closed or stale".to_owned());
        }
        if triggers.is_empty() {
            continue;
        }
        let last_date = item.last_activity_secs.map_or_else(
            || "unknown".to_owned(),
            |ts| crate::format_unix_iso_utc(ts).chars().take(10).collect(),
        );
        let title = compact_short_title(&item.title);
        let excerpt = compact_last_line(&item.last_line, &item.title);
        let sort_ts = item.last_activity_secs.unwrap_or(0);
        scored.push((
            sort_ts,
            CoordinatorFinding {
                id: format!("dropped-owner-work/{}", item.task_id),
                category: "dropped-owner-work".to_owned(),
                severity: FindingSeverity::High,
                reason: format!(
                    "Dropped owner work {} \"{}\" [last {}] ({}) — last line: {}",
                    item.task_id,
                    title,
                    last_date,
                    triggers.join("; "),
                    excerpt
                ),
                action: format!(
                    "Staff {} (coord-feedback queue-launch), open an oq item if genuinely waiting on owner, or update/close the task.",
                    item.task_id
                ),
            },
        ));
    }
    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.id.cmp(&b.1.id)));
    scored.into_iter().map(|(_, f)| f).collect()
}

fn compact_short_title(title: &str) -> String {
    let trimmed = title.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        return "untitled".to_owned();
    }
    let mut out: String = trimmed.chars().take(52).collect();
    if trimmed.chars().count() > 52 {
        out.push_str("...");
    }
    out
}

/// Flag structured pending launches that have not started within their deadline (default 30 min).
pub fn check_pending_launches(
    launches: &[PendingLaunchRecord],
    live_labels: &BTreeSet<String>,
    now_secs: i64,
) -> Vec<CoordinatorFinding> {
    let mut findings = Vec::new();
    for launch in launches {
        if launch.state != LaunchQueueState::Queued
            || launch.started_at_secs.is_some()
            || live_labels.contains(&launch.worker_label)
        {
            continue;
        }
        let deadline = if launch.deadline_secs > 0 {
            launch.deadline_secs
        } else {
            DEFAULT_PENDING_LAUNCH_SLA_SECS
        };
        let wait_secs = now_secs.saturating_sub(launch.queued_at_secs);
        if wait_secs < deadline {
            continue;
        }
        let brief_note = if launch.brief_path.trim().is_empty() {
            String::new()
        } else {
            format!(" ({})", launch.brief_path.trim())
        };
        findings.push(CoordinatorFinding {
            id: format!("owner-work-not-picked/{}/{}", launch.task_id, launch.worker_label),
            category: "owner-work-not-picked".to_owned(),
            severity: FindingSeverity::High,
            reason: format!(
                "Owner work not picked {}: queued launch {}{} has not started after {} min (limit {} min)",
                launch.task_id,
                launch.worker_label,
                brief_note,
                wait_secs / 60,
                deadline / 60
            ),
            action: format!(
                "Check coord-feedback admit and launch-worker --show, free a host slot, and start {} for {}.",
                launch.worker_label, launch.task_id
            ),
        });
    }
    findings
}

fn compact_last_line(last_line: &str, fallback_title: &str) -> String {
    let source = if last_line.trim().is_empty() {
        fallback_title.trim()
    } else {
        last_line.trim()
    };
    let single_line: String = source.split_whitespace().collect::<Vec<_>>().join(" ");
    if single_line.chars().count() <= MAX_LAST_LINE_CHARS {
        return single_line;
    }
    let truncated: String = single_line.chars().take(MAX_LAST_LINE_CHARS - 1).collect();
    format!("{truncated}…")
}

fn split_identifier_tokens(text: &str) -> impl Iterator<Item = &str> {
    text.split(|c: char| !c.is_ascii_alphanumeric() && c != '-' && c != '_' && c != '.')
        .filter(|tok| !tok.is_empty())
}

fn matches_pr_agent_label(label: &str, pr_digits: &str) -> bool {
    let bytes = label.as_bytes();
    let mut start = 0;
    while let Some(pos) = label[start..].find(pr_digits) {
        let abs = start + pos;
        let left_is_letter = abs > 0 && bytes[abs - 1].is_ascii_alphabetic();
        let right = abs + pr_digits.len();
        let right_not_digit = right == bytes.len() || !bytes[right].is_ascii_digit();
        if left_is_letter && right_not_digit {
            return true;
        }
        start = abs + pr_digits.len();
    }
    false
}

fn contains_token(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right = abs + needle.len();
        let right_ok = right == bytes.len() || !bytes[right].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

fn extract_wait_targets(waits: &str) -> (Vec<String>, Vec<u64>) {
    let mut task_refs = BTreeSet::new();
    let mut pr_refs = BTreeSet::new();
    let bytes = waits.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let left_ok = i == 0 || !bytes[i - 1].is_ascii_alphanumeric();
        if left_ok && matches!(bytes[i], b'W' | b'w') {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if end > start && right_ok {
                task_refs.insert(format!("W{}", &waits[start..end]));
            }
            i = end;
        } else if left_ok && bytes[i] == b'#' {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if end > start
                && right_ok
                && let Ok(num) = waits[start..end].parse::<u64>()
                && num > 0
            {
                pr_refs.insert(num);
            }
            i = end;
        } else {
            i += 1;
        }
    }
    (
        task_refs.into_iter().collect(),
        pr_refs.into_iter().collect(),
    )
}

fn matches_open_pr_branch(task_ref: &str, open_pr_branches: &[String]) -> bool {
    let needle = task_ref.to_ascii_lowercase();
    open_pr_branches.iter().any(|branch| {
        let lower = branch.to_ascii_lowercase();
        contains_work_id_token(&lower, &needle)
    })
}

fn contains_work_id_token(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(needle) {
        let abs = start + pos;
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right = abs + needle.len();
        let right_ok = right == bytes.len() || !bytes[right].is_ascii_digit();
        if left_ok && right_ok {
            return true;
        }
        start = abs + needle.len();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags_w1442_dropped_owner_work_and_clears_active_tasks() {
        let now = 1_797_484_200_i64;
        let items = vec![
            OwnerWorkWatchInput {
                task_id: "W1442".to_owned(),
                title: "ERP-168 debug access".to_owned(),
                state: "waiting-owner".to_owned(),
                last_activity_secs: Some(now - 3 * 86_400),
                last_line: "WRSH2 checking 46 compiler boundary rows. No migration or push."
                    .to_owned(),
                worker: WorkerPresence::Absent,
                owner_question: OwnerQuestionPresence::Missing,
                wait_target: WaitTargetStatus::None,
                queued_launch_at_secs: None,
            },
            OwnerWorkWatchInput {
                task_id: "W1533".to_owned(),
                title: "Airport rep menu bug".to_owned(),
                state: "building".to_owned(),
                last_activity_secs: Some(now - 600),
                last_line: "WREP1 tracing write path".to_owned(),
                worker: WorkerPresence::Live,
                owner_question: OwnerQuestionPresence::Missing,
                wait_target: WaitTargetStatus::None,
                queued_launch_at_secs: None,
            },
            OwnerWorkWatchInput {
                task_id: "W1500".to_owned(),
                title: "Already shipped".to_owned(),
                state: "live".to_owned(),
                last_activity_secs: Some(now - 10 * 86_400),
                last_line: "shipped".to_owned(),
                worker: WorkerPresence::Absent,
                owner_question: OwnerQuestionPresence::Missing,
                wait_target: WaitTargetStatus::None,
                queued_launch_at_secs: None,
            },
        ];

        let findings = check_dropped_owner_work(&items, now);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].id, "dropped-owner-work/W1442");
        assert!(findings[0].reason.contains("Dropped owner work W1442"));
        assert!(
            findings[0]
                .reason
                .contains("no live worker and no queued launch")
        );
        assert!(
            findings[0]
                .reason
                .contains("waiting-owner without open oq question")
        );
        assert!(findings[0].reason.contains("no note/push for 72h"));
        assert!(findings[0].reason.contains("46 compiler boundary rows"));
    }

    #[test]
    fn flags_wdbg2_not_picked_after_30_min_and_clears_when_live() {
        let queued_at = 1_797_483_939_i64;
        let launch = PendingLaunchRecord {
            worker_label: "WDBG2".to_owned(),
            task_id: "W1442".to_owned(),
            brief_path: "~/coord/briefs/main/wdbg2-debug-access-finish.md".to_owned(),
            queued_at_secs: queued_at,
            deadline_secs: DEFAULT_PENDING_LAUNCH_SLA_SECS,
            started_at_secs: None,
            state: LaunchQueueState::Queued,
        };
        let empty = BTreeSet::new();

        // At +29 min: not overdue yet.
        assert_eq!(
            check_pending_launches(std::slice::from_ref(&launch), &empty, queued_at + 1_740).len(),
            0
        );

        // At +30 min: fires Owner work not picked W1442.
        let overdue =
            check_pending_launches(std::slice::from_ref(&launch), &empty, queued_at + 1_800);
        assert_eq!(overdue.len(), 1);
        assert_eq!(overdue[0].id, "owner-work-not-picked/W1442/WDBG2");
        assert!(overdue[0].reason.contains("Owner work not picked W1442"));
        assert!(overdue[0].reason.contains("WDBG2"));

        // Once WDBG2 is running on a host: clears immediately.
        let running = BTreeSet::from(["WDBG2".to_owned()]);
        assert_eq!(
            check_pending_launches(&[launch], &running, queued_at + 2_400).len(),
            0
        );
    }

    #[test]
    fn matches_live_worker_by_label_id_or_pr_reviewer_and_matches_open_oq() {
        let labels = BTreeSet::from([
            "R3001".to_owned(),
            "WITRD1".to_owned(),
            "WBK2989".to_owned(),
        ]);
        let ids = BTreeSet::from(["612202b2".to_owned()]);
        assert_eq!(
            match_live_worker("WITRD1 612202b2", &[], &labels, &ids),
            WorkerPresence::Live
        );
        assert_eq!(
            match_live_worker("WHOST1", &[3001], &labels, &ids),
            WorkerPresence::Live
        );
        assert_eq!(
            match_live_worker("WREGUI1", &[2989], &labels, &ids),
            WorkerPresence::Live
        );
        assert_eq!(
            match_live_worker("WRSH2 backend", &[2999], &labels, &ids),
            WorkerPresence::Absent
        );

        let refs = BTreeSet::from(["T1708.1".to_owned()]);
        let oq_tasks = BTreeSet::from(["W112".to_owned()]);
        let texts = vec!["Rotate keys for #2950".to_owned()];
        assert_eq!(
            match_open_owner_question("W112", "", "keys", &[], &refs, &oq_tasks, &texts),
            OwnerQuestionPresence::Open
        );
        assert_eq!(
            match_open_owner_question("W999", "T1708.1", "keys", &[], &refs, &oq_tasks, &texts),
            OwnerQuestionPresence::Open
        );
        assert_eq!(
            match_open_owner_question("W52", "", "docs", &[2950], &refs, &oq_tasks, &texts),
            OwnerQuestionPresence::Open
        );
        assert_eq!(
            match_open_owner_question(
                "W1442",
                "Owner decision",
                "ERP-168",
                &[],
                &refs,
                &oq_tasks,
                &texts
            ),
            OwnerQuestionPresence::Missing
        );
    }

    #[test]
    fn scales_linearly_across_500_owner_work_items() {
        let now = 1_797_484_200_i64;
        let mut items = Vec::with_capacity(500);
        for i in 0..500_u32 {
            items.push(OwnerWorkWatchInput {
                task_id: format!("W{i}"),
                title: format!("Task {i}"),
                state: if i == 442 {
                    "waiting-owner"
                } else {
                    "building"
                }
                .to_owned(),
                last_activity_secs: Some(if i == 442 { now - 100_000 } else { now - 300 }),
                last_line: format!("line {i}"),
                worker: if i == 442 {
                    WorkerPresence::Absent
                } else {
                    WorkerPresence::Live
                },
                owner_question: OwnerQuestionPresence::Missing,
                wait_target: WaitTargetStatus::None,
                queued_launch_at_secs: None,
            });
        }
        let findings = check_dropped_owner_work(&items, now);
        assert_eq!(findings.len(), 1);
        assert_eq!(findings[0].id, "dropped-owner-work/W442");
    }

    #[test]
    fn allows_ci_workflow_and_auth_approval_gates_like_pr_3004() {
        assert!(
            validate_owner_approval_paths(
                3004,
                &[
                    ".github/workflows/backend-ci.yml".to_owned(),
                    "scripts/ci/backend-image-inputs.py".to_owned(),
                ]
            )
            .is_ok()
        );
        assert!(
            validate_owner_approval_paths(
                2999,
                &[
                    "src/lib/auth/session.ts".to_owned(),
                    "docs/architecture/permission-matrix.md".to_owned(),
                ]
            )
            .is_ok()
        );
        let err = validate_owner_approval_paths(3010, &["src/features/bookings/foo.ts".to_owned()])
            .expect_err("non-protected file should be refused");
        assert!(err.contains("src/features/bookings/foo.ts"));

        // Fallback allowlist also recognizes core RSH guard/architecture/CI/tooling gates.
        assert!(
            validate_owner_approval_paths(
                3020,
                &[
                    "scripts/guards/run-ci.ts".to_owned(),
                    "tests/architecture/ui-look-overrides.test.ts".to_owned(),
                    "tests/scripts/guards/form-field-messages.test.ts".to_owned(),
                    "tests/guardrails/no-raw-sql.test.ts".to_owned(),
                    "tests/helpers/db.ts".to_owned(),
                    "scripts/compiler-safety/check.ts".to_owned(),
                    "tools/scope-detection/index.ts".to_owned(),
                    ".github/pull_request_template.md".to_owned(),
                    "backend/analyzers/Rsh.Erp.SemanticAnalyzers/Foo.cs".to_owned(),
                    "backend/tools/lint.sh".to_owned(),
                    "package.json".to_owned(),
                    "bun.lock".to_owned(),
                    "eslint-suppressions.json".to_owned(),
                ]
            )
            .is_ok()
        );
        for unowned in [
            "app/admin/bookings/page.tsx",
            "backend/src/Modules/Bookings/Booking.cs",
            "README.md",
        ] {
            let err = validate_owner_approval_paths(3021, &[unowned.to_owned()])
                .expect_err("non-owned path must be rejected in fallback mode");
            assert!(err.contains(unowned), "missing {unowned} in {err}");
        }
    }

    #[test]
    fn parses_codeowners_rules_and_matches_patterns() {
        let content = "\
# Guard & CI gates
/scripts/guards/ @pat # inline comment
/scripts/guards/min-text-size-baseline.tsv
/tests/scripts/guards/ @org/reviewers
/tests/architecture/ owner@example.com
/backend/**/Directory.* @pat
/backend/analyzers/ @pat
/package.json @pat
/**/tsconfig*.json @pat
/**/bunfig*.toml @pat
*.props @pat
.env* @pat
";
        let rules = parse_codeowners(content);
        assert_eq!(rules.len(), 11);
        assert_eq!(
            rules[0],
            CodeownersRule {
                pattern: "scripts/guards/".to_owned(),
                has_owners: true,
            }
        );
        assert_eq!(
            rules[1],
            CodeownersRule {
                pattern: "scripts/guards/min-text-size-baseline.tsv".to_owned(),
                has_owners: false,
            }
        );
        assert_eq!(
            rules[7],
            CodeownersRule {
                pattern: "**/tsconfig*.json".to_owned(),
                has_owners: true,
            }
        );

        // Leading `/` anchors single-segment patterns to repo root; unanchored matches anywhere.
        assert!(matches_codeowners_pattern("/package.json", "package.json"));
        assert!(!matches_codeowners_pattern(
            "/package.json",
            "web/package.json"
        ));
        assert!(matches_codeowners_pattern(
            "*.props",
            "Directory.Build.props"
        ));
        assert!(matches_codeowners_pattern(
            "*.props",
            "backend/src/Foo/Directory.Build.props"
        ));
        assert!(matches_codeowners_pattern(".env*", ".env.local"));
        assert!(matches_codeowners_pattern(".env*", "apps/web/.env.prod"));
        assert!(matches_codeowners_pattern(
            "/**/bunfig*.toml",
            "bunfig.toml"
        ));
        assert!(matches_codeowners_pattern(
            "/**/bunfig*.toml",
            "a/b/bunfig.ci.toml"
        ));
        assert!(matches_codeowners_pattern("guards/", "guards/run-ci.ts"));
        assert!(matches_codeowners_pattern(
            "guards/",
            "scripts/guards/run-ci.ts"
        ));
        assert!(!matches_codeowners_pattern(
            "/guards/",
            "scripts/guards/run-ci.ts"
        ));
        assert!(!matches_codeowners_pattern(
            "scripts/guards/",
            "scripts/guards-extra/run-ci.ts"
        ));
        assert!(matches_codeowners_pattern(
            "scripts/guards/*",
            "scripts/guards/run-ci.ts"
        ));
        assert!(!matches_codeowners_pattern(
            "scripts/guards/*",
            "scripts/guards/sub/run-ci.ts"
        ));
        assert!(matches_codeowners_pattern(
            "backend/**/Directory.*",
            "backend/Directory.Build.props"
        ));
    }

    #[test]
    fn validates_owner_approval_paths_against_rsh_erp_codeowners() {
        let codeowners = "\
# RSH ERP CODEOWNERS gates
/scripts/guards/ @pat
/scripts/guards/min-text-size-baseline.tsv
/tests/scripts/guards/ @pat
/tests/architecture/ @pat
/backend/**/Directory.* @pat
/backend/analyzers/ @pat
/package.json @pat
/**/tsconfig*.json @pat
/**/bunfig*.toml @pat
";
        let allowed = [
            "scripts/guards/sql-default-ceilings.ts",
            "scripts/guards/run-ci.ts",
            "tests/scripts/guards/form-field-messages.test.ts",
            "tests/architecture/ui-look-overrides.test.ts",
            "backend/tests/Directory.Build.targets",
            "backend/src/Foo/Directory.Build.props",
            "backend/analyzers/Rsh.Erp.SemanticAnalyzers/Foo.cs",
            "package.json",
            "foo/bar/tsconfig.app.json",
        ];
        let allowed_vec: Vec<String> = allowed.iter().map(|p| (*p).to_owned()).collect();
        assert!(
            validate_owner_approval_paths_with_codeowners(3100, &allowed_vec, Some(codeowners))
                .is_ok(),
            "all legitimate RSH CODEOWNERS paths must pass"
        );

        // Unowned baseline exception overrides the earlier `/scripts/guards/ @pat` rule.
        let unowned_override_err = validate_owner_approval_paths_with_codeowners(
            3101,
            &["scripts/guards/min-text-size-baseline.tsv".to_owned()],
            Some(codeowners),
        )
        .expect_err("later unowned override must cancel earlier owned directory rule");
        assert!(
            unowned_override_err.contains("scripts/guards/min-text-size-baseline.tsv"),
            "unexpected error: {unowned_override_err}"
        );

        // Unowned app/domain files are still rejected.
        for rejected in [
            "app/admin/bookings/page.tsx",
            "backend/src/Modules/Bookings/Booking.cs",
            "README.md",
        ] {
            let err = validate_owner_approval_paths_with_codeowners(
                3102,
                &[rejected.to_owned()],
                Some(codeowners),
            )
            .expect_err("unowned path must be rejected");
            assert!(err.contains(rejected), "missing {rejected} in {err}");
        }

        // `None` falls back to built-in allowlist.
        assert!(
            validate_owner_approval_paths_with_codeowners(
                3103,
                &["scripts/guards/run-ci.ts".to_owned()],
                None,
            )
            .is_ok()
        );
        assert!(
            validate_owner_approval_paths_with_codeowners(
                3104,
                &["app/admin/bookings/page.tsx".to_owned()],
                None,
            )
            .is_err()
        );
    }

    #[test]
    fn codeowners_rejects_unowned_rules_and_honors_last_matching_rule_override() {
        // (a) A standalone unowned rule (`has_owners: false`) does NOT qualify as code-owned.
        let unowned_only = "/scripts/guards/min-text-size-baseline.tsv\n";
        let rules = parse_codeowners(unowned_only);
        assert_eq!(rules.len(), 1);
        assert!(!rules[0].has_owners);
        let standalone_err = validate_owner_approval_paths_with_codeowners(
            3110,
            &["scripts/guards/min-text-size-baseline.tsv".to_owned()],
            Some(unowned_only),
        )
        .expect_err("standalone unowned rule must not qualify as code-owned");
        assert!(standalone_err.contains("scripts/guards/min-text-size-baseline.tsv"));

        // (b) A later unowned override cancels an earlier owned rule; a still-later owned rule
        // restores ownership for a specific path (GitHub CODEOWNERS last-match-wins semantics).
        let layered = "\
/scripts/guards/ @pat
/scripts/guards/baselines/
/scripts/guards/baselines/protected.tsv @org/security
";
        assert!(
            validate_owner_approval_paths_with_codeowners(
                3111,
                &["scripts/guards/run-ci.ts".to_owned()],
                Some(layered),
            )
            .is_ok(),
            "directory owned by @pat passes"
        );
        let cancelled_err = validate_owner_approval_paths_with_codeowners(
            3112,
            &["scripts/guards/baselines/unowned.tsv".to_owned()],
            Some(layered),
        )
        .expect_err("later unowned subdir rule cancels earlier parent ownership");
        assert!(cancelled_err.contains("scripts/guards/baselines/unowned.tsv"));
        assert!(
            validate_owner_approval_paths_with_codeowners(
                3113,
                &["scripts/guards/baselines/protected.tsv".to_owned()],
                Some(layered),
            )
            .is_ok(),
            "later owned rule re-establishes ownership for protected.tsv"
        );
    }

    fn waiting_input(
        task_id: &str,
        waits: &str,
        last_activity_secs: Option<i64>,
        worker: WorkerPresence,
        wait_target: WaitTargetStatus,
    ) -> OwnerWorkWatchInput {
        OwnerWorkWatchInput {
            task_id: task_id.to_owned(),
            title: format!("Waiting task {task_id}"),
            state: "waiting".to_owned(),
            last_activity_secs,
            last_line: format!("waits: {waits}"),
            worker,
            owner_question: OwnerQuestionPresence::Missing,
            wait_target,
            queued_launch_at_secs: None,
        }
    }

    #[test]
    fn suppresses_waiting_tasks_while_named_waits_target_is_open_and_fresh() {
        let now = 1_797_484_200_i64;
        let fresh = Some(now - 3_600);
        let open_tasks = BTreeSet::from(["W1513".to_owned(), "W1419".to_owned()]);
        let open_prs = BTreeSet::from([3001_u64]);
        let open_branches = vec!["main-fix/w1479-pr3-quote-acceptance".to_owned()];
        let cases = [
            ("W1451", "W1479 chain (#3001)"),
            ("W1458", "host slot: main FIFO after W1513/W1514"),
            ("W1483", "W1479 PR-4"),
            ("W1522", "W1419"),
        ];

        let items: Vec<OwnerWorkWatchInput> = cases
            .iter()
            .map(|(task_id, waits)| {
                let wait_target = evaluate_wait_target_status(
                    "waiting",
                    waits,
                    &open_tasks,
                    &open_prs,
                    &open_branches,
                    fresh,
                    now,
                );
                assert_eq!(
                    wait_target,
                    WaitTargetStatus::OpenFresh,
                    "{task_id} ({waits}) should be OpenFresh"
                );
                waiting_input(task_id, waits, fresh, WorkerPresence::Absent, wait_target)
            })
            .collect();

        assert_eq!(check_dropped_owner_work(&items, now).len(), 0);
    }

    #[test]
    fn flags_waiting_tasks_when_waits_target_closed_merged_or_stale() {
        let now = 1_797_484_200_i64;
        let fresh = Some(now - 3_600);
        let stale = Some(now - DROPPED_OWNER_WORK_STALE_SECS);
        let empty_tasks = BTreeSet::new();
        let empty_prs = BTreeSet::new();
        let empty_branches: Vec<String> = Vec::new();
        let open_tasks = BTreeSet::from(["W1419".to_owned()]);

        let closed_target = evaluate_wait_target_status(
            "waiting",
            "W1479 chain (#3001)",
            &empty_tasks,
            &empty_prs,
            &empty_branches,
            fresh,
            now,
        );
        assert_eq!(closed_target, WaitTargetStatus::ResolvedOrStale);

        let stale_open_target = evaluate_wait_target_status(
            "waiting",
            "W1419",
            &open_tasks,
            &empty_prs,
            &empty_branches,
            stale,
            now,
        );
        assert_eq!(stale_open_target, WaitTargetStatus::ResolvedOrStale);

        assert_eq!(
            evaluate_wait_target_status(
                "building",
                "W1419",
                &open_tasks,
                &empty_prs,
                &empty_branches,
                fresh,
                now,
            ),
            WaitTargetStatus::None
        );
        assert_eq!(
            evaluate_wait_target_status(
                "waiting",
                "owner decision",
                &open_tasks,
                &empty_prs,
                &empty_branches,
                fresh,
                now,
            ),
            WaitTargetStatus::None
        );

        let items = vec![
            waiting_input(
                "W1451",
                "W1479 chain (#3001)",
                fresh,
                WorkerPresence::Absent,
                closed_target,
            ),
            waiting_input(
                "W1522",
                "W1419",
                stale,
                WorkerPresence::Absent,
                stale_open_target,
            ),
            waiting_input(
                "W1483",
                "W1479 PR-4",
                fresh,
                WorkerPresence::Live,
                WaitTargetStatus::ResolvedOrStale,
            ),
        ];

        let findings = check_dropped_owner_work(&items, now);
        assert_eq!(findings.len(), 3);
        let ids: BTreeSet<&str> = findings.iter().map(|f| f.id.as_str()).collect();
        assert_eq!(
            ids,
            BTreeSet::from([
                "dropped-owner-work/W1451",
                "dropped-owner-work/W1483",
                "dropped-owner-work/W1522",
            ])
        );
        let w1483 = findings
            .iter()
            .find(|f| f.id == "dropped-owner-work/W1483")
            .expect("W1483 finding present");
        assert!(w1483.reason.contains("waits target merged/closed or stale"));
    }
}
