//! Deterministic coordinator checks covering ledger verdicts, brief handoff paths,
//! release CI starvation, SQL budget counts, UI verification evidence, late owner
//! approvals, and coordinator/worker response SLAs.

use std::collections::{BTreeMap, BTreeSet};

use crate::freshness::parse_iso_utc_millis;

/// Maximum seconds allowed for a `*->main` ledger line before a `main->` reply is overdue (10 min).
pub const REPLY_SLA_SECS: i64 = 600;

/// Maximum seconds allowed after a worker `READY` before a reviewer/verifier launch is overdue (15 min).
pub const REVIEW_LAUNCH_SLA_SECS: i64 = 900;

/// Maximum seconds allowed after worker launch before its first tool call is overdue (2 min).
pub const FIRST_TOOL_CALL_SLA_SECS: i64 = 120;

/// Self-hosted runner labels that share capacity with release / full Main backend checks.
pub const SELF_HOSTED_CI_RUNNERS: [&str; 3] = ["ci-full", "ci-backend", "ci-light"];

/// Severity of a deterministic coordinator finding.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FindingSeverity {
    /// Immediate operational blocker or broken gate.
    High,
    /// Actionable SLA breach or missing verification evidence.
    Medium,
}

impl FindingSeverity {
    /// Wire representation for JSON output.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::High => "high",
            Self::Medium => "medium",
        }
    }
}

/// One deterministic coordinator check finding.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoordinatorFinding {
    /// Stable deduplication identifier (for example `verdict-format/R3003/1797478080`).
    pub id: String,
    /// Finding category (`verdict-format`, `ci-starvation`, `eta-queue-wait`, `sql-budget`,
    /// `ui-verify`, `late-approval`, `sla-reply`, `sla-review-launch`, `sla-first-tool`).
    pub category: String,
    /// Finding severity.
    pub severity: FindingSeverity,
    /// Concise single-line explanation of the violated rule.
    pub reason: String,
    /// Actionable guidance for the coordinator.
    pub action: String,
}

/// One parsed row from a coordinator ledger (`waiting.tsv`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LedgerRow {
    /// Raw ISO-8601 UTC timestamp string (column 0).
    pub timestamp: String,
    /// Parsed Unix epoch seconds for `timestamp`.
    pub at_secs: i64,
    /// Sender token before `->` in column 1.
    pub sender: String,
    /// Comma-separated recipient tokens after `->` in column 1.
    pub recipients: Vec<String>,
    /// Status token in column 2 (for example `READY`, `VERDICT`, `ACK`).
    pub status: String,
    /// Message text in column 3.
    pub text: String,
    /// Optional artifact path in column 4.
    pub artifact: Option<String>,
}

/// Execution state of a GitHub Actions CI run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum CiRunStatus {
    /// Waiting in runner queue.
    Queued,
    /// Actively executing on a runner.
    InProgress,
    /// Finished run.
    Completed,
}

/// One active or queued CI run inspected for release-check starvation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActiveCiRun {
    /// Workflow run identifier.
    pub run_id: String,
    /// Workflow or job label.
    pub name: String,
    /// Associated pull request number when this is a PR run.
    pub pr_number: Option<u64>,
    /// Runner labels targeted by the job (for example `ci-full`, `ci-backend`, `ci-light`).
    pub runner_labels: Vec<String>,
    /// Current run status.
    pub status: CiRunStatus,
}

/// One coordinator-posted ETA checked against empty-queue vs wall-clock runtime.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PostedEta {
    /// Stable identifier for the posted ETA message.
    pub id: String,
    /// ETA quoted by the coordinator in seconds.
    pub quoted_secs: u64,
    /// Measured empty-queue execution time of the reference run in seconds.
    pub empty_queue_secs: u64,
    /// Queue wait embedded inside the reference run's wall time in seconds.
    pub prior_queue_wait_secs: u64,
}

/// Context for one `READY` line whose PR may touch SQL statement-budget-covered paths.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadyPrContext {
    /// Pull request number.
    pub pr_number: u64,
    /// Optional tracker task identifier.
    pub task_id: Option<String>,
    /// Worker sender label (for example `WHOST1`).
    pub sender: String,
    /// Full `READY` ledger message text.
    pub ready_text: String,
    /// SQL statement-budget tests covering the PR's changed paths.
    pub covered_tests: Vec<String>,
}

/// Whether a PR touches user-facing UI surfaces requiring mockup + geometry verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PrSurface {
    /// Touches screens or shared UI components requiring mockup + geometry proof.
    Ui,
    /// Backend, docs, or non-UI code.
    NonUi,
}

/// One `/verify VERDICT PASS` record checked for mockup comparison and geometry audit evidence.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifyPassInput {
    /// Pull request number.
    pub pr_number: u64,
    /// Verifier label (for example `V2818`).
    pub sender: String,
    /// Surface classification of the PR.
    pub surface: PrSurface,
    /// Raw verification verdict message text.
    pub verdict_text: String,
}

/// One release task waiting on owner approval checked against candidate build time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReleaseApprovalWait {
    /// Tracker task identifier (for example `WREL5`).
    pub task_id: String,
    /// Release label (for example `0.26.0`).
    pub release_tag: String,
    /// Unix epoch seconds when the release candidate was built.
    pub candidate_built_at_secs: i64,
    /// Unix epoch seconds when Main first asked the owner for approval.
    pub approval_requested_at_secs: i64,
}

/// One recorded reviewer or verifier launch used for READY-to-review SLA verification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReviewLaunch {
    /// Pull request number reviewed or verified.
    pub pr_number: u64,
    /// Reviewer or verifier worker label.
    pub worker_label: String,
    /// Unix epoch seconds when the reviewer or verifier was launched.
    pub launched_at_secs: i64,
}

/// One launched worker observed for first-tool-call responsiveness.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerStartObservation {
    /// Worker identifier or title (for example `WSUP1`).
    pub worker_id: String,
    /// Host where the worker was launched.
    pub host: String,
    /// Unix epoch seconds when the worker was launched.
    pub launched_at_secs: i64,
    /// Unix epoch seconds of the worker's first observed tool call, if any.
    pub first_tool_call_at_secs: Option<i64>,
}

/// One `~/handoff/...` path missing on the host chosen for worker launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissingHandoffPath {
    /// Normalized `~/handoff/<subpath>` reference extracted from the brief.
    pub path: String,
    /// Other fleet hosts where the path was found, sorted alphabetically.
    pub found_on_hosts: Vec<String>,
}

/// Result of checking a brief's `~/handoff/...` references against the chosen host.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum BriefHandoffDecision {
    /// Every referenced `~/handoff/...` path exists on `picked_host`.
    Allow {
        /// Target host validated.
        picked_host: String,
        /// Sorted list of validated `~/handoff/...` paths.
        checked_paths: Vec<String>,
    },
    /// Launch must be refused because one or more referenced paths are missing or unsafe.
    Refuse {
        /// Target host that failed validation.
        picked_host: String,
        /// Referenced paths missing on `picked_host`, with alternate hosts that hold them.
        missing: Vec<MissingHandoffPath>,
        /// Unsafe path references (for example containing `..` traversal segments).
        invalid_paths: Vec<String>,
    },
}

