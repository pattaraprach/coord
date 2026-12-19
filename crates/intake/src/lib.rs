//! The only entry points into local request intake.
//!
//! A caller cannot capture directly into the source journal.
//! ```compile_fail,E0603
//! use coord_intake::messaging::capture_event;
//! ```
//! Or acquire a raw writer.
//! ```compile_fail,E0603
//! use coord_intake::db::open_writer;
//! ```
mod db;
mod decisions;
mod error;
mod evidence;
mod execution;
pub use coord_domain::{
    BRIEFING_SLOTS, BRIEFING_TZ_OFFSET_SECS, ExplicitWorkKind, HandoffPhase, HandoffTrigger,
    ProfileStatus, SessionHealth, StudyHtmlTheme, WorkKind, WorkKindSource,
    classify_explicit_work_kind, classify_work_kind, is_ci_failed, is_terminal_task_state,
    normalize_task_state, parse_explicit_work_prefix,
};
pub use execution::boot_packet;
pub use execution::ci_journey;
pub use execution::coordinator_registry;
pub use execution::dismiss_playbook_run;
pub use execution::handoff_store;
pub use execution::handoff_supervisor;
pub use execution::ledger_bus;
pub use execution::ledger_relay;
pub use execution::mockup_sync;
pub use execution::oq_rich;
pub use execution::pr_owners_sync;
pub use execution::pr_watch;
pub use execution::studies;
pub use execution::studies_html;
pub use execution::worker_roster::{self, LEGACY_IMPORT_ENV, resolve_project};
pub use execution::{
    AcceptHandoffInput, AutoPolicyInput, BootBriefingSlot, BootHeader, BootOpenQuestion,
    BootOwnerHold, BootOwnerMessage, BootPacket, BootPendingAnswer, BootTrainItem,
    CheckpointPatchInput, CheckpointRecord, ContinuityView, CoordinatorRuntime,
    EnqueueHandoffInput, HandoffRecord, HandoffSupervisor, ProfileRecord, ProfileView,
    SpawnCoordinatorRequest, SpawnedCoordinator, StepOutcome, SupervisorConfig, UpsertProfileInput,
    accept_handoff, boot_packet_reply, build_boot_packet, clear_profile_cooldown, enqueue_handoff,
    get_checkpoint, list_profiles, read_continuity_view, set_auto_policy, set_checkpoint,
    set_profile_cooldown, step_once, upsert_profile,
};
pub use execution::{
    AddFindingInput, CreateStudyInput, OpenOnlyFilter, OwnerDecisionInput, OwnerFindingActionInput,
    RenderedStudyDocument, SetFindingInput, StudyDocumentError, StudyLinksInput, StudyListFilter,
    UpdateStudyInput, VisualMode, add_study_findings, apply_owner_finding_action,
    apply_owner_study_decision, create_study, get_study, link_study, list_studies,
    render_study_document_html, set_study_finding, study_cli, supersede_study, update_study,
};
pub use execution::{
    AddPrWatchInput, MAX_PR_WATCH_NOTE_CHARS, MAX_PR_WATCH_OUTCOME_CHARS,
    MIN_PR_WATCH_SCHEMA_VERSION, PR_WATCH_EXPIRY_SECS, ParsePrWatchActionError, PrWatchAction,
    PrWatchConfig, PrWatchEvalSummary, PrWatchListScope, PrWatchRecord, add_pr_watch,
    cancel_pr_watch, evaluate_pr_watches, evaluate_pr_watches_with, list_pr_watches,
    pr_watch_message_id,
};
pub use execution::{
    AnswerDeliveryConfig, AnswerMessage, AnswerTransport, CoordinatorListScope, CoordinatorRecord,
    CoordinatorRole, DEFAULT_ANSWER_RETRY_COOLDOWN_SECS, LedgerRelayConfig, LedgerRelayOutcome,
    MAX_BATCH_BYTES, MAX_BATCH_LINES, MIN_COORDINATORS_SCHEMA_VERSION,
    MIN_LEDGER_RELAY_CURSORS_SCHEMA_VERSION, MIN_LEDGER_RELAY_SCHEMA_VERSION,
    OWNER_API_NOTICE_TOKEN, ParseCoordinatorRoleError, PaseoAnswerTransport,
    RegisterCoordinatorInput, compute_backoff_secs, deliver_pending_answers,
    deliver_pending_answers_with, deliver_pending_ledger, deliver_pending_ledger_all_with,
    deliver_pending_ledger_with, extract_session_uuid, get_coordinator,
    is_actionable_for_coordinator, is_actionable_for_main, list_active_coordinators,
    list_coordinators, normalize_coordinator_name, read_ledger_relay_status, register_coordinator,
    relay_message_id, relay_message_id_for_coordinator, remove_coordinator,
    resolve_owner_coordinator_attribution, resolve_primary_coordinator,
};
pub use execution::{
    BudgetReadingInput, CommitInclusion, Coordinator, FleetObserverConfig, GhCliClient,
    GitHubClient, ImportSources, JourneyEntryInput, LedgerImportMode, LegacyDbPaths,
    LegacySyncMode, OWNER_SUMMARY_SCHEMA_VERSION, ReferencePrRow, ReferenceQuestionRow,
    ReferenceRows, ReferenceTaskRow, ReleaseHistoryEntry, SQLITE_ONLY_ENV, SummaryReadState,
    WatchConfig, WatchMode, add_journey_entry, administer, backup_database, check_brief,
    check_rules, ci_health, dispatch, dropped_work_check, feedback, followup_cli,
    get_calendar_month, get_ci_journey_entry, get_day_briefings, gh_deployed, gh_sync,
    import_from_sources, launchd_plist, list_answer_notices, list_ci_journey,
    list_recent_briefings, list_release_history, load_artifact_reference_rows,
    mark_github_deployed_with_client, migrate_legacy_dbs, observe_fleet, oq_cli, placement,
    publish_staff_snapshot, publish_summary, read_ci_journey_view, record_answer_notice,
    record_budget_reading, record_missed_slot, rotation, run_watch_cycle_with_client,
    run_watch_loop_with_client, save_briefing_snapshot, search_briefings, set_summary_read,
    staff_copy_list, staff_copy_set, staff_status, staff_status_with_presence,
    sync_github_workboard_with_client, upsert_release_history_batch, watch, watch_with_presence,
    work_cli,
};
mod fault;
mod messaging;
mod paseo;
pub use paseo::routing;
pub use paseo::{
    ActiveTurnBehavior, AgentDetail, AgentSnapshot, ArchiveAgentParams, ArchiveAgentResponse,
    COMPLETED_HOLD_SECS, CoordinatorTargetSource, CreateAgentConfig, CreateAgentParams,
    CreateAgentResponse, DEFAULT_PASEO_PORT, DEFAULT_ROUTED_SEND_TIMEOUT, HANDSHAKE_TIMEOUT,
    HostDirectory, HostSelf, HostSummary, LiveAgentPresence, LivePresenceSnapshot,
    LivePresenceStore, MAX_LIVE_PRESENCE_AGENTS, MAX_REPLAY_PAGES, NormalizedMessage,
    PageNormalizeError, PaseoClient, PaseoClientError, PaseoCoordinatorRuntime, PaseoRoute,
    PaseoRoutedTransport, PaseoRuntimeConfig, PaseoSessionTarget, PaseoSessionsConfig,
    PaseoSyncConfig, PriorCheckpoint, RPC_TIMEOUT, RawTimelineEntry, RawTimelineItem,
    RawTimelinePage, ReadPageError, ReplayProof, ResolvedCoordinatorTarget, ResolvedSessions,
    RoutedDeliveryOutcome, RoutedMessageRequest, RoutedMessageTransport, STALE_PRESENCE_SECS,
    SendAgentMessageParams, SendAgentMessageResponse, ServerInfo, SessionConfigError,
    SyncPagePayload, TIMELINE_PAGE_LIMIT, TimelineCursor, TimelineDiscontinuityFlags,
    TimelineReader, classify_tool_phase, deliver_best_effort, deterministic_message_id,
    normalize_page, paseo_port_from_env, read_page, resolve_attributed_target,
    resolve_attributed_target_with_env, resolve_coordinator_target,
    resolve_coordinator_target_for_project, resolve_coordinator_target_with_env, resolve_sessions,
    run_live_presence_subscriber, sync_paseo_session,
};
mod project;
mod requests;
mod work;

