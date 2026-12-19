//! Single-writer `SQLite` store for `coordinator_checkpoint`, `coordinator_handoffs`, and
//! `coordinator_profiles` (migration `0025_handoff_checkpoint.sql`).

use std::path::Path;
use std::str::FromStr;

use coord_domain::{
    DEFAULT_HYGIENE_INTERVAL_SECS, HandoffPhase, HandoffTrigger, PROFILE_LAST_ERROR_MAX_CHARS,
    ProfileStatus, sanitize_inline_text, truncate_to_chars, validate_checkpoint_patch,
    validate_hygiene_interval, validate_profile_id, validate_profile_label,
    validate_profile_priority, validate_profile_provider,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::SqliteConnection;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::handoffs::{self, Access};
use super::worker_roster::resolve_project;

/// Minimum `PRAGMA user_version` containing the zero-prose handoff tables.
pub(super) const MIN_HANDOFF_SCHEMA_VERSION: i64 = 25;

/// Default model name when upserting a profile without an explicit model override.
const DEFAULT_PROFILE_MODEL: &str = "claude-opus-4-6";
/// Default permission mode when upserting a profile without an explicit mode override.
const DEFAULT_PROFILE_MODE_ID: &str = "bypassPermissions";

/// Rolling 4-slot coordinator intent stored in `coordinator_checkpoint`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, sqlx::FromRow)]
pub struct CheckpointRecord {
    /// Project slug owning this checkpoint row.
    pub project: String,
    /// Current active priority (`<= 200` chars).
    pub focus_now: String,
    /// Pending async events or blockers (`<= 200` chars).
    pub watching_for: String,
    /// Durable owner preferences not encoded in relational holds (`<= 300` chars).
    pub standing_orders: String,
    /// Immediate next step on wake (`<= 200` chars).
    pub next_action: String,
    /// Actor or session that last updated the checkpoint.
    pub updated_by: String,
    /// Unix timestamp in seconds of the last checkpoint update.
    pub updated_at: i64,
}

/// Partial-patch input for updating `coordinator_checkpoint`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct CheckpointPatchInput {
    /// Optional project slug (defaults via [`resolve_project`]).
    pub project: Option<String>,
    /// Optional replacement for `focus_now`.
    pub focus_now: Option<String>,
    /// Optional replacement for `watching_for`.
    pub watching_for: Option<String>,
    /// Optional replacement for `standing_orders`.
    pub standing_orders: Option<String>,
    /// Optional replacement for `next_action`.
    pub next_action: Option<String>,
    /// Optional actor/session attribution stored in `updated_by`.
    pub updated_by: Option<String>,
}

/// Ordered failover profile row stored in `coordinator_profiles`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileRecord {
    /// Unique profile identifier (e.g. `"claude-m"`).
    pub id: String,
    /// Human-readable label shown on the Owner Board.
    pub label: String,
    /// Provider name (e.g. `"claude"`).
    pub provider: String,
    /// Model identifier passed to the coordinator runtime.
    pub model: String,
    /// Optional thinking budget setting.
    pub thinking: String,
    /// Runtime permission mode identifier.
    pub mode_id: String,
    /// Failover ring order (`1` is highest priority).
    pub priority: i64,
    /// Whether this profile is eligible for selection.
    pub enabled: bool,
    /// Unix seconds until which this profile is cooling down (`0` if ready).
    pub cooldown_until: i64,
    /// Truncated last error recorded when entering cooldown.
    pub last_error: String,
    /// Unix seconds when this row was last modified.
    pub updated_at: i64,
}

#[derive(sqlx::FromRow)]
struct ProfileDbRow {
    id: String,
    label: String,
    provider: String,
    model: String,
    thinking: String,
    mode_id: String,
    priority: i64,
    enabled: i64,
    cooldown_until: i64,
    last_error: String,
    updated_at: i64,
}

impl From<ProfileDbRow> for ProfileRecord {
    fn from(row: ProfileDbRow) -> Self {
        Self {
            id: row.id,
            label: row.label,
            provider: row.provider,
            model: row.model,
            thinking: row.thinking,
            mode_id: row.mode_id,
            priority: row.priority,
            enabled: row.enabled != 0,
            cooldown_until: row.cooldown_until,
            last_error: row.last_error,
            updated_at: row.updated_at,
        }
    }
}

/// Input for creating or updating a profile in the failover ring.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct UpsertProfileInput {
    /// Unique profile identifier (e.g. `"claude-m"`).
    pub id: String,
    /// Human-readable label shown on the Owner Board.
    pub label: String,
    /// Provider name (e.g. `"claude"`).
    pub provider: String,
    /// Optional model identifier.
    pub model: Option<String>,
    /// Optional thinking option identifier.
    pub thinking: Option<String>,
    /// Optional runtime permission mode identifier.
    pub mode_id: Option<String>,
    /// Ring priority (`>= 1`).
    pub priority: i64,
    /// Optional enabled override (defaults to `true`).
    pub enabled: Option<bool>,
}

/// One row of the `coordinator_handoffs` state machine table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HandoffRecord {
    /// Monotonic row identifier.
    pub id: i64,
    /// Project slug owning this handoff.
    pub project: String,
    /// Target or active coordinator generation.
    pub generation: i64,
    /// Globally unique idempotency key for spawn deduplication.
    pub operation_id: String,
    /// Outgoing (or currently active) coordinator session URI.
    pub from_session: String,
    /// Candidate coordinator session URI while in flight.
    pub to_session: String,
    /// Runtime-native identifier for `to_session` written to `coord-id` on flip.
    pub to_runtime_id: String,
    /// Outgoing (or currently active) profile identifier.
    pub from_profile: String,
    /// Selected target profile identifier while in flight.
    pub to_profile: String,
    /// Cause that initiated this handoff.
    pub trigger: HandoffTrigger,
    /// Current phase in the 6-step state machine.
    pub phase: HandoffPhase,
    /// Whether automatic failover and age-hygiene rotation are enabled.
    pub auto_enabled: bool,
    /// Configured routine age-hygiene rotation interval in seconds.
    pub hygiene_interval_secs: i64,
    /// Whether graceful drain wait is bypassed for this handoff.
    pub force_immediate: bool,
    /// Fencing token of the supervisor currently leasing this row.
    pub lease_owner: String,
    /// Unix seconds until which the current lease is held (`0` when released).
    pub lease_until: i64,
    /// Attempt counter for this handoff request.
    pub attempt: i64,
    /// Human-readable status note or failure reason.
    pub problem: String,
    /// Unix seconds when this row was created.
    pub created_at: i64,
    /// Unix seconds when this row was last updated.
    pub updated_at: i64,
}

