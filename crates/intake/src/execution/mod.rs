mod submission;
pub(crate) use submission::Submission;
mod dispatch;
pub use dispatch::dispatch;
pub(crate) use dispatch::{overview, schedule};
mod answer_store;
pub use answer_store::{
    AnswerDeliveryConfig, AnswerMessage, AnswerTransport, DEFAULT_ANSWER_RETRY_COOLDOWN_SECS,
    OWNER_API_NOTICE_TOKEN, PaseoAnswerTransport, deliver_pending_answers,
    deliver_pending_answers_with, list_answer_notices, record_answer_notice,
};
mod backup;
pub use backup::backup_database;
pub mod boot_packet;
pub use boot_packet::{
    BootBriefingSlot, BootHeader, BootOpenQuestion, BootOwnerHold, BootOwnerMessage, BootPacket,
    BootPendingAnswer, BootTrainItem, boot_packet_reply, build_boot_packet,
};
mod checks_cli;
pub use checks_cli::{check_brief, check_rules, ci_health};
pub mod ci_journey;
pub use ci_journey::{
    BudgetReadingInput, ImportSources, JourneyEntryInput, LedgerImportMode, add_journey_entry,
    get_ci_journey_entry, import_from_sources, list_ci_journey, read_ci_journey_view,
    record_budget_reading,
};
pub mod coordinator_registry;
pub use coordinator_registry::{
    CoordinatorListScope, CoordinatorRecord, CoordinatorRole, MIN_COORDINATORS_SCHEMA_VERSION,
    ParseCoordinatorRoleError, RegisterCoordinatorInput, extract_session_uuid, get_coordinator,
    list_active_coordinators, list_coordinators, normalize_coordinator_name, register_coordinator,
    remove_coordinator, resolve_owner_coordinator_attribution, resolve_primary_coordinator,
};
mod digest_store;
pub use digest_store::{
    ReleaseHistoryEntry, list_recent_briefings, list_release_history, save_briefing_snapshot,
    upsert_release_history_batch,
};
mod exceptions;
mod feedback;
pub use feedback::{dropped_work_check, feedback};
mod github_transport;
pub use github_transport::{
    CommitInclusion, GhCliClient, GitHubClient, gh_deployed, gh_sync, launchd_plist,
    mark_github_deployed_with_client, sync_github_workboard_with_client,
};
pub mod handoff_store;
pub use handoff_store::{
    AcceptHandoffInput, AutoPolicyInput, CheckpointPatchInput, CheckpointRecord, ContinuityView,
    EnqueueHandoffInput, HandoffRecord, ProfileRecord, ProfileView, UpsertProfileInput,
    accept_handoff, clear_profile_cooldown, enqueue_handoff, get_checkpoint, list_profiles,
    read_continuity_view, set_auto_policy, set_checkpoint, set_profile_cooldown, upsert_profile,
};
pub mod handoff_supervisor;
pub use handoff_supervisor::{
    CoordinatorRuntime, HandoffSupervisor, SpawnCoordinatorRequest, SpawnedCoordinator,
    StepOutcome, SupervisorConfig, step_once,
};
mod handoffs;
mod host_observer;
pub use host_observer::{FleetObserverConfig, observe_fleet};
pub mod ledger_bus;
pub mod ledger_relay;
pub use ledger_relay::{
    LedgerRelayConfig, LedgerRelayOutcome, MAX_BATCH_BYTES, MAX_BATCH_LINES,
    MIN_LEDGER_RELAY_CURSORS_SCHEMA_VERSION, MIN_LEDGER_RELAY_SCHEMA_VERSION, compute_backoff_secs,
    deliver_pending_ledger, deliver_pending_ledger_all_with, deliver_pending_ledger_with,
    is_actionable_for_coordinator, is_actionable_for_main, read_ledger_relay_status,
    relay_message_id, relay_message_id_for_coordinator,
};
mod legacy_import;
pub use legacy_import::{LegacyDbPaths, LegacySyncMode, SQLITE_ONLY_ENV, migrate_legacy_dbs};
pub mod mockup_sync;
mod monitor_loop;
pub use monitor_loop::{
    WatchConfig, WatchMode, run_watch_cycle_with_client, run_watch_loop_with_client, watch,
    watch_with_presence,
};
pub mod oq_rich;
mod owner_summary;
pub use owner_summary::{
    OWNER_SUMMARY_SCHEMA_VERSION, SummaryReadState, get_calendar_month, get_day_briefings,
    publish_summary, record_missed_slot, search_briefings, set_summary_read,
};
mod owner_work_store;
mod placement;
pub use placement::placement;
pub mod pr_owners_sync;
pub mod pr_watch;
pub use pr_watch::{
    AddPrWatchInput, MAX_PR_WATCH_NOTE_CHARS, MAX_PR_WATCH_OUTCOME_CHARS,
    MIN_PR_WATCH_SCHEMA_VERSION, PR_WATCH_EXPIRY_SECS, ParsePrWatchActionError, PrWatchAction,
    PrWatchConfig, PrWatchEvalSummary, PrWatchListScope, PrWatchRecord, add_pr_watch,
    cancel_pr_watch, evaluate_pr_watches, evaluate_pr_watches_with, list_pr_watches,
    pr_watch_message_id,
};
mod reference_index;
pub use reference_index::{
    ReferencePrRow, ReferenceQuestionRow, ReferenceRows, ReferenceTaskRow,
    load_artifact_reference_rows,
};
mod resume;
mod staff_status_store;
pub use staff_status_store::{
    publish_staff_snapshot, staff_copy_list, staff_copy_set, staff_status,
    staff_status_with_presence,
};
pub mod studies;
pub mod studies_html;
pub use studies::{
    AddFindingInput, CreateStudyInput, OpenOnlyFilter, OwnerDecisionInput, OwnerFindingActionInput,
    SetFindingInput, StudyDocumentError, StudyLinksInput, StudyListFilter, UpdateStudyInput,
    VisualMode, add_study_findings, apply_owner_finding_action, apply_owner_study_decision,
    create_study, get_study, link_study, list_studies, render_study_document_html,
    set_study_finding, study_cli, supersede_study, update_study,
};
pub use studies_html::RenderedStudyDocument;
mod tracker;
mod tracker_cli;
pub use tracker_cli::{followup_cli, oq_cli, work_cli};
mod workboard_sync;
pub mod worker_roster;
mod workflow_cli;
mod workflow_store;
pub(crate) use tracker::check_count;
pub use workflow_store::dismiss_playbook_run;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
    fault, unix_seconds,
};
use handoffs::Terms;
use serde_json::{Value, json};
use sqlx::SqliteConnection;

