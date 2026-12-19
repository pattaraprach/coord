//! Single-writer `SQLite` store, CLI handler, and owner action coordinator for Coord Studies.
//!
//! This module is the sole permitted writer of `studies` and `study_findings` (enforced by
//! `crates/intake/tests/ownership.rs`). Pre-v24 databases degrade gracefully on read.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
use std::path::Path;
use std::str::FromStr as _;

use coord_domain::{
    STUDY_VISUAL_MAX_BYTES, StudyDomain, StudyFindingSeverity, StudyFindingStatus, StudyHtmlTheme,
    StudyKind, StudyStatus, validate_artifact_path, validate_finding_texts, validate_study_id,
    validate_study_recommendation, validate_study_summary, validate_study_title,
    validate_study_visual,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::SqliteConnection;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::coordinator_registry::{
    extract_session_uuid, normalize_coordinator_name, resolve_owner_coordinator_attribution,
};
use super::legacy_import::resolve_project;
use super::oq_rich::oq_cli_rich;
use super::studies_html::{
    FindingHtmlInput, RenderedStudyDocument, StudyHtmlInput, render_study_document,
};
use super::tracker_cli::work_cli;

/// Minimum `PRAGMA user_version` containing `studies` and `study_findings`.
const MIN_STUDIES_SCHEMA_VERSION: i64 = 24;
/// Minimum `PRAGMA user_version` containing `studies.owner_coordinator` attribution columns.
const MIN_STUDY_ATTRIBUTION_SCHEMA_VERSION: i64 = 28;
/// Maximum UTF-8 byte length read from `--from-json` findings files (128 KiB).
const MAX_FINDINGS_JSON_BYTES: usize = 128 * 1024;
/// Maximum character length of auto-created owner question body text (well under 350 cap).
const MAX_AUTO_QUESTION_BODY_CHARS: usize = 280;

/// Controls whether study detail JSON includes the parsed `visual` payload.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum VisualMode {
    /// Include `"visual"` as a parsed JSON object or `null`.
    #[default]
    Include,
    /// Omit `"visual"` to keep coordinator read responses compact.
    Omit,
}

/// Controls whether `list_studies` excludes terminal statuses (`completed`, `superseded`, `archived`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum OpenOnlyFilter {
    /// Return studies in any status.
    #[default]
    All,
    /// Exclude terminal statuses (`completed`, `superseded`, `archived`).
    OpenOnly,
}

/// Error returned when rendering a standalone HTML study document.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StudyDocumentError {
    /// The study ID does not exist (or the database predates migration `0024`).
    #[error("{0}")]
    NotFound(String),
    /// Invalid study ID or theme parameter.
    #[error("{0}")]
    Invalid(String),
    /// Storage or unexpected I/O failure.
    #[error("{0}")]
    Unavailable(String),
}

/// Query filters for [`list_studies`].
#[derive(Debug, Clone, Default)]
pub struct StudyListFilter {
    /// Optional explicit repository slug (`owner/repo`). Defaults via [`resolve_project`].
    pub project: Option<String>,
    /// Optional kind filter (`audit`, `plan`, `research`).
    pub kind: Option<String>,
    /// Optional domain filter (`ci`, `architecture`, `tooling`, `database`, `security`, `performance`, `product`, `ux`).
    pub domain: Option<String>,
    /// Optional status filter.
    pub status: Option<String>,
    /// Optional case-insensitive substring query across metadata and findings.
    pub q: Option<String>,
    /// Whether to exclude terminal statuses.
    pub open_only: OpenOnlyFilter,
    /// Optional maximum number of items returned.
    pub limit: Option<usize>,
}

/// Input payload for creating a new study via [`create_study`].
#[derive(Debug, Clone, Default)]
pub struct CreateStudyInput {
    /// Optional explicit repository slug (`owner/repo`). Defaults via [`resolve_project`].
    pub project: Option<String>,
    /// Study kind (`audit`, `plan`, `research`).
    pub kind: String,
    /// Study domain.
    pub domain: String,
    /// Non-empty study title (`<= 160` chars).
    pub title: String,
    /// Original owner request or commissioning prompt.
    pub owner_request: String,
    /// Optional assigned worker label. When non-empty, initial status becomes `in_progress`.
    pub assigned_worker: Option<String>,
    /// Initial linked task IDs (`W####`).
    pub linked_tasks: Vec<String>,
    /// Initial linked PR numbers.
    pub linked_prs: Vec<i64>,
    /// Initial linked issue keys (e.g. `ERP-123`).
    pub linked_issues: Vec<String>,
    /// Initial linked ADR references.
    pub linked_adrs: Vec<String>,
    /// Initial linked owner question references.
    pub linked_questions: Vec<String>,
    /// Optional owning coordinator name (defaults to `COORD_COORDINATOR_NAME` or `"main"`).
    pub owner_coordinator: Option<String>,
    /// Optional owning coordinator Paseo session UUID (defaults to `COORD_PASEO_AGENT`).
    pub owner_coordinator_session: Option<String>,
}

/// Partial update payload for [`update_study`].
#[derive(Debug, Clone, Default)]
pub struct UpdateStudyInput {
    /// Optional lifecycle status transition.
    pub status: Option<String>,
    /// Optional replacement title (`<= 160` chars).
    pub title: Option<String>,
    /// Optional replacement executive summary (`<= 280` chars).
    pub executive_summary: Option<String>,
    /// Optional replacement recommendation (`<= 220` chars).
    pub recommendation: Option<String>,
    /// Optional replacement owner request text.
    pub owner_request: Option<String>,
    /// Optional replacement assigned worker label.
    pub assigned_worker: Option<String>,
    /// Optional replacement reviewer label.
    pub reviewer: Option<String>,
    /// Optional replacement relative artifact path.
    pub artifact_path: Option<String>,
    /// Optional replacement artifact catalog file ID.
    pub artifact_file_id: Option<String>,
    /// Optional replacement raw `coord.study_visual.v1` JSON string.
    pub visual_json: Option<String>,
    /// Optional replacement `superseded_by` study ID.
    pub superseded_by: Option<String>,
    /// Optional replacement owning coordinator name (normalized lowercase).
    pub owner_coordinator: Option<String>,
    /// Optional replacement owning coordinator Paseo session UUID.
    pub owner_coordinator_session: Option<String>,
}

/// Input payload for adding or upserting one structured finding via [`add_study_findings`].
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AddFindingInput {
    /// Short finding code unique within the study (e.g. `C1`, `D2`).
    pub code: String,
    /// Severity (`critical`, `high`, `medium`, `low`, `info`).
    pub severity: String,
    /// Scannable finding title (`<= 140` chars).
    pub title: String,
    /// Supporting evidence citing files/logs/metrics (`<= 320` chars).
    #[serde(default)]
    pub evidence: String,
    /// Proposed remediation (`<= 320` chars).
    #[serde(default, alias = "fix")]
    pub proposed_fix: String,
    /// Optional initial finding status (defaults to `open`).
    #[serde(default)]
    pub status: Option<String>,
    /// Optional linked `W####` task ID.
    #[serde(default, alias = "task")]
    pub linked_task_id: Option<String>,
    /// Optional linked PR number.
    #[serde(default, alias = "pr")]
    pub linked_pr: Option<i64>,
    /// Optional linked owner question ref.
    #[serde(default, alias = "question")]
    pub linked_question_ref: Option<String>,
}

/// Partial update payload for [`set_study_finding`].
#[derive(Debug, Clone, Default)]
pub struct SetFindingInput {
    /// Optional replacement status (`open`, `accepted`, `tasked`, `fixed`, `wontfix`).
    pub status: Option<String>,
    /// Optional replacement severity.
    pub severity: Option<String>,
    /// Optional replacement title (`<= 140` chars).
    pub title: Option<String>,
    /// Optional replacement evidence (`<= 320` chars).
    pub evidence: Option<String>,
    /// Optional replacement proposed fix (`<= 320` chars).
    pub proposed_fix: Option<String>,
    /// Optional linked `W####` task ID.
    pub linked_task_id: Option<String>,
    /// Optional linked PR number.
    pub linked_pr: Option<i64>,
    /// Optional linked owner question reference.
    pub linked_question_ref: Option<String>,
}

/// Execution graph link additions for [`link_study`].
#[derive(Debug, Clone, Default)]
pub struct StudyLinksInput {
    /// Task IDs (`W####`) to append.
    pub tasks: Vec<String>,
    /// PR numbers to append.
    pub prs: Vec<i64>,
    /// Issue keys to append.
    pub issues: Vec<String>,
    /// ADR IDs to append.
    pub adrs: Vec<String>,
    /// Owner question references to append.
    pub questions: Vec<String>,
}

/// Owner Board decision request for [`apply_owner_study_decision`].
#[derive(Debug, Clone, Default)]
pub struct OwnerDecisionInput {
    /// Decision verb (`accept`, `request_revision`, `archive`, `supersede`, or `complete`).
    pub decision: String,
    /// Optional owner review note.
    pub note: Option<String>,
    /// Target replacement study ID when `decision == "supersede"`.
    pub superseded_by: Option<String>,
}

