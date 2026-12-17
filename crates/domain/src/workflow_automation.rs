//! Deterministic workflow automation rules directly targeting Main coordinator token drains:
//! - Routine vs decision-required ledger triage (never truncating decision lines)
//! - Per-host dev-stack FIFO queue with bug-first priority
//! - 6-gate exact-head merge enqueue evaluation
//! - Paseo `rsh-pr` playbook run/gate/provider-rule evaluation (`claude-m`/`codex-m` enforcement)
//! - Compact `<2 KB` exception-only pass briefing formatter.

use std::collections::{BTreeMap, BTreeSet};

use crate::coordinator_checks::{CoordinatorFinding, FindingSeverity, LedgerRow};

/// Providers allowed by owner rule for worker and reviewer seats (`claude-m` or `codex-m` only).
pub const ALLOWED_PLAYBOOK_PROVIDERS: [&str; 2] = ["claude-m", "codex-m"];

/// Target byte budget for the compact Main coordinator pass briefing.
pub const MAX_PASS_BRIEF_BYTES: usize = 2_048;

/// Classification of an incoming `*->main` ledger line for auto-ACK vs Main decision routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LedgerTriageClass {
    /// Routine progress/bookkeeping line that Coord can auto-ACK deterministically (0 Main tokens).
    RoutineAutoAck,
    /// Line requiring Main coordinator judgment; must be delivered with FULL untruncated text.
    DecisionRequired,
    /// Self-originated or informational line requiring neither auto-ACK nor Main action.
    Ignore,
}

/// Priority class for a per-host dev-stack slot request (bugs preempt normal feature work).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[non_exhaustive]
pub enum StackPriority {
    /// Production or owner bug fix (highest priority in FIFO).
    Bug,
    /// Ordinary feature / verification work.
    Normal,
}

impl StackPriority {
    /// Parse wire/storage representation.
    pub fn parse_wire(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "bug" => Some(Self::Bug),
            "normal" => Some(Self::Normal),
            _ => None,
        }
    }

    /// Canonical wire/storage string.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Bug => "bug",
            Self::Normal => "normal",
        }
    }
}

/// Lifecycle state of one dev-stack slot entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StackSlotState {
    /// Worker currently owns the host's app stack.
    Held,
    /// Worker is waiting in FIFO order for the host's app stack.
    Queued,
    /// Worker released the slot.
    Released,
}

/// One queued or held dev-stack slot entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StackSlotEntry {
    /// Host alias (for example `pat-dev`, `pat-dev2`, `pat-dev3`).
    pub host: String,
    /// Worker label (for example `WREP1`, `V2837b`).
    pub worker: String,
    /// Linked work ID (for example `W1533`).
    pub task_id: String,
    /// Bug-first vs normal priority.
    pub priority: StackPriority,
    /// Current state (`held`, `queued`, `released`).
    pub status: StackSlotState,
    /// Unix seconds when the worker requested the slot.
    pub requested_at: i64,
}

/// Exact-head evidence for the 6 deterministic merge-enqueue gates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EnqueueGateInput {
    /// Pull request number.
    pub pr_number: u64,
    /// Expected 40-char lowercase hex head SHA.
    pub head_sha: String,
    /// Whether a valid `VERDICT APPROVE` exists at `head_sha`.
    pub verdict_approved_at_head: GateCheck,
    /// Decisive `ci-required` conclusion from `select_latest_required_ci_run` (`"success"`, `"failure"`, `""`, ...).
    pub ci_conclusion: String,
    /// Number of unresolved review threads on the PR.
    pub unresolved_threads: u32,
    /// UI verification gate status (`Pass` or `NotRequired` vs `Missing`).
    pub ui_verify: GateCheck,
    /// Owner GitHub approval gate status (`Pass` or `NotRequired` vs `Missing`).
    pub owner_approval: GateCheck,
    /// Whether the PR is listed in `owner-hold.txt`.
    pub owner_hold: OwnerHoldState,
}