/// Parse tab-separated `waiting.tsv` ledger content into typed [`LedgerRow`] entries.
pub fn parse_waiting_tsv(content: &str) -> Vec<LedgerRow> {
    let mut rows = Vec::new();
    for line in content.lines() {
        let fields: Vec<&str> = line.split('\t').collect();
        if fields.len() < 4 {
            continue;
        }
        let raw_ts = fields[0].trim();
        let Some(at_ms) = parse_ledger_timestamp_millis(raw_ts) else {
            continue;
        };
        let Some((sender, raw_recipients)) = fields[1].trim().split_once("->") else {
            continue;
        };
        let sender = sender.trim();
        if sender.is_empty() {
            continue;
        }
        let recipients: Vec<String> = raw_recipients
            .split(',')
            .map(str::trim)
            .filter(|part| !part.is_empty())
            .map(str::to_owned)
            .collect();
        if recipients.is_empty() {
            continue;
        }
        let artifact = fields
            .get(4)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty() && *value != "-")
            .map(str::to_owned);
        rows.push(LedgerRow {
            timestamp: raw_ts.to_owned(),
            at_secs: at_ms / 1_000,
            sender: sender.to_owned(),
            recipients,
            status: fields[2].trim().to_owned(),
            text: fields[3].trim().to_owned(),
            artifact,
        });
    }
    rows
}

/// Scoping policy for ledger-based checks (`verdict-format` and response SLAs).
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LedgerScope {
    /// Limit findings to active/open work: open PRs and unanswered lines since the last `main` `PASS`.
    Active {
        /// Optional explicit lower bound in Unix seconds (defaults to latest `main->* PASS` or `now - 24h`).
        since_secs: Option<i64>,
        /// Optional set of currently open PR numbers; closed/merged PRs are excluded when provided.
        open_prs: Option<BTreeSet<u64>>,
    },
    /// Inspect every row in the ledger without filtering by recency or open PR state.
    FullHistory,
}

/// Return the timestamp (Unix seconds) of the newest `main->* PASS` ledger row, if present.
pub fn last_main_pass_secs(rows: &[LedgerRow]) -> Option<i64> {
    rows.iter()
        .filter(|row| row.sender == "main" && row.status == "PASS")
        .map(|row| row.at_secs)
        .max()
}

/// Flag malformed reviewer/verifier ledger verdict lines that `review_verdict.py` would skip.
pub fn check_ledger_verdicts(rows: &[LedgerRow]) -> Vec<CoordinatorFinding> {
    check_ledger_verdicts_scoped(rows, &LedgerScope::FullHistory)
}

/// Flag malformed reviewer/verifier ledger verdict lines within `scope`.
///
/// In [`LedgerScope::Active`], historical rows before `since_secs` for non-open PRs are skipped,
/// malformed lines already superseded by a later valid verdict for the same PR are cleared,
/// and duplicate findings with the same `id` are deduplicated.
pub fn check_ledger_verdicts_scoped(
    rows: &[LedgerRow],
    scope: &LedgerScope,
) -> Vec<CoordinatorFinding> {
    let latest_valid_by_pr = collect_latest_valid_verdicts(rows);
    let cutoff = match scope {
        LedgerScope::Active { since_secs, .. } => since_secs.or_else(|| last_main_pass_secs(rows)),
        LedgerScope::FullHistory => None,
    };
    let open_prs = match scope {
        LedgerScope::Active { open_prs, .. } => open_prs.as_ref(),
        LedgerScope::FullHistory => None,
    };

    let mut seen_ids = BTreeSet::new();
    let mut findings = Vec::new();
    for row in rows {
        let Some(finding) = inspect_verdict_row(row) else {
            continue;
        };
        if matches!(scope, LedgerScope::Active { .. }) {
            if cutoff.is_some_and(|since| row.at_secs < since) {
                continue;
            }
            let pr_num = extract_pr_number(&row.text).or_else(|| extract_reviewer_pr(&row.sender));
            if let Some(pr) = pr_num {
                if latest_valid_by_pr
                    .get(&pr)
                    .is_some_and(|&valid_at| valid_at >= row.at_secs)
                {
                    continue;
                }
                if let Some(open) = open_prs
                    && !open.contains(&pr)
                {
                    continue;
                }
            }
        }
        if seen_ids.insert(finding.id.clone()) {
            findings.push(finding);
        }
    }
    findings
}

fn collect_latest_valid_verdicts(rows: &[LedgerRow]) -> BTreeMap<u64, i64> {
    let mut latest = BTreeMap::new();
    for row in rows {
        let status = row.status.as_str();
        if status != "VERDICT" && status != "REVIEW" {
            continue;
        }
        if is_non_verdict_note(&row.text) {
            continue;
        }
        let role = classify_sender(&row.sender);
        if status == "REVIEW" && role != SenderRole::Reviewer {
            continue;
        }
        let body = strip_leading_verdict_word(&row.text);
        let head = body.split_once(": ").map_or(body, |(prefix, _)| prefix);
        let Some(pr_num) = extract_pr_number(head).or_else(|| extract_reviewer_pr(&row.sender))
        else {
            continue;
        };
        let segment = select_pr_segment(head, pr_num);
        if has_verdict_word(segment, pr_num, role) && extract_verdict_sha(segment, pr_num).is_some()
        {
            latest
                .entry(pr_num)
                .and_modify(|prev: &mut i64| *prev = (*prev).max(row.at_secs))
                .or_insert(row.at_secs);
        }
    }
    latest
}

