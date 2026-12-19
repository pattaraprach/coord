//! Authenticated HTTP adapters for the Scheduled Owner Summary Page:
//! - `GET /api/briefings?date=YYYY-MM-DD`
//! - `GET /api/briefings/calendar?month=YYYY-MM`
//! - `GET /api/briefings/search?q=...&limit=20`
//! - `POST /api/briefings/read`

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use coord_intake::resolve_project;
use serde_json::{Value, json};

use crate::api_dto::{
    ApiErrorResponse, BriefingMarkReadRequest, BriefingReadResponse, BriefingsCalendarResponse,
    BriefingsDayResponse, BriefingsSearchResponse,
};
pub(crate) use crate::api_dto::{CalendarQuery, DayQuery, SearchQuery};

/// Serve `GET /api/briefings?date=YYYY-MM-DD`.
#[utoipa::path(
    get,
    path = "/api/briefings",
    operation_id = "getBriefings",
    tag = "briefings",
    params(DayQuery),
    responses(
        (status = 200, description = "Day summary slots, editions, and archive navigation", body = BriefingsDayResponse),
        (status = 400, description = "Invalid date parameter", body = ApiErrorResponse),
    )
)]
pub(crate) async fn handle_day(db_path: &str, query: DayQuery, now_secs: i64) -> Response {
    let project = resolve_project(query.project.as_deref());
    let reply =
        coord_intake::get_day_briefings(db_path, Some(&project), query.date.as_deref(), now_secs)
            .await;
    typed_summary_response::<BriefingsDayResponse>(&reply)
}

/// Serve `GET /api/briefings/calendar?month=YYYY-MM`.
#[utoipa::path(
    get,
    path = "/api/briefings/calendar",
    operation_id = "getBriefingsCalendar",
    tag = "briefings",
    params(CalendarQuery),
    responses(
        (status = 200, description = "Monthly briefing slot calendar matrix", body = BriefingsCalendarResponse),
        (status = 400, description = "Invalid month parameter", body = ApiErrorResponse),
    )
)]
pub(crate) async fn handle_calendar(
    db_path: &str,
    query: CalendarQuery,
    now_secs: i64,
) -> Response {
    let project = resolve_project(query.project.as_deref());
    let reply =
        coord_intake::get_calendar_month(db_path, Some(&project), query.month.as_deref(), now_secs)
            .await;
    typed_summary_response::<BriefingsCalendarResponse>(&reply)
}

/// Serve `GET /api/briefings/search?q=...&limit=20`.
#[utoipa::path(
    get,
    path = "/api/briefings/search",
    operation_id = "searchBriefings",
    tag = "briefings",
    params(SearchQuery),
    responses(
        (status = 200, description = "Matching published briefing editions", body = BriefingsSearchResponse),
        (status = 400, description = "Invalid search limit", body = ApiErrorResponse),
    )
)]
pub(crate) async fn handle_search(db_path: &str, query: SearchQuery) -> Response {
    let limit = match query
        .limit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => match raw.parse::<usize>() {
            Ok(parsed) if parsed > 0 => Some(parsed),
            _ => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(ApiErrorResponse::with_message(
                        "invalid_input",
                        "limit must be a positive integer",
                    )),
                )
                    .into_response();
            }
        },
    };
    let project = resolve_project(query.project.as_deref());
    let q = query.q.as_deref().unwrap_or("");
    let reply = coord_intake::search_briefings(db_path, Some(&project), q, limit).await;
    typed_summary_response::<BriefingsSearchResponse>(&reply)
}

/// Serve `POST /api/briefings/read` with `{ "edition_id": "...", "read": true|false }`.
#[utoipa::path(
    post,
    path = "/api/briefings/read",
    operation_id = "markBriefingRead",
    tag = "briefings",
    request_body = BriefingMarkReadRequest,
    responses(
        (status = 200, description = "Updated briefing read state", body = BriefingReadResponse),
        (status = 400, description = "Invalid request body", body = ApiErrorResponse),
        (status = 404, description = "Briefing edition not found", body = ApiErrorResponse),
    )
)]
pub(crate) async fn handle_mark_read(db_path: &str, data: &Value, now_secs: i64) -> Response {
    let Some(edition_id) = data
        .get("edition_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(ApiErrorResponse::with_message(
                "invalid_input",
                "edition_id must be a non-empty string",
            )),
        )
            .into_response();
    };
    let read_flag = match data.get("read") {
        None => true,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(ApiErrorResponse::with_message(
                    "invalid_input",
                    "read must be a boolean",
                )),
            )
                .into_response();
        }
    };
    let state = coord_intake::SummaryReadState::from(read_flag);
    let reply = coord_intake::set_summary_read(db_path, edition_id, state, now_secs).await;
    typed_summary_response::<BriefingReadResponse>(&reply)
}

fn typed_summary_response<T>(reply: &coord_intake::Reply) -> Response
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    if !reply.succeeded() {
        return reply_to_summary_response(reply);
    }
    match serde_json::from_str::<T>(reply.json()) {
        Ok(dto) => (StatusCode::OK, Json(dto)).into_response(),
        Err(err) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(ApiErrorResponse::with_message(
                "serialization_error",
                err.to_string(),
            )),
        )
            .into_response(),
    }
}

fn reply_to_summary_response(reply: &coord_intake::Reply) -> Response {
    let body: Value = serde_json::from_str(reply.json()).unwrap_or_else(|_| json!({}));
    if reply.succeeded() {
        return (StatusCode::OK, Json(body)).into_response();
    }
    let status = match body.get("error").and_then(Value::as_str) {
        Some("not_found") => StatusCode::NOT_FOUND,
        Some("invalid_input" | "invalid_json") => StatusCode::BAD_REQUEST,
        Some("conflict") => StatusCode::CONFLICT,
        _ => StatusCode::SERVICE_UNAVAILABLE,
    };
    (status, Json(body)).into_response()
}
