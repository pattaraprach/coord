//! Canonical typed HTTP API request/response DTOs shared by Owner Board and Staff endpoints
//! and exported into `mockup/openapi.json` via `utoipa`.

use std::collections::BTreeMap;

use coord_domain::{StudyDomain, StudyFindingSeverity, StudyFindingStatus, StudyKind, StudyStatus};
use coord_intake::{ContinuityView, RoutedDeliveryOutcome};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};

// ============================================================================
// Common & Health DTOs
// ============================================================================

/// `GET /api/health` response from the Owner Board HTTP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct HealthResponse {
    /// Service status string (`"ok"`).
    pub(crate) status: String,
    /// Current UTC ISO-8601 timestamp.
    pub(crate) timestamp: String,
}

/// `GET /api/health` response from the read-only Staff Status HTTP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct StaffHealthResponse {
    /// Readiness flag (`true`).
    pub(crate) ok: bool,
    /// Service identifier (`"coord-staff"`).
    pub(crate) service: String,
}

/// Standard JSON error body returned by Coord HTTP endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct ApiErrorResponse {
    /// Machine-readable error code or short message.
    pub(crate) error: String,
    /// Optional human-readable detail message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) message: Option<String>,
}

impl ApiErrorResponse {
    pub(crate) fn code(error: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            message: None,
        }
    }

    pub(crate) fn with_message(error: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            error: error.into(),
            message: Some(message.into()),
        }
    }
}

// ============================================================================
// Studies DTOs
// ============================================================================

/// Query parameters for `GET /api/studies`.
#[derive(Debug, Default, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StudiesListQuery {
    /// Filter by study kind (`audit`, `plan`, `research`).
    pub(crate) kind: Option<String>,
    /// Filter by technical domain.
    pub(crate) domain: Option<String>,
    /// Filter by study status.
    pub(crate) status: Option<String>,
    /// Case-insensitive substring query across metadata and findings.
    pub(crate) q: Option<String>,
    /// Optional repository slug override (`owner/repo`).
    pub(crate) project: Option<String>,
    /// Optional positive integer cap on returned items.
    pub(crate) limit: Option<String>,
    /// Set to `"1"` or `"true"` to exclude terminal statuses.
    pub(crate) open_only: Option<String>,
}

/// Query parameters for `GET /api/studies/{id}/document`.
#[derive(Debug, Default, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct StudyDocumentQuery {
    /// Visual theme (`"studio"` or `"midnight"`).
    pub(crate) theme: Option<String>,
}

/// Compact finding count rollup embedded on study summaries and details.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct FindingsSummaryDto {
    pub(crate) total: usize,
    pub(crate) resolved: usize,
    pub(crate) open_critical: usize,
    pub(crate) open_high: usize,
    pub(crate) unstaffed_accepted_p0_p1: usize,
}

/// Individual finding attached to a study.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct StudyFindingDto {
    pub(crate) id: i64,
    pub(crate) study_id: String,
    pub(crate) code: String,
    pub(crate) severity: StudyFindingSeverity,
    pub(crate) title: String,
    pub(crate) evidence: String,
    pub(crate) proposed_fix: String,
    pub(crate) status: StudyFindingStatus,
    pub(crate) linked_task_id: String,
    pub(crate) linked_pr: Option<i64>,
    pub(crate) linked_question_ref: String,
    pub(crate) updated_at: i64,
}

/// Summary row returned inside `GET /api/studies`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct StudySummaryDto {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) kind: StudyKind,
    pub(crate) domain: StudyDomain,
    pub(crate) status: StudyStatus,
    pub(crate) title: String,
    pub(crate) executive_summary: String,
    pub(crate) recommendation: String,
    pub(crate) assigned_worker: String,
    pub(crate) reviewer: String,
    pub(crate) owner_coordinator: String,
    pub(crate) owner_coordinator_session: Option<String>,
    pub(crate) html_digest: String,
    pub(crate) linked_tasks: Vec<String>,
    pub(crate) linked_prs: Vec<i64>,
    pub(crate) linked_issues: Vec<String>,
    pub(crate) linked_adrs: Vec<String>,
    pub(crate) linked_questions: Vec<String>,
    pub(crate) findings_summary: FindingsSummaryDto,
    pub(crate) visual_block_count: usize,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) reviewed_at: Option<i64>,
}