/// Owner Board finding action request for [`apply_owner_finding_action`].
#[derive(Debug, Clone, Default)]
pub struct OwnerFindingActionInput {
    /// Action verb (`accept_create_task`, `ask_question`, `wontfix`, `fixed`, `reopen`).
    pub action: String,
    /// Optional owner note attached to the created task or question.
    pub note: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct StudyRow {
    id: String,
    project: String,
    kind: String,
    domain: String,
    status: String,
    title: String,
    executive_summary: String,
    recommendation: String,
    owner_request: String,
    assigned_worker: String,
    reviewer: String,
    artifact_path: String,
    artifact_file_id: String,
    visual_json: String,
    html_digest: String,
    superseded_by: String,
    linked_tasks_json: String,
    linked_prs_json: String,
    linked_issues_json: String,
    linked_adrs_json: String,
    linked_questions_json: String,
    created_at: i64,
    updated_at: i64,
    reviewed_at: Option<i64>,
    owner_coordinator: Option<String>,
    owner_coordinator_session: Option<String>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
struct FindingRow {
    id: i64,
    study_id: String,
    code: String,
    severity: String,
    title: String,
    evidence: String,
    proposed_fix: String,
    status: String,
    linked_task_id: String,
    linked_pr: Option<i64>,
    linked_question_ref: String,
    updated_at: i64,
}

#[derive(Debug, Clone, Default)]
struct FindingsSummary {
    total: usize,
    resolved: usize,
    open_critical: usize,
    open_high: usize,
    unstaffed_accepted_p0_p1: usize,
}

/// Dispatch `coord <DB> study ...` CLI commands against `coord.sqlite`.
pub async fn study_cli(db_path: &str, args: &[String], now_secs: i64) -> Reply {
    run_study_cli(db_path, args, now_secs).await.into()
}

/// List studies and project KPI counts from `SQLite` (degrades gracefully on pre-v24 databases).
pub async fn list_studies(db_path: &str, filter: &StudyListFilter) -> Reply {
    list_studies_inner(db_path, filter).await.into()
}

/// Fetch one full study detail payload by ID (degrades gracefully on pre-v24 databases).
pub async fn get_study(db_path: &str, id: &str, visual_mode: VisualMode) -> Reply {
    get_study_inner(db_path, id, visual_mode).await.into()
}

/// Create a new study with sequentially minted ID inside `BEGIN IMMEDIATE`.
pub async fn create_study(db_path: &str, input: &CreateStudyInput, now_secs: i64) -> Reply {
    create_study_inner(db_path, input, now_secs).await.into()
}

/// Partially update an existing study, enforcing digestibility caps and `ready_for_review` gates.
pub async fn update_study(
    db_path: &str,
    id: &str,
    patch: &UpdateStudyInput,
    now_secs: i64,
) -> Reply {
    update_study_inner(db_path, id, patch, now_secs)
        .await
        .into()
}

/// Add or upsert one or more structured findings on a study and recompute `html_digest`.
pub async fn add_study_findings(
    db_path: &str,
    study_id: &str,
    findings: &[AddFindingInput],
    now_secs: i64,
) -> Reply {
    add_study_findings_inner(db_path, study_id, findings, now_secs)
        .await
        .into()
}

/// Update one structured finding by `(study_id, code)` and recompute `html_digest`.
pub async fn set_study_finding(
    db_path: &str,
    study_id: &str,
    code: &str,
    patch: &SetFindingInput,
    now_secs: i64,
) -> Reply {
    set_study_finding_inner(db_path, study_id, code, patch, now_secs)
        .await
        .into()
}

/// Idempotently append execution graph links to a study and recompute `html_digest`.
pub async fn link_study(
    db_path: &str,
    study_id: &str,
    links: &StudyLinksInput,
    now_secs: i64,
) -> Reply {
    link_study_inner(db_path, study_id, links, now_secs)
        .await
        .into()
}

/// Mark `old_id` as `superseded` pointing to `new_id` and recompute `html_digest`.
pub async fn supersede_study(db_path: &str, old_id: &str, new_id: &str, now_secs: i64) -> Reply {
    supersede_study_inner(db_path, old_id, new_id, now_secs)
        .await
        .into()
}

/// Apply an Owner Board review decision (`accept`, `request_revision`, `archive`, `supersede`).
pub async fn apply_owner_study_decision(
    db_path: &str,
    id: &str,
    input: &OwnerDecisionInput,
    now_secs: i64,
) -> Reply {
    apply_owner_study_decision_inner(db_path, id, input, now_secs)
        .await
        .into()
}

/// Apply an Owner Board finding action (`accept_create_task`, `ask_question`, `wontfix`, `fixed`, `reopen`).
pub async fn apply_owner_finding_action(
    db_path: &str,
    id: &str,
    code: &str,
    input: &OwnerFindingActionInput,
    now_secs: i64,
) -> Reply {
    apply_owner_finding_action_inner(db_path, id, code, input, now_secs)
        .await
        .into()
}

/// Render a study as a deterministic, CSP-safe standalone HTML document with its SHA-256 digest.
///
/// # Errors
///
/// Returns [`StudyDocumentError::NotFound`] when the database predates v24 or the study does not
/// exist, [`StudyDocumentError::Invalid`] for a malformed study ID, or
/// [`StudyDocumentError::Unavailable`] on database read failure.
pub async fn render_study_document_html(
    db_path: &str,
    id: &str,
    theme: StudyHtmlTheme,
) -> Result<RenderedStudyDocument, StudyDocumentError> {
    let study_id = validate_study_id(id).map_err(StudyDocumentError::Invalid)?;
    if !Path::new(db_path)
        .try_exists()
        .map_err(|e| StudyDocumentError::Unavailable(e.to_string()))?
    {
        return Err(StudyDocumentError::NotFound(format!(
            "study not found: {study_id}"
        )));
    }
    let mut conn = db::open_reader(db_path)
        .await
        .map_err(|e| StudyDocumentError::Unavailable(e.to_string()))?;
    let version = db::version(&mut conn)
        .await
        .map_err(|e| StudyDocumentError::Unavailable(e.to_string()))?;
    if version < MIN_STUDIES_SCHEMA_VERSION {
        return Err(StudyDocumentError::NotFound(format!(
            "study not found: {study_id}"
        )));
    }
    let Some(study) = fetch_study(&mut conn, &study_id)
        .await
        .map_err(|e| StudyDocumentError::Unavailable(e.to_string()))?
    else {
        return Err(StudyDocumentError::NotFound(format!(
            "study not found: {study_id}"
        )));
    };
    let findings = fetch_findings_for_study(&mut conn, &study_id)
        .await
        .map_err(|e| StudyDocumentError::Unavailable(e.to_string()))?;
    Ok(render_row_html(&study, &findings, theme))
}

async fn run_study_cli(
    db_path: &str,
    args: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(cmd) = args.first().map(String::as_str) else {
        return CommandReply::ok(&study_usage_json());
    };
    let rest = &args[1..];
    match cmd {
        "create" => cli_create(db_path, rest, now_secs).await,
        "update" => cli_update(db_path, rest, now_secs).await,
        "finding" => cli_finding(db_path, rest, now_secs).await,
        "list" | "ls" => cli_list(db_path, rest).await,
        "show" => cli_show(db_path, rest).await,
        "link" => cli_link(db_path, rest, now_secs).await,
        "supersede" => cli_supersede(db_path, rest, now_secs).await,
        "render" => cli_render(db_path, rest).await,
        other => Err(AppError::Invalid(format!(
            "unknown study subcommand: {other}"
        ))),
    }
}

fn study_usage_json() -> Value {
    json!({
        "commands": [
            "study create <audit|plan|research> --domain <d> --title \"...\" [--ask \"...\"] [--who <worker>] [--coordinator <name>] [--coordinator-session <uuid>] [--task W####]... [--pr N]... [--issue KEY]... [--adr ID]... [--question REF]...",
            "study update <ID> [--status <S>] [--title \"...\"] [--summary \"...\"] [--recommendation \"...\"] [--visual-json @file|JSON] [--artifact <path>] [--who <worker>] [--reviewer <name>] [--coordinator <name>] [--coordinator-session <uuid>]",
            "study finding add <ID> (--from-json @file|JSON | --code <C> --severity <sev> --title \"...\" [--evidence \"...\"] [--fix \"...\"] [--status <S>] [--task W####] [--pr N] [--question REF])",
            "study finding set <ID> <CODE> [--status <S>] [--severity <sev>] [--title \"...\"] [--evidence \"...\"] [--fix \"...\"] [--task W####] [--pr N] [--question REF]",
            "study list [--kind ...] [--domain ...] [--status ...] [--q <term>] [--open-only] [--limit N]",
            "study show <ID> [--include-visual]",
            "study link <ID> [--task W####]... [--pr N]... [--issue KEY]... [--adr ID]... [--question REF]...",
            "study supersede <OLD_ID> --by <NEW_ID>",
            "study render <ID> [--theme studio|midnight] [--out path.html]"
        ]
    })
}

async fn cli_create(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let mut input = CreateStudyInput::default();
    let mut i = 0_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--project" => input.project = Some(take_opt(rest, &mut i, "--project")?),
            "--kind" => input.kind = take_opt(rest, &mut i, "--kind")?,
            "--domain" => input.domain = take_opt(rest, &mut i, "--domain")?,
            "--title" => input.title = take_opt(rest, &mut i, "--title")?,
            flag @ ("--ask" | "--owner-request") => {
                input.owner_request = take_opt(rest, &mut i, flag)?;
            }
            flag @ ("--who" | "--worker") => {
                input.assigned_worker = Some(take_opt(rest, &mut i, flag)?);
            }
            "--task" => input.linked_tasks.push(take_opt(rest, &mut i, "--task")?),
            "--pr" => input
                .linked_prs
                .push(parse_pr(&take_opt(rest, &mut i, "--pr")?)?),
            "--issue" => input.linked_issues.push(take_opt(rest, &mut i, "--issue")?),
            "--adr" => input.linked_adrs.push(take_opt(rest, &mut i, "--adr")?),
            "--question" => input
                .linked_questions
                .push(take_opt(rest, &mut i, "--question")?),
            "--coordinator" => {
                input.owner_coordinator = Some(take_opt(rest, &mut i, "--coordinator")?);
            }
            "--coordinator-session" => {
                input.owner_coordinator_session =
                    Some(take_opt(rest, &mut i, "--coordinator-session")?);
            }
            arg if !arg.starts_with("--") && input.kind.is_empty() => {
                input.kind = arg.to_owned();
            }
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown study create option: {other}"
                )));
            }
        }
        i += 1;
    }
    create_study_inner(db_path, &input, now_secs).await
}

async fn cli_update(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(id) = rest.first().filter(|s| !s.starts_with("--")) else {
        return Err(AppError::Invalid("Use study update <ID> [options]".into()));
    };
    let mut patch = UpdateStudyInput::default();
    let mut i = 1_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--status" => patch.status = Some(take_opt(rest, &mut i, "--status")?),
            "--title" => patch.title = Some(take_opt(rest, &mut i, "--title")?),
            flag @ ("--summary" | "--executive-summary") => {
                patch.executive_summary = Some(take_opt(rest, &mut i, flag)?);
            }
            flag @ ("--recommendation" | "--rec") => {
                patch.recommendation = Some(take_opt(rest, &mut i, flag)?);
            }
            flag @ ("--ask" | "--owner-request") => {
                patch.owner_request = Some(take_opt(rest, &mut i, flag)?);
            }
            flag @ ("--who" | "--worker") => {
                patch.assigned_worker = Some(take_opt(rest, &mut i, flag)?);
            }
            "--reviewer" => patch.reviewer = Some(take_opt(rest, &mut i, "--reviewer")?),
            "--artifact" => patch.artifact_path = Some(take_opt(rest, &mut i, "--artifact")?),
            "--artifact-file-id" => {
                patch.artifact_file_id = Some(take_opt(rest, &mut i, "--artifact-file-id")?);
            }
            "--visual-json" => {
                let raw = take_opt(rest, &mut i, "--visual-json")?;
                patch.visual_json = Some(load_json_arg(
                    &raw,
                    "--visual-json",
                    STUDY_VISUAL_MAX_BYTES,
                )?);
            }
            "--superseded-by" => {
                patch.superseded_by = Some(take_opt(rest, &mut i, "--superseded-by")?);
            }
            "--coordinator" => {
                patch.owner_coordinator = Some(take_opt(rest, &mut i, "--coordinator")?);
            }
            "--coordinator-session" => {
                patch.owner_coordinator_session =
                    Some(take_opt(rest, &mut i, "--coordinator-session")?);
            }
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown study update option: {other}"
                )));
            }
        }
        i += 1;
    }
    update_study_inner(db_path, id, &patch, now_secs).await
}