#[derive(sqlx::FromRow)]
struct HandoffDbRow {
    id: i64,
    project: String,
    generation: i64,
    operation_id: String,
    from_session: String,
    to_session: String,
    to_runtime_id: String,
    from_profile: String,
    to_profile: String,
    trigger: String,
    phase: String,
    auto_enabled: i64,
    hygiene_interval_secs: i64,
    force_immediate: i64,
    lease_owner: String,
    lease_until: i64,
    attempt: i64,
    problem: String,
    created_at: i64,
    updated_at: i64,
}

impl TryFrom<HandoffDbRow> for HandoffRecord {
    type Error = AppError;

    fn try_from(row: HandoffDbRow) -> Result<Self, Self::Error> {
        let trigger = HandoffTrigger::from_str(&row.trigger)
            .map_err(|err| AppError::Invalid(err.to_string()))?;
        let phase =
            HandoffPhase::from_str(&row.phase).map_err(|err| AppError::Invalid(err.to_string()))?;
        Ok(Self {
            id: row.id,
            project: row.project,
            generation: row.generation,
            operation_id: row.operation_id,
            from_session: row.from_session,
            to_session: row.to_session,
            to_runtime_id: row.to_runtime_id,
            from_profile: row.from_profile,
            to_profile: row.to_profile,
            trigger,
            phase,
            auto_enabled: row.auto_enabled != 0,
            hygiene_interval_secs: row.hygiene_interval_secs,
            force_immediate: row.force_immediate != 0,
            lease_owner: row.lease_owner,
            lease_until: row.lease_until,
            attempt: row.attempt,
            problem: row.problem,
            created_at: row.created_at,
            updated_at: row.updated_at,
        })
    }
}

/// Input for enqueuing a new coordinator handoff.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
pub struct EnqueueHandoffInput {
    /// Optional project slug (defaults via [`resolve_project`]).
    pub project: Option<String>,
    /// Trigger classifying why the handoff was initiated.
    pub trigger: HandoffTrigger,
    /// Optional explicit target profile override.
    pub target_profile: Option<String>,
    /// Whether to bypass the 120-second drain wait (and clear explicit target cooldown).
    #[serde(default)]
    pub force: bool,
    /// Optional optimistic generation guard against stale clients.
    pub expected_generation: Option<i64>,
    /// Optional explicit outgoing session override (defaults to active `coordinator_terms`).
    pub from_session: Option<String>,
    /// Optional explicit outgoing profile override (defaults to latest active profile).
    pub from_profile: Option<String>,
}

/// Input for updating automatic handoff and age-hygiene policy.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AutoPolicyInput {
    /// Optional project slug (defaults via [`resolve_project`]).
    pub project: Option<String>,
    /// Whether automatic failover and age-hygiene handoff are enabled.
    pub automatic: bool,
    /// Optional age-hygiene interval override in seconds (`1800..=86400`).
    pub hygiene_interval_secs: Option<i64>,
}

/// Input for a nominated candidate to prove liveness and request atomic cutover.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct AcceptHandoffInput {
    /// Optional project slug (defaults via [`resolve_project`]).
    pub project: Option<String>,
    /// Candidate coordinator session URI calling `accept`.
    pub session: String,
    /// Nominated candidate generation.
    pub generation: i64,
    /// Operation identifier matching the in-flight handoff row.
    pub operation_id: String,
}

/// Parameters for [`mark_spawning`] inside a `BEGIN IMMEDIATE` transaction.
#[derive(Debug, Clone, Copy)]
pub(super) struct MarkSpawning<'a> {
    pub(super) id: i64,
    pub(super) lease_owner: &'a str,
    pub(super) generation: i64,
    pub(super) to_profile: &'a str,
    pub(super) operation_id: &'a str,
    pub(super) trigger: HandoffTrigger,
    pub(super) now_secs: i64,
    pub(super) lease_secs: i64,
}

/// Parameters for [`requeue_after_failure`] inside a `BEGIN IMMEDIATE` transaction.
#[derive(Debug, Clone, Copy)]
pub(super) struct RequeueFailure<'a> {
    pub(super) id: i64,
    pub(super) trigger: HandoffTrigger,
    pub(super) next_operation_id: &'a str,
    pub(super) problem: &'a str,
    pub(super) now_secs: i64,
}

/// Serialized profile entry emitted inside [`read_continuity_view`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    /// Profile identifier.
    pub id: String,
    /// Display label.
    pub label: String,
    /// Provider name.
    pub provider: String,
    /// Ring priority (`1` is highest).
    pub priority: i64,
    /// Effective status (`active`, `ready`, `cooldown`, `disabled`).
    pub status: ProfileStatus,
    /// Unix seconds until cooldown ends (`0` if not in cooldown).
    pub cooldown_until: i64,
    /// Truncated last error recorded for this profile.
    pub last_error: String,
}