/// Full study detail payload returned by `GET /api/studies/{id}` and study mutations.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct StudyDetailDto {
    pub(crate) id: String,
    pub(crate) project: String,
    pub(crate) kind: StudyKind,
    pub(crate) domain: StudyDomain,
    pub(crate) status: StudyStatus,
    pub(crate) title: String,
    pub(crate) executive_summary: String,
    pub(crate) recommendation: String,
    pub(crate) owner_request: String,
    pub(crate) assigned_worker: String,
    pub(crate) reviewer: String,
    pub(crate) owner_coordinator: String,
    pub(crate) owner_coordinator_session: Option<String>,
    pub(crate) artifact_path: String,
    pub(crate) artifact_file_id: String,
    pub(crate) html_digest: String,
    pub(crate) superseded_by: String,
    pub(crate) linked_tasks: Vec<String>,
    pub(crate) linked_prs: Vec<i64>,
    pub(crate) linked_issues: Vec<String>,
    pub(crate) linked_adrs: Vec<String>,
    pub(crate) linked_questions: Vec<String>,
    pub(crate) findings_summary: FindingsSummaryDto,
    pub(crate) visual_block_count: usize,
    pub(crate) created_at: i64,
    pub(crate) updated_at: i64,
    pub(crate) reviewed_at: Option<i64>,
    pub(crate) findings: Vec<StudyFindingDto>,
    pub(crate) visual: Option<Value>,
}

/// Per-kind study count breakdown inside [`StudiesCountsDto`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct StudiesKindCountsDto {
    pub(crate) audit: usize,
    pub(crate) plan: usize,
    pub(crate) research: usize,
}

/// Aggregate KPI counts returned alongside study list items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct StudiesCountsDto {
    pub(crate) total: usize,
    pub(crate) ready_for_review: usize,
    pub(crate) in_progress: usize,
    pub(crate) open_critical_high: usize,
    pub(crate) accepted_in_flight: usize,
    pub(crate) by_kind: StudiesKindCountsDto,
    pub(crate) by_domain: BTreeMap<String, usize>,
}

/// `GET /api/studies` response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct StudiesListResponse {
    pub(crate) items: Vec<StudySummaryDto>,
    pub(crate) counts: StudiesCountsDto,
}

/// `POST /api/studies` request payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct CreateStudyRequest {
    pub(crate) kind: StudyKind,
    pub(crate) domain: StudyDomain,
    pub(crate) title: String,
    #[serde(default)]
    pub(crate) owner_request: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) project: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) owner_coordinator: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) owner_coordinator_session: Option<String>,
}

/// `POST /api/studies` response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct CreateStudyResponse {
    pub(crate) ok: bool,
    pub(crate) study: StudyDetailDto,
}

/// Owner decision verb accepted by `POST /api/studies/{id}/decision`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StudyDecisionVerb {
    Accept,
    RequestRevision,
    Archive,
    Supersede,
    Complete,
}

/// `POST /api/studies/{id}/decision` request payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct DecideStudyRequest {
    pub(crate) decision: StudyDecisionVerb,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) superseded_by: Option<String>,
}

/// `POST /api/studies/{id}/decision` response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct DecideStudyResponse {
    pub(crate) ok: bool,
    pub(crate) study: StudyDetailDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) delivery: Option<RoutedDeliveryOutcome>,
}

/// Finding action verb accepted by `POST /api/studies/{id}/findings/{code}`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub(crate) enum StudyFindingActionVerb {
    AcceptCreateTask,
    AskQuestion,
    Wontfix,
    Fixed,
    Reopen,
}

/// `POST /api/studies/{id}/findings/{code}` request payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct StudyFindingActionRequest {
    pub(crate) action: StudyFindingActionVerb,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
}

/// `POST /api/studies/{id}/findings/{code}` response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct StudyFindingActionResponse {
    pub(crate) ok: bool,
    pub(crate) study: StudyDetailDto,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) created_task_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) created_question_ref: Option<String>,
}

// ============================================================================
// Questions & Rotation DTOs
// ============================================================================

