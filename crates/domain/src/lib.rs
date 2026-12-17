//! Pure rules shared by Coord intake operations.
mod check_key;
mod coverage;
mod freshness;
mod passages;
mod placement;
pub use check_key::{
    is_safe_notice_id, is_safe_notice_reason, is_urgent_check_id, normalize_message_action,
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