/// Binary pass/fail gate result without boolean parameters.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum GateCheck {
    /// Gate satisfied or not applicable to this PR.
    Satisfied,
    /// Gate is missing or failed.
    Failed,
}

/// Whether a PR is held by an explicit owner hold.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum OwnerHoldState {
    /// Clear to enqueue.
    Clear,
    /// Held until explicit owner release.
    Held,
}

/// Result of evaluating all 6 deterministic merge-enqueue gates.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum EnqueueDecision {
    /// Every gate is satisfied at `head_sha` — safe to auto-enqueue with zero Main turns.
    ReadyToEnqueue {
        /// Pull request number.
        pr_number: u64,
        /// Verified 40-char head SHA.
        head_sha: String,
    },
    /// One or more gates failed — Main is notified ONLY with the failed gates.
    Blocked {
        /// Pull request number.
        pr_number: u64,
        /// Exact list of failing gates.
        failed_gates: Vec<String>,
    },
}

/// Snapshot of one Paseo `rsh-pr` playbook run observed from `runs/*.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlaybookRunSnapshot {
    /// Playbook run identifier (for example `run_40cb1e`).
    pub run_id: String,
    /// Host executing the playbook run.
    pub host: String,
    /// Playbook name (for example `rsh-pr`).
    pub playbook: String,
    /// Worker lane label (for example `WMAIL3`).
    pub worker: String,
    /// Linked work ID if known.
    pub task_id: String,
    /// Pull request number if known.
    pub pr_number: Option<u64>,
    /// Run status (`running`, `waiting`, `completed`, `failed`, `canceled`).
    pub status: String,
    /// Current or failed step name (for example `review`, `self_check`, `owner`).
    pub current_step: String,
    /// Head SHA recorded for the current step.
    pub head_sha: String,
    /// Provider used by the active seat (must be `claude-m` or `codex-m` when non-empty).
    pub provider: String,
    /// Model used by the active seat.
    pub model: String,
    /// Question/prompt when a step is paused waiting on Main coordinator.
    pub waiting_question: String,
    /// Classified failure reason when a step failed.
    pub failure_class: String,
    /// Artifact or log path for evidence.
    pub evidence_path: String,
}

/// One compact row in the `<2 KB` Main coordinator exception-only pass briefing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PassBriefRow {
    /// Work identifier (`W####`).
    pub task_id: String,
    /// Optional PR number.
    pub pr_number: Option<u64>,
    /// First 8 hex chars of head SHA (or `"-"`).
    pub sha8: String,
    /// Gate stage (`implement`, `review`, `verify`, `CI`, `owner`, `train`).
    pub gate: String,
    /// Worker + host (`WDBG2 pat-dev`).
    pub who: String,
    /// Concise delta since last pass.
    pub delta: String,
    /// `yes: <1-line options>` or `no`.
    pub decision: String,
    /// Evidence path or `"-"` .
    pub evidence: String,
}

/// Classify a ledger row into routine auto-ACK vs decision-required (never truncating decision rows).
pub fn classify_ledger_row(row: &LedgerRow) -> LedgerTriageClass {
    if row.sender == "main" || !row.recipients.iter().any(|r| r == "main") {
        return LedgerTriageClass::Ignore;
    }
    let status = row.status.as_str();
    match status {
        "PR-OWNER" | "STACK-WANTED" | "STACK-FREE" | "STATUS" | "CHECK" | "SQL" | "RECEIPTS"
        | "GATE-OK" | "STARTED" | "PROGRESS" | "MERGED-MAIN" | "PASS" | "NOTE" => {
            LedgerTriageClass::RoutineAutoAck
        }
        "VERDICT" | "REVIEW" => {
            if row.text.contains("CHANGES")
                || row.text.contains("FAIL")
                || row.text.contains("ISSUES")
            {
                LedgerTriageClass::DecisionRequired
            } else {
                LedgerTriageClass::RoutineAutoAck
            }
        }
        _ => LedgerTriageClass::DecisionRequired,
    }
}