/// One benefit/cost card for an owner question choice comparison.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct QuestionComparisonCardDto {
    pub(crate) key: String,
    pub(crate) benefit: String,
    pub(crate) cost: String,
}

/// Asker-supplied trade-off comparison attached to an owner question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct QuestionComparisonDto {
    pub(crate) cards: Vec<QuestionComparisonCardDto>,
    pub(crate) source: String,
}

/// Image attachment metadata on an owner question.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct QuestionImageDto {
    pub(crate) id: Option<String>,
    pub(crate) caption: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) remote: Option<bool>,
}

/// Open owner question formatted for the Owner Board.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct OwnerQuestionDto {
    #[serde(rename = "ref")]
    pub(crate) item_ref: String,
    pub(crate) revision: String,
    pub(crate) updated: String,
    pub(crate) title: String,
    pub(crate) body: String,
    pub(crate) kind: String,
    pub(crate) choices: Vec<[String; 2]>,
    pub(crate) rec: String,
    pub(crate) why: String,
    pub(crate) refs: Vec<String>,
    pub(crate) prs: String,
    pub(crate) owner_coordinator: String,
    pub(crate) owner_coordinator_session: Option<String>,
    pub(crate) images: Vec<QuestionImageDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) comparison: Option<QuestionComparisonDto>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) explainer: Option<Value>,
}

/// Pending approval reference entry on the questions snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct QuestionApprovalDto {
    #[serde(rename = "ref")]
    pub(crate) item_ref: String,
    pub(crate) pr: String,
    pub(crate) head: String,
    pub(crate) url: String,
}

/// Single stage-transition event recorded on a tracked answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct AnswerHistoryEventDto {
    pub(crate) at: i64,
    pub(crate) stage: String,
    pub(crate) detail: String,
}

/// Delivery notice attached to an answer batch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct AnswerNoticeDto {
    pub(crate) token: Option<String>,
    pub(crate) state: Option<String>,
    pub(crate) at: Option<i64>,
}

/// Answer lifecycle record displayed in the Owner Board question history.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct TrackedAnswerDto {
    pub(crate) batch: String,
    #[serde(rename = "ref")]
    pub(crate) item_ref: String,
    pub(crate) revision: String,
    pub(crate) question: Value,
    pub(crate) choice: String,
    pub(crate) note: String,
    pub(crate) stage: String,
    pub(crate) at: i64,
    #[serde(rename = "reviewOutcome")]
    pub(crate) review_outcome: Option<Value>,
    #[serde(rename = "receiptOnly")]
    pub(crate) receipt_only: bool,
    pub(crate) flag: Option<String>,
    pub(crate) history: Vec<AnswerHistoryEventDto>,
    pub(crate) notices: Vec<AnswerNoticeDto>,
}

/// `GET /api/questions` and `POST /api/questions` response payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct QuestionsViewResponse {
    pub(crate) target: String,
    pub(crate) checked: i64,
    pub(crate) error: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) warning: Option<String>,
    pub(crate) questions: Vec<OwnerQuestionDto>,
    pub(crate) approvals: Vec<QuestionApprovalDto>,
    pub(crate) history: Vec<TrackedAnswerDto>,
}

/// Single answer item submitted inside `POST /api/questions` with `op: "send"`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct QuestionAnswerSubmitDto {
    #[serde(rename = "ref")]
    pub(crate) item_ref: String,
    pub(crate) revision: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) choice: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) key: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) note: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) updated: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) question: Option<Value>,
}

/// `POST /api/questions` request body (`op: "refresh" | "verify" | "send"`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "op", rename_all = "snake_case")]
pub(crate) enum QuestionsPostRequest {
    Refresh,
    Verify {
        #[serde(skip_serializing_if = "Option::is_none")]
        id: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        batch: Option<String>,
        #[serde(rename = "ref")]
        item_ref: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        text: Option<String>,
    },
    Send {
        id: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<String>,
        answers: Vec<QuestionAnswerSubmitDto>,
    },
}