fn inspect_verdict_row(row: &LedgerRow) -> Option<CoordinatorFinding> {
    if row.sender == "main" {
        return None;
    }
    let status = row.status.as_str();
    let role = classify_sender(&row.sender);

    if is_malformed_verdict_column(status, role) {
        return Some(CoordinatorFinding {
            id: format!("verdict-format/{}/{}", row.sender, row.at_secs),
            category: "verdict-format".to_owned(),
            severity: FindingSeverity::High,
            reason: format!(
                "{} wrote invalid column 3 '{}' (review_verdict.py only accepts VERDICT or REVIEW)",
                row.sender, status
            ),
            action: "Rewrite column 3 as VERDICT and place 'APPROVE #<PR> <sha>' or 'CHANGES #<PR> <sha>' in column 4.".to_owned(),
        });
    }

    if (status != "VERDICT" && status != "REVIEW")
        || is_non_verdict_note(&row.text)
        || (status == "REVIEW" && role != SenderRole::Reviewer)
    {
        return None;
    }

    let body = strip_leading_verdict_word(&row.text);
    let head = body.split_once(": ").map_or(body, |(prefix, _)| prefix);
    let pr_number = extract_pr_number(head).or_else(|| extract_reviewer_pr(&row.sender));

    let Some(pr_num) = pr_number else {
        if role == SenderRole::Reviewer {
            return Some(CoordinatorFinding {
                id: format!("verdict-format/{}/{}", row.sender, row.at_secs),
                category: "verdict-format".to_owned(),
                severity: FindingSeverity::High,
                reason: format!("{} {status} line is missing #<PR> before ': '", row.sender),
                action: "Include #<PR>, APPROVE/CHANGES, and an 8-40 hex commit SHA before ': ' in column 4.".to_owned(),
            });
        }
        return None;
    };

    let segment = select_pr_segment(head, pr_num);
    let has_word = has_verdict_word(segment, pr_num, role);
    let has_sha = extract_verdict_sha(segment, pr_num).is_some();

    if has_word && has_sha {
        return None;
    }
    let expected_words = match role {
        SenderRole::Verifier => "PASS/FAIL/ISSUES word",
        SenderRole::Reviewer | SenderRole::Other => "APPROVE/CHANGES word",
    };
    let missing = match (has_word, has_sha) {
        (false, false) => format!("{expected_words} and commit SHA"),
        (false, true) => expected_words.to_owned(),
        (true, false) => "8-40 hex commit SHA".to_owned(),
        (true, true) => unreachable!(),
    };
    Some(CoordinatorFinding {
        id: format!("verdict-format/{}/{}", row.sender, row.at_secs),
        category: "verdict-format".to_owned(),
        severity: FindingSeverity::High,
        reason: format!(
            "{} {status} for #{pr_num} is missing {missing} (ignored by review_verdict.py)",
            row.sender
        ),
        action: format!(
            "Post a corrected VERDICT line: 'APPROVE #{pr_num} <sha>: ...' or 'CHANGES #{pr_num} <sha>: ...'."
        ),
    })
}

/// Extract normalized `~/handoff/<subpath>` references and any unsafe traversal paths from brief text.
pub fn extract_handoff_paths(brief_text: &str) -> (Vec<String>, Vec<String>) {
    let mut valid = BTreeSet::new();
    let mut invalid = BTreeSet::new();
    let prefix = "~/handoff/";
    let mut cursor = brief_text;

    while let Some(idx) = cursor.find(prefix) {
        let candidate = &cursor[idx..];
        let raw_end = candidate
            .find(|c: char| {
                c.is_whitespace()
                    || matches!(c, '`' | '"' | '\'' | '(' | ')' | '[' | ']' | '<' | '>')
            })
            .unwrap_or(candidate.len());
        let token = candidate[..raw_end]
            .trim_end_matches(['.', ',', ';', ':', '!', '?'])
            .trim_end_matches('/');

        if let Some(subpath) = token.strip_prefix(prefix)
            && !subpath.is_empty()
            && !is_placeholder_handoff(subpath)
        {
            if subpath
                .split('/')
                .any(|seg| seg.is_empty() || seg == "." || seg == "..")
            {
                invalid.insert(token.to_owned());
            } else {
                valid.insert(token.to_owned());
            }
        }

        let advance = idx + prefix.len();
        cursor = &cursor[advance..];
    }

    (valid.into_iter().collect(), invalid.into_iter().collect())
}

/// Validate that every `~/handoff/...` path named in a brief exists on `picked_host`.
pub fn check_brief_handoff_paths(
    brief_text: &str,
    picked_host: &str,
    host_files: &BTreeMap<String, BTreeSet<String>>,
) -> BriefHandoffDecision {
    let (paths, invalid_paths) = extract_handoff_paths(brief_text);
    let empty = BTreeSet::new();
    let target_files = host_files.get(picked_host).unwrap_or(&empty);

    let mut missing = Vec::new();
    for path in &paths {
        if has_handoff_entry(target_files, path) {
            continue;
        }
        let found_on_hosts: Vec<String> = host_files
            .iter()
            .filter(|(host, files)| host.as_str() != picked_host && has_handoff_entry(files, path))
            .map(|(host, _)| host.clone())
            .collect();
        missing.push(MissingHandoffPath {
            path: path.clone(),
            found_on_hosts,
        });
    }

    if missing.is_empty() && invalid_paths.is_empty() {
        BriefHandoffDecision::Allow {
            picked_host: picked_host.to_owned(),
            checked_paths: paths,
        }
    } else {
        BriefHandoffDecision::Refuse {
            picked_host: picked_host.to_owned(),
            missing,
            invalid_paths,
        }
    }
}

/// Flag PR CI jobs starving an active release check on self-hosted runners, and ETAs quoting queue wait.
pub fn check_release_ci_starvation(
    release_runs: &[ActiveCiRun],
    pr_runs: &[ActiveCiRun],
    posted_etas: &[PostedEta],
) -> Vec<CoordinatorFinding> {
    let mut findings = Vec::new();
    let active_releases: Vec<&ActiveCiRun> = release_runs
        .iter()
        .filter(|run| matches!(run.status, CiRunStatus::Queued | CiRunStatus::InProgress))
        .collect();

    if !active_releases.is_empty() {
        let release_names: Vec<&str> = active_releases.iter().map(|r| r.name.as_str()).collect();
        for pr_run in pr_runs {
            if !matches!(pr_run.status, CiRunStatus::Queued | CiRunStatus::InProgress) {
                continue;
            }
            let matching_runners: Vec<&str> = pr_run
                .runner_labels
                .iter()
                .map(String::as_str)
                .filter(|label| SELF_HOSTED_CI_RUNNERS.contains(label))
                .collect();
            if matching_runners.is_empty() {
                continue;
            }
            let pr_label = pr_run
                .pr_number
                .map_or_else(|| pr_run.run_id.clone(), |pr| format!("#{pr}"));
            findings.push(CoordinatorFinding {
                id: format!("ci-starvation/{}", pr_run.run_id),
                category: "ci-starvation".to_owned(),
                severity: FindingSeverity::High,
                reason: format!(
                    "PR CI run {} ({pr_label}) on {} is competing with active release check {}",
                    pr_run.run_id,
                    matching_runners.join(", "),
                    release_names.join(", ")
                ),
                action: "Defer or cancel non-release PR CI on self-hosted runners until the release check clears.".to_owned(),
            });
        }
    }

    for eta in posted_etas {
        if eta.prior_queue_wait_secs == 0 || eta.quoted_secs <= eta.empty_queue_secs {
            continue;
        }
        let half_queue = eta.prior_queue_wait_secs / 2;
        if eta.quoted_secs >= eta.empty_queue_secs.saturating_add(half_queue) {
            findings.push(CoordinatorFinding {
                id: format!("eta-queue-wait/{}", eta.id),
                category: "eta-queue-wait".to_owned(),
                severity: FindingSeverity::Medium,
                reason: format!(
                    "ETA {} quotes {} min (includes ~{} min prior queue wait; empty-queue runtime is {} min)",
                    eta.id,
                    eta.quoted_secs / 60,
                    eta.prior_queue_wait_secs / 60,
                    eta.empty_queue_secs / 60
                ),
                action: "Quote empty-queue execution time separately from current runner queue wait.".to_owned(),
            });
        }
    }

    findings
}

