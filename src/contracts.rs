//! Deterministic frontend contract exporter (`coord export-contracts`).
//!
//! Emits:
//! - `<out-dir>/domain-constants.ts` from canonical `coord-domain` constants and enums
//! - `<openapi>` (`mockup/openapi.json`) from [`CoordApiDoc`] via `utoipa`

use std::fs;
use std::io::{self, Write as _};
use std::path::Path;
use std::process::ExitCode;

use coord_domain::{
    HandoffPhase, HandoffTrigger, LiveWorkerPhase, ProfileStatus, StaffCoordinatorStatus,
    StaffItem, StaffStatusSnapshot, StaffSummary, StaffTimeline, StaffWorkerBadge, StudyDomain,
    StudyFindingSeverity, StudyFindingStatus, StudyHtmlTheme, StudyKind, StudyStatus,
    render_domain_constants_ts,
};
use coord_intake::{ContinuityView, ProfileView, RoutedDeliveryOutcome};
use serde_json::json;
use utoipa::OpenApi;

use crate::api_dto::{
    AnswerHistoryEventDto, AnswerNoticeDto, ApiErrorResponse, BriefingMarkReadRequest,
    BriefingReadResponse, BriefingSearchMatchDto, BriefingSlotStateDto, BriefingsCalendarResponse,
    BriefingsDayResponse, BriefingsSearchResponse, CreateStudyRequest, CreateStudyResponse,
    DecideStudyRequest, DecideStudyResponse, FindingsSummaryDto, HealthResponse, OwnerQuestionDto,
    QuestionAnswerSubmitDto, QuestionApprovalDto, QuestionComparisonCardDto, QuestionComparisonDto,
    QuestionImageDto, QuestionsPostRequest, QuestionsViewResponse, RotateRequest, RotateResponse,
    StaffHealthResponse, StudiesCountsDto, StudiesKindCountsDto, StudiesListResponse,
    StudyDecisionVerb, StudyDetailDto, StudyFindingActionRequest, StudyFindingActionResponse,
    StudyFindingActionVerb, StudyFindingDto, StudySummaryDto, TrackedAnswerDto,
};
use crate::owner::artifacts::{ArtifactCatalogView, ArtifactItem, ArtifactRoots};
use crate::owner::train::{
    MigrationEntry, QueueEntry, TrainResponse, TrainSnapshot, TrainUnavailable,
};

pub(crate) const DEFAULT_OUT_DIR: &str = "mockup/src/generated";
pub(crate) const DEFAULT_OPENAPI_PATH: &str = "mockup/openapi.json";
pub(crate) const DOMAIN_CONSTANTS_FILENAME: &str = "domain-constants.ts";

/// Canonical `OpenAPI` 3.1 contract for Coord's Owner Board and Staff Status HTTP endpoints.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Coord Owner & Staff API",
        version = "0.1.0",
        description = "Typed HTTP contracts exported directly from Rust DTOs for Orval codegen."
    ),
    paths(
        crate::http_server::health,
        crate::staff_server::handle_staff_status,
        crate::owner::studies::handle_list,
        crate::owner::studies::handle_create,
        crate::owner::studies::handle_show,
        crate::owner::studies::handle_decision,
        crate::owner::studies::handle_finding_action,
        crate::owner::questions::handle_get,
        crate::owner::questions::handle_post,
        crate::http_server::handle_rotate,
        crate::owner::summaries::handle_day,
        crate::owner::summaries::handle_calendar,
        crate::owner::summaries::handle_search,
        crate::owner::summaries::handle_mark_read,
        crate::http_server::handle_train,
        crate::http_server::handle_files_list,
    ),
    components(schemas(
        HealthResponse,
        StaffHealthResponse,
        ApiErrorResponse,
        LiveWorkerPhase,
        StaffTimeline,
        StaffItem,
        StaffWorkerBadge,
        StaffSummary,
        StaffCoordinatorStatus,
        StaffStatusSnapshot,
        StudyKind,
        StudyDomain,
        StudyStatus,
        StudyFindingSeverity,
        StudyFindingStatus,
        StudyHtmlTheme,
        FindingsSummaryDto,
        StudyFindingDto,
        StudySummaryDto,
        StudyDetailDto,
        StudiesKindCountsDto,
        StudiesCountsDto,
        StudiesListResponse,
        CreateStudyRequest,
        CreateStudyResponse,
        StudyDecisionVerb,
        DecideStudyRequest,
        DecideStudyResponse,
        RoutedDeliveryOutcome,
        StudyFindingActionVerb,
        StudyFindingActionRequest,
        StudyFindingActionResponse,
        QuestionComparisonCardDto,
        QuestionComparisonDto,
        QuestionImageDto,
        OwnerQuestionDto,
        QuestionApprovalDto,
        AnswerHistoryEventDto,
        AnswerNoticeDto,
        TrackedAnswerDto,
        QuestionsViewResponse,
        QuestionAnswerSubmitDto,
        QuestionsPostRequest,
        HandoffPhase,
        HandoffTrigger,
        ProfileStatus,
        ProfileView,
        ContinuityView,
        RotateRequest,
        RotateResponse,
        BriefingSlotStateDto,
        BriefingsDayResponse,
        BriefingsCalendarResponse,
        BriefingSearchMatchDto,
        BriefingsSearchResponse,
        BriefingMarkReadRequest,
        BriefingReadResponse,
        QueueEntry,
        MigrationEntry,
        TrainSnapshot,
        TrainUnavailable,
        TrainResponse,
        ArtifactRoots,
        ArtifactItem,
        ArtifactCatalogView,
    )),
    tags(
        (name = "health", description = "Service health endpoints"),
        (name = "staff", description = "Read-only sanitized staff status projection"),
        (name = "studies", description = "Curated audits, architecture plans, and research studies"),
        (name = "questions", description = "Owner questions and tracked answer lifecycle"),
        (name = "rotation", description = "Coordinator continuity and failover rotation"),
        (name = "briefings", description = "Scheduled daily owner summary editions"),
        (name = "operations", description = "Merge-train and operations status"),
        (name = "files", description = "Indexed artifact catalog"),
    )
)]
pub(crate) struct CoordApiDoc;