/// `POST /api/rotate` request body (`action: "rotate" | "set_auto" | "clear_cooldown"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(tag = "action", rename_all = "snake_case")]
pub(crate) enum RotateRequest {
    Rotate {
        generation: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        policy: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        profile: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        force: Option<bool>,
    },
    SetAuto {
        generation: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        policy: Option<String>,
        automatic: bool,
        #[serde(
            rename = "hygieneIntervalSecs",
            skip_serializing_if = "Option::is_none"
        )]
        hygiene_interval_secs: Option<i64>,
    },
    ClearCooldown {
        profile: String,
    },
}

/// `POST /api/rotate` response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct RotateResponse {
    pub(crate) ok: bool,
    pub(crate) continuity: Option<ContinuityView>,
}

// ============================================================================
// Briefings DTOs
// ============================================================================

/// Query parameters for `GET /api/briefings`.
#[derive(Debug, Default, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct DayQuery {
    /// Optional `YYYY-MM-DD` Bangkok calendar date (defaults to today).
    pub(crate) date: Option<String>,
    /// Optional repository slug override (`owner/repo`).
    pub(crate) project: Option<String>,
}

/// Query parameters for `GET /api/briefings/calendar`.
#[derive(Debug, Default, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct CalendarQuery {
    /// Optional `YYYY-MM` Bangkok calendar month (defaults to current month).
    pub(crate) month: Option<String>,
    /// Optional repository slug override (`owner/repo`).
    pub(crate) project: Option<String>,
}

/// Query parameters for `GET /api/briefings/search`.
#[derive(Debug, Default, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct SearchQuery {
    /// Search query across published summary editions.
    pub(crate) q: Option<String>,
    /// Optional positive integer cap on returned matches.
    pub(crate) limit: Option<String>,
    /// Optional repository slug override (`owner/repo`).
    pub(crate) project: Option<String>,
}

/// Status metadata for one scheduled briefing slot (`06:00`, `12:00`, `21:00`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct BriefingSlotStateDto {
    pub(crate) status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) edition_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) read: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) shipped: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reason: Option<String>,
}

/// `GET /api/briefings` response envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, ToSchema)]
pub(crate) struct BriefingsDayResponse {
    pub(crate) schema_version: String,
    pub(crate) project: String,
    pub(crate) today_date: String,
    pub(crate) date: String,
    pub(crate) latest_date: Option<String>,
    pub(crate) prev_date: Option<String>,
    pub(crate) next_date: Option<String>,
    pub(crate) unread_today: i64,
    pub(crate) slots: BTreeMap<String, BriefingSlotStateDto>,
    pub(crate) editions: Vec<Value>,
}

/// `GET /api/briefings/calendar` response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct BriefingsCalendarResponse {
    pub(crate) project: String,
    pub(crate) month: String,
    pub(crate) days: BTreeMap<String, BTreeMap<String, BriefingSlotStateDto>>,
}

/// Compact search hit returned inside `GET /api/briefings/search`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct BriefingSearchMatchDto {
    pub(crate) edition_id: String,
    pub(crate) date: String,
    pub(crate) date_short: String,
    pub(crate) slot: String,
    pub(crate) edition_kind: String,
    pub(crate) title: String,
    pub(crate) takeaway: String,
    pub(crate) live_prod: String,
    pub(crate) merged_count: String,
    pub(crate) shipped_version: Option<String>,
    pub(crate) decisions_count: usize,
    pub(crate) risks_count: usize,
    pub(crate) read: bool,
}

/// `GET /api/briefings/search` response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct BriefingsSearchResponse {
    pub(crate) query: String,
    pub(crate) total: usize,
    pub(crate) matches: Vec<BriefingSearchMatchDto>,
}

/// `POST /api/briefings/read` request payload.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct BriefingMarkReadRequest {
    pub(crate) edition_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) read: Option<bool>,
}

/// `POST /api/briefings/read` response envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct BriefingReadResponse {
    pub(crate) ok: bool,
    pub(crate) edition_id: String,
    pub(crate) read: bool,
    pub(crate) read_at: Option<i64>,
}

// ============================================================================
// Files & Train DTOs
// ============================================================================

/// Query parameters for `GET /api/files`.
#[derive(Debug, Default, Clone, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct FilesListQuery {
    /// Set to `"1"` or `"true"` to bypass the 30-second artifact catalog cache.
    #[serde(default)]
    pub(crate) refresh: Option<String>,
}