use error::{AppError, CommandReply};
use serde_json::json;
use std::path::Path;

/// Constant-time check of an HTTP `Authorization` header against `Bearer <key>`.
pub fn verify_owner_bearer(header: &str, owner_key: &str) -> bool {
    let expected = format!("Bearer {owner_key}");
    coord_domain::constant_time_eq(header.as_bytes(), expected.as_bytes())
}

/// Validate a 64-character lowercase hex owner key.
pub fn is_valid_owner_key(raw: &str) -> bool {
    coord_domain::is_valid_owner_key(raw)
}

/// Format Unix epoch seconds as an RFC 3339 UTC timestamp string.
pub fn format_utc_iso(unix_secs: i64) -> String {
    coord_domain::format_unix_iso_utc(unix_secs)
}

/// Result of an intake operation, including structured refusals.
#[derive(Debug)]
pub struct Reply(CommandReply);

impl Reply {
    /// Wrap a pre-serialized successful JSON response.
    pub fn from_preformatted_ok(json: String) -> Self {
        Self(CommandReply {
            success: true,
            json,
        })
    }
    /// Returns the durable response or an explanation of the refusal.
    pub fn json(&self) -> &str {
        &self.0.json
    }
    /// Indicates whether the operation succeeded.
    pub fn succeeded(&self) -> bool {
        self.0.success
    }
}