/// Pick the next worker to receive a host's dev-stack slot using bug-first FIFO order.
///
/// Number of concurrent local dev-stack slots supported per worker host.
pub fn host_stack_slot_capacity(host: &str) -> usize {
    match host.trim() {
        "pat-dev3" | "pat-dev3-ts" => 2,
        _ => 1,
    }
}

/// Pick the next worker to receive a host's dev-stack slot using bug-first FIFO order.
///
/// Matches both exact host entries (`pat-dev2`) and multi-host entries (`pat-dev2|pat-dev3`).
/// Returns `None` if the host is already at [`host_stack_slot_capacity`] or has no `Queued` waiters.
pub fn pick_next_stack_grant<'a>(
    host: &str,
    entries: &'a [StackSlotEntry],
) -> Option<&'a StackSlotEntry> {
    let held_count = entries
        .iter()
        .filter(|e| e.host == host && e.status == StackSlotState::Held)
        .count();
    if held_count >= host_stack_slot_capacity(host) {
        return None;
    }
    entries
        .iter()
        .filter(|e| host_matches_slot(&e.host, host) && e.status == StackSlotState::Queued)
        .min_by(|a, b| {
            a.priority
                .cmp(&b.priority)
                .then_with(|| a.requested_at.cmp(&b.requested_at))
                .then_with(|| a.worker.cmp(&b.worker))
        })
}

/// Check whether a slot's host specification (`pat-dev2` or `pat-dev2|pat-dev3`) covers `host`.
pub fn host_matches_slot(slot_host: &str, target_host: &str) -> bool {
    slot_host == target_host || slot_host.split('|').any(|part| part == target_host)
}

/// Replay `STACK-GRANT`, `STACK-TAKEN`, `STACK-FREE`, and `STACK-WANTED` ledger lines
/// to seed active `held` and `queued` dev-stack slots per host.
pub fn replay_stack_slots_from_ledger(rows: &[LedgerRow], now_secs: i64) -> Vec<StackSlotEntry> {
    let mut state: BTreeMap<(String, String), StackSlotEntry> = BTreeMap::new();
    for row in rows {
        if let Some(host) = extract_stack_host(&row.text) {
            apply_stack_ledger_row(&mut state, row, host, now_secs);
        }
    }
    state
        .into_values()
        .filter(|e| now_secs.saturating_sub(e.requested_at) <= 86_400)
        .collect()
}

fn apply_stack_ledger_row(
    state: &mut BTreeMap<(String, String), StackSlotEntry>,
    row: &LedgerRow,
    host: &str,
    now_secs: i64,
) {
    match row.status.as_str() {
        "STACK-GRANT" => {
            for worker in &row.recipients {
                if worker != "all" && worker != "main" {
                    upsert_stack_hold(state, host, worker, row);
                }
            }
        }
        "STACK-TAKEN" if row.sender != "main" => upsert_stack_hold(state, host, &row.sender, row),
        "STACK-FREE" => {
            state.remove(&(host.to_owned(), row.sender.clone()));
            if row.recipients.iter().any(|r| r == "pp") {
                let pp_key = (host.to_owned(), "pp".to_owned());
                if state
                    .get(&pp_key)
                    .is_some_and(|e| e.status == StackSlotState::Held)
                {
                    state.remove(&pp_key);
                }
            }
        }
        "STACK-WANTED"
            if row.sender != "main" && now_secs.saturating_sub(row.at_secs) <= 43_200 =>
        {
            let task_id = extract_work_or_pr_id(&row.text);
            let pri = infer_stack_priority(&row.text);
            // Deduplicate multi-host requests by the same worker for the same task into `hostA|hostB`.
            let existing_key = state.iter().find_map(|(k, e)| {
                if e.status == StackSlotState::Queued
                    && e.worker == row.sender
                    && (e.task_id == task_id || task_id.is_empty() || e.task_id.is_empty())
                {
                    Some(k.clone())
                } else {
                    None
                }
            });
            if let Some(prev_key) = existing_key
                && let Some(mut prev) = state.remove(&prev_key)
            {
                let mut hosts: BTreeSet<String> = prev.host.split('|').map(str::to_owned).collect();
                hosts.insert(host.to_owned());
                let merged_host = hosts.into_iter().collect::<Vec<_>>().join("|");
                prev.host.clone_from(&merged_host);
                if prev.task_id.is_empty() {
                    prev.task_id = task_id;
                }
                if pri < prev.priority {
                    prev.priority = pri;
                }
                state.insert((merged_host, prev.worker.clone()), prev);
            } else {
                let key = (host.to_owned(), row.sender.clone());
                state.insert(
                    key,
                    StackSlotEntry {
                        host: host.to_owned(),
                        worker: row.sender.clone(),
                        task_id,
                        priority: pri,
                        status: StackSlotState::Queued,
                        requested_at: row.at_secs,
                    },
                );
            }
        }
        _ => {}
    }
}