async fn cli_finding(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(sub) = rest.first().map(String::as_str) else {
        return Err(AppError::Invalid(
            "Use study finding add <ID> ... or study finding set <ID> <CODE> ...".into(),
        ));
    };
    match sub {
        "add" => cli_finding_add(db_path, &rest[1..], now_secs).await,
        "set" => cli_finding_set(db_path, &rest[1..], now_secs).await,
        other => Err(AppError::Invalid(format!(
            "unknown study finding subcommand: {other}"
        ))),
    }
}

async fn cli_finding_add(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(study_id) = rest.first().filter(|s| !s.starts_with("--")) else {
        return Err(AppError::Invalid(
            "Use study finding add <ID> (--from-json @file | --code C1 --severity high --title ...)"
                .into(),
        ));
    };
    let mut from_json: Option<String> = None;
    let mut single = AddFindingInput::default();
    let mut has_single = false;
    let mut i = 1_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--from-json" => from_json = Some(take_opt(rest, &mut i, "--from-json")?),
            "--code" => {
                single.code = take_opt(rest, &mut i, "--code")?;
                has_single = true;
            }
            "--severity" => {
                single.severity = take_opt(rest, &mut i, "--severity")?;
                has_single = true;
            }
            "--title" => {
                single.title = take_opt(rest, &mut i, "--title")?;
                has_single = true;
            }
            "--evidence" => {
                single.evidence = take_opt(rest, &mut i, "--evidence")?;
                has_single = true;
            }
            flag @ ("--fix" | "--proposed-fix") => {
                single.proposed_fix = take_opt(rest, &mut i, flag)?;
                has_single = true;
            }
            "--status" => {
                single.status = Some(take_opt(rest, &mut i, "--status")?);
                has_single = true;
            }
            "--task" => {
                single.linked_task_id = Some(take_opt(rest, &mut i, "--task")?);
                has_single = true;
            }
            "--pr" => {
                single.linked_pr = Some(parse_pr(&take_opt(rest, &mut i, "--pr")?)?);
                has_single = true;
            }
            "--question" => {
                single.linked_question_ref = Some(take_opt(rest, &mut i, "--question")?);
                has_single = true;
            }
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown study finding add option: {other}"
                )));
            }
        }
        i += 1;
    }
    let items = if let Some(raw_spec) = from_json {
        if has_single {
            return Err(AppError::Invalid(
                "cannot combine --from-json with individual finding flags".into(),
            ));
        }
        parse_findings_batch_arg(&raw_spec)?
    } else if has_single {
        vec![single]
    } else {
        return Err(AppError::Invalid(
            "study finding add requires --from-json or --code/--severity/--title".into(),
        ));
    };
    add_study_findings_inner(db_path, study_id, &items, now_secs).await
}

async fn cli_finding_set(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let [study_id, code, options @ ..] = rest else {
        return Err(AppError::Invalid(
            "Use study finding set <ID> <CODE> [--status S] [--task W####] ...".into(),
        ));
    };
    let mut patch = SetFindingInput::default();
    let mut i = 0_usize;
    while i < options.len() {
        match options[i].as_str() {
            "--status" => patch.status = Some(take_opt(options, &mut i, "--status")?),
            "--severity" => patch.severity = Some(take_opt(options, &mut i, "--severity")?),
            "--title" => patch.title = Some(take_opt(options, &mut i, "--title")?),
            "--evidence" => patch.evidence = Some(take_opt(options, &mut i, "--evidence")?),
            flag @ ("--fix" | "--proposed-fix") => {
                patch.proposed_fix = Some(take_opt(options, &mut i, flag)?);
            }
            "--task" => patch.linked_task_id = Some(take_opt(options, &mut i, "--task")?),
            "--pr" => patch.linked_pr = Some(parse_pr(&take_opt(options, &mut i, "--pr")?)?),
            "--question" => {
                patch.linked_question_ref = Some(take_opt(options, &mut i, "--question")?);
            }
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown study finding set option: {other}"
                )));
            }
        }
        i += 1;
    }
    set_study_finding_inner(db_path, study_id, code, &patch, now_secs).await
}

async fn cli_list(db_path: &str, rest: &[String]) -> Result<CommandReply, AppError> {
    let mut filter = StudyListFilter::default();
    let mut i = 0_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--project" => filter.project = Some(take_opt(rest, &mut i, "--project")?),
            "--kind" => filter.kind = Some(take_opt(rest, &mut i, "--kind")?),
            "--domain" => filter.domain = Some(take_opt(rest, &mut i, "--domain")?),
            "--status" => filter.status = Some(take_opt(rest, &mut i, "--status")?),
            "--q" => filter.q = Some(take_opt(rest, &mut i, "--q")?),
            "--open-only" => filter.open_only = OpenOnlyFilter::OpenOnly,
            "--limit" => {
                let raw = take_opt(rest, &mut i, "--limit")?;
                let n = raw
                    .trim()
                    .parse::<usize>()
                    .ok()
                    .filter(|v| *v > 0)
                    .ok_or_else(|| {
                        AppError::Invalid(format!("--limit must be a positive integer: {raw}"))
                    })?;
                filter.limit = Some(n);
            }
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown study list option: {other}"
                )));
            }
        }
        i += 1;
    }
    list_studies_inner(db_path, &filter).await
}

async fn cli_show(db_path: &str, rest: &[String]) -> Result<CommandReply, AppError> {
    let mut id: Option<&str> = None;
    let mut mode = VisualMode::Omit;
    for arg in rest {
        match arg.as_str() {
            "--include-visual" => mode = VisualMode::Include,
            other if !other.starts_with("--") && id.is_none() => id = Some(other),
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown study show option: {other}"
                )));
            }
        }
    }
    let Some(study_id) = id else {
        return Err(AppError::Invalid(
            "Use study show <ID> [--include-visual]".into(),
        ));
    };
    get_study_inner(db_path, study_id, mode).await
}

async fn cli_link(db_path: &str, rest: &[String], now_secs: i64) -> Result<CommandReply, AppError> {
    let Some(study_id) = rest.first().filter(|s| !s.starts_with("--")) else {
        return Err(AppError::Invalid(
            "Use study link <ID> [--task W####]... [--pr N]... [--issue KEY]... [--adr ID]... [--question REF]..."
                .into(),
        ));
    };
    let mut links = StudyLinksInput::default();
    let mut i = 1_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--task" => links.tasks.push(take_opt(rest, &mut i, "--task")?),
            "--pr" => links.prs.push(parse_pr(&take_opt(rest, &mut i, "--pr")?)?),
            "--issue" => links.issues.push(take_opt(rest, &mut i, "--issue")?),
            "--adr" => links.adrs.push(take_opt(rest, &mut i, "--adr")?),
            "--question" => links.questions.push(take_opt(rest, &mut i, "--question")?),
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown study link option: {other}"
                )));
            }
        }
        i += 1;
    }
    link_study_inner(db_path, study_id, &links, now_secs).await
}

async fn cli_supersede(
    db_path: &str,
    rest: &[String],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let Some(old_id) = rest.first().filter(|s| !s.starts_with("--")) else {
        return Err(AppError::Invalid(
            "Use study supersede <OLD_ID> --by <NEW_ID>".into(),
        ));
    };
    let mut by: Option<String> = None;
    let mut i = 1_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--by" => by = Some(take_opt(rest, &mut i, "--by")?),
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown study supersede option: {other}"
                )));
            }
        }
        i += 1;
    }
    let Some(new_id) = by else {
        return Err(AppError::Invalid(
            "Use study supersede <OLD_ID> --by <NEW_ID>".into(),
        ));
    };
    supersede_study_inner(db_path, old_id, &new_id, now_secs).await
}

async fn cli_render(db_path: &str, rest: &[String]) -> Result<CommandReply, AppError> {
    let Some(id) = rest.first().filter(|s| !s.starts_with("--")) else {
        return Err(AppError::Invalid(
            "Use study render <ID> [--theme studio|midnight] [--out path.html]".into(),
        ));
    };
    let mut theme = StudyHtmlTheme::Studio;
    let mut out_path: Option<String> = None;
    let mut i = 1_usize;
    while i < rest.len() {
        match rest[i].as_str() {
            "--theme" => {
                let raw = take_opt(rest, &mut i, "--theme")?;
                theme = StudyHtmlTheme::from_str(&raw).map_err(AppError::Invalid)?;
            }
            "--out" => out_path = Some(take_opt(rest, &mut i, "--out")?),
            other => {
                return Err(AppError::Invalid(format!(
                    "unknown study render option: {other}"
                )));
            }
        }
        i += 1;
    }
    let doc = render_study_document_html(db_path, id, theme)
        .await
        .map_err(|err| match err {
            StudyDocumentError::NotFound(m) => AppError::NotFound(m),
            StudyDocumentError::Invalid(m) | StudyDocumentError::Unavailable(m) => {
                AppError::Invalid(m)
            }
        })?;
    if let Some(path) = out_path {
        std::fs::write(&path, doc.html.as_bytes())?;
        return CommandReply::ok(&json!({
            "id": id.trim(),
            "theme": theme.as_str(),
            "html_digest": doc.digest,
            "bytes": doc.html.len(),
            "out": path,
        }));
    }
    CommandReply::ok(&json!({
        "id": id.trim(),
        "theme": theme.as_str(),
        "html_digest": doc.digest,
        "bytes": doc.html.len(),
        "html": doc.html,
    }))
}

async fn list_studies_inner(
    db_path: &str,
    filter: &StudyListFilter,
) -> Result<CommandReply, AppError> {
    let project = resolve_project(filter.project.as_deref());
    let kind_filter = parse_optional_enum::<StudyKind>(filter.kind.as_deref())?;
    let domain_filter = parse_optional_enum::<StudyDomain>(filter.domain.as_deref())?;
    let status_filter = parse_optional_enum::<StudyStatus>(filter.status.as_deref())?;
    if !Path::new(db_path).try_exists()? {
        return CommandReply::ok(&empty_list_payload());
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_STUDIES_SCHEMA_VERSION {
        return CommandReply::ok(&empty_list_payload());
    }
    let studies = fetch_all_studies_for_project(&mut conn, &project).await?;
    let all_findings = fetch_all_findings_for_project(&mut conn, &project).await?;
    let mut findings_by_study: BTreeMap<String, Vec<FindingRow>> = BTreeMap::new();
    for finding in all_findings {
        findings_by_study
            .entry(finding.study_id.clone())
            .or_default()
            .push(finding);
    }
    let counts = compute_project_counts(&studies, &findings_by_study);
    let q_lower = filter
        .q
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_ascii_lowercase);
    let mut items = Vec::new();
    for study in &studies {
        let study_findings = findings_by_study
            .get(&study.id)
            .map_or(&[][..], Vec::as_slice);
        if !matches_filter(
            study,
            study_findings,
            kind_filter,
            domain_filter,
            status_filter,
            filter.open_only,
            q_lower.as_deref(),
        ) {
            continue;
        }
        items.push(study_summary_json(study, study_findings));
        if let Some(limit) = filter.limit
            && items.len() >= limit
        {
            break;
        }
    }
    CommandReply::ok(&json!({ "items": items, "counts": counts }))
}