/// Continuity snapshot emitted to `operations.continuity` for `Rotation.tsx`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "camelCase")]
pub struct ContinuityView {
    /// Current state machine phase.
    pub phase: HandoffPhase,
    /// Deterministic policy fingerprint over the enabled ring and hygiene interval.
    pub policy: String,
    /// Active (or primary ready) profile display label.
    pub label: String,
    /// Age-hygiene interval expressed in whole minutes.
    pub minutes: i64,
    /// Whether automatic failover and age-hygiene rotation are enabled.
    pub automatic: bool,
    /// Age-hygiene interval in seconds.
    pub hygiene_interval_secs: i64,
    /// Current coordinator generation.
    pub generation: i64,
    /// Active profile identifier, if known.
    pub active_profile: Option<String>,
    /// Target profile identifier while a handoff is in flight.
    pub target_profile: Option<String>,
    /// Trigger of the latest or active handoff.
    pub trigger: HandoffTrigger,
    /// Non-empty status note or halt reason, or `None`.
    pub problem: Option<String>,
    /// Reserved legacy pass field (always `None` in zero-prose handoff).
    pub pass: Option<Value>,
    /// Next scheduled age-hygiene timestamp in Unix milliseconds, if automatic is enabled.
    pub next: Option<i64>,
    /// Current attempt counter.
    pub attempt: i64,
    /// Unix seconds of the latest handoff row update.
    pub updated_at: i64,
    /// Ordered failover ring profiles with live status.
    pub profiles: Vec<ProfileView>,
}

fn validate_nonnegative_ts(ts: i64) -> Result<i64, AppError> {
    if ts < 0 {
        return Err(AppError::Invalid(
            "expected nonnegative Unix seconds".into(),
        ));
    }
    Ok(ts)
}