/// Mode controlling whether `coord export-contracts` writes files or checks freshness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum ExportMode {
    Write,
    Check,
}

/// Render the deterministic, pretty-printed `OpenAPI` JSON document with a trailing newline.
pub(crate) fn render_openapi_json() -> io::Result<String> {
    let spec = CoordApiDoc::openapi();
    let rendered = serde_json::to_string_pretty(&spec)
        .map_err(|err| io::Error::other(format!("failed to serialize OpenAPI spec: {err}")))?;
    Ok(format!("{rendered}\n"))
}

/// Execute `coord export-contracts [--out-dir <dir>] [--openapi <path>] [--check]`.
pub(crate) fn run_export_contracts(
    out_dir: &Path,
    openapi_path: &Path,
    mode: ExportMode,
) -> io::Result<ExitCode> {
    let constants_path = out_dir.join(DOMAIN_CONSTANTS_FILENAME);
    let expected_constants = render_domain_constants_ts();
    let expected_openapi = render_openapi_json()?;

    match mode {
        ExportMode::Write => {
            write_file_creating_parents(&constants_path, &expected_constants)?;
            write_file_creating_parents(openapi_path, &expected_openapi)?;
            writeln!(
                io::stdout().lock(),
                "{}",
                json!({
                    "ok": true,
                    "mode": "write",
                    "domain_constants": constants_path.display().to_string(),
                    "openapi": openapi_path.display().to_string(),
                })
            )?;
            Ok(ExitCode::SUCCESS)
        }
        ExportMode::Check => {
            let mut stale = Vec::new();
            if !file_matches(&constants_path, &expected_constants) {
                stale.push(constants_path.display().to_string());
            }
            if !file_matches(openapi_path, &expected_openapi) {
                stale.push(openapi_path.display().to_string());
            }
            if stale.is_empty() {
                writeln!(
                    io::stdout().lock(),
                    "{}",
                    json!({
                        "ok": true,
                        "mode": "check",
                        "domain_constants": constants_path.display().to_string(),
                        "openapi": openapi_path.display().to_string(),
                    })
                )?;
                return Ok(ExitCode::SUCCESS);
            }
            writeln!(
                io::stderr().lock(),
                "error: generated contracts are stale: {}. Run `coord export-contracts` and `npm run codegen:api --prefix mockup`.",
                stale.join(", ")
            )?;
            Ok(ExitCode::FAILURE)
        }
    }
}

fn write_file_creating_parents(path: &Path, content: &str) -> io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, content)
}

fn file_matches(path: &Path, expected: &str) -> bool {
    fs::read_to_string(path).is_ok_and(|actual| actual == expected)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::Value;
    use tempfile::tempdir;

    #[test]
    fn openapi_spec_is_deterministic_and_covers_all_primary_paths() {
        let first = render_openapi_json().expect("render openapi");
        let second = render_openapi_json().expect("render openapi again");
        assert_eq!(
            first, second,
            "OpenAPI JSON rendering must be deterministic"
        );

        let parsed: Value = serde_json::from_str(&first).expect("valid JSON");
        let paths = parsed["paths"].as_object().expect("paths object");
        for required_path in [
            "/api/health",
            "/api/staff-status",
            "/api/studies",
            "/api/studies/{id}",
            "/api/studies/{id}/decision",
            "/api/studies/{id}/findings/{code}",
            "/api/questions",
            "/api/rotate",
            "/api/briefings",
            "/api/briefings/calendar",
            "/api/briefings/search",
            "/api/briefings/read",
            "/api/train",
            "/api/files",
        ] {
            assert!(
                paths.contains_key(required_path),
                "OpenAPI spec missing required path `{required_path}`"
            );
        }
    }

    #[test]
    fn export_contracts_writes_and_checks_freshness_detecting_drift() {
        let dir = tempdir().expect("tempdir");
        let out_dir = dir.path().join("generated");
        let openapi_path = dir.path().join("openapi.json");

        assert_eq!(
            run_export_contracts(&out_dir, &openapi_path, ExportMode::Check).expect("check"),
            ExitCode::FAILURE,
            "missing files must fail --check"
        );
        assert_eq!(
            run_export_contracts(&out_dir, &openapi_path, ExportMode::Write).expect("write"),
            ExitCode::SUCCESS
        );
        assert_eq!(
            run_export_contracts(&out_dir, &openapi_path, ExportMode::Check).expect("check fresh"),
            ExitCode::SUCCESS
        );

        fs::write(out_dir.join(DOMAIN_CONSTANTS_FILENAME), "// drifted\n").expect("tamper");
        assert_eq!(
            run_export_contracts(&out_dir, &openapi_path, ExportMode::Check).expect("check stale"),
            ExitCode::FAILURE,
            "drifted constants must fail --check"
        );
    }
}