/// Flag `READY` lines for PRs touching SQL statement-budget-covered paths that omit count evidence.
pub fn check_ready_sql_budgets(ready_rows: &[ReadyPrContext]) -> Vec<CoordinatorFinding> {
    let mut findings = Vec::new();
    for row in ready_rows {
        if row.covered_tests.is_empty() {
            continue;
        }
        if has_sql_budget_numbers(&row.ready_text) {
            continue;
        }
        let task_suffix = row
            .task_id
            .as_deref()
            .map_or_else(String::new, |id| format!(" ({id})"));
        findings.push(CoordinatorFinding {
            id: format!("sql-budget/pr-{}", row.pr_number),
            category: "sql-budget".to_owned(),
            severity: FindingSeverity::High,
            reason: format!(
                "{} READY for #{}{} omits SQL statement-budget counts (existing / budget / after) for {}",
                row.sender,
                row.pr_number,
                task_suffix,
                row.covered_tests.join(", ")
            ),
            action: "Require existing / budget / after SQL statement counts per covered budget test before CI or review.".to_owned(),
        });
    }
    findings
}

/// Flag UI PR `/verify VERDICT PASS` entries missing mockup comparison or geometry audit results.
pub fn check_ui_verify_pass(verdicts: &[VerifyPassInput]) -> Vec<CoordinatorFinding> {
    let mut findings = Vec::new();
    for input in verdicts {
        if input.surface != PrSurface::Ui || !is_pass_verdict_text(&input.verdict_text) {
            continue;
        }
        let lower = input.verdict_text.to_ascii_lowercase();
        let has_mockup = has_mockup_evidence(&lower);
        let has_geometry = has_geometry_evidence(&lower);
        if has_mockup && has_geometry {
            continue;
        }
        let missing = match (has_mockup, has_geometry) {
            (false, false) => "mockup frame comparison and geometry audit result",
            (false, true) => "mockup frame comparison",
            (true, false) => "geometry audit result",
            (true, true) => unreachable!(),
        };
        findings.push(CoordinatorFinding {
            id: format!("ui-verify/pr-{}", input.pr_number),
            category: "ui-verify".to_owned(),
            severity: FindingSeverity::High,
            reason: format!(
                "{} VERDICT PASS for UI PR #{} is missing {missing}",
                input.sender, input.pr_number
            ),
            action: "Do not accept UI /verify PASS until both the compared mockup frames and geometry audit result are recorded.".to_owned(),
        });
    }
    findings
}

/// Flag release tasks waiting on owner approval that was requested after the candidate was built.
pub fn check_late_owner_approvals(approvals: &[ReleaseApprovalWait]) -> Vec<CoordinatorFinding> {
    let mut findings = Vec::new();
    for item in approvals {
        if item.approval_requested_at_secs <= item.candidate_built_at_secs {
            continue;
        }
        let lag_mins = item
            .approval_requested_at_secs
            .saturating_sub(item.candidate_built_at_secs)
            / 60;
        findings.push(CoordinatorFinding {
            id: format!("late-approval/{}", item.task_id),
            category: "late-approval".to_owned(),
            severity: FindingSeverity::Medium,
            reason: format!(
                "Release {} ({}) approval was requested {} min after candidate build",
                item.release_tag, item.task_id, lag_mins
            ),
            action: "Request release owner approvals before or at candidate build so overnight waits do not stall the release.".to_owned(),
        });
    }
    findings
}

/// Evaluate the three operational response SLAs in O(N log N) time using pre-indexed maps:
/// 1. `*->main` ledger line with no `main->` reply in 10 min.
/// 2. Worker `READY` with no reviewer/verifier launched in 15 min.
/// 3. Launched worker with no first tool call in 2 min.
pub fn check_sla_stalls(
    ledger: &[LedgerRow],
    review_launches: &[ReviewLaunch],
    workers: &[WorkerStartObservation],
    now_secs: i64,
) -> Vec<CoordinatorFinding> {
    check_sla_stalls_scoped(
        ledger,
        review_launches,
        workers,
        now_secs,
        &LedgerScope::FullHistory,
    )
}

/// Evaluate the three operational response SLAs within `scope`.
///
/// In [`LedgerScope::Active`]:
/// - `*->main` reply checks only inspect rows at or after `since_secs` (defaulting to the latest
///   `main->* PASS` row, or `now_secs - 24h` when no `PASS` exists).
/// - `READY` review-launch checks restrict to `open_prs` when supplied, only inspect rows within
///   the active window, and treat reviewer/verifier ledger activity (`R<pr>`, `V<pr>`,
///   `main->R<pr>`, `VERDICT`/`REVIEW`, or `LAUNCH` referencing `#<pr>`) as review activity.
pub fn check_sla_stalls_scoped(
    ledger: &[LedgerRow],
    review_launches: &[ReviewLaunch],
    workers: &[WorkerStartObservation],
    now_secs: i64,
    scope: &LedgerScope,
) -> Vec<CoordinatorFinding> {
    let mut findings = Vec::new();
    check_unreplied_main_lines(ledger, now_secs, scope, &mut findings);
    check_unreviewed_ready_lines(ledger, review_launches, now_secs, scope, &mut findings);
    check_silent_launched_workers(workers, now_secs, &mut findings);
    findings
}

fn check_unreplied_main_lines(
    ledger: &[LedgerRow],
    now_secs: i64,
    scope: &LedgerScope,
    findings: &mut Vec<CoordinatorFinding>,
) {
    let (reply_cutoff, open_prs) = match scope {
        LedgerScope::Active {
            since_secs,
            open_prs,
        } => (
            Some(
                since_secs
                    .or_else(|| last_main_pass_secs(ledger))
                    .unwrap_or_else(|| now_secs.saturating_sub(86_400)),
            ),
            open_prs.as_ref(),
        ),
        LedgerScope::FullHistory => (None, None),
    };

    let mut main_replies_by_target: BTreeMap<&str, Vec<i64>> = BTreeMap::new();
    for row in ledger {
        if row.sender == "main" {
            for target in &row.recipients {
                main_replies_by_target
                    .entry(target.as_str())
                    .or_default()
                    .push(row.at_secs);
            }
        }
    }
    for times in main_replies_by_target.values_mut() {
        times.sort_unstable();
    }

    let mut seen_ids = BTreeSet::new();
    for row in ledger {
        if reply_cutoff.is_some_and(|cutoff| row.at_secs < cutoff) {
            continue;
        }
        if row.sender == "main"
            || !row.recipients.iter().any(|r| r == "main")
            || is_synthetic_pr(&row.text)
            || !requires_main_reply(&row.status)
        {
            continue;
        }
        if let Some(open) = open_prs
            && let Some(pr_num) = extract_pr_number(&row.text)
                .or_else(|| extract_reviewer_pr(&row.sender))
                .or_else(|| extract_verifier_pr(&row.sender))
            && !open.contains(&pr_num)
        {
            continue;
        }
        let age = now_secs.saturating_sub(row.at_secs);
        if age < REPLY_SLA_SECS {
            continue;
        }
        let replied = main_replies_by_target
            .get(row.sender.as_str())
            .is_some_and(|times| {
                let idx = times.partition_point(|&ts| ts < row.at_secs);
                idx < times.len()
            });
        if !replied {
            let id = format!("sla-reply/{}/{}", row.sender, row.at_secs);
            if seen_ids.insert(id.clone()) {
                findings.push(CoordinatorFinding {
                    id,
                    category: "sla-reply".to_owned(),
                    severity: FindingSeverity::Medium,
                    reason: format!(
                        "{}->main {} at {} has no main->{} reply after {} min",
                        row.sender,
                        row.status,
                        row.timestamp,
                        row.sender,
                        age / 60
                    ),
                    action: format!(
                        "Reply to {} on the ledger (ACK/DECISION/route).",
                        row.sender
                    ),
                });
            }
        }
    }
}