/// Update one or more rolling-intent slots in `coordinator_checkpoint` (partial-patch semantics).
pub async fn set_checkpoint(db_path: &str, input: &CheckpointPatchInput, now_secs: i64) -> Reply {
    async {
        let now = validate_nonnegative_ts(now_secs)?;
        let project = resolve_project(input.project.as_deref());
        let patch = validate_checkpoint_patch(
            input.focus_now.as_deref(),
            input.watching_for.as_deref(),
            input.standing_orders.as_deref(),
            input.next_action.as_deref(),
        )
        .map_err(|e| AppError::Invalid(e.to_string()))?;
        let updated_by = input
            .updated_by
            .as_deref()
            .map(sanitize_inline_text)
            .unwrap_or_default();

        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let outcome = async {
            let existing = read_checkpoint_on_conn(&mut conn, &project)
                .await?
                .unwrap_or_else(|| CheckpointRecord {
                    project: project.clone(),
                    ..CheckpointRecord::default()
                });
            let merged = CheckpointRecord {
                project: project.clone(),
                focus_now: patch.focus_now.unwrap_or(existing.focus_now),
                watching_for: patch.watching_for.unwrap_or(existing.watching_for),
                standing_orders: patch.standing_orders.unwrap_or(existing.standing_orders),
                next_action: patch.next_action.unwrap_or(existing.next_action),
                updated_by: if updated_by.is_empty() {
                    existing.updated_by
                } else {
                    updated_by
                },
                updated_at: now,
            };
            sqlx::query(
                "INSERT INTO coordinator_checkpoint \
                 (project, focus_now, watching_for, standing_orders, next_action, updated_by, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(project) DO UPDATE SET \
                 focus_now = excluded.focus_now, \
                 watching_for = excluded.watching_for, \
                 standing_orders = excluded.standing_orders, \
                 next_action = excluded.next_action, \
                 updated_by = excluded.updated_by, \
                 updated_at = excluded.updated_at",
            )
            .bind(&merged.project)
            .bind(&merged.focus_now)
            .bind(&merged.watching_for)
            .bind(&merged.standing_orders)
            .bind(&merged.next_action)
            .bind(&merged.updated_by)
            .bind(merged.updated_at)
            .execute(&mut conn)
            .await?;
            Ok::<_, AppError>(merged)
        }
        .await;
        match outcome {
            Ok(record) => {
                db::commit(&mut conn).await?;
                CommandReply::ok(&serde_json::to_value(&record)?)
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }
    .await
    .into()
}

/// Read the current `coordinator_checkpoint` row for `project` (fail-open before v25).
pub async fn get_checkpoint(db_path: &str, project: Option<&str>) -> Reply {
    async {
        let project_slug = resolve_project(project);
        if !Path::new(db_path).try_exists()? {
            return CommandReply::ok(&serde_json::to_value(CheckpointRecord {
                project: project_slug,
                ..CheckpointRecord::default()
            })?);
        }
        let mut conn = db::open_reader(db_path).await?;
        let record = read_checkpoint_on_conn(&mut conn, &project_slug)
            .await?
            .unwrap_or(CheckpointRecord {
                project: project_slug,
                ..CheckpointRecord::default()
            });
        CommandReply::ok(&serde_json::to_value(&record)?)
    }
    .await
    .into()
}

pub(super) async fn read_checkpoint_on_conn(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Option<CheckpointRecord>, AppError> {
    if db::version(conn).await? < MIN_HANDOFF_SCHEMA_VERSION {
        return Ok(None);
    }
    let row = sqlx::query_as::<_, CheckpointRecord>(
        "SELECT project, focus_now, watching_for, standing_orders, next_action, updated_by, updated_at \
         FROM coordinator_checkpoint WHERE project = ?1",
    )
    .bind(project)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row)
}

/// List all coordinator failover profiles ordered by `priority ASC, id ASC`.
pub async fn list_profiles(db_path: &str) -> Reply {
    async {
        if !Path::new(db_path).try_exists()? {
            return CommandReply::ok(&json!({"profiles": []}));
        }
        let mut conn = db::open_reader(db_path).await?;
        let profiles = list_profiles_on_conn(&mut conn).await?;
        CommandReply::ok(&json!({"profiles": profiles}))
    }
    .await
    .into()
}

/// Insert or update a profile in `coordinator_profiles`, preserving any active cooldown.
pub async fn upsert_profile(db_path: &str, input: &UpsertProfileInput, now_secs: i64) -> Reply {
    async {
        let now = validate_nonnegative_ts(now_secs)?;
        let id = validate_profile_id(&input.id).map_err(|e| AppError::Invalid(e.to_string()))?;
        let label = validate_profile_label(&input.label).map_err(|e| AppError::Invalid(e.to_string()))?;
        let provider = validate_profile_provider(&input.provider).map_err(|e| AppError::Invalid(e.to_string()))?;
        let priority = validate_profile_priority(input.priority).map_err(|e| AppError::Invalid(e.to_string()))?;
        let model = input
            .model
            .as_deref()
            .map(sanitize_inline_text)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_PROFILE_MODEL.to_owned());
        let thinking = input
            .thinking
            .as_deref()
            .map(sanitize_inline_text)
            .unwrap_or_default();
        let mode_id = input
            .mode_id
            .as_deref()
            .map(sanitize_inline_text)
            .filter(|v| !v.is_empty())
            .unwrap_or_else(|| DEFAULT_PROFILE_MODE_ID.to_owned());
        let enabled = i64::from(input.enabled.unwrap_or(true));

        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let outcome = async {
            sqlx::query(
                "INSERT INTO coordinator_profiles \
                 (id, label, provider, model, thinking, mode_id, priority, enabled, cooldown_until, last_error, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 0, '', ?9) \
                 ON CONFLICT(id) DO UPDATE SET \
                 label = excluded.label, \
                 provider = excluded.provider, \
                 model = excluded.model, \
                 thinking = excluded.thinking, \
                 mode_id = excluded.mode_id, \
                 priority = excluded.priority, \
                 enabled = excluded.enabled, \
                 updated_at = excluded.updated_at",
            )
            .bind(&id)
            .bind(&label)
            .bind(&provider)
            .bind(&model)
            .bind(&thinking)
            .bind(&mode_id)
            .bind(priority)
            .bind(enabled)
            .bind(now)
            .execute(&mut conn)
            .await?;
            get_profile_on_conn(&mut conn, &id)
                .await?
                .ok_or_else(|| AppError::NotFound(format!("profile `{id}` not found after upsert")))
        }
        .await;
        match outcome {
            Ok(profile) => {
                db::commit(&mut conn).await?;
                CommandReply::ok(&serde_json::to_value(&profile)?)
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }
    .await
    .into()
}

/// Place a profile into cooldown until `cooldown_until` with a truncated `last_error`.
pub async fn set_profile_cooldown(
    db_path: &str,
    profile_id: &str,
    cooldown_until: i64,
    last_error: &str,
    now_secs: i64,
) -> Reply {
    async {
        let now = validate_nonnegative_ts(now_secs)?;
        let until = validate_nonnegative_ts(cooldown_until)?;
        let id = validate_profile_id(profile_id).map_err(|e| AppError::Invalid(e.to_string()))?;
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let outcome = async {
            set_profile_cooldown_on_conn(&mut conn, &id, until, last_error, now).await?;
            get_profile_on_conn(&mut conn, &id)
                .await?
                .ok_or_else(|| AppError::NotFound(format!("unknown profile `{id}`")))
        }
        .await;
        match outcome {
            Ok(profile) => {
                db::commit(&mut conn).await?;
                CommandReply::ok(&serde_json::to_value(&profile)?)
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }
    .await
    .into()
}

/// Clear a profile's active cooldown and last error immediately.
pub async fn clear_profile_cooldown(db_path: &str, profile_id: &str, now_secs: i64) -> Reply {
    async {
        let now = validate_nonnegative_ts(now_secs)?;
        let id = validate_profile_id(profile_id).map_err(|e| AppError::Invalid(e.to_string()))?;
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let outcome = async {
            clear_profile_cooldown_on_conn(&mut conn, &id, now).await?;
            get_profile_on_conn(&mut conn, &id)
                .await?
                .ok_or_else(|| AppError::NotFound(format!("unknown profile `{id}`")))
        }
        .await;
        match outcome {
            Ok(profile) => {
                db::commit(&mut conn).await?;
                CommandReply::ok(&serde_json::to_value(&profile)?)
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }
    .await
    .into()
}

pub(super) async fn list_profiles_on_conn(
    conn: &mut SqliteConnection,
) -> Result<Vec<ProfileRecord>, AppError> {
    if db::version(conn).await? < MIN_HANDOFF_SCHEMA_VERSION {
        return Ok(Vec::new());
    }
    let rows = sqlx::query_as::<_, ProfileDbRow>(
        "SELECT id, label, provider, model, thinking, mode_id, priority, enabled, \
         cooldown_until, last_error, updated_at \
         FROM coordinator_profiles ORDER BY priority ASC, id ASC",
    )
    .fetch_all(&mut *conn)
    .await?;
    Ok(rows.into_iter().map(ProfileRecord::from).collect())
}

pub(super) async fn get_profile_on_conn(
    conn: &mut SqliteConnection,
    profile_id: &str,
) -> Result<Option<ProfileRecord>, AppError> {
    if db::version(conn).await? < MIN_HANDOFF_SCHEMA_VERSION {
        return Ok(None);
    }
    let row = sqlx::query_as::<_, ProfileDbRow>(
        "SELECT id, label, provider, model, thinking, mode_id, priority, enabled, \
         cooldown_until, last_error, updated_at \
         FROM coordinator_profiles WHERE id = ?1",
    )
    .bind(profile_id)
    .fetch_optional(&mut *conn)
    .await?;
    Ok(row.map(ProfileRecord::from))
}

pub(super) async fn set_profile_cooldown_on_conn(
    conn: &mut SqliteConnection,
    profile_id: &str,
    cooldown_until: i64,
    last_error: &str,
    now_secs: i64,
) -> Result<(), AppError> {
    let trimmed_error = truncate_to_chars(
        &sanitize_inline_text(last_error),
        PROFILE_LAST_ERROR_MAX_CHARS,
    );
    let res = sqlx::query(
        "UPDATE coordinator_profiles \
         SET cooldown_until = ?1, last_error = ?2, updated_at = ?3 \
         WHERE id = ?4",
    )
    .bind(cooldown_until)
    .bind(&trimmed_error)
    .bind(now_secs)
    .bind(profile_id)
    .execute(&mut *conn)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!(
            "unknown profile `{profile_id}`"
        )));
    }
    Ok(())
}

pub(super) async fn clear_profile_cooldown_on_conn(
    conn: &mut SqliteConnection,
    profile_id: &str,
    now_secs: i64,
) -> Result<(), AppError> {
    let res = sqlx::query(
        "UPDATE coordinator_profiles \
         SET cooldown_until = 0, last_error = '', updated_at = ?1 \
         WHERE id = ?2",
    )
    .bind(now_secs)
    .bind(profile_id)
    .execute(&mut *conn)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!(
            "unknown profile `{profile_id}`"
        )));
    }
    Ok(())
}

/// Select the next eligible profile from the failover ring.
///
/// Skips disabled profiles and profiles currently in cooldown (`cooldown_until > now_secs`).
/// Prefers the next healthy profile in ring order after `from_profile` (wrapping around), and
/// falls back to `from_profile` only on routine rotations (`Owner` / `AgeHygiene`) when healthy.
pub(super) async fn pick_next_healthy_profile(
    conn: &mut SqliteConnection,
    from_profile: &str,
    requested_profile: Option<&str>,
    trigger: HandoffTrigger,
    now_secs: i64,
) -> Result<Option<ProfileRecord>, AppError> {
    let profiles = list_profiles_on_conn(conn).await?;
    let is_healthy = |p: &ProfileRecord| p.enabled && p.cooldown_until <= now_secs;

    if let Some(requested) = requested_profile.map(str::trim).filter(|s| !s.is_empty()) {
        return Ok(profiles
            .into_iter()
            .find(|p| p.id == requested && is_healthy(p)));
    }

    if let Some(from_idx) = profiles.iter().position(|p| p.id == from_profile) {
        let len = profiles.len();
        for offset in 1..len {
            let candidate = &profiles[(from_idx + offset) % len];
            if is_healthy(candidate) {
                return Ok(Some(candidate.clone()));
            }
        }
        if !trigger.is_failure_failover() && is_healthy(&profiles[from_idx]) {
            return Ok(Some(profiles[from_idx].clone()));
        }
        return Ok(None);
    }

    Ok(profiles.into_iter().find(is_healthy))
}

/// Enqueue a new coordinator handoff request in `coordinator_handoffs`.
pub async fn enqueue_handoff(db_path: &str, input: &EnqueueHandoffInput, now_secs: i64) -> Reply {
    async {
        let now = validate_nonnegative_ts(now_secs)?;
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let outcome = enqueue_handoff_on_conn(&mut conn, input, now).await;
        match outcome {
            Ok(record) => {
                db::commit(&mut conn).await?;
                CommandReply::ok(&serde_json::to_value(&record)?)
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }
    .await
    .into()
}

pub(super) async fn enqueue_handoff_on_conn(
    conn: &mut SqliteConnection,
    input: &EnqueueHandoffInput,
    now_secs: i64,
) -> Result<HandoffRecord, AppError> {
    let project = resolve_project(input.project.as_deref());
    let latest = latest_handoff_on_conn(conn, &project).await?;
    if let Some(existing) = latest.as_ref()
        && existing.phase.is_in_flight()
    {
        return Err(AppError::Conflict(format!(
            "handoff already in progress (phase={})",
            existing.phase
        )));
    }

    let (active_term, pending_term) = handoffs::load_active_and_candidate(conn).await?;
    let active_gen = active_term.as_ref().map_or(0, |t| t.generation);
    if let Some(expected) = input.expected_generation
        && expected != active_gen
    {
        return Err(AppError::Conflict(format!(
            "stale generation {expected}: active generation is {active_gen}"
        )));
    }

    let requested_profile = input
        .target_profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(validate_profile_id)
        .transpose()
        .map_err(|e| AppError::Invalid(e.to_string()))?;
    if let Some(ref target) = requested_profile {
        let found = get_profile_on_conn(conn, target)
            .await?
            .ok_or_else(|| AppError::Invalid(format!("unknown target profile `{target}`")))?;
        if !found.enabled {
            return Err(AppError::Conflict(format!(
                "target profile `{target}` is disabled"
            )));
        }
        if input.force && found.cooldown_until > now_secs {
            clear_profile_cooldown_on_conn(conn, target, now_secs).await?;
        }
    }

    let from_session = input
        .from_session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| active_term.as_ref().map(|t| t.session.clone()))
        .or_else(|| latest.as_ref().map(|h| h.from_session.clone()))
        .unwrap_or_default();
    let profiles = list_profiles_on_conn(conn).await?;
    let from_profile = input
        .from_profile
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .or_else(|| {
            latest
                .as_ref()
                .map(|h| h.from_profile.clone())
                .filter(|p| !p.is_empty())
        })
        .or_else(|| profiles.first().map(|p| p.id.clone()))
        .unwrap_or_default();
    let auto_enabled = latest.as_ref().map_or(0_i64, |h| i64::from(h.auto_enabled));
    let hygiene_interval_secs = latest
        .as_ref()
        .map_or(DEFAULT_HYGIENE_INTERVAL_SECS, |h| h.hygiene_interval_secs);
    let latest_term_gen = pending_term
        .as_ref()
        .or(active_term.as_ref())
        .map_or(0, |t| t.generation);
    let next_generation = latest_term_gen.saturating_add(1);
    let operation_id = Uuid::new_v4().to_string();

    sqlx::query(
        "INSERT INTO coordinator_handoffs \
         (project, generation, operation_id, from_session, to_session, to_runtime_id, \
          from_profile, to_profile, trigger, phase, auto_enabled, hygiene_interval_secs, \
          force_immediate, lease_owner, lease_until, attempt, problem, created_at, updated_at) \
         VALUES (?1, ?2, ?3, ?4, '', '', ?5, ?6, ?7, 'queued', ?8, ?9, ?10, '', 0, 1, '', ?11, ?11)",
    )
    .bind(&project)
    .bind(next_generation)
    .bind(&operation_id)
    .bind(&from_session)
    .bind(&from_profile)
    .bind(requested_profile.as_deref().unwrap_or(""))
    .bind(input.trigger.as_str())
    .bind(auto_enabled)
    .bind(hygiene_interval_secs)
    .bind(i64::from(input.force))
    .bind(now_secs)
    .execute(&mut *conn)
    .await?;

    latest_handoff_on_conn(conn, &project)
        .await?
        .ok_or_else(|| AppError::NotFound("handoff row missing after enqueue".into()))
}

/// Update `auto_enabled` and optional `hygiene_interval_secs` policy for `project`.
pub async fn set_auto_policy(db_path: &str, input: &AutoPolicyInput, now_secs: i64) -> Reply {
    async {
        let now = validate_nonnegative_ts(now_secs)?;
        let project = resolve_project(input.project.as_deref());
        let validated_interval = input
            .hygiene_interval_secs
            .map(validate_hygiene_interval)
            .transpose()
            .map_err(|e| AppError::Invalid(e.to_string()))?;

        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let outcome = async {
            if let Some(latest) = latest_handoff_on_conn(&mut conn, &project).await? {
                let interval = validated_interval.unwrap_or(latest.hygiene_interval_secs);
                sqlx::query(
                    "UPDATE coordinator_handoffs \
                     SET auto_enabled = ?1, hygiene_interval_secs = ?2, updated_at = ?3 \
                     WHERE id = ?4",
                )
                .bind(i64::from(input.automatic))
                .bind(interval)
                .bind(now)
                .bind(latest.id)
                .execute(&mut conn)
                .await?;
            } else {
                let (active_term, _) = handoffs::load_active_and_candidate(&mut conn).await?;
                let profiles = list_profiles_on_conn(&mut conn).await?;
                let interval = validated_interval.unwrap_or(DEFAULT_HYGIENE_INTERVAL_SECS);
                let op_id = format!("policy-{project}-{}", Uuid::new_v4());
                sqlx::query(
                    "INSERT INTO coordinator_handoffs \
                     (project, generation, operation_id, from_session, to_session, to_runtime_id, \
                      from_profile, to_profile, trigger, phase, auto_enabled, hygiene_interval_secs, \
                      force_immediate, lease_owner, lease_until, attempt, problem, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, '', '', ?5, '', 'owner', 'active', ?6, ?7, 0, '', 0, 0, '', ?8, ?8)",
                )
                .bind(&project)
                .bind(active_term.as_ref().map_or(0, |t| t.generation))
                .bind(&op_id)
                .bind(active_term.as_ref().map_or("", |t| t.session.as_str()))
                .bind(profiles.first().map_or("", |p| p.id.as_str()))
                .bind(i64::from(input.automatic))
                .bind(interval)
                .bind(now)
                .execute(&mut conn)
                .await?;
            }
            build_continuity_view_on_conn(&mut conn, &project, now).await
        }
        .await;
        match outcome {
            Ok(view) => {
                db::commit(&mut conn).await?;
                CommandReply::ok(&serde_json::to_value(&view)?)
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }
    .await
    .into()
}

/// Candidate liveness handshake: validates candidate authorization and moves `awaiting_accept`
/// into `flipping` so the supervisor executes the atomic cutover.
pub async fn accept_handoff(db_path: &str, input: &AcceptHandoffInput, now_secs: i64) -> Reply {
    async {
        let now = validate_nonnegative_ts(now_secs)?;
        let project = resolve_project(input.project.as_deref());
        let mut conn = db::open_writer(db_path).await?;
        db::begin_immediate(&mut conn).await?;
        let outcome = async {
            let latest = latest_handoff_on_conn(&mut conn, &project)
                .await?
                .ok_or_else(|| AppError::NotFound("no handoff in progress".into()))?;
            if latest.phase != HandoffPhase::AwaitingAccept {
                return Err(AppError::Conflict(format!(
                    "handoff is in phase `{}`, expected `awaiting_accept`",
                    latest.phase
                )));
            }
            if latest.operation_id != input.operation_id
                || latest.to_session != input.session
                || latest.generation != input.generation
            {
                return Err(AppError::Denied(
                    "candidate session, generation, or operation_id mismatch".into(),
                ));
            }
            let binding = super::Coordinator::bind(input.session.clone(), input.generation);
            let access = handoffs::authorize_on_conn(&mut conn, &binding, now).await?;
            if access != Access::Candidate {
                return Err(AppError::Denied(
                    "caller does not hold candidate authority".into(),
                ));
            }
            mark_flipping(&mut conn, latest.id, now).await?;
            latest_handoff_on_conn(&mut conn, &project)
                .await?
                .ok_or_else(|| AppError::NotFound("handoff row missing after accept".into()))
        }
        .await;
        match outcome {
            Ok(record) => {
                db::commit(&mut conn).await?;
                CommandReply::ok(&serde_json::to_value(&record)?)
            }
            Err(err) => {
                db::rollback(&mut conn).await?;
                Err(err)
            }
        }
    }
    .await
    .into()
}

/// Read the Owner Board `operations.continuity` view (fail-open on missing or pre-v25 DBs).
pub async fn read_continuity_view(db_path: &str, project: Option<&str>, now_secs: i64) -> Reply {
    async {
        let now = validate_nonnegative_ts(now_secs)?;
        let project_slug = resolve_project(project);
        if !Path::new(db_path).try_exists()? {
            return CommandReply::ok(&Value::Null);
        }
        let mut conn = db::open_reader(db_path).await?;
        if db::version(&mut conn).await? < MIN_HANDOFF_SCHEMA_VERSION {
            return CommandReply::ok(&Value::Null);
        }
        let view = build_continuity_view_on_conn(&mut conn, &project_slug, now).await?;
        CommandReply::ok(&serde_json::to_value(&view)?)
    }
    .await
    .into()
}

pub(super) async fn build_continuity_view_on_conn(
    conn: &mut SqliteConnection,
    project: &str,
    now_secs: i64,
) -> Result<ContinuityView, AppError> {
    let latest = latest_handoff_on_conn(conn, project).await?;
    let profiles = list_profiles_on_conn(conn).await?;
    let (active_term, _) = handoffs::load_active_and_candidate(conn).await?;

    let phase = latest.as_ref().map_or(HandoffPhase::Active, |h| h.phase);
    let automatic = latest.as_ref().is_some_and(|h| h.auto_enabled);
    let hygiene_interval_secs = latest
        .as_ref()
        .map_or(DEFAULT_HYGIENE_INTERVAL_SECS, |h| h.hygiene_interval_secs);
    let generation = match phase {
        HandoffPhase::Active => active_term
            .as_ref()
            .map(|t| t.generation)
            .or_else(|| latest.as_ref().map(|h| h.generation))
            .unwrap_or(0),
        _ => latest.as_ref().map_or(0, |h| h.generation),
    };
    let active_profile = latest
        .as_ref()
        .map(|h| h.from_profile.clone())
        .filter(|p| !p.is_empty())
        .or_else(|| {
            profiles
                .iter()
                .find(|p| p.enabled && p.cooldown_until <= now_secs)
                .map(|p| p.id.clone())
        });
    let target_profile = latest
        .as_ref()
        .filter(|h| h.phase.is_in_flight())
        .map(|h| h.to_profile.clone())
        .filter(|p| !p.is_empty());
    let trigger = latest.as_ref().map_or(HandoffTrigger::Owner, |h| h.trigger);
    let problem = latest
        .as_ref()
        .map(|h| h.problem.clone())
        .filter(|p| !p.is_empty());
    let label = active_profile
        .as_deref()
        .and_then(|id| profiles.iter().find(|p| p.id == id))
        .or_else(|| profiles.first())
        .map_or_else(|| "Coordinator".to_owned(), |p| p.label.clone());
    let next = if automatic {
        active_term.as_ref().map(|t| {
            t.activated
                .unwrap_or(t.nominated)
                .saturating_add(hygiene_interval_secs)
                .saturating_mul(1_000)
        })
    } else {
        None
    };

    let policy = compute_policy_digest(&profiles, hygiene_interval_secs);
    let profile_views = profiles
        .into_iter()
        .map(|p| {
            let status = if !p.enabled {
                ProfileStatus::Disabled
            } else if p.cooldown_until > now_secs {
                ProfileStatus::Cooldown
            } else if active_profile.as_deref() == Some(p.id.as_str()) {
                ProfileStatus::Active
            } else {
                ProfileStatus::Ready
            };
            ProfileView {
                id: p.id,
                label: p.label,
                provider: p.provider,
                priority: p.priority,
                status,
                cooldown_until: p.cooldown_until,
                last_error: p.last_error,
            }
        })
        .collect();

    Ok(ContinuityView {
        phase,
        policy,
        label,
        minutes: hygiene_interval_secs / 60,
        automatic,
        hygiene_interval_secs,
        generation,
        active_profile,
        target_profile,
        trigger,
        problem,
        pass: None,
        next,
        attempt: latest.as_ref().map_or(0, |h| h.attempt),
        updated_at: latest.as_ref().map_or(0, |h| h.updated_at),
        profiles: profile_views,
    })
}

fn compute_policy_digest(profiles: &[ProfileRecord], hygiene_interval_secs: i64) -> String {
    let mut hasher = Sha256::new();
    hasher.update(hygiene_interval_secs.to_le_bytes());
    for profile in profiles {
        hasher.update(profile.id.as_bytes());
        hasher.update(b":");
        hasher.update(profile.priority.to_le_bytes());
        hasher.update(b":");
        hasher.update([u8::from(profile.enabled)]);
        hasher.update(b";");
    }
    let hex_digest = hex::encode(hasher.finalize());
    format!("ring:v1:{}", &hex_digest[..8])
}

pub(super) async fn latest_handoff_on_conn(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Option<HandoffRecord>, AppError> {
    if db::version(conn).await? < MIN_HANDOFF_SCHEMA_VERSION {
        return Ok(None);
    }
    let row = sqlx::query_as::<_, HandoffDbRow>(
        "SELECT id, project, generation, operation_id, from_session, to_session, to_runtime_id, \
         from_profile, to_profile, trigger, phase, auto_enabled, hygiene_interval_secs, \
         force_immediate, lease_owner, lease_until, attempt, problem, created_at, updated_at \
         FROM coordinator_handoffs WHERE project = ?1 ORDER BY id DESC LIMIT 1",
    )
    .bind(project)
    .fetch_optional(&mut *conn)
    .await?;
    row.map(HandoffRecord::try_from).transpose()
}

pub(super) async fn count_recent_failed_attempts_on_conn(
    conn: &mut SqliteConnection,
    project: &str,
    since_secs: i64,
) -> Result<usize, AppError> {
    if db::version(conn).await? < MIN_HANDOFF_SCHEMA_VERSION {
        return Ok(0);
    }
    let total: i64 = sqlx::query_scalar(
        "SELECT COALESCE(SUM(CASE WHEN attempt > 0 THEN attempt ELSE 1 END), 0) \
         FROM coordinator_handoffs \
         WHERE project = ?1 AND phase = 'failed' AND updated_at >= ?2",
    )
    .bind(project)
    .bind(since_secs)
    .fetch_one(&mut *conn)
    .await?;
    Ok(usize::try_from(total.max(0)).unwrap_or(usize::MAX))
}

pub(super) async fn claim_lease_on_conn(
    conn: &mut SqliteConnection,
    id: i64,
    lease_owner: &str,
    now_secs: i64,
    lease_secs: i64,
) -> Result<bool, AppError> {
    let lease_until = now_secs.saturating_add(lease_secs);
    let res = sqlx::query(
        "UPDATE coordinator_handoffs \
         SET lease_owner = ?1, lease_until = ?2 \
         WHERE id = ?3 AND (lease_until <= ?4 OR lease_owner = ?1)",
    )
    .bind(lease_owner)
    .bind(lease_until)
    .bind(id)
    .bind(now_secs)
    .execute(&mut *conn)
    .await?;
    Ok(res.rows_affected() == 1)
}

pub(super) async fn release_lease_on_conn(
    conn: &mut SqliteConnection,
    id: i64,
    lease_owner: &str,
    problem: Option<&str>,
    now_secs: i64,
) -> Result<(), AppError> {
    if let Some(note) = problem {
        sqlx::query(
            "UPDATE coordinator_handoffs \
             SET lease_owner = '', lease_until = 0, problem = ?1, updated_at = ?2 \
             WHERE id = ?3 AND lease_owner = ?4",
        )
        .bind(note)
        .bind(now_secs)
        .bind(id)
        .bind(lease_owner)
        .execute(&mut *conn)
        .await?;
    } else {
        sqlx::query(
            "UPDATE coordinator_handoffs \
             SET lease_owner = '', lease_until = 0 \
             WHERE id = ?1 AND lease_owner = ?2",
        )
        .bind(id)
        .bind(lease_owner)
        .execute(&mut *conn)
        .await?;
    }
    Ok(())
}

pub(super) async fn mark_spawning(
    conn: &mut SqliteConnection,
    params: MarkSpawning<'_>,
) -> Result<(), AppError> {
    let lease_until = params.now_secs.saturating_add(params.lease_secs);
    let res = sqlx::query(
        "UPDATE coordinator_handoffs \
         SET phase = 'spawning', generation = ?1, to_profile = ?2, operation_id = ?3, \
             trigger = ?4, lease_owner = ?5, lease_until = ?6, problem = '', updated_at = ?7 \
         WHERE id = ?8 AND lease_owner = ?5",
    )
    .bind(params.generation)
    .bind(params.to_profile)
    .bind(params.operation_id)
    .bind(params.trigger.as_str())
    .bind(params.lease_owner)
    .bind(lease_until)
    .bind(params.now_secs)
    .bind(params.id)
    .execute(&mut *conn)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::Conflict(
            "lost handoff lease before spawning".into(),
        ));
    }
    Ok(())
}

pub(super) async fn mark_booting(
    conn: &mut SqliteConnection,
    id: i64,
    lease_owner: &str,
    to_session: &str,
    to_runtime_id: &str,
    now_secs: i64,
) -> Result<(), AppError> {
    let res = sqlx::query(
        "UPDATE coordinator_handoffs \
         SET phase = 'booting', to_session = ?1, to_runtime_id = ?2, \
             lease_owner = '', lease_until = 0, problem = '', updated_at = ?3 \
         WHERE id = ?4 AND lease_owner = ?5",
    )
    .bind(to_session)
    .bind(to_runtime_id)
    .bind(now_secs)
    .bind(id)
    .bind(lease_owner)
    .execute(&mut *conn)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::Conflict(
            "lost handoff lease before booting".into(),
        ));
    }
    Ok(())
}

pub(super) async fn mark_awaiting_accept(
    conn: &mut SqliteConnection,
    id: i64,
    lease_owner: &str,
    now_secs: i64,
) -> Result<(), AppError> {
    let res = sqlx::query(
        "UPDATE coordinator_handoffs \
         SET phase = 'awaiting_accept', lease_owner = '', lease_until = 0, \
             problem = '', updated_at = ?1 \
         WHERE id = ?2 AND lease_owner = ?3",
    )
    .bind(now_secs)
    .bind(id)
    .bind(lease_owner)
    .execute(&mut *conn)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::Conflict(
            "lost handoff lease before awaiting_accept".into(),
        ));
    }
    Ok(())
}

