//! Pure rules shared by Coord intake operations.
mod check_digest;
mod check_key;
mod check_policy;
mod coverage;
mod freshness;
mod passages;
mod placement;
pub use check_digest::{
    DiffScope, DigestDiff, DigestItem, FEEDBACK_COMMAND, FOLLOWUP_ESCALATION_MS, FollowUpRecord,
    FollowUpUpdate, MAX_NOTICE_SUMMARY_CHARS, NoticeOutcome, PrProgress, RecipientScope,
    ResultEvidenceEntry, ResultEvidencePacket, ResultPrInput, ResultRequestInput, ResultTaskInput,
    apply_followups, build_check_notice, build_result_evidence_packet, compare_key, diff_digest,
    format_check_notice, has_opportunity_change,
};
pub use check_key::{
    is_safe_notice_id, is_safe_notice_reason, is_urgent_check_id, normalize_message_action,
};
pub use check_policy::{
    ActivityMarker, AssignedAgent, CheckActor, CheckCondition, ClockPrInput, ClockTaskInput,
    ConditionPriority, DraftClock, MAX_THRESHOLD_MINUTES, OpenTaskSnapshot, PrReviewEvidence,
    ReviewClock, StateInterval, TaskClock, ThresholdError, Thresholds, evaluate_status_clocks,
    restore_missing_tasks, waiting_pr, waiting_pr_for_task,
};
pub use coverage::{Gap, gaps_for};
pub use freshness::{
    DEFAULT_CLOCK_SKEW_MS, DEFAULT_MAX_AGE_MS, FreshnessPolicy, FreshnessReport, FreshnessSource,
    FreshnessState, SyncRecord, SyncStatus, evaluate_mtime, evaluate_sync_state, is_stale,
    parse_iso_utc_millis,
};
pub use passages::{ByteRange, match_passages, unresolved_segments};
pub use placement::{
    ADMIT_ONLY_REASON, CapacityClause, CapacityWait, CapacityWaitState, HostObservation,
    HostStatus, PlacementCheck, TaskWaitInput, evaluate_capacity_waits, parse_capacity_clause,
    placement_checks,
};