async fn get_study_inner(
    db_path: &str,
    id: &str,
    visual_mode: VisualMode,
) -> Result<CommandReply, AppError> {
    let study_id = validate_study_id(id).map_err(AppError::Invalid)?;
    if !Path::new(db_path).try_exists()? {
        return Err(AppError::NotFound(format!("study not found: {study_id}")));
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_STUDIES_SCHEMA_VERSION {
        return Err(AppError::NotFound(format!("study not found: {study_id}")));
    }
    let Some(study) = fetch_study(&mut conn, &study_id).await? else {
        return Err(AppError::NotFound(format!("study not found: {study_id}")));
    };
    let findings = fetch_findings_for_study(&mut conn, &study_id).await?;
    CommandReply::ok(&study_detail_json(&study, &findings, visual_mode))
}

async fn create_study_inner(
    db_path: &str,
    input: &CreateStudyInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let project = resolve_project(input.project.as_deref());
    let kind = StudyKind::from_str(&input.kind).map_err(AppError::Invalid)?;
    let domain = StudyDomain::from_str(&input.domain).map_err(AppError::Invalid)?;
    let title = validate_study_title(&input.title).map_err(AppError::Invalid)?;
    let owner_request = input.owner_request.trim().to_owned();
    let assigned_worker = input
        .assigned_worker
        .as_deref()
        .map_or("", str::trim)
        .to_owned();
    let status = if assigned_worker.is_empty() {
        StudyStatus::Queued
    } else {
        StudyStatus::InProgress
    };
    let linked_tasks = dedup_strings(&input.linked_tasks);
    let linked_prs = dedup_prs(&input.linked_prs)?;
    let linked_issues = dedup_strings(&input.linked_issues);
    let linked_adrs = dedup_strings(&input.linked_adrs);
    let linked_questions = dedup_strings(&input.linked_questions);
    let (owner_coordinator, owner_coordinator_session) = resolve_owner_coordinator_attribution(
        input.owner_coordinator.as_deref(),
        input.owner_coordinator_session.as_deref(),
    )
    .map_err(AppError::Invalid)?;

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = async {
        let id = mint_next_study_id(&mut conn, kind).await?;
        let mut row = StudyRow {
            id: id.clone(),
            project,
            kind: kind.as_str().to_owned(),
            domain: domain.as_str().to_owned(),
            status: status.as_str().to_owned(),
            title,
            executive_summary: String::new(),
            recommendation: String::new(),
            owner_request,
            assigned_worker,
            reviewer: String::new(),
            artifact_path: String::new(),
            artifact_file_id: String::new(),
            visual_json: String::new(),
            html_digest: String::new(),
            superseded_by: String::new(),
            linked_tasks_json: serde_json::to_string(&linked_tasks)?,
            linked_prs_json: serde_json::to_string(&linked_prs)?,
            linked_issues_json: serde_json::to_string(&linked_issues)?,
            linked_adrs_json: serde_json::to_string(&linked_adrs)?,
            linked_questions_json: serde_json::to_string(&linked_questions)?,
            created_at: now_secs,
            updated_at: now_secs,
            reviewed_at: None,
            owner_coordinator: Some(owner_coordinator),
            owner_coordinator_session,
        };
        row.html_digest = render_row_html(&row, &[], StudyHtmlTheme::Studio).digest;
        insert_study_row(&mut conn, &row).await?;
        Ok(study_detail_json(&row, &[], VisualMode::Include))
    }
    .await;
    finish_tx(&mut conn, outcome).await
}

async fn update_study_inner(
    db_path: &str,
    id: &str,
    patch: &UpdateStudyInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let study_id = validate_study_id(id).map_err(AppError::Invalid)?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = async {
        let Some(mut row) = fetch_study(&mut conn, &study_id).await? else {
            return Err(AppError::NotFound(format!("study not found: {study_id}")));
        };
        apply_study_patch(&mut conn, &mut row, patch, now_secs).await?;
        let findings = fetch_findings_for_study(&mut conn, &study_id).await?;
        row.updated_at = now_secs.max(row.updated_at.saturating_add(1));
        row.html_digest = render_row_html(&row, &findings, StudyHtmlTheme::Studio).digest;
        save_study_row(&mut conn, &row).await?;
        Ok(study_detail_json(&row, &findings, VisualMode::Include))
    }
    .await;
    finish_tx(&mut conn, outcome).await
}

async fn apply_study_patch(
    conn: &mut SqliteConnection,
    row: &mut StudyRow,
    patch: &UpdateStudyInput,
    now_secs: i64,
) -> Result<(), AppError> {
    if let Some(title) = patch.title.as_deref() {
        row.title = validate_study_title(title).map_err(AppError::Invalid)?;
    }
    if let Some(summary) = patch.executive_summary.as_deref() {
        row.executive_summary = validate_study_summary(summary).map_err(AppError::Invalid)?;
    }
    if let Some(rec) = patch.recommendation.as_deref() {
        row.recommendation = validate_study_recommendation(rec).map_err(AppError::Invalid)?;
    }
    if let Some(ask) = patch.owner_request.as_deref() {
        ask.trim().clone_into(&mut row.owner_request);
    }
    if let Some(worker) = patch.assigned_worker.as_deref() {
        worker.trim().clone_into(&mut row.assigned_worker);
    }
    if let Some(reviewer) = patch.reviewer.as_deref() {
        reviewer.trim().clone_into(&mut row.reviewer);
    }
    if let Some(path) = patch.artifact_path.as_deref() {
        row.artifact_path = validate_artifact_path(path).map_err(AppError::Invalid)?;
    }
    if let Some(file_id) = patch.artifact_file_id.as_deref() {
        file_id.trim().clone_into(&mut row.artifact_file_id);
    }
    if let Some(raw_visual) = patch.visual_json.as_deref() {
        let trimmed = raw_visual.trim();
        if trimmed.is_empty() {
            row.visual_json.clear();
        } else {
            let parsed = validate_study_visual(trimmed).map_err(AppError::Invalid)?;
            row.visual_json = serde_json::to_string(&parsed)?;
        }
    }
    if let Some(sup_by) = patch.superseded_by.as_deref() {
        let target = validate_study_id(sup_by).map_err(AppError::Invalid)?;
        if target == row.id {
            return Err(AppError::Invalid("study cannot supersede itself".into()));
        }
        if fetch_study(conn, &target).await?.is_none() {
            return Err(AppError::NotFound(format!(
                "superseding study not found: {target}"
            )));
        }
        row.superseded_by = target;
    }
    if let Some(raw_status) = patch.status.as_deref() {
        let next = StudyStatus::from_str(raw_status).map_err(AppError::Invalid)?;
        next.as_str().clone_into(&mut row.status);
        if matches!(
            next,
            StudyStatus::Accepted
                | StudyStatus::Completed
                | StudyStatus::Archived
                | StudyStatus::Superseded
        ) && row.reviewed_at.is_none()
        {
            row.reviewed_at = Some(now_secs);
        }
    }
    if let Some(raw_coord) = patch.owner_coordinator.as_deref() {
        let normalized = normalize_coordinator_name(raw_coord).map_err(AppError::Invalid)?;
        row.owner_coordinator = Some(normalized);
    }
    if let Some(raw_session) = patch.owner_coordinator_session.as_deref() {
        let trimmed = raw_session.trim();
        if trimmed.is_empty() {
            row.owner_coordinator_session = None;
        } else {
            let uuid = extract_session_uuid(trimmed).ok_or_else(|| {
                AppError::Invalid(format!("invalid coordinator session UUID '{trimmed}'"))
            })?;
            row.owner_coordinator_session = Some(uuid);
        }
    }
    validate_study_state_invariants(row)
}

fn validate_study_state_invariants(row: &StudyRow) -> Result<(), AppError> {
    if row.status == StudyStatus::ReadyForReview.as_str() {
        if row.executive_summary.trim().is_empty() {
            return Err(AppError::Invalid(
                "ready_for_review requires a non-empty executive_summary (<= 280 chars)".into(),
            ));
        }
        if row.recommendation.trim().is_empty() {
            return Err(AppError::Invalid(
                "ready_for_review requires a non-empty recommendation (<= 220 chars)".into(),
            ));
        }
        if row.visual_json.trim().is_empty() {
            return Err(AppError::Invalid(
                "ready_for_review requires validated visual_json (coord.study_visual.v1, 2..=12 blocks)".into(),
            ));
        }
        let _ = validate_study_visual(&row.visual_json).map_err(AppError::Invalid)?;
    }
    if row.status == StudyStatus::Superseded.as_str() && row.superseded_by.trim().is_empty() {
        return Err(AppError::Invalid(
            "superseded status requires a valid superseded_by study ID".into(),
        ));
    }
    Ok(())
}

async fn add_study_findings_inner(
    db_path: &str,
    study_id: &str,
    findings: &[AddFindingInput],
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let study_id = validate_study_id(study_id).map_err(AppError::Invalid)?;
    if findings.is_empty() {
        return Err(AppError::Invalid("at least one finding is required".into()));
    }
    let mut validated = Vec::with_capacity(findings.len());
    for item in findings {
        validated.push(validate_add_finding(item)?);
    }
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = async {
        let Some(mut study) = fetch_study(&mut conn, &study_id).await? else {
            return Err(AppError::NotFound(format!("study not found: {study_id}")));
        };
        let mut extra_links = StudyLinksInput::default();
        for f in &validated {
            upsert_finding(&mut conn, &study_id, f, now_secs).await?;
            if !f.linked_task_id.is_empty() {
                extra_links.tasks.push(f.linked_task_id.clone());
            }
            if let Some(pr) = f.linked_pr {
                extra_links.prs.push(pr);
            }
            if !f.linked_question_ref.is_empty() {
                extra_links.questions.push(f.linked_question_ref.clone());
            }
        }
        merge_study_links(&mut study, &extra_links)?;
        let all_findings = fetch_findings_for_study(&mut conn, &study_id).await?;
        study.updated_at = now_secs.max(study.updated_at.saturating_add(1));
        study.html_digest = render_row_html(&study, &all_findings, StudyHtmlTheme::Studio).digest;
        save_study_row(&mut conn, &study).await?;
        Ok(study_detail_json(
            &study,
            &all_findings,
            VisualMode::Include,
        ))
    }
    .await;
    finish_tx(&mut conn, outcome).await
}

struct ValidatedFinding {
    code: String,
    severity: StudyFindingSeverity,
    title: String,
    evidence: String,
    proposed_fix: String,
    status: StudyFindingStatus,
    linked_task_id: String,
    linked_pr: Option<i64>,
    linked_question_ref: String,
}

fn validate_add_finding(input: &AddFindingInput) -> Result<ValidatedFinding, AppError> {
    let code = input.code.trim();
    if code.is_empty() {
        return Err(AppError::Invalid("finding code must not be empty".into()));
    }
    let severity = StudyFindingSeverity::from_str(&input.severity).map_err(AppError::Invalid)?;
    let (title, evidence, proposed_fix) =
        validate_finding_texts(&input.title, &input.evidence, &input.proposed_fix)
            .map_err(AppError::Invalid)?;
    let status = match input.status.as_deref() {
        Some(raw) if !raw.trim().is_empty() => {
            StudyFindingStatus::from_str(raw).map_err(AppError::Invalid)?
        }
        _ => StudyFindingStatus::Open,
    };
    let linked_task_id = input
        .linked_task_id
        .as_deref()
        .map_or("", str::trim)
        .to_owned();
    if status == StudyFindingStatus::Tasked && linked_task_id.is_empty() {
        return Err(AppError::Invalid(
            "finding status 'tasked' requires a non-empty linked task ID".into(),
        ));
    }
    if let Some(pr) = input.linked_pr
        && pr <= 0
    {
        return Err(AppError::Invalid("linked_pr must be positive".into()));
    }
    let linked_question_ref = input
        .linked_question_ref
        .as_deref()
        .map_or("", str::trim)
        .to_owned();
    Ok(ValidatedFinding {
        code: code.to_owned(),
        severity,
        title,
        evidence,
        proposed_fix,
        status,
        linked_task_id,
        linked_pr: input.linked_pr,
        linked_question_ref,
    })
}

async fn set_study_finding_inner(
    db_path: &str,
    study_id: &str,
    code: &str,
    patch: &SetFindingInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let study_id = validate_study_id(study_id).map_err(AppError::Invalid)?;
    let code = code.trim();
    if code.is_empty() {
        return Err(AppError::Invalid("finding code must not be empty".into()));
    }
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = async {
        let Some(mut study) = fetch_study(&mut conn, &study_id).await? else {
            return Err(AppError::NotFound(format!("study not found: {study_id}")));
        };
        let Some(mut finding) = fetch_single_finding(&mut conn, &study_id, code).await? else {
            return Err(AppError::NotFound(format!(
                "finding not found: {study_id}/{code}"
            )));
        };
        apply_finding_patch(&mut finding, patch, now_secs)?;
        update_finding_row(&mut conn, &finding).await?;
        let mut extra_links = StudyLinksInput::default();
        if !finding.linked_task_id.is_empty() {
            extra_links.tasks.push(finding.linked_task_id.clone());
        }
        if let Some(pr) = finding.linked_pr {
            extra_links.prs.push(pr);
        }
        if !finding.linked_question_ref.is_empty() {
            extra_links
                .questions
                .push(finding.linked_question_ref.clone());
        }
        merge_study_links(&mut study, &extra_links)?;
        let all_findings = fetch_findings_for_study(&mut conn, &study_id).await?;
        study.updated_at = now_secs.max(study.updated_at.saturating_add(1));
        study.html_digest = render_row_html(&study, &all_findings, StudyHtmlTheme::Studio).digest;
        save_study_row(&mut conn, &study).await?;
        Ok(study_detail_json(
            &study,
            &all_findings,
            VisualMode::Include,
        ))
    }
    .await;
    finish_tx(&mut conn, outcome).await
}

fn apply_finding_patch(
    finding: &mut FindingRow,
    patch: &SetFindingInput,
    now_secs: i64,
) -> Result<(), AppError> {
    if let Some(sev) = patch.severity.as_deref() {
        StudyFindingSeverity::from_str(sev)
            .map_err(AppError::Invalid)?
            .as_str()
            .clone_into(&mut finding.severity);
    }
    let next_title = patch.title.as_deref().unwrap_or(&finding.title);
    let next_ev = patch.evidence.as_deref().unwrap_or(&finding.evidence);
    let next_fix = patch
        .proposed_fix
        .as_deref()
        .unwrap_or(&finding.proposed_fix);
    let (title, evidence, proposed_fix) =
        validate_finding_texts(next_title, next_ev, next_fix).map_err(AppError::Invalid)?;
    finding.title = title;
    finding.evidence = evidence;
    finding.proposed_fix = proposed_fix;
    if let Some(task) = patch.linked_task_id.as_deref() {
        task.trim().clone_into(&mut finding.linked_task_id);
    }
    if let Some(pr) = patch.linked_pr {
        if pr <= 0 {
            return Err(AppError::Invalid("linked_pr must be positive".into()));
        }
        finding.linked_pr = Some(pr);
    }
    if let Some(qref) = patch.linked_question_ref.as_deref() {
        qref.trim().clone_into(&mut finding.linked_question_ref);
    }
    if let Some(raw_status) = patch.status.as_deref() {
        let next = StudyFindingStatus::from_str(raw_status).map_err(AppError::Invalid)?;
        if next == StudyFindingStatus::Tasked && finding.linked_task_id.is_empty() {
            return Err(AppError::Invalid(
                "setting finding status 'tasked' requires --task W####".into(),
            ));
        }
        next.as_str().clone_into(&mut finding.status);
    }
    finding.updated_at = now_secs.max(finding.updated_at.saturating_add(1));
    Ok(())
}

async fn link_study_inner(
    db_path: &str,
    study_id: &str,
    links: &StudyLinksInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let study_id = validate_study_id(study_id).map_err(AppError::Invalid)?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = async {
        let Some(mut study) = fetch_study(&mut conn, &study_id).await? else {
            return Err(AppError::NotFound(format!("study not found: {study_id}")));
        };
        merge_study_links(&mut study, links)?;
        let findings = fetch_findings_for_study(&mut conn, &study_id).await?;
        study.updated_at = now_secs.max(study.updated_at.saturating_add(1));
        study.html_digest = render_row_html(&study, &findings, StudyHtmlTheme::Studio).digest;
        save_study_row(&mut conn, &study).await?;
        Ok(study_detail_json(&study, &findings, VisualMode::Include))
    }
    .await;
    finish_tx(&mut conn, outcome).await
}

async fn supersede_study_inner(
    db_path: &str,
    old_id: &str,
    new_id: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let patch = UpdateStudyInput {
        status: Some(StudyStatus::Superseded.as_str().to_owned()),
        superseded_by: Some(new_id.to_owned()),
        ..UpdateStudyInput::default()
    };
    update_study_inner(db_path, old_id, &patch, now_secs).await
}

async fn apply_owner_study_decision_inner(
    db_path: &str,
    id: &str,
    input: &OwnerDecisionInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let study_id = validate_study_id(id).map_err(AppError::Invalid)?;
    let next_status = match input.decision.trim().to_ascii_lowercase().as_str() {
        "accept" => StudyStatus::Accepted,
        "request_revision" => StudyStatus::InProgress,
        "archive" => StudyStatus::Archived,
        "supersede" => StudyStatus::Superseded,
        "complete" => StudyStatus::Completed,
        other => {
            return Err(AppError::Invalid(format!(
                "invalid decision '{other}': expected accept, request_revision, archive, or supersede"
            )));
        }
    };
    if next_status == StudyStatus::Superseded
        && input
            .superseded_by
            .as_deref()
            .map_or("", str::trim)
            .is_empty()
    {
        return Err(AppError::Invalid(
            "supersede decision requires superseded_by".into(),
        ));
    }
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = async {
        let Some(mut row) = fetch_study(&mut conn, &study_id).await? else {
            return Err(AppError::NotFound(format!("study not found: {study_id}")));
        };
        let patch = UpdateStudyInput {
            status: Some(next_status.as_str().to_owned()),
            superseded_by: input.superseded_by.clone(),
            ..UpdateStudyInput::default()
        };
        apply_study_patch(&mut conn, &mut row, &patch, now_secs).await?;
        row.reviewed_at = Some(now_secs);
        let findings = fetch_findings_for_study(&mut conn, &study_id).await?;
        row.updated_at = now_secs.max(row.updated_at.saturating_add(1));
        row.html_digest = render_row_html(&row, &findings, StudyHtmlTheme::Studio).digest;
        save_study_row(&mut conn, &row).await?;
        let mut resp = json!({
            "ok": true,
            "study": study_detail_json(&row, &findings, VisualMode::Include),
        });
        if let Some(note) = input
            .note
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            resp["note"] = json!(note);
        }
        Ok(resp)
    }
    .await;
    finish_tx(&mut conn, outcome).await
}