const DEFAULT_ROTATE: i64 = 8 * 3600;
const DEFAULT_EXPIRY: i64 = 24 * 3600;

/// Identity fixed by the trusted process launcher for one coordinator connection.
#[derive(Clone, Debug)]
pub struct Coordinator {
    history: std::sync::Arc<tokio::sync::Mutex<exceptions::History>>,
    session: String,
    generation: i64,
}

impl Coordinator {
    /// Bind the session and generation once. Every operation checks them against durable state.
    pub fn bind(session: String, generation: i64) -> Self {
        Self {
            history: std::sync::Arc::default(),
            session,
            generation,
        }
    }

    /// Get a bounded snapshot or one additional section of the same role's work.
    pub async fn resume(&self, path: &str, section: Option<&str>, offset: usize) -> Reply {
        async {
            let mut conn = db::open_reader(path).await?;
            let terms = Terms::load(&mut conn).await?;
            let now = unix_seconds()?;
            let state = terms.authorize(self, now)?;
            let snapshot = resume::Snapshot::read(&mut conn).await?;
            let mut page = snapshot.page(section, offset)?;
            page["role"] = json!("main-coordinator");
            page["generation"] = json!(self.generation);
            page["state"] = json!(state);
            page["rotation"] = terms.summary(now);
            page["checkpoint"] = json!(snapshot.checkpoint(self.generation)?);
            CommandReply::ok(&page)
        }
        .await
        .into()
    }

