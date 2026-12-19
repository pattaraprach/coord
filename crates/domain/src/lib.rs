//! Pure rules shared by Coord intake operations.
mod answers;
mod check_digest;
mod check_key;
mod check_policy;
mod ci_health;
mod constants;
mod contracts;
mod coordinator_checks;
mod coverage;
mod freshness;
mod github_sync;
mod handoff;
mod launchd;
mod owner_work;
mod passages;
mod placement;
mod staff_status;
mod studies;
mod visual_validation;
mod workflow_automation;
pub use answers::{
    AnswerFlag, AnswerRuleError, AnswerStage, MAX_ANSWER_NOTE_CHARS, MAX_ANSWERS_PER_BATCH,
    MAX_REPORT_TEXT_CHARS, NO_ACK_THRESHOLD_MS, NO_PROGRESS_THRESHOLD_MS, ReceiptMode,
    TRANSIENT_STAGE_THRESHOLD_MS, TransitionAction, constant_time_eq, evaluate_answer_flag,
    is_valid_owner_key, is_valid_uuid, validate_stage_transition,
};
pub use check_digest::{
    DiffScope, DigestDiff, DigestItem, FEEDBACK_COMMAND, FOLLOWUP_ESCALATION_MS, FollowUpRecord,
    FollowUpUpdate, FollowupLinkRow, MAX_NOTICE_SUMMARY_CHARS, NoticeOutcome, PrProgress,
    RecipientScope, ResultEvidenceEntry, ResultEvidencePacket, ResultPrInput, ResultRequestInput,
    ResultTaskInput, apply_followups, build_check_notice, build_result_evidence_packet,
    compare_key, diff_digest, extract_work_ids_from_text, filter_cleared_message_checks,
    format_check_notice, has_opportunity_change, is_valid_work_id,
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
pub use ci_health::{
    AdmitBlockSignal, CiFlag, CiFleetAssessment, CiHistoryEntry, CiHostReading, CiHostSample,
    CiHostState, CiKillBaseline, CiSliceSample, CiSnapshot, CiSuiteSample, DEFER_HEAVY_ACTIVE_MIB,
    HEAVY_SUITE_MIB, HIGH_TOTAL_TEST_MIB, HostCiAssessment, HostEligibility, HostPlacementSnapshot,
    MIN_FREE_FLOOR_MIB, MonitorLiveness, OBSERVER_STALE_LIMIT_SECS, OOM_KILL_WINDOW_SECS,
    OVERLAP_SUITE_MIB, RECENT_INCIDENT_WINDOW_SECS, STALE_CI_LIMIT_SECS, SWAP_BUSY_THRESHOLD_PCT,
    UnifiedAdmissionReport, check_host_overcap, evaluate_ci_fleet, evaluate_unified_admission,
    format_utc_hhmm, summarize_ci_sample,
};
pub use constants::{
    BRIEFING_SLOTS, BRIEFING_TZ_OFFSET_SECS, BriefingSlotSpec, EXPLAINER_BLOCK_TYPES,
    EXPLAINER_MAX_BLOCKS, EXPLAINER_MAX_BYTES, EXPLAINER_MAX_DEPTH, EXPLAINER_MAX_NODES,
    EXPLAINER_MIN_BLOCKS, EXPLAINER_SCHEMA_VERSION, ExplicitWorkKind, FAILED_CI_CONCLUSIONS,
    MANUAL_CHOICE_KEY, MAX_UNSTRUCTURED_BODY_CHARS, STUDY_FINDING_EVIDENCE_MAX_CHARS,
    STUDY_FINDING_FIX_MAX_CHARS, STUDY_FINDING_TITLE_MAX_CHARS, STUDY_NARRATIVE_MAX_CHARS,
    STUDY_RECOMMENDATION_MAX_CHARS, STUDY_SUMMARY_MAX_CHARS, STUDY_TITLE_MAX_CHARS,
    STUDY_VISUAL_BLOCK_TYPES, STUDY_VISUAL_MAX_BLOCKS, STUDY_VISUAL_MAX_BYTES,
    STUDY_VISUAL_MAX_DEPTH, STUDY_VISUAL_MAX_NODES, STUDY_VISUAL_MIN_BLOCKS,
    STUDY_VISUAL_SCHEMA_VERSION, TERMINAL_TASK_STATES, WorkKind, WorkKindSource,
    classify_explicit_work_kind, classify_work_kind, find_briefing_slot, is_ci_failed,
    is_terminal_task_state, normalize_task_state, parse_explicit_work_prefix,
};
pub use contracts::{GENERATED_TS_HEADER, render_domain_constants_ts};
pub use coordinator_checks::{
    ActiveCiRun, BriefHandoffDecision, CiRunStatus, CoordinatorFinding, FIRST_TOOL_CALL_SLA_SECS,
    FindingSeverity, LedgerRow, LedgerScope, MissingHandoffPath, PostedEta, PrSurface,
    REPLY_SLA_SECS, REVIEW_LAUNCH_SLA_SECS, ReadyPrContext, ReleaseApprovalWait, ReviewLaunch,
    SELF_HOSTED_CI_RUNNERS, VerifyPassInput, WorkerStartObservation, check_brief_handoff_paths,
    check_late_owner_approvals, check_ledger_verdicts, check_ledger_verdicts_scoped,
    check_ready_sql_budgets, check_release_ci_starvation, check_sla_stalls,
    check_sla_stalls_scoped, check_ui_verify_pass, extract_handoff_paths, last_main_pass_secs,
    parse_waiting_tsv,
};
pub use coverage::{Gap, gaps_for};
pub use freshness::{
    DEFAULT_CLOCK_SKEW_MS, DEFAULT_MAX_AGE_MS, FreshnessPolicy, FreshnessReport, FreshnessSource,
    FreshnessState, SyncRecord, SyncStatus, evaluate_mtime, evaluate_sync_state, is_stale,
    parse_iso_utc_millis,
};
pub use github_sync::{
    DEFAULT_OPEN_PR_LIMIT, DraftStatus, FetchedClosedPr, FetchedOpenPr,
    REQUIRED_CI_COMPLETED_CONCLUSIONS, REQUIRED_CI_PENDING_STATUSES, ReconciledSyncBatch,
    RequiredCiRun, StoredPrSnapshot, StoredTaskSnapshot, SyncReconcileError, format_unix_iso_utc,
    lane_of_branch, missing_open_prs, reconcile_workboard_sync, select_latest_required_ci_run,
    select_rollup_required_check, validate_github_repo,
};
pub use handoff::{
    ATTEMPT_WINDOW_SECS, BOOT_PACKET_MAX_CHARS, CHECKPOINT_FOCUS_MAX_CHARS,
    CHECKPOINT_NEXT_MAX_CHARS, CHECKPOINT_ORDERS_MAX_CHARS, CHECKPOINT_WATCHING_MAX_CHARS,
    DEFAULT_ACCEPT_TIMEOUT_SECS, DEFAULT_DRAIN_TIMEOUT_SECS, DEFAULT_HYGIENE_INTERVAL_SECS,
    DEFAULT_LEASE_SECS, DEFAULT_PROFILE_COOLDOWN_SECS, HandoffPhase, HandoffTrigger,
    HandoffValidationError, MAX_HANDOFF_ATTEMPTS_WINDOW, MAX_HYGIENE_INTERVAL_SECS,
    MIN_HYGIENE_ACTIVE_AGE_SECS, MIN_HYGIENE_INTERVAL_SECS, PROFILE_ID_MAX_CHARS,
    PROFILE_LABEL_MAX_CHARS, PROFILE_LAST_ERROR_MAX_CHARS, ProfileStatus, SessionHealth,
    ValidatedCheckpointPatch, is_quota_limit_error, sanitize_inline_text, truncate_to_chars,
    validate_checkpoint_patch, validate_checkpoint_slot, validate_hygiene_interval,
    validate_profile_id, validate_profile_label, validate_profile_priority,
    validate_profile_provider,
};
pub use launchd::{
    DEFAULT_LAUNCHD_LABEL, LaunchAgentSpec, LaunchdError, MAX_WATCH_INTERVAL_SECS,
    MIN_WATCH_INTERVAL_SECS, render_launchd_plist, validate_launchd_spec,
};
pub use owner_work::{
    CODE_OWNED_APPROVAL_FILES, CODE_OWNED_APPROVAL_PREFIXES, CodeownersRule,
    DEFAULT_PENDING_LAUNCH_SLA_SECS, DROPPED_OWNER_WORK_STALE_SECS, LaunchQueueState,
    MAX_LAST_LINE_CHARS, OwnerQuestionPresence, OwnerWorkWatchInput, PendingLaunchRecord,
    WaitTargetStatus, WorkerPresence, check_dropped_owner_work, check_pending_launches,
    evaluate_wait_target_status, has_external_sandbox_worker, is_allowed_owner_approval_path,
    match_live_worker, match_open_owner_question, matches_codeowners_pattern, parse_codeowners,
    validate_owner_approval_paths, validate_owner_approval_paths_with_codeowners,
};
pub use passages::{ByteRange, match_passages, unresolved_segments};
pub use placement::{
    ADMIT_ONLY_REASON, CapacityClause, CapacityWait, CapacityWaitState, HostObservation,
    HostStatus, PlacementCheck, TaskWaitInput, evaluate_capacity_waits, parse_capacity_clause,
    placement_checks,
};
pub use staff_status::{
    AlmostReadyKind, BugHint, LIVE_TODAY_WINDOW_SECS, LiveStatus, LiveWorkerPhase, MAX_STAFF_ITEMS,
    MAX_STAFF_TITLE_CHARS, MAX_STAFF_UPDATE_CHARS, MAX_STAFF_WORKERS, PrChecksState, PrPresence,
    RECENT_LIVE_WINDOW_SECS, RawStaffTaskInput, RawStaffWorkerInput, StaffArea,
    StaffCoordinatorStatus, StaffItem, StaffStage, StaffStatusSnapshot, StaffSummary,
    StaffTimeline, StaffWorkKind, StaffWorkerBadge, WorkerAssignment, build_staff_status,
    infer_staff_area, parse_touched_secs, sanitize_staff_cached_title, sanitize_staff_update,
    simplify_staff_title,
};
pub use studies::{
    StudyDomain, StudyFindingSeverity, StudyFindingStatus, StudyHtmlTheme, StudyKind, StudyStatus,
    validate_artifact_path, validate_finding_texts, validate_study_id,
    validate_study_recommendation, validate_study_summary, validate_study_title,
    validate_study_visual,
};
pub use visual_validation::{MAX_CHOICE_KEY_CHARS, is_explicit_choice_key, validate_explainer};
pub use workflow_automation::{
    ALLOWED_PLAYBOOK_PROVIDERS, EnqueueDecision, EnqueueGateInput, GateCheck, LedgerTriageClass,
    MAX_PASS_BRIEF_BYTES, OwnerHoldState, PassBriefRow, PlaybookRunSnapshot, StackPriority,
    StackSlotEntry, StackSlotState, check_playbook_runs, classify_ledger_row,
    evaluate_enqueue_gates, format_compact_pass_brief, host_matches_slot, host_stack_slot_capacity,
    pick_next_stack_grant, replay_stack_slots_from_ledger,
};