async fn apply_owner_finding_action_inner(
    db_path: &str,
    id: &str,
    code: &str,
    input: &OwnerFindingActionInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let study_id = validate_study_id(id).map_err(AppError::Invalid)?;
    let code = code.trim();
    if code.is_empty() {
        return Err(AppError::Invalid("finding code must not be empty".into()));
    }
    let action = input.action.trim().to_ascii_lowercase();
    match action.as_str() {
        "accept_create_task" => {
            owner_action_create_task(db_path, &study_id, code, input.note.as_deref(), now_secs)
                .await
        }
        "ask_question" => {
            owner_action_ask_question(db_path, &study_id, code, input.note.as_deref(), now_secs)
                .await
        }
        "wontfix" | "fixed" | "reopen" => {
            let next_status = match action.as_str() {
                "wontfix" => StudyFindingStatus::Wontfix,
                "fixed" => StudyFindingStatus::Fixed,
                _ => StudyFindingStatus::Open,
            };
            let patch = SetFindingInput {
                status: Some(next_status.as_str().to_owned()),
                ..SetFindingInput::default()
            };
            let reply = set_study_finding_inner(db_path, &study_id, code, &patch, now_secs).await?;
            let study_val: Value = serde_json::from_str(&reply.json)?;
            CommandReply::ok(&json!({ "ok": true, "study": study_val }))
        }
        other => Err(AppError::Invalid(format!(
            "invalid finding action '{other}': expected accept_create_task, ask_question, wontfix, fixed, or reopen"
        ))),
    }
}