impl From<Result<CommandReply, AppError>> for Reply {
    fn from(result: Result<CommandReply, AppError>) -> Self {
        Self(result.unwrap_or_else(|e| CommandReply {
            success: false,
            json: json!({"error":e.code(),"message":e.message()}).to_string(),
        }))
    }
}

/// Capture a JSON source event and create triage in one transaction.
pub async fn capture(path: &str, event: &str) -> Reply {
    async {
        let input = serde_json::from_str(event)?;
        let mut conn = db::open_writer(path).await?;
        requests::capture(&mut conn, &input).await
    }
    .await
    .into()
}

/// Apply a JSON disposition after checking the actor and revision.
pub async fn resolve(path: &str, change: &str) -> Reply {
    async {
        let input = serde_json::from_str(change)?;
        let mut conn = db::open_writer(path).await?;
        requests::resolve(&mut conn, &input).await
    }
    .await
    .into()
}

/// Read one consistent snapshot of all captured work.
pub async fn inbox(path: &str) -> Reply {
    async {
        if !Path::new(path).try_exists()? {
            let mut view = requests::empty_inbox();
            view["work"] = json!([]);
            return CommandReply::ok(&view);
        }
        let mut conn = db::open_reader(path).await?;
        let mut view = requests::inbox(&mut conn).await?;
        view["work"] = serde_json::to_value(work::list(&mut conn, None).await?)?;
        CommandReply::ok(&view)
    }
    .await
    .into()
}

/// Read one receipt and the revisions it affected.
pub async fn inspect(path: &str, id: i64) -> Reply {
    async {
        if id < 1 {
            return Err(AppError::Invalid("receipt must be positive".into()));
        }
        if !Path::new(path).try_exists()? {
            return Err(AppError::NotFound(format!("no receipt {id}")));
        }
        let mut conn = db::open_reader(path).await?;
        let view = requests::inspect(&mut conn, id).await?;
        CommandReply::ok(&view)
    }
    .await
    .into()
}

/// Record a synthetic waiting item, explicit dependency links, a decision or a source observation.
pub async fn track(path: &str, change: &str) -> Reply {
    async {
        let input = serde_json::from_str(change)?;
        let mut conn = db::open_writer(path).await?;
        work::track(&mut conn, &input).await
    }
    .await
    .into()
}

/// Inspect work and due checks at a caller-supplied Unix time, without advancing state.
pub async fn waits(path: &str, as_of: i64) -> Reply {
    async {
        if as_of < 0 {
            return Err(AppError::Invalid(
                "expected nonnegative Unix seconds".into(),
            ));
        }
        if !Path::new(path).try_exists()? {
            return CommandReply::ok(&json!({"work":[]}));
        }
        let mut conn = db::open_reader(path).await?;
        let schedule = execution::schedule(&mut conn, as_of).await?;
        CommandReply::ok(&json!({"work":work::list(&mut conn,Some(&schedule)).await?}))
    }
    .await
    .into()
}