pub(super) async fn mark_flipping(
    conn: &mut SqliteConnection,
    id: i64,
    now_secs: i64,
) -> Result<(), AppError> {
    let res = sqlx::query(
        "UPDATE coordinator_handoffs \
         SET phase = 'flipping', lease_owner = '', lease_until = 0, \
             problem = '', updated_at = ?1 \
         WHERE id = ?2 AND phase = 'awaiting_accept'",
    )
    .bind(now_secs)
    .bind(id)
    .execute(&mut *conn)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::Conflict(
            "handoff is no longer awaiting accept".into(),
        ));
    }
    Ok(())
}

pub(super) async fn mark_active(
    conn: &mut SqliteConnection,
    id: i64,
    generation: i64,
    new_session: &str,
    new_profile: &str,
    now_secs: i64,
) -> Result<(), AppError> {
    let res = sqlx::query(
        "UPDATE coordinator_handoffs \
         SET phase = 'active', generation = ?1, from_session = ?2, from_profile = ?3, \
             to_session = '', to_runtime_id = '', to_profile = '', \
             lease_owner = '', lease_until = 0, problem = '', updated_at = ?4 \
         WHERE id = ?5",
    )
    .bind(generation)
    .bind(new_session)
    .bind(new_profile)
    .bind(now_secs)
    .bind(id)
    .execute(&mut *conn)
    .await?;
    if res.rows_affected() == 0 {
        return Err(AppError::NotFound(format!("handoff row {id} not found")));
    }
    Ok(())
}