async fn owner_action_create_task(
    db_path: &str,
    study_id: &str,
    code: &str,
    note: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let (study, finding, next_task_id) = {
        let mut conn = db::open_writer(db_path).await?;
        let Some(study) = fetch_study(&mut conn, study_id).await? else {
            return Err(AppError::NotFound(format!("study not found: {study_id}")));
        };
        let Some(finding) = fetch_single_finding(&mut conn, study_id, code).await? else {
            return Err(AppError::NotFound(format!(
                "finding not found: {study_id}/{code}"
            )));
        };
        let task_id = if finding.linked_task_id.is_empty() {
            mint_next_work_task_id(&mut conn, &study.project).await?
        } else {
            finding.linked_task_id.clone()
        };
        (study, finding, task_id)
    };

    if finding.linked_task_id.is_empty() {
        let task_title = format!("[{study_id}/{code}] {}", finding.title);
        let next_hint = note
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .or_else(|| (!finding.proposed_fix.is_empty()).then_some(finding.proposed_fix.as_str()))
            .unwrap_or("Implement accepted study finding");
        let work_args = vec![
            "new".to_owned(),
            next_task_id.clone(),
            task_title,
            "--project".to_owned(),
            study.project,
            "--state".to_owned(),
            "planned".to_owned(),
            "--next".to_owned(),
            next_hint.to_owned(),
        ];
        let created = work_cli(db_path, &work_args, now_secs).await;
        if !created.succeeded() {
            return Err(AppError::Invalid(format!(
                "failed to create tracker task {next_task_id}: {}",
                created.json()
            )));
        }
    }

    let patch = SetFindingInput {
        status: Some(StudyFindingStatus::Tasked.as_str().to_owned()),
        linked_task_id: Some(next_task_id.clone()),
        ..SetFindingInput::default()
    };
    let updated = set_study_finding_inner(db_path, study_id, code, &patch, now_secs).await?;
    let study_val: Value = serde_json::from_str(&updated.json)?;
    CommandReply::ok(&json!({
        "ok": true,
        "study": study_val,
        "created_task_id": next_task_id,
    }))
}

async fn owner_action_ask_question(
    db_path: &str,
    study_id: &str,
    code: &str,
    note: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let (study, finding, q_ref) = {
        let mut conn = db::open_writer(db_path).await?;
        let Some(study) = fetch_study(&mut conn, study_id).await? else {
            return Err(AppError::NotFound(format!("study not found: {study_id}")));
        };
        let Some(finding) = fetch_single_finding(&mut conn, study_id, code).await? else {
            return Err(AppError::NotFound(format!(
                "finding not found: {study_id}/{code}"
            )));
        };
        let q_ref = mint_next_question_ref(&mut conn, study_id, code).await?;
        (study, finding, q_ref)
    };

    let q_title = format!("{study_id} {code}: {}", finding.title);
    let raw_body = build_question_body(study_id, &finding, note);
    let mut q_args = vec![
        "add".to_owned(),
        q_ref.clone(),
        q_title,
        "--body".to_owned(),
        raw_body,
        "--choice".to_owned(),
        "proceed:Approve & task fix".to_owned(),
        "--choice".to_owned(),
        "wontfix:Decline (won't fix)".to_owned(),
    ];
    if let Some(coord) = study
        .owner_coordinator
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        q_args.push("--coordinator".to_owned());
        q_args.push(coord.to_owned());
    }
    if let Some(sess) = study
        .owner_coordinator_session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        q_args.push("--coordinator-session".to_owned());
        q_args.push(sess.to_owned());
    }
    let created = oq_cli_rich(db_path, &q_args, now_secs).await;
    if !created.succeeded() {
        return Err(AppError::Invalid(format!(
            "failed to create owner question {q_ref}: {}",
            created.json()
        )));
    }

    let patch = SetFindingInput {
        linked_question_ref: Some(q_ref.clone()),
        ..SetFindingInput::default()
    };
    let updated = set_study_finding_inner(db_path, study_id, code, &patch, now_secs).await?;
    let study_val: Value = serde_json::from_str(&updated.json)?;
    CommandReply::ok(&json!({
        "ok": true,
        "study": study_val,
        "created_question_ref": q_ref,
    }))
}

fn build_question_body(study_id: &str, finding: &FindingRow, note: Option<&str>) -> String {
    let mut parts = vec![format!("From {study_id} ({}).", finding.code)];
    if let Some(extra) = note.map(str::trim).filter(|s| !s.is_empty()) {
        parts.push(extra.to_owned());
    } else if !finding.evidence.is_empty() {
        parts.push(finding.evidence.clone());
    }
    let joined = parts.join(" ");
    truncate_chars(&joined, MAX_AUTO_QUESTION_BODY_CHARS)
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

async fn mint_next_study_id(
    conn: &mut SqliteConnection,
    kind: StudyKind,
) -> Result<String, AppError> {
    let prefix = kind.id_prefix();
    let pattern = format!("{prefix}%");
    let existing: Vec<String> = sqlx::query_scalar("SELECT id FROM studies WHERE id LIKE ?")
        .bind(pattern)
        .fetch_all(conn)
        .await?;
    let max_num = existing
        .iter()
        .filter_map(|id| id.strip_prefix(prefix))
        .filter_map(|num| num.parse::<u64>().ok())
        .max()
        .unwrap_or(0);
    Ok(format!("{prefix}{:03}", max_num.saturating_add(1)))
}

async fn mint_next_work_task_id(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<String, AppError> {
    let existing: Vec<String> =
        sqlx::query_scalar("SELECT id FROM tracker_tasks WHERE project = ?")
            .bind(project)
            .fetch_all(conn)
            .await?;
    let max_num = existing
        .iter()
        .filter_map(|id| id.strip_prefix('W'))
        .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
        .filter_map(|rest| rest.parse::<u64>().ok())
        .max()
        .unwrap_or(1000);
    Ok(format!("W{:04}", max_num.saturating_add(1)))
}

async fn mint_next_question_ref(
    conn: &mut SqliteConnection,
    study_id: &str,
    code: &str,
) -> Result<String, AppError> {
    let base = format!("{study_id}-{code}");
    let pattern = format!("{base}%");
    let existing: Vec<String> =
        sqlx::query_scalar("SELECT ref FROM owner_questions WHERE ref LIKE ?")
            .bind(pattern)
            .fetch_all(conn)
            .await?;
    if !existing.iter().any(|r| r == &base) {
        return Ok(base);
    }
    for n in 2_u32..10_000 {
        let candidate = format!("{base}-{n}");
        if !existing.iter().any(|r| r == &candidate) {
            return Ok(candidate);
        }
    }
    Err(AppError::Conflict(format!(
        "exhausted question refs for {base}"
    )))
}

async fn insert_study_row(conn: &mut SqliteConnection, row: &StudyRow) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO studies (\
            id, project, kind, domain, status, title, executive_summary, recommendation, \
            owner_request, assigned_worker, reviewer, artifact_path, artifact_file_id, \
            visual_json, html_digest, superseded_by, linked_tasks_json, linked_prs_json, \
            linked_issues_json, linked_adrs_json, linked_questions_json, \
            created_at, updated_at, reviewed_at, owner_coordinator, owner_coordinator_session\
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(&row.id)
    .bind(&row.project)
    .bind(&row.kind)
    .bind(&row.domain)
    .bind(&row.status)
    .bind(&row.title)
    .bind(&row.executive_summary)
    .bind(&row.recommendation)
    .bind(&row.owner_request)
    .bind(&row.assigned_worker)
    .bind(&row.reviewer)
    .bind(&row.artifact_path)
    .bind(&row.artifact_file_id)
    .bind(&row.visual_json)
    .bind(&row.html_digest)
    .bind(&row.superseded_by)
    .bind(&row.linked_tasks_json)
    .bind(&row.linked_prs_json)
    .bind(&row.linked_issues_json)
    .bind(&row.linked_adrs_json)
    .bind(&row.linked_questions_json)
    .bind(row.created_at)
    .bind(row.updated_at)
    .bind(row.reviewed_at)
    .bind(&row.owner_coordinator)
    .bind(&row.owner_coordinator_session)
    .execute(conn)
    .await?;
    Ok(())
}

async fn save_study_row(conn: &mut SqliteConnection, row: &StudyRow) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE studies SET \
            status = ?, title = ?, executive_summary = ?, recommendation = ?, \
            owner_request = ?, assigned_worker = ?, reviewer = ?, artifact_path = ?, \
            artifact_file_id = ?, visual_json = ?, html_digest = ?, superseded_by = ?, \
            linked_tasks_json = ?, linked_prs_json = ?, linked_issues_json = ?, \
            linked_adrs_json = ?, linked_questions_json = ?, updated_at = ?, reviewed_at = ?, \
            owner_coordinator = ?, owner_coordinator_session = ? \
         WHERE id = ?",
    )
    .bind(&row.status)
    .bind(&row.title)
    .bind(&row.executive_summary)
    .bind(&row.recommendation)
    .bind(&row.owner_request)
    .bind(&row.assigned_worker)
    .bind(&row.reviewer)
    .bind(&row.artifact_path)
    .bind(&row.artifact_file_id)
    .bind(&row.visual_json)
    .bind(&row.html_digest)
    .bind(&row.superseded_by)
    .bind(&row.linked_tasks_json)
    .bind(&row.linked_prs_json)
    .bind(&row.linked_issues_json)
    .bind(&row.linked_adrs_json)
    .bind(&row.linked_questions_json)
    .bind(row.updated_at)
    .bind(row.reviewed_at)
    .bind(&row.owner_coordinator)
    .bind(&row.owner_coordinator_session)
    .bind(&row.id)
    .execute(conn)
    .await?;
    Ok(())
}

async fn upsert_finding(
    conn: &mut SqliteConnection,
    study_id: &str,
    f: &ValidatedFinding,
    now_secs: i64,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO study_findings (\
            study_id, code, severity, title, evidence, proposed_fix, status, \
            linked_task_id, linked_pr, linked_question_ref, updated_at\
        ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
        ON CONFLICT(study_id, code) DO UPDATE SET \
            severity = excluded.severity, \
            title = excluded.title, \
            evidence = excluded.evidence, \
            proposed_fix = excluded.proposed_fix, \
            status = excluded.status, \
            linked_task_id = CASE WHEN excluded.linked_task_id != '' THEN excluded.linked_task_id ELSE study_findings.linked_task_id END, \
            linked_pr = COALESCE(excluded.linked_pr, study_findings.linked_pr), \
            linked_question_ref = CASE WHEN excluded.linked_question_ref != '' THEN excluded.linked_question_ref ELSE study_findings.linked_question_ref END, \
            updated_at = excluded.updated_at",
    )
    .bind(study_id)
    .bind(&f.code)
    .bind(f.severity.as_str())
    .bind(&f.title)
    .bind(&f.evidence)
    .bind(&f.proposed_fix)
    .bind(f.status.as_str())
    .bind(&f.linked_task_id)
    .bind(f.linked_pr)
    .bind(&f.linked_question_ref)
    .bind(now_secs)
    .execute(conn)
    .await?;
    Ok(())
}