fn check_unreviewed_ready_lines(
    ledger: &[LedgerRow],
    review_launches: &[ReviewLaunch],
    now_secs: i64,
    scope: &LedgerScope,
    findings: &mut Vec<CoordinatorFinding>,
) {
    let (ready_cutoff, open_prs) = match scope {
        LedgerScope::Active {
            since_secs,
            open_prs,
        } => {
            let cutoff = since_secs
                .or_else(|| {
                    if open_prs.is_some() {
                        Some(now_secs.saturating_sub(86_400))
                    } else {
                        last_main_pass_secs(ledger)
                    }
                })
                .unwrap_or_else(|| now_secs.saturating_sub(86_400));
            (Some(cutoff), open_prs.as_ref())
        }
        LedgerScope::FullHistory => (None, None),
    };

    let mut launches_by_pr: BTreeMap<u64, Vec<i64>> = BTreeMap::new();
    for launch in review_launches {
        launches_by_pr
            .entry(launch.pr_number)
            .or_default()
            .push(launch.launched_at_secs);
    }
    if matches!(scope, LedgerScope::Active { .. }) {
        collect_ledger_review_activity(ledger, &mut launches_by_pr);
    }
    for times in launches_by_pr.values_mut() {
        times.sort_unstable();
    }

    let mut latest_ready_by_pr: BTreeMap<u64, &LedgerRow> = BTreeMap::new();
    for row in ledger {
        if row.status != "READY" || row.sender == "main" || is_synthetic_pr(&row.text) {
            continue;
        }
        if let Some(pr_num) = extract_pr_number(&row.text) {
            latest_ready_by_pr
                .entry(pr_num)
                .and_modify(|existing| {
                    if row.at_secs >= existing.at_secs {
                        *existing = row;
                    }
                })
                .or_insert(row);
        }
    }

    for (pr_num, row) in latest_ready_by_pr {
        if let Some(open) = open_prs
            && !open.contains(&pr_num)
        {
            continue;
        }
        if ready_cutoff.is_some_and(|cutoff| row.at_secs < cutoff) {
            continue;
        }
        let age = now_secs.saturating_sub(row.at_secs);
        if age < REVIEW_LAUNCH_SLA_SECS {
            continue;
        }
        let launched = launches_by_pr.get(&pr_num).is_some_and(|times| {
            let idx = times.partition_point(|&ts| ts < row.at_secs);
            idx < times.len()
        });
        if !launched {
            findings.push(CoordinatorFinding {
                id: format!("sla-review-launch/pr-{pr_num}"),
                category: "sla-review-launch".to_owned(),
                severity: FindingSeverity::High,
                reason: format!(
                    "{} READY for #{pr_num} at {} has no reviewer/verifier launched after {} min",
                    row.sender,
                    row.timestamp,
                    age / 60
                ),
                action: format!(
                    "Launch reviewer/verifier for #{pr_num} or record an explicit capacity wait."
                ),
            });
        }
    }
}

fn collect_ledger_review_activity(ledger: &[LedgerRow], by_pr: &mut BTreeMap<u64, Vec<i64>>) {
    for row in ledger {
        if let Some(pr) =
            extract_reviewer_pr(&row.sender).or_else(|| extract_verifier_pr(&row.sender))
        {
            by_pr.entry(pr).or_default().push(row.at_secs);
        }
        if row.sender == "main" {
            for recip in &row.recipients {
                if let Some(pr) = extract_reviewer_pr(recip).or_else(|| extract_verifier_pr(recip))
                {
                    by_pr.entry(pr).or_default().push(row.at_secs);
                }
            }
            if matches!(row.status.as_str(), "LAUNCH" | "DELTA" | "ACK")
                && let Some(pr) = extract_pr_number(&row.text)
                && (row.status == "LAUNCH"
                    || row.status == "DELTA"
                    || mentions_review_queue(&row.text))
            {
                by_pr.entry(pr).or_default().push(row.at_secs);
            }
        } else if matches!(row.status.as_str(), "VERDICT" | "REVIEW")
            && let Some(pr) = extract_pr_number(&row.text)
        {
            by_pr.entry(pr).or_default().push(row.at_secs);
        }
    }
}

fn mentions_review_queue(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    lower.contains("queued for a host slot")
        || lower.contains("review queued")
        || lower.contains("waiting for host")
        || lower.contains("delta review")
}

fn parse_ledger_timestamp_millis(raw: &str) -> Option<i64> {
    if let Some(ms) = parse_iso_utc_millis(raw) {
        return Some(ms);
    }
    if raw.len() == 17 && raw.ends_with('Z') {
        let mut normalized = String::with_capacity(20);
        normalized.push_str(&raw[..16]);
        normalized.push_str(":00Z");
        return parse_iso_utc_millis(&normalized);
    }
    None
}