    /// Accept the nominated term only if the briefing has not changed.
    pub async fn ready(&self, path: &str, checkpoint: &str) -> Reply {
        write(path, Change::Activate(self, checkpoint)).await
    }

    /// Record a non-authoritative note under a stable action identity.
    pub async fn note(&self, path: &str, id: &str, kind: &str, text: &str) -> Reply {
        write(path, Change::Note(self, id, kind, text)).await
    }
}

/// Owner-only scheduling and observation, unavailable through agent tools.
pub async fn administer(path: &str, input: &str) -> Reply {
    let command = match serde_json::from_str(input) {
        Ok(parsed) => parsed,
        Err(e) => return Err(AppError::from(e)).into(),
    };
    write(path, Change::Owner(command)).await
}

/// Read the current term and rotation signal without an owner transcript.
pub async fn rotation(path: &str) -> Reply {
    async {
        let mut conn = db::open_reader(path).await?;
        CommandReply::ok(&summary(&mut conn, unix_seconds()?).await?)
    }
    .await
    .into()
}

pub(crate) async fn summary(conn: &mut SqliteConnection, now: i64) -> Result<Value, AppError> {
    if db::version(conn).await? < 6 {
        return Ok(Value::Null);
    }
    Ok(Terms::load(conn).await?.summary(now))
}

#[derive(serde::Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum Admin {
    Attach {
        session: String,
    },
    Nominate {
        session: String,
        expected: i64,
        rotate_after: Option<i64>,
        expires_after: Option<i64>,
    },
    Signal {
        generation: i64,
        reason: String,
    },
    Tracker {
        observed: i64,
        tasks: Option<Vec<Value>>,
    },
    RecordSync(tracker::SyncInput),
    TrackerFreshness {
        project: Option<String>,
        now_ms: i64,
        max_age_seconds: Option<i64>,
    },
    SyncWorkboard(workboard_sync::WorkboardSyncBatch),
    MarkDeployed(workboard_sync::DeployMarkInput),
    LoadWorkboard {
        project: String,
    },
    SaveStatusClocks {
        observed: i64,
        body: String,
    },
    PublishDigest(digest_store::PublishDigestInput),
    MarkChecksSeen {
        version: String,
        now_ms: i64,
    },
    RecordTopicReport(digest_store::TopicReportInput),
    LoadTopicReports {
        digests: Vec<String>,
    },
    EnqueueAnswers(answer_store::EnqueueBatchInput),
    MoveAnswers(answer_store::MoveBatchInput),
    ReportAnswer(answer_store::ReportAnswerInput),
    RetargetAnswers(answer_store::RetargetBatchInput),
    ListAnswers {
        batch: Option<String>,
        now_ms: i64,
    },
    ImportOwnerWork(owner_work_store::OwnerWorkImportBatch),
    LinkOwnerWork(owner_work_store::OwnerWorkLinkInput),
    QueuePendingLaunch(owner_work_store::QueueLaunchInput),
}

enum Change<'a> {
    Owner(Admin),
    Activate(&'a Coordinator, &'a str),
    Note(&'a Coordinator, &'a str, &'a str, &'a str),
}

async fn write(path: &str, change: Change<'_>) -> Reply {
    async {
        let mut conn = db::open_writer(path).await?;
        db::begin_immediate(&mut conn).await?;
        let result = apply(&mut conn, change).await;
        match result {
            Ok(value) => {
                let reply = CommandReply::ok(&value)?;
                fault::crash_if("handoff_before_commit");
                db::commit(&mut conn).await?;
                fault::crash_if("handoff_after_commit");
                Ok(reply)
            }
            Err(e) => {
                db::rollback(&mut conn).await?;
                Err(e)
            }
        }
    }
    .await
    .into()
}