async fn update_finding_row(conn: &mut SqliteConnection, f: &FindingRow) -> Result<(), AppError> {
    sqlx::query(
        "UPDATE study_findings SET \
            severity = ?, title = ?, evidence = ?, proposed_fix = ?, status = ?, \
            linked_task_id = ?, linked_pr = ?, linked_question_ref = ?, updated_at = ? \
         WHERE study_id = ? AND code = ?",
    )
    .bind(&f.severity)
    .bind(&f.title)
    .bind(&f.evidence)
    .bind(&f.proposed_fix)
    .bind(&f.status)
    .bind(&f.linked_task_id)
    .bind(f.linked_pr)
    .bind(&f.linked_question_ref)
    .bind(f.updated_at)
    .bind(&f.study_id)
    .bind(&f.code)
    .execute(conn)
    .await?;
    Ok(())
}

async fn fetch_study(
    conn: &mut SqliteConnection,
    study_id: &str,
) -> Result<Option<StudyRow>, AppError> {
    let has_attr = db::version(conn).await? >= MIN_STUDY_ATTRIBUTION_SCHEMA_VERSION;
    let row = if has_attr {
        sqlx::query_as::<_, StudyRow>(
            "SELECT id, project, kind, domain, status, title, executive_summary, recommendation, \
                    owner_request, assigned_worker, reviewer, artifact_path, artifact_file_id, \
                    visual_json, html_digest, superseded_by, linked_tasks_json, linked_prs_json, \
                    linked_issues_json, linked_adrs_json, linked_questions_json, \
                    created_at, updated_at, reviewed_at, owner_coordinator, owner_coordinator_session \
             FROM studies WHERE id = ?",
        )
        .bind(study_id)
        .fetch_optional(conn)
        .await?
    } else {
        sqlx::query_as::<_, StudyRow>(
            "SELECT id, project, kind, domain, status, title, executive_summary, recommendation, \
                    owner_request, assigned_worker, reviewer, artifact_path, artifact_file_id, \
                    visual_json, html_digest, superseded_by, linked_tasks_json, linked_prs_json, \
                    linked_issues_json, linked_adrs_json, linked_questions_json, \
                    created_at, updated_at, reviewed_at, \
                    NULL AS owner_coordinator, NULL AS owner_coordinator_session \
             FROM studies WHERE id = ?",
        )
        .bind(study_id)
        .fetch_optional(conn)
        .await?
    };
    Ok(row)
}

async fn fetch_all_studies_for_project(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Vec<StudyRow>, AppError> {
    let has_attr = db::version(conn).await? >= MIN_STUDY_ATTRIBUTION_SCHEMA_VERSION;
    let rows = if has_attr {
        sqlx::query_as::<_, StudyRow>(
            "SELECT id, project, kind, domain, status, title, executive_summary, recommendation, \
                    owner_request, assigned_worker, reviewer, artifact_path, artifact_file_id, \
                    visual_json, html_digest, superseded_by, linked_tasks_json, linked_prs_json, \
                    linked_issues_json, linked_adrs_json, linked_questions_json, \
                    created_at, updated_at, reviewed_at, owner_coordinator, owner_coordinator_session \
             FROM studies WHERE project = ? ORDER BY updated_at DESC, id DESC",
        )
        .bind(project)
        .fetch_all(conn)
        .await?
    } else {
        sqlx::query_as::<_, StudyRow>(
            "SELECT id, project, kind, domain, status, title, executive_summary, recommendation, \
                    owner_request, assigned_worker, reviewer, artifact_path, artifact_file_id, \
                    visual_json, html_digest, superseded_by, linked_tasks_json, linked_prs_json, \
                    linked_issues_json, linked_adrs_json, linked_questions_json, \
                    created_at, updated_at, reviewed_at, \
                    NULL AS owner_coordinator, NULL AS owner_coordinator_session \
             FROM studies WHERE project = ? ORDER BY updated_at DESC, id DESC",
        )
        .bind(project)
        .fetch_all(conn)
        .await?
    };
    Ok(rows)
}

async fn fetch_findings_for_study(
    conn: &mut SqliteConnection,
    study_id: &str,
) -> Result<Vec<FindingRow>, AppError> {
    let mut rows = sqlx::query_as::<_, FindingRow>(
        "SELECT id, study_id, code, severity, title, evidence, proposed_fix, status, \
                linked_task_id, linked_pr, linked_question_ref, updated_at \
         FROM study_findings WHERE study_id = ? ORDER BY code ASC",
    )
    .bind(study_id)
    .fetch_all(conn)
    .await?;
    sort_findings(&mut rows);
    Ok(rows)
}

async fn fetch_all_findings_for_project(
    conn: &mut SqliteConnection,
    project: &str,
) -> Result<Vec<FindingRow>, AppError> {
    let mut rows = sqlx::query_as::<_, FindingRow>(
        "SELECT f.id, f.study_id, f.code, f.severity, f.title, f.evidence, f.proposed_fix, \
                f.status, f.linked_task_id, f.linked_pr, f.linked_question_ref, f.updated_at \
         FROM study_findings f \
         JOIN studies s ON s.id = f.study_id \
         WHERE s.project = ? \
         ORDER BY f.study_id ASC, f.code ASC",
    )
    .bind(project)
    .fetch_all(conn)
    .await?;
    sort_findings(&mut rows);
    Ok(rows)
}

async fn fetch_single_finding(
    conn: &mut SqliteConnection,
    study_id: &str,
    code: &str,
) -> Result<Option<FindingRow>, AppError> {
    let row = sqlx::query_as::<_, FindingRow>(
        "SELECT id, study_id, code, severity, title, evidence, proposed_fix, status, \
                linked_task_id, linked_pr, linked_question_ref, updated_at \
         FROM study_findings WHERE study_id = ? AND code = ?",
    )
    .bind(study_id)
    .bind(code)
    .fetch_optional(conn)
    .await?;
    Ok(row)
}

fn sort_findings(rows: &mut [FindingRow]) {
    rows.sort_by(|a, b| {
        let ra = StudyFindingSeverity::from_str(&a.severity).map_or(9, StudyFindingSeverity::rank);
        let rb = StudyFindingSeverity::from_str(&b.severity).map_or(9, StudyFindingSeverity::rank);
        ra.cmp(&rb).then_with(|| a.code.cmp(&b.code))
    });
}

fn render_row_html(
    study: &StudyRow,
    findings: &[FindingRow],
    theme: StudyHtmlTheme,
) -> RenderedStudyDocument {
    let tasks = parse_string_array(&study.linked_tasks_json);
    let prs = parse_i64_array(&study.linked_prs_json);
    let issues = parse_string_array(&study.linked_issues_json);
    let adrs = parse_string_array(&study.linked_adrs_json);
    let questions = parse_string_array(&study.linked_questions_json);
    let visual: Option<Value> = (!study.visual_json.is_empty())
        .then(|| serde_json::from_str::<Value>(&study.visual_json).ok())
        .flatten();
    let input = StudyHtmlInput {
        id: &study.id,
        project: &study.project,
        kind: &study.kind,
        domain: &study.domain,
        status: &study.status,
        title: &study.title,
        executive_summary: &study.executive_summary,
        recommendation: &study.recommendation,
        owner_request: &study.owner_request,
        assigned_worker: &study.assigned_worker,
        reviewer: &study.reviewer,
        artifact_path: &study.artifact_path,
        superseded_by: &study.superseded_by,
        linked_tasks: &tasks,
        linked_prs: &prs,
        linked_issues: &issues,
        linked_adrs: &adrs,
        linked_questions: &questions,
        created_at: study.created_at,
        updated_at: study.updated_at,
        reviewed_at: study.reviewed_at,
    };
    let finding_inputs: Vec<FindingHtmlInput<'_>> = findings
        .iter()
        .map(|f| FindingHtmlInput {
            code: &f.code,
            severity: &f.severity,
            title: &f.title,
            evidence: &f.evidence,
            proposed_fix: &f.proposed_fix,
            status: &f.status,
            linked_task_id: &f.linked_task_id,
            linked_pr: f.linked_pr,
            linked_question_ref: &f.linked_question_ref,
        })
        .collect();
    render_study_document(&input, visual.as_ref(), &finding_inputs, theme)
}

fn summarize_findings(findings: &[FindingRow]) -> FindingsSummary {
    let mut summary = FindingsSummary {
        total: findings.len(),
        ..FindingsSummary::default()
    };
    for f in findings {
        let resolved = matches!(f.status.as_str(), "fixed" | "wontfix");
        if resolved {
            summary.resolved += 1;
            continue;
        }
        if f.severity == "critical" {
            summary.open_critical += 1;
        } else if f.severity == "high" {
            summary.open_high += 1;
        }
        if f.status == "accepted"
            && matches!(f.severity.as_str(), "critical" | "high")
            && f.linked_task_id.is_empty()
        {
            summary.unstaffed_accepted_p0_p1 += 1;
        }
    }
    summary
}

fn findings_summary_json(summary: &FindingsSummary) -> Value {
    json!({
        "total": summary.total,
        "resolved": summary.resolved,
        "open_critical": summary.open_critical,
        "open_high": summary.open_high,
        "unstaffed_accepted_p0_p1": summary.unstaffed_accepted_p0_p1,
    })
}

fn compute_project_counts(
    studies: &[StudyRow],
    findings_by_study: &BTreeMap<String, Vec<FindingRow>>,
) -> Value {
    let mut ready_for_review = 0_usize;
    let mut in_progress = 0_usize;
    let mut open_critical_high = 0_usize;
    let mut accepted_in_flight = 0_usize;
    let mut audit = 0_usize;
    let mut plan = 0_usize;
    let mut research = 0_usize;
    let mut by_domain: BTreeMap<&'static str, usize> =
        StudyDomain::ALL.iter().map(|d| (d.as_str(), 0)).collect();

    for study in studies {
        match study.kind.as_str() {
            "audit" => audit += 1,
            "plan" => plan += 1,
            "research" => research += 1,
            _ => {}
        }
        if let Some(slot) = by_domain.get_mut(study.domain.as_str()) {
            *slot += 1;
        }
        match study.status.as_str() {
            "ready_for_review" => ready_for_review += 1,
            "queued" | "in_progress" => in_progress += 1,
            "accepted" | "in_execution" => accepted_in_flight += 1,
            _ => {}
        }
        if !matches!(study.status.as_str(), "archived" | "superseded") {
            let fs = summarize_findings(
                findings_by_study
                    .get(&study.id)
                    .map_or(&[][..], Vec::as_slice),
            );
            open_critical_high += fs.open_critical + fs.open_high;
        }
    }
    json!({
        "total": studies.len(),
        "ready_for_review": ready_for_review,
        "in_progress": in_progress,
        "open_critical_high": open_critical_high,
        "accepted_in_flight": accepted_in_flight,
        "by_kind": { "audit": audit, "plan": plan, "research": research },
        "by_domain": by_domain,
    })
}

fn empty_list_payload() -> Value {
    let by_domain: BTreeMap<&'static str, usize> =
        StudyDomain::ALL.iter().map(|d| (d.as_str(), 0)).collect();
    json!({
        "items": [],
        "counts": {
            "total": 0,
            "ready_for_review": 0,
            "in_progress": 0,
            "open_critical_high": 0,
            "accepted_in_flight": 0,
            "by_kind": { "audit": 0, "plan": 0, "research": 0 },
            "by_domain": by_domain,
        }
    })
}

fn study_summary_json(study: &StudyRow, findings: &[FindingRow]) -> Value {
    let summary = summarize_findings(findings);
    let block_count = visual_block_count(&study.visual_json);
    json!({
        "id": study.id,
        "project": study.project,
        "kind": study.kind,
        "domain": study.domain,
        "status": study.status,
        "title": study.title,
        "executive_summary": study.executive_summary,
        "recommendation": study.recommendation,
        "assigned_worker": study.assigned_worker,
        "reviewer": study.reviewer,
        "owner_coordinator": study.owner_coordinator.as_deref().unwrap_or("main"),
        "owner_coordinator_session": study.owner_coordinator_session,
        "html_digest": study.html_digest,
        "linked_tasks": parse_string_array(&study.linked_tasks_json),
        "linked_prs": parse_i64_array(&study.linked_prs_json),
        "linked_issues": parse_string_array(&study.linked_issues_json),
        "linked_adrs": parse_string_array(&study.linked_adrs_json),
        "linked_questions": parse_string_array(&study.linked_questions_json),
        "findings_summary": findings_summary_json(&summary),
        "visual_block_count": block_count,
        "created_at": study.created_at,
        "updated_at": study.updated_at,
        "reviewed_at": study.reviewed_at,
    })
}

fn study_detail_json(study: &StudyRow, findings: &[FindingRow], visual_mode: VisualMode) -> Value {
    let mut out = study_summary_json(study, findings);
    out["owner_request"] = json!(study.owner_request);
    out["artifact_path"] = json!(study.artifact_path);
    out["artifact_file_id"] = json!(study.artifact_file_id);
    out["superseded_by"] = json!(study.superseded_by);
    out["findings"] = Value::Array(findings.iter().map(finding_json).collect());
    if visual_mode == VisualMode::Include {
        let parsed = if study.visual_json.is_empty() {
            Value::Null
        } else {
            serde_json::from_str::<Value>(&study.visual_json).unwrap_or(Value::Null)
        };
        out["visual"] = parsed;
    }
    out
}

fn finding_json(f: &FindingRow) -> Value {
    json!({
        "id": f.id,
        "study_id": f.study_id,
        "code": f.code,
        "severity": f.severity,
        "title": f.title,
        "evidence": f.evidence,
        "proposed_fix": f.proposed_fix,
        "status": f.status,
        "linked_task_id": f.linked_task_id,
        "linked_pr": f.linked_pr,
        "linked_question_ref": f.linked_question_ref,
        "updated_at": f.updated_at,
    })
}

fn matches_filter(
    study: &StudyRow,
    findings: &[FindingRow],
    kind: Option<StudyKind>,
    domain: Option<StudyDomain>,
    status: Option<StudyStatus>,
    open_only: OpenOnlyFilter,
    q_lower: Option<&str>,
) -> bool {
    if let Some(k) = kind
        && study.kind != k.as_str()
    {
        return false;
    }
    if let Some(d) = domain
        && study.domain != d.as_str()
    {
        return false;
    }
    if let Some(s) = status
        && study.status != s.as_str()
    {
        return false;
    }
    if open_only == OpenOnlyFilter::OpenOnly
        && StudyStatus::from_str(&study.status).is_ok_and(StudyStatus::is_terminal)
    {
        return false;
    }
    if let Some(term) = q_lower {
        let matches_study = [
            study.id.as_str(),
            study.title.as_str(),
            study.executive_summary.as_str(),
            study.recommendation.as_str(),
            study.domain.as_str(),
            study.assigned_worker.as_str(),
            study.linked_tasks_json.as_str(),
            study.linked_prs_json.as_str(),
            study.linked_issues_json.as_str(),
            study.linked_adrs_json.as_str(),
            study.linked_questions_json.as_str(),
        ]
        .iter()
        .any(|hay| hay.to_ascii_lowercase().contains(term));
        let matches_finding = findings.iter().any(|f| {
            f.code.to_ascii_lowercase().contains(term)
                || f.title.to_ascii_lowercase().contains(term)
                || f.evidence.to_ascii_lowercase().contains(term)
        });
        if !matches_study && !matches_finding {
            return false;
        }
    }
    true
}

fn merge_study_links(study: &mut StudyRow, links: &StudyLinksInput) -> Result<(), AppError> {
    let mut tasks = parse_string_array(&study.linked_tasks_json);
    tasks.extend(links.tasks.iter().cloned());
    study.linked_tasks_json = serde_json::to_string(&dedup_strings(&tasks))?;

    let mut prs = parse_i64_array(&study.linked_prs_json);
    prs.extend(links.prs.iter().copied());
    study.linked_prs_json = serde_json::to_string(&dedup_prs(&prs)?)?;

    let mut issues = parse_string_array(&study.linked_issues_json);
    issues.extend(links.issues.iter().cloned());
    study.linked_issues_json = serde_json::to_string(&dedup_strings(&issues))?;

    let mut adrs = parse_string_array(&study.linked_adrs_json);
    adrs.extend(links.adrs.iter().cloned());
    study.linked_adrs_json = serde_json::to_string(&dedup_strings(&adrs))?;

    let mut questions = parse_string_array(&study.linked_questions_json);
    questions.extend(links.questions.iter().cloned());
    study.linked_questions_json = serde_json::to_string(&dedup_strings(&questions))?;
    Ok(())
}

fn dedup_strings(items: &[String]) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for raw in items {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && seen.insert(trimmed.to_owned()) {
            out.push(trimmed.to_owned());
        }
    }
    out
}