pub(super) async fn mark_failed(
    conn: &mut SqliteConnection,
    id: i64,
    problem: &str,
    now_secs: i64,
) -> Result<(), AppError> {
    let clean_problem = truncate_to_chars(&sanitize_inline_text(problem), 240);
    sqlx::query(
        "UPDATE coordinator_handoffs \
         SET phase = 'failed', to_session = '', to_runtime_id = '', \
             lease_owner = '', lease_until = 0, problem = ?1, updated_at = ?2 \
         WHERE id = ?3",
    )
    .bind(&clean_problem)
    .bind(now_secs)
    .bind(id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}

pub(super) async fn requeue_after_failure(
    conn: &mut SqliteConnection,
    params: RequeueFailure<'_>,
) -> Result<(), AppError> {
    let clean_problem = truncate_to_chars(&sanitize_inline_text(params.problem), 240);
    sqlx::query(
        "UPDATE coordinator_handoffs \
         SET phase = 'queued', trigger = ?1, operation_id = ?2, \
             to_session = '', to_runtime_id = '', to_profile = '', \
             attempt = attempt + 1, lease_owner = '', lease_until = 0, \
             problem = ?3, updated_at = ?4 \
         WHERE id = ?5",
    )
    .bind(params.trigger.as_str())
    .bind(params.next_operation_id)
    .bind(&clean_problem)
    .bind(params.now_secs)
    .bind(params.id)
    .execute(&mut *conn)
    .await?;
    Ok(())
}