/// Record the fixture owner's assessment of one exact revision.
pub async fn review(path: &str, change: &str) -> Reply {
    async {
        let input = serde_json::from_str(change)?;
        let mut conn = db::open_writer(path).await?;
        requests::review(&mut conn, input).await
    }
    .await
    .into()
}

/// Commit one normalized source page and its resume point in the same transaction.
pub async fn sync(path: &str, page: &str) -> Reply {
    async {
        let input = serde_json::from_str(page)?;
        let mut conn = db::open_writer(path).await?;
        requests::sync(&mut conn, input).await
    }
    .await
    .into()
}

/// Refresh the durable due-check snapshot without authorizing any work.
pub async fn tick(path: &str, now: i64) -> Reply {
    async {
        let mut conn = db::open_writer(path).await?;
        db::begin_immediate(&mut conn).await?;
        let scan = async {
            let schedule = execution::schedule(&mut conn, now).await?;
            work::scan(&mut conn, &schedule).await
        }
        .await;
        match scan {
            Ok(reply) => {
                db::commit(&mut conn).await?;
                Ok(reply)
            }
            Err(error) => {
                db::rollback(&mut conn).await?;
                Err(error)
            }
        }
    }
    .await
    .into()
}

/// Return monitor observations without messages, private notes or provider responses.
pub async fn status(path: &str) -> Reply {
    async {
        if !Path::new(path).try_exists()? {
            return CommandReply::ok(
                &json!({"feeds":[],"checked_at":null,"stale":true,"due":[],"pending":0}),
            );
        }
        let mut conn = db::open_reader(path).await?;
        let pending = requests::pending_ids(&mut conn).await?.len();
        let version = db::version(&mut conn).await?;
        if version < 4 {
            return CommandReply::ok(
                &json!({"feeds":[],"checked_at":null,"stale":true,"due":[],"pending":pending}),
            );
        }
        let now = unix_seconds()?;
        let feeds = messaging::checkpoints::list(&mut conn, now).await?;
        let (checked_at, due) = work::latest(&mut conn).await?;
        let mut result = json!({"feeds":feeds,"checked_at":checked_at,
            "stale":messaging::checkpoints::stale(checked_at, now),"due":due,"pending":pending});
        if version >= 6
            && let Some(count) = execution::check_count(&mut conn, now).await?
        {
            result["coordinator_checks_due"] = json!(count);
        }
        CommandReply::ok(&result)
    }
    .await
    .into()
}

fn unix_seconds() -> Result<i64, AppError> {
    let elapsed = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_err(|_| AppError::Invalid("clock before epoch".into()))?;
    i64::try_from(elapsed.as_secs()).map_err(|_| AppError::Invalid("clock overflow".into()))
}

/// Read one private owner snapshot. Includes original text for unresolved receipts.
pub async fn board(path: &str) -> Reply {
    async {
        let mut conn = db::open_reader(path).await?;
        let now = unix_seconds()?;
        let mut view = requests::owner_board(&mut conn).await?;
        let (checked_at, _) = work::latest(&mut conn).await?;
        view["dispatch"] = execution::overview(&mut conn, now).await?;
        view["rotation"] = execution::summary(&mut conn, now).await?;
        view["checked_at"] = json!(checked_at);
        view["feeds"] = json!(messaging::checkpoints::list(&mut conn, now).await?);
        let schedule = execution::schedule(&mut conn, now).await?;
        let items: Vec<_> = work::list(&mut conn, Some(&schedule))
            .await?
            .into_iter()
            .map(|row| {
                json!({
                    "id":row["id"], "request":row["request"], "deliverable":row["deliverable"],
                    "status":row["status"], "due":row["due"], "check_at":row["check_at"],
                    "next_actor":row["next_actor"], "next_action":row["next_action"]
                })
            })
            .collect();
        view["work"] = json!(items);
        CommandReply::ok(&view)
    }
    .await
    .into()
}

/// Save review suggestions without resolving messages or changing confirmed work.
pub async fn suggest(path: &str, input: &str) -> Reply {
    async {
        let batch = serde_json::from_str(input)?;
        let mut db = db::open_writer(path).await?;
        requests::suggest(&mut db, batch).await
    }
    .await
    .into()
}