fn check_silent_launched_workers(
    workers: &[WorkerStartObservation],
    now_secs: i64,
    findings: &mut Vec<CoordinatorFinding>,
) {
    for worker in workers {
        if worker.first_tool_call_at_secs.is_some() {
            continue;
        }
        let age = now_secs.saturating_sub(worker.launched_at_secs);
        if age < FIRST_TOOL_CALL_SLA_SECS {
            continue;
        }
        findings.push(CoordinatorFinding {
            id: format!("sla-first-tool/{}", worker.worker_id),
            category: "sla-first-tool".to_owned(),
            severity: FindingSeverity::High,
            reason: format!(
                "Worker {} on {} has no tool call {}s after launch",
                worker.worker_id, worker.host, age
            ),
            action: format!(
                "Inspect {} on {} for a stuck startup, missing brief, or provider auth prompt.",
                worker.worker_id, worker.host
            ),
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SenderRole {
    Reviewer,
    Verifier,
    Other,
}

fn classify_sender(sender: &str) -> SenderRole {
    let bytes = sender.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'R' && bytes[1].is_ascii_digit() {
        return SenderRole::Reviewer;
    }
    if bytes.len() >= 2
        && bytes[0] == b'V'
        && (bytes[1].is_ascii_digit() || bytes[1].is_ascii_uppercase())
    {
        return SenderRole::Verifier;
    }
    SenderRole::Other
}

fn is_malformed_verdict_column(status: &str, role: SenderRole) -> bool {
    if status.starts_with("VERDICT ")
        || status.starts_with("REVIEW ")
        || matches!(status, "APPROVE" | "CHANGES")
    {
        return true;
    }
    matches!(role, SenderRole::Reviewer | SenderRole::Verifier)
        && matches!(status, "PASS" | "FAIL" | "ISSUES")
}

fn extract_reviewer_pr(sender: &str) -> Option<u64> {
    let rest = sender.strip_prefix('R')?;
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    rest[..digits_len].parse().ok()
}

fn extract_verifier_pr(sender: &str) -> Option<u64> {
    let rest = sender.strip_prefix('V')?;
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 {
        return None;
    }
    rest[..digits_len].parse().ok()
}

fn is_non_verdict_note(text: &str) -> bool {
    text.starts_with("TEAR ") || text.starts_with("CSCHECK ")
}

fn strip_leading_verdict_word(text: &str) -> &str {
    for prefix in ["VERDICT ", "REVIEW "] {
        if let Some(rest) = text.strip_prefix(prefix) {
            return rest.trim_start();
        }
    }
    text
}

fn extract_pr_number(text: &str) -> Option<u64> {
    let mut cursor = text;
    while let Some(idx) = cursor.find('#') {
        let after = &cursor[idx + 1..];
        let digits_len = after.bytes().take_while(u8::is_ascii_digit).count();
        if digits_len > 0 {
            let boundary_ok = after
                .as_bytes()
                .get(digits_len)
                .is_none_or(|b| !b.is_ascii_alphanumeric());
            if boundary_ok && let Ok(num) = after[..digits_len].parse::<u64>() {
                return Some(num);
            }
        }
        cursor = after;
    }
    None
}

fn select_pr_segment(head: &str, pr_num: u64) -> &str {
    let needle = format!("#{pr_num}");
    if head.contains(';') && head.contains(&needle) {
        for part in head.split(';') {
            if part.contains(&needle) {
                return part.trim();
            }
        }
    }
    head
}

fn has_verdict_word(segment: &str, pr_num: u64, role: SenderRole) -> bool {
    if contains_word(segment, "APPROVE") || contains_word(segment, "CHANGES") {
        return true;
    }
    if role == SenderRole::Verifier
        && (contains_word(segment, "PASS")
            || contains_word(segment, "FAIL")
            || contains_word(segment, "ISSUES"))
    {
        return true;
    }
    let short_approve = format!("#{pr_num} A");
    if let Some(idx) = segment.find(&short_approve) {
        let after_idx = idx + short_approve.len();
        return segment
            .as_bytes()
            .get(after_idx)
            .is_none_or(|b| !b.is_ascii_alphanumeric());
    }
    false
}

fn extract_verdict_sha(segment: &str, pr_num: u64) -> Option<&str> {
    let pr_tag = format!("#{pr_num}");
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    for (idx, token) in tokens.iter().enumerate() {
        let cleaned =
            token.trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != '@' && c != '#');
        if let Some(after_at) = cleaned.strip_prefix('@')
            && is_hex_sha(after_at)
        {
            return Some(after_at);
        }
        if matches!(cleaned, "at" | "APPROVE" | "CHANGES")
            && let Some(next) = tokens.get(idx + 1)
        {
            let next_clean = next.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            if is_hex_sha(next_clean) {
                return Some(next_clean);
            }
        }
        if cleaned == pr_tag
            && let Some(next) = tokens.get(idx + 1)
        {
            let next_clean = next.trim_matches(|c: char| !c.is_ascii_alphanumeric());
            if is_hex_sha(next_clean) {
                return Some(next_clean);
            }
            if next_clean == "A"
                && let Some(third) = tokens.get(idx + 2)
            {
                let third_clean = third.trim_matches(|c: char| !c.is_ascii_alphanumeric());
                if is_hex_sha(third_clean) {
                    return Some(third_clean);
                }
            }
        }
    }
    None
}

fn is_hex_sha(token: &str) -> bool {
    (8..=40).contains(&token.len())
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn contains_word(haystack: &str, word: &str) -> bool {
    let bytes = haystack.as_bytes();
    let mut start = 0;
    while let Some(pos) = haystack[start..].find(word) {
        let abs = start + pos;
        let left_ok = abs == 0 || !bytes[abs - 1].is_ascii_alphanumeric();
        let right = abs + word.len();
        let right_ok = right == bytes.len() || !bytes[right].is_ascii_alphanumeric();
        if left_ok && right_ok {
            return true;
        }
        start = abs + word.len();
    }
    false
}

fn is_placeholder_handoff(subpath: &str) -> bool {
    subpath.starts_with('<') && subpath.ends_with('>')
}

fn has_handoff_entry(files: &BTreeSet<String>, path: &str) -> bool {
    if files.contains(path) {
        return true;
    }
    let dir_prefix = format!("{path}/");
    files.iter().any(|entry| entry.starts_with(&dir_prefix))
}

fn has_sql_budget_numbers(text: &str) -> bool {
    if has_slash_triple_numbers(text) {
        return true;
    }
    let lower = text.to_ascii_lowercase();
    let has_arrow_delta = has_arrow_number_pair(&lower);
    let has_existing_after = (lower.contains("existing") || lower.contains("before"))
        && (lower.contains("after") || lower.contains("now"));
    let has_budget = lower.contains("budget")
        || lower.contains("gap to ")
        || lower.contains("limit ")
        || lower.contains("cap ");
    let has_digits = lower.bytes().any(|b| b.is_ascii_digit());
    has_digits && has_budget && (has_arrow_delta || has_existing_after)
}

fn has_slash_triple_numbers(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if !bytes[i].is_ascii_digit() {
            i += 1;
            continue;
        }
        let d1_end = scan_digits(bytes, i);
        let s1 = skip_spaces(bytes, d1_end);
        if s1 < bytes.len() && bytes[s1] == b'/' {
            let d2_start = skip_spaces(bytes, s1 + 1);
            let d2_end = scan_digits(bytes, d2_start);
            if d2_end > d2_start {
                let s2 = skip_spaces(bytes, d2_end);
                if s2 < bytes.len() && bytes[s2] == b'/' {
                    let d3_start = skip_spaces(bytes, s2 + 1);
                    let d3_end = scan_digits(bytes, d3_start);
                    if d3_end > d3_start {
                        return true;
                    }
                }
            }
        }
        i = d1_end;
    }
    false
}

fn has_arrow_number_pair(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i + 2 < bytes.len() {
        if bytes[i] == b'-' && bytes[i + 1] == b'>' {
            let has_left = i > 0 && bytes[i - 1].is_ascii_digit();
            let has_right = bytes[i + 2].is_ascii_digit();
            if has_left && has_right {
                return true;
            }
        }
        i += 1;
    }
    false
}

fn scan_digits(bytes: &[u8], start: usize) -> usize {
    let mut pos = start;
    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
        pos += 1;
    }
    pos
}

fn skip_spaces(bytes: &[u8], start: usize) -> usize {
    let mut pos = start;
    while pos < bytes.len() && bytes[pos] == b' ' {
        pos += 1;
    }
    pos
}

fn is_pass_verdict_text(text: &str) -> bool {
    contains_word(text, "PASS")
}

fn has_mockup_evidence(lower: &str) -> bool {
    let negated = lower.contains("without mockup")
        || lower.contains("without a mockup")
        || lower.contains("no mockup")
        || lower.contains("skipped mockup")
        || lower.contains("mockup skipped");
    if negated {
        return false;
    }
    lower.contains("mockup") || lower.contains("figma") || lower.contains("frame ")
}

fn has_geometry_evidence(lower: &str) -> bool {
    let negated = lower.contains("without geometry")
        || lower.contains("no geometry")
        || lower.contains("skipped geometry")
        || lower.contains("geometry skipped");
    if negated {
        return false;
    }
    let mentions_geometry = lower.contains("geometry")
        || lower.contains("ui-audit")
        || lower.contains("box-size")
        || lower.contains("layout audit");
    let mentions_result = lower.contains("pass")
        || lower.contains("0 flag")
        || lower.contains("0 finding")
        || lower.contains("clean")
        || lower.contains("ok");
    mentions_geometry && mentions_result
}

fn requires_main_reply(status: &str) -> bool {
    matches!(
        status,
        "READY"
            | "BLOCKED"
            | "QUESTION"
            | "VERDICT"
            | "REVIEW"
            | "FINDINGS"
            | "ESCALATION"
            | "APPROVAL"
            | "STALLED"
    )
}

fn is_synthetic_pr(text: &str) -> bool {
    text.contains("#999999")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catches_r3003_malformed_verdict_column_and_accepts_valid_verdicts() {
        let tsv = "\
2026-12-17T03:28:00Z\tR3003->main\tVERDICT APPROVE\t#3003 a1b2c3d4: release notes match prod\t-
2026-12-17T03:30:00Z\tR3003->main\tVERDICT\tAPPROVE #3003 a1b2c3d4: release notes match prod\t-
2026-12-17T03:31:00Z\tR3002->main\tVERDICT\t#3002 missing word and sha\t-
2026-12-17T03:32:00Z\tR3004->main\tVERDICT\t#3004 A 0123abcd: multi-pr short approve\t-
2026-12-17T03:33:00Z\tR3005->main\tVERDICT\tTEAR #3005 non-verdict note\t-
2026-12-17T03:35:28Z\tVPP3->pp,main\tVERDICT\tISSUES #2989 at 483ade4f94a9452953f4d64a9a66099c11db5449: timing gate fails\t-
2026-12-17T03:50:32Z\tpp->main\tPASS\tPPC4 03:50 pass summary\t-
2026-12-17T03:52:29Z\tmain->all\tPASS\tmain pass 03:53Z\t-
";
        let rows = parse_waiting_tsv(tsv);
        assert_eq!(rows.len(), 8);
        let findings = check_ledger_verdicts(&rows);
        assert_eq!(findings.len(), 2);
        assert!(findings[0].reason.contains("VERDICT APPROVE"));
        assert!(findings[1].reason.contains("#3002"));
        assert!(
            findings[1]
                .reason
                .contains("APPROVE/CHANGES word and commit SHA")
        );
    }

    #[test]
    fn refuses_brief_when_handoff_path_missing_on_picked_host_and_names_source_host() {
        let brief = "Read `~/handoff/wci9/plan.md` and ~/handoff/wci9/data.tsv before starting.";
        let mut inventory = BTreeMap::new();
        inventory.insert(
            "pat-dev".to_owned(),
            BTreeSet::from([
                "~/handoff/wci9/plan.md".to_owned(),
                "~/handoff/wci9/data.tsv".to_owned(),
            ]),
        );
        inventory.insert("pat-dev3".to_owned(), BTreeSet::new());

        let decision = check_brief_handoff_paths(brief, "pat-dev3", &inventory);
        assert_eq!(
            decision,
            BriefHandoffDecision::Refuse {
                picked_host: "pat-dev3".to_owned(),
                missing: vec![
                    MissingHandoffPath {
                        path: "~/handoff/wci9/data.tsv".to_owned(),
                        found_on_hosts: vec!["pat-dev".to_owned()],
                    },
                    MissingHandoffPath {
                        path: "~/handoff/wci9/plan.md".to_owned(),
                        found_on_hosts: vec!["pat-dev".to_owned()],
                    },
                ],
                invalid_paths: Vec::new(),
            }
        );

        let allowed = check_brief_handoff_paths(brief, "pat-dev", &inventory);
        assert!(matches!(allowed, BriefHandoffDecision::Allow { .. }));
    }

    #[test]
    fn flags_release_ci_starvation_and_queue_wait_eta() {
        let release = vec![ActiveCiRun {
            run_id: "rel-26".to_owned(),
            name: "Main backend full 0.26.0".to_owned(),
            pr_number: None,
            runner_labels: vec!["ci-full".to_owned()],
            status: CiRunStatus::InProgress,
        }];
        let pr_runs = vec![
            ActiveCiRun {
                run_id: "pr-run-1".to_owned(),
                name: "PR Backend".to_owned(),
                pr_number: Some(3001),
                runner_labels: vec!["ci-backend".to_owned()],
                status: CiRunStatus::Queued,
            },
            ActiveCiRun {
                run_id: "pr-run-2".to_owned(),
                name: "Ubuntu Hosted".to_owned(),
                pr_number: Some(3002),
                runner_labels: vec!["ubuntu-latest".to_owned()],
                status: CiRunStatus::InProgress,
            },
        ];
        let etas = vec![PostedEta {
            id: "eta-0947".to_owned(),
            quoted_secs: 160 * 60,
            empty_queue_secs: 50 * 60,
            prior_queue_wait_secs: 110 * 60,
        }];

        let findings = check_release_ci_starvation(&release, &pr_runs, &etas);
        assert_eq!(findings.len(), 2);
        assert_eq!(findings[0].id, "ci-starvation/pr-run-1");
        assert_eq!(findings[1].id, "eta-queue-wait/eta-0947");
    }

    #[test]
    fn checks_sql_budget_counts_ui_verify_and_late_approvals() {
        let sql_findings = check_ready_sql_budgets(&[
            ReadyPrContext {
                pr_number: 3001,
                task_id: Some("W1479".to_owned()),
                sender: "WHOST1".to_owned(),
                ready_text: "#3001 READY: a3 58->43, b1 85->70; Gap to 32".to_owned(),
                covered_tests: vec!["BookingEditStatementBudgetTests".to_owned()],
            },
            ReadyPrContext {
                pr_number: 3009,
                task_id: Some("W1500".to_owned()),
                sender: "WEDIT2".to_owned(),
                ready_text: "#3009 READY: tests pass locally".to_owned(),
                covered_tests: vec!["BookingEditStatementBudgetTests".to_owned()],
            },
        ]);
        assert_eq!(sql_findings.len(), 1);
        assert_eq!(sql_findings[0].id, "sql-budget/pr-3009");

        let ui_findings = check_ui_verify_pass(&[
            VerifyPassInput {
                pr_number: 2818,
                sender: "VITV5".to_owned(),
                surface: PrSurface::Ui,
                verdict_text: "VERDICT PASS: geometry audit 0 flags, passed without a mockup compare".to_owned(),
            },
            VerifyPassInput {
                pr_number: 2819,
                sender: "VITV6".to_owned(),
                surface: PrSurface::Ui,
                verdict_text: "VERDICT PASS: compared mockup frames DayHeader+DayCard; geometry audit 0 flags pass".to_owned(),
            },
        ]);
        assert_eq!(ui_findings.len(), 1);
        assert_eq!(ui_findings[0].id, "ui-verify/pr-2818");
        assert!(ui_findings[0].reason.contains("mockup frame comparison"));

        let late_findings = check_late_owner_approvals(&[ReleaseApprovalWait {
            task_id: "WREL5".to_owned(),
            release_tag: "0.26.0".to_owned(),
            candidate_built_at_secs: 1_000,
            approval_requested_at_secs: 4_600,
        }]);
        assert_eq!(late_findings.len(), 1);
        assert_eq!(late_findings[0].id, "late-approval/WREL5");
        assert!(
            late_findings[0]
                .reason
                .contains("60 min after candidate build")
        );
    }

    #[test]
    fn checks_all_three_slas_at_500_row_scale() {
        let base = 1_797_470_000_i64;
        let now = base + 2_000;
        let mut ledger = Vec::with_capacity(500);
        let mut launches = Vec::with_capacity(250);
        for i in 0_u64..249 {
            let at = base + i64::try_from(i).expect("small index");
            let sender = format!("W{i}");
            ledger.push(LedgerRow {
                timestamp: "2026-12-17T01:00:00Z".to_owned(),
                at_secs: at,
                sender: sender.clone(),
                recipients: vec!["main".to_owned()],
                status: "READY".to_owned(),
                text: format!("#{i} READY at 0123abcd"),
                artifact: None,
            });
            ledger.push(LedgerRow {
                timestamp: "2026-12-17T01:01:00Z".to_owned(),
                at_secs: at + 60,
                sender: "main".to_owned(),
                recipients: vec![sender],
                status: "ACK".to_owned(),
                text: "acked".to_owned(),
                artifact: None,
            });
            launches.push(ReviewLaunch {
                pr_number: i,
                worker_label: format!("R{i}"),
                launched_at_secs: at + 120,
            });
        }
        // One unreplied & unreviewed READY at base + 500
        ledger.push(LedgerRow {
            timestamp: "2026-12-17T01:08:20Z".to_owned(),
            at_secs: base + 500,
            sender: "WSTALL".to_owned(),
            recipients: vec!["main".to_owned()],
            status: "READY".to_owned(),
            text: "#4500 READY at 0123abcd".to_owned(),
            artifact: None,
        });

        let workers = vec![
            WorkerStartObservation {
                worker_id: "WOK".to_owned(),
                host: "pat-dev".to_owned(),
                launched_at_secs: now - 300,
                first_tool_call_at_secs: Some(now - 280),
            },
            WorkerStartObservation {
                worker_id: "WSTUCK".to_owned(),
                host: "pat-dev2".to_owned(),
                launched_at_secs: now - 150,
                first_tool_call_at_secs: None,
            },
        ];

        let findings = check_sla_stalls(&ledger, &launches, &workers, now);
        assert_eq!(findings.len(), 3);
        assert_eq!(findings[0].category, "sla-reply");
        assert_eq!(findings[1].category, "sla-review-launch");
        assert_eq!(findings[2].category, "sla-first-tool");
    }

    #[test]
    fn active_scope_filters_historical_verdicts_and_pre_pass_slas() {
        let tsv = "\
2026-11-15T10:00:00Z\tR2477->main\tVERDICT APPROVE\t#2477 old november verdict\t-
2026-12-17T03:28:00Z\tR3003->main\tVERDICT APPROVE\t#3003 a1b2c3d4: bad col 3\t-
2026-12-17T03:30:00Z\tR3003->main\tVERDICT\tAPPROVE #3003 a1b2c3d4: corrected\t-
2026-12-17T03:40:00Z\tWOLD->main\tQUESTION\told unanswered before pass\t-
2026-12-17T03:52:29Z\tmain->all\tPASS\tmain pass 03:53Z\t-
2026-12-17T03:55:00Z\tmain->WGEO1\tCHANGES\tcoordinator instruction not a reviewer verdict\t-
2026-12-17T03:56:00Z\tR3002c->main\tVERDICT\tAPPROVE #3002 153789fe: already merged pr\t-
2026-12-17T04:00:00Z\tR3001->main\tVERDICT APPROVE\t#3001 1eeb65ce: still malformed on open pr\t-
2026-12-17T04:05:00Z\tWOPEN->main\tREADY\t#3004 READY at 5b3c09ac\t-
2026-12-17T04:06:00Z\tWDONE->main\tREADY\t#3001 READY at 1eeb65ce\t-
2026-12-17T04:07:00Z\tmain->R3001,WDONE\tDELTA\t#3001 review active\t-
2026-12-17T04:10:00Z\tWNEW->main\tQUESTION\tunanswered after pass\t-
";
        let rows = parse_waiting_tsv(tsv);
        let now = parse_iso_utc_millis("2026-12-17T04:30:00Z").expect("ts") / 1_000;
        let scope = LedgerScope::Active {
            since_secs: None,
            open_prs: Some(BTreeSet::from([3001_u64, 3004_u64])),
        };

        let verdicts = check_ledger_verdicts_scoped(&rows, &scope);
        assert_eq!(verdicts.len(), 1);
        assert!(verdicts[0].reason.contains("R3001"));

        let slas = check_sla_stalls_scoped(&rows, &[], &[], now, &scope);
        let ids: Vec<&str> = slas.iter().map(|f| f.id.as_str()).collect();
        assert!(ids.iter().any(|id| id.starts_with("sla-reply/WNEW/")));
        assert!(ids.iter().any(|id| id.starts_with("sla-reply/WOPEN/")));
        assert!(!ids.iter().any(|id| id.contains("WOLD")));
        assert!(ids.contains(&"sla-review-launch/pr-3004"));
        assert!(!ids.contains(&"sla-review-launch/pr-3001"));
    }
}