fn upsert_stack_hold(
    state: &mut BTreeMap<(String, String), StackSlotEntry>,
    host: &str,
    worker: &str,
    row: &LedgerRow,
) {
    let key = (host.to_owned(), worker.to_owned());
    let existing_pri = state
        .get(&key)
        .map_or(infer_stack_priority(&row.text), |e| e.priority);
    state.insert(
        key,
        StackSlotEntry {
            host: host.to_owned(),
            worker: worker.to_owned(),
            task_id: extract_work_or_pr_id(&row.text),
            priority: existing_pri,
            status: StackSlotState::Held,
            requested_at: row.at_secs,
        },
    );
    // Evict oldest un-freed holds beyond host_stack_slot_capacity(host).
    let cap = host_stack_slot_capacity(host);
    let mut held_keys: Vec<((String, String), i64)> = state
        .iter()
        .filter(|((h, _), e)| h == host && e.status == StackSlotState::Held)
        .map(|(k, e)| (k.clone(), e.requested_at))
        .collect();
    if held_keys.len() > cap {
        held_keys.sort_by_key(|(_, ts)| *ts);
        let to_evict = held_keys.len().saturating_sub(cap);
        for (evict_key, _) in held_keys.into_iter().take(to_evict) {
            state.remove(&evict_key);
        }
    }
}

fn extract_stack_host(text: &str) -> Option<&'static str> {
    if text.contains("pat-dev3") {
        Some("pat-dev3")
    } else if text.contains("pat-dev2") {
        Some("pat-dev2")
    } else if text.contains("pat-dev") {
        Some("pat-dev")
    } else {
        None
    }
}

fn infer_stack_priority(text: &str) -> StackPriority {
    let lower = text.to_ascii_lowercase();
    if lower.contains("bug-first")
        || lower.contains("prod incident")
        || lower.contains("hot fix")
        || lower.contains("(bug)")
    {
        StackPriority::Bug
    } else {
        StackPriority::Normal
    }
}

fn extract_work_or_pr_id(text: &str) -> String {
    let words: Vec<&str> = text
        .split(|c: char| !(c.is_ascii_alphanumeric() || c == '#'))
        .filter(|w| !w.is_empty())
        .collect();
    for (idx, &tok) in words.iter().enumerate() {
        let is_pr =
            tok.starts_with('#') && tok.len() >= 2 && tok[1..].bytes().all(|b| b.is_ascii_digit());
        let is_work =
            tok.starts_with('W') && tok.len() >= 2 && tok[1..].bytes().all(|b| b.is_ascii_digit());
        if !is_pr && !is_work {
            continue;
        }
        // Skip predecessor references such as "after pp #2989", "behind #2989", or "freed by W1526".
        let lookback_start = idx.saturating_sub(2);
        let is_predecessor_ref = words[lookback_start..idx].iter().any(|w| {
            matches!(
                w.to_ascii_lowercase().as_str(),
                "after" | "behind" | "freed" | "instead" | "replaces"
            )
        });
        if is_predecessor_ref {
            continue;
        }
        return tok.to_owned();
    }
    String::new()
}