fn dedup_prs(items: &[i64]) -> Result<Vec<i64>, AppError> {
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    for &pr in items {
        if pr <= 0 {
            return Err(AppError::Invalid(format!("invalid PR number: {pr}")));
        }
        if seen.insert(pr) {
            out.push(pr);
        }
    }
    Ok(out)
}

fn parse_string_array(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_default()
}

fn parse_i64_array(raw: &str) -> Vec<i64> {
    serde_json::from_str::<Vec<i64>>(raw).unwrap_or_default()
}

fn visual_block_count(visual_json: &str) -> usize {
    if visual_json.trim().is_empty() {
        return 0;
    }
    serde_json::from_str::<Value>(visual_json)
        .ok()
        .and_then(|v| v.get("blocks").and_then(Value::as_array).map(Vec::len))
        .unwrap_or(0)
}

fn parse_optional_enum<T>(raw: Option<&str>) -> Result<Option<T>, AppError>
where
    T: std::str::FromStr<Err = String>,
{
    match raw.map(str::trim).filter(|s| !s.is_empty()) {
        None => Ok(None),
        Some(value) => T::from_str(value).map(Some).map_err(AppError::Invalid),
    }
}

fn take_opt(args: &[String], index: &mut usize, flag: &str) -> Result<String, AppError> {
    let Some(value) = args.get(*index + 1) else {
        return Err(AppError::Invalid(format!("{flag} requires a value")));
    };
    *index += 1;
    Ok(value.clone())
}

fn parse_pr(raw: &str) -> Result<i64, AppError> {
    raw.trim()
        .trim_start_matches('#')
        .parse::<i64>()
        .ok()
        .filter(|n| *n > 0)
        .ok_or_else(|| AppError::Invalid(format!("invalid PR number: {raw}")))
}

fn expand_tilde_path(path: &str) -> String {
    if let Some(rest) = path.strip_prefix("~/")
        && let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return format!("{}/{rest}", home.trim_end_matches('/'));
    }
    path.to_owned()
}

fn load_json_arg(raw: &str, flag: &str, max_bytes: usize) -> Result<String, AppError> {
    let trimmed = raw.trim();
    if let Some(path_part) = trimmed.strip_prefix('@') {
        let resolved = expand_tilde_path(path_part.trim());
        read_bounded_utf8(&resolved, flag, max_bytes)
    } else {
        if trimmed.len() > max_bytes {
            return Err(AppError::Invalid(format!(
                "{flag} exceeds {max_bytes} bytes"
            )));
        }
        Ok(trimmed.to_owned())
    }
}

fn parse_findings_batch_arg(raw: &str) -> Result<Vec<AddFindingInput>, AppError> {
    let trimmed = raw.trim();
    let text = if let Some(path_part) = trimmed.strip_prefix('@') {
        read_bounded_utf8(
            &expand_tilde_path(path_part.trim()),
            "--from-json",
            MAX_FINDINGS_JSON_BYTES,
        )?
    } else if trimmed.starts_with('[') || trimmed.starts_with('{') {
        trimmed.to_owned()
    } else {
        read_bounded_utf8(
            &expand_tilde_path(trimmed),
            "--from-json",
            MAX_FINDINGS_JSON_BYTES,
        )?
    };
    serde_json::from_str::<Vec<AddFindingInput>>(&text)
        .map_err(|err| AppError::Invalid(format!("invalid --from-json findings array: {err}")))
}

fn read_bounded_utf8(path: &str, flag: &str, max_bytes: usize) -> Result<String, AppError> {
    if path.is_empty() {
        return Err(AppError::Invalid(format!("{flag} requires a file path")));
    }
    let file = std::fs::File::open(path)
        .map_err(|err| AppError::Invalid(format!("failed to open {flag} file {path}: {err}")))?;
    let limit = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut buf = Vec::new();
    file.take(limit)
        .read_to_end(&mut buf)
        .map_err(|err| AppError::Invalid(format!("failed to read {flag} file {path}: {err}")))?;
    if buf.len() > max_bytes {
        return Err(AppError::Invalid(format!(
            "{flag} file {path} exceeds {max_bytes} bytes"
        )));
    }
    String::from_utf8(buf)
        .map_err(|_| AppError::Invalid(format!("{flag} file {path} is not valid UTF-8")))
}

async fn finish_tx(
    conn: &mut SqliteConnection,
    outcome: Result<Value, AppError>,
) -> Result<CommandReply, AppError> {
    match outcome {
        Ok(value) => {
            let reply = CommandReply::ok(&value)?;
            db::commit(conn).await?;
            Ok(reply)
        }
        Err(err) => {
            db::rollback(conn).await?;
            Err(err)
        }
    }
}