async fn apply(conn: &mut SqliteConnection, change: Change<'_>) -> Result<Value, AppError> {
    let now = unix_seconds()?;
    let terms = Terms::load(conn).await?;
    match change {
        Change::Owner(admin) => {
            if let Some(value) = apply_admin(conn, admin, &terms, now).await? {
                return Ok(value);
            }
        }
        Change::Activate(binding, checkpoint) => {
            if terms.authorize(binding, now)? == handoffs::Access::Candidate {
                let snapshot = resume::Snapshot::read(conn).await?;
                if snapshot.checkpoint(binding.generation)? != checkpoint {
                    return Err(AppError::Conflict(
                        "briefing changed, call coord_resume again".into(),
                    ));
                }
                terms.activate(conn, binding, unix_seconds()?).await?;
            }
        }
        Change::Note(binding, id, kind, text) => {
            return terms.note(conn, binding, now, id, kind, text).await;
        }
    }
    Ok(Terms::load(conn).await?.summary(now))
}

async fn apply_admin(
    conn: &mut SqliteConnection,
    admin: Admin,
    terms: &Terms,
    now: i64,
) -> Result<Option<Value>, AppError> {
    let reply = match admin {
        Admin::Attach { session } => terms.attach(conn, &session, now).await?,
        Admin::Nominate {
            session,
            expected,
            rotate_after,
            expires_after,
        } => {
            terms
                .nominate(
                    conn,
                    &session,
                    expected,
                    now,
                    rotate_after.unwrap_or(DEFAULT_ROTATE),
                    expires_after.unwrap_or(DEFAULT_EXPIRY),
                )
                .await?;
            return Ok(None);
        }
        Admin::Signal { generation, reason } => {
            terms.signal(conn, generation, &reason).await?;
            return Ok(None);
        }
        Admin::Tracker { observed, tasks } => tracker::observe(conn, observed, tasks).await?,
        Admin::RecordSync(sync) => tracker::record_sync(conn, sync).await?,
        Admin::TrackerFreshness {
            project,
            now_ms,
            max_age_seconds,
        } => tracker::freshness(conn, project.as_deref(), now_ms, max_age_seconds).await?,
        Admin::SyncWorkboard(batch) => workboard_sync::sync_workboard(conn, batch).await?,
        Admin::MarkDeployed(input) => workboard_sync::mark_deployed(conn, input).await?,
        Admin::LoadWorkboard { project } => workboard_sync::load_workboard(conn, &project).await?,
        Admin::SaveStatusClocks { observed, body } => {
            digest_store::save_status_clocks(conn, observed, &body).await?
        }
        Admin::PublishDigest(input) => digest_store::publish_digest(conn, input).await?,
        Admin::MarkChecksSeen { version, now_ms } => {
            digest_store::mark_seen(conn, &version, now_ms).await?
        }
        Admin::RecordTopicReport(input) => digest_store::record_topic_report(conn, input).await?,
        Admin::LoadTopicReports { digests } => {
            digest_store::load_topic_reports(conn, &digests).await?
        }
        Admin::EnqueueAnswers(input) => answer_store::enqueue_batch(conn, input).await?,
        Admin::MoveAnswers(input) => answer_store::move_batch(conn, input).await?,
        Admin::ReportAnswer(input) => answer_store::report_answer(conn, input).await?,
        Admin::RetargetAnswers(input) => answer_store::retarget_batch(conn, input).await?,
        Admin::ListAnswers { batch, now_ms } => {
            answer_store::list_answers(conn, batch.as_deref(), now_ms).await?
        }
        Admin::ImportOwnerWork(batch) => {
            owner_work_store::import_owner_work_snapshot(conn, batch).await?
        }
        Admin::LinkOwnerWork(input) => owner_work_store::link_owner_work(conn, input).await?,
        Admin::QueuePendingLaunch(input) => {
            owner_work_store::queue_pending_launch(conn, input, now).await?
        }
    };
    Ok(Some(reply))
}