/// Evaluate all 6 exact-head merge-enqueue gates deterministically.
pub fn evaluate_enqueue_gates(input: &EnqueueGateInput) -> EnqueueDecision {
    let mut failed = Vec::new();
    let valid_sha = input.head_sha.len() == 40
        && input
            .head_sha
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
    if !valid_sha {
        failed.push("invalid 40-char head SHA".to_owned());
    }
    if input.verdict_approved_at_head != GateCheck::Satisfied {
        failed.push("missing VERDICT APPROVE at exact head".to_owned());
    }
    if input.ci_conclusion != "success" {
        let shown = if input.ci_conclusion.is_empty() {
            "none"
        } else {
            input.ci_conclusion.as_str()
        };
        failed.push(format!("CI not green (ci-required={shown})"));
    }
    if input.unresolved_threads > 0 {
        failed.push(format!(
            "{} unresolved review thread(s)",
            input.unresolved_threads
        ));
    }
    if input.ui_verify != GateCheck::Satisfied {
        failed.push("missing ui-verify-ok (mockup + geometry)".to_owned());
    }
    if input.owner_approval != GateCheck::Satisfied {
        failed.push("missing owner GitHub approval for code-owned files".to_owned());
    }
    if input.owner_hold == OwnerHoldState::Held {
        failed.push("PR is in owner-hold.txt".to_owned());
    }

    if failed.is_empty() {
        EnqueueDecision::ReadyToEnqueue {
            pr_number: input.pr_number,
            head_sha: input.head_sha.clone(),
        }
    } else {
        EnqueueDecision::Blocked {
            pr_number: input.pr_number,
            failed_gates: failed,
        }
    }
}

/// Evaluate observed Paseo `rsh-pr` playbook runs for provider-rule violations, duplicate reviewers,
/// open gates waiting on Main, and failed steps.
pub fn check_playbook_runs(
    runs: &[PlaybookRunSnapshot],
    live_reviewer_prs: &BTreeSet<u64>,
) -> Vec<CoordinatorFinding> {
    let mut findings = Vec::new();
    for run in runs {
        let active = matches!(run.status.as_str(), "running" | "waiting");
        if active
            && !run.provider.is_empty()
            && !ALLOWED_PLAYBOOK_PROVIDERS.contains(&run.provider.as_str())
        {
            findings.push(CoordinatorFinding {
                id: format!("playbook-provider/{}/{}", run.run_id, run.current_step),
                category: "playbook-provider".to_owned(),
                severity: FindingSeverity::High,
                reason: format!(
                    "Playbook {} ({}) step {} on {} uses disallowed provider '{}' (owner rule: claude-m or codex-m only)",
                    run.run_id, run.worker, run.current_step, run.host, run.provider
                ),
                action: "Stop and restart the step on claude-m or codex-m.".to_owned(),
            });
        }
        if active
            && run.current_step == "review"
            && let Some(pr) = run.pr_number
            && live_reviewer_prs.contains(&pr)
        {
            findings.push(CoordinatorFinding {
                id: format!("playbook-dup-review/{}/pr-{pr}", run.run_id),
                category: "playbook-dup-review".to_owned(),
                severity: FindingSeverity::Medium,
                reason: format!(
                    "Playbook {} ({}) started review for #{pr} while Main already has a live reviewer running",
                    run.run_id, run.worker
                ),
                action: "Keep one reviewer per PR and cancel the duplicate review seat.".to_owned(),
            });
        }
        if run.status == "waiting" || !run.waiting_question.trim().is_empty() {
            findings.push(CoordinatorFinding {
                id: format!("playbook-gate/{}/{}", run.run_id, run.current_step),
                category: "playbook-gate".to_owned(),
                severity: FindingSeverity::High,
                reason: format!(
                    "Playbook {} ({}) waiting on Main at step {}: {}",
                    run.run_id,
                    run.worker,
                    run.current_step,
                    run.waiting_question.trim()
                ),
                action: "Resolve the open gate or instruct the playbook lane.".to_owned(),
            });
        }
        if run.status == "failed" {
            let class = if run.failure_class.trim().is_empty() {
                "unknown"
            } else {
                run.failure_class.trim()
            };
            findings.push(CoordinatorFinding {
                id: format!("playbook-failed/{}/{}", run.run_id, run.current_step),
                category: "playbook-failed".to_owned(),
                severity: FindingSeverity::High,
                reason: format!(
                    "Playbook {} ({}) failed at step {} ({class}) [{}]",
                    run.run_id, run.worker, run.current_step, run.evidence_path
                ),
                action: "Inspect the evidence path and decide retry vs fix.".to_owned(),
            });
        }
    }
    findings
}

/// Format a compact `<2 KB` Main coordinator pass briefing (one line per item, omitting noise).
pub fn format_compact_pass_brief(
    rows: &[PassBriefRow],
    verbatim_owner_asks: &[(String, String)],
    stack_queues: &BTreeMap<String, Vec<String>>,
    blocking_hosts: &[String],
) -> String {
    let mut lines = Vec::new();
    if !verbatim_owner_asks.is_empty() {
        lines.push("OWNER ASKS (verbatim):".to_owned());
        for (msg_id, text) in verbatim_owner_asks {
            lines.push(format!("- {msg_id}: {text}"));
        }
    }
    if !rows.is_empty() {
        lines.push("ITEMS (W | PR | sha8 | gate | who | delta | decision | evidence):".to_owned());
        for row in rows {
            let pr = row
                .pr_number
                .map_or_else(|| "-".to_owned(), |n| format!("#{n}"));
            lines.push(format!(
                "- {} | {} | {} | {} | {} | {} | {} | {}",
                row.task_id, pr, row.sha8, row.gate, row.who, row.delta, row.decision, row.evidence
            ));
        }
    }
    if !stack_queues.is_empty() {
        let summary: Vec<String> = stack_queues
            .iter()
            .map(|(host, q)| format!("{host}: {}", q.join(" -> ")))
            .collect();
        lines.push(format!("STACK SLOTS: {}", summary.join(" ; ")));
    }
    if !blocking_hosts.is_empty() {
        lines.push(format!("BLOCKING HOSTS: {}", blocking_hosts.join(" ; ")));
    }
    if lines.is_empty() {
        return "CLEAR: no decisions, gates, dropped work, or host blocks.".to_owned();
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(sender: &str, status: &str, text: &str) -> LedgerRow {
        LedgerRow {
            timestamp: "2026-12-17T06:00:00Z".to_owned(),
            at_secs: 1_797_487_200,
            sender: sender.to_owned(),
            recipients: vec!["main".to_owned()],
            status: status.to_owned(),
            text: text.to_owned(),
            artifact: None,
        }
    }

    #[test]
    fn classifies_routine_auto_ack_vs_decision_required_ledger_lines() {
        for status in [
            "PR-OWNER",
            "STACK-WANTED",
            "STACK-FREE",
            "STATUS",
            "CHECK",
            "SQL",
            "RECEIPTS",
            "GATE-OK",
            "STARTED",
        ] {
            assert_eq!(
                classify_ledger_row(&row("WREP1", status, "routine update")),
                LedgerTriageClass::RoutineAutoAck,
                "{status} should auto-ACK"
            );
        }
        assert_eq!(
            classify_ledger_row(&row("R3004b", "VERDICT", "APPROVE #3004 eba5dc61: ok")),
            LedgerTriageClass::RoutineAutoAck
        );
        for (status, text) in [
            ("ASK", "need owner ruling"),
            ("QUESTION", "choice A or B?"),
            ("BLOCKED", "missing migration"),
            ("VERDICT", "CHANGES #3004 eba5dc61: missing analyzer csproj"),
            ("FINDING", "two options to choose"),
        ] {
            assert_eq!(
                classify_ledger_row(&row("WCI9", status, text)),
                LedgerTriageClass::DecisionRequired,
                "{status} must surface to Main"
            );
        }
    }

    #[test]
    fn stack_slot_fifo_prioritizes_bugs_ahead_of_normal_waiters() {
        let entries = vec![
            StackSlotEntry {
                host: "pat-dev".to_owned(),
                worker: "V2837b".to_owned(),
                task_id: "W1293".to_owned(),
                priority: StackPriority::Normal,
                status: StackSlotState::Queued,
                requested_at: 100,
            },
            StackSlotEntry {
                host: "pat-dev".to_owned(),
                worker: "WREP1".to_owned(),
                task_id: "W1533".to_owned(),
                priority: StackPriority::Bug,
                status: StackSlotState::Queued,
                requested_at: 200,
            },
        ];
        let next = pick_next_stack_grant("pat-dev", &entries).expect("bug waiter wins");
        assert_eq!(next.worker, "WREP1");

        // When host already has a holder, no second grant is emitted.
        let mut with_holder = entries;
        with_holder.push(StackSlotEntry {
            host: "pat-dev".to_owned(),
            worker: "WSUP1".to_owned(),
            task_id: "W1530".to_owned(),
            priority: StackPriority::Bug,
            status: StackSlotState::Held,
            requested_at: 50,
        });
        assert!(pick_next_stack_grant("pat-dev", &with_holder).is_none());
    }

    #[test]
    fn evaluates_all_six_enqueue_gates_and_playbook_provider_rule() {
        let head = "eba5dc61e524370a71996bae287262bde8c1c235".to_owned();
        let ready = evaluate_enqueue_gates(&EnqueueGateInput {
            pr_number: 3004,
            head_sha: head.clone(),
            verdict_approved_at_head: GateCheck::Satisfied,
            ci_conclusion: "success".to_owned(),
            unresolved_threads: 0,
            ui_verify: GateCheck::Satisfied,
            owner_approval: GateCheck::Satisfied,
            owner_hold: OwnerHoldState::Clear,
        });
        assert_eq!(
            ready,
            EnqueueDecision::ReadyToEnqueue {
                pr_number: 3004,
                head_sha: head.clone()
            }
        );

        let blocked = evaluate_enqueue_gates(&EnqueueGateInput {
            pr_number: 3004,
            head_sha: head.clone(),
            verdict_approved_at_head: GateCheck::Satisfied,
            ci_conclusion: "failure".to_owned(),
            unresolved_threads: 2,
            ui_verify: GateCheck::Failed,
            owner_approval: GateCheck::Failed,
            owner_hold: OwnerHoldState::Held,
        });
        let EnqueueDecision::Blocked { failed_gates, .. } = blocked else {
            panic!("expected blocked decision");
        };
        assert_eq!(failed_gates.len(), 5);

        // Playbook check catches disallowed provider 'claude' (like #2926 R2926p2) & duplicate reviewer.
        let pb_findings = check_playbook_runs(
            &[PlaybookRunSnapshot {
                run_id: "run_40cb1e".to_owned(),
                host: "pat-dev-ts".to_owned(),
                playbook: "rsh-pr".to_owned(),
                worker: "WMAIL3".to_owned(),
                task_id: "W1425".to_owned(),
                pr_number: Some(2926),
                status: "running".to_owned(),
                current_step: "review".to_owned(),
                head_sha: head,
                provider: "claude".to_owned(),
                model: "claude-opus-5-5".to_owned(),
                waiting_question: String::new(),
                failure_class: String::new(),
                evidence_path: "/home/pat/coord-run/playbooks/run_40cb1e".to_owned(),
            }],
            &BTreeSet::from([2926_u64]),
        );
        assert_eq!(pb_findings.len(), 2);
        assert_eq!(pb_findings[0].category, "playbook-provider");
        assert_eq!(pb_findings[1].category, "playbook-dup-review");
    }
}
