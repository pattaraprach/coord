//! Authenticated HTTP adapters for the Scheduled Owner Summary Page:
//! - `GET /api/briefings?date=YYYY-MM-DD`
//! - `GET /api/briefings/calendar?month=YYYY-MM`
//! - `GET /api/briefings/search?q=...&limit=20`
//! - `POST /api/briefings/read`

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

#[derive(Debug, Default, Deserialize)]
pub(crate) struct DayQuery {
    pub(crate) date: Option<String>,
    pub(crate) project: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct CalendarQuery {
    pub(crate) month: Option<String>,
    pub(crate) project: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct SearchQuery {
    pub(crate) q: Option<String>,
    pub(crate) limit: Option<String>,
    pub(crate) project: Option<String>,
}

/// Serve `GET /api/briefings?date=YYYY-MM-DD`.
pub(crate) async fn handle_day(db_path: &str, query: DayQuery, now_secs: i64) -> Response {
    let project = resolve_project(query.project.as_deref());
    let reply =
        coord_intake::get_day_briefings(db_path, Some(&project), query.date.as_deref(), now_secs)
            .await;
    reply_to_summary_response(&reply)
}

/// Serve `GET /api/briefings/calendar?month=YYYY-MM`.
pub(crate) async fn handle_calendar(
    db_path: &str,
    query: CalendarQuery,
    now_secs: i64,
) -> Response {
    let project = resolve_project(query.project.as_deref());
    let reply =
        coord_intake::get_calendar_month(db_path, Some(&project), query.month.as_deref(), now_secs)
            .await;
    reply_to_summary_response(&reply)
}

/// Serve `GET /api/briefings/search?q=...&limit=20`.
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
                    Json(json!({
                        "error": "invalid_input",
                        "message": "limit must be a positive integer"
                    })),
                )
                    .into_response();
            }
        },
    };
    let project = resolve_project(query.project.as_deref());
    let q = query.q.as_deref().unwrap_or("");
    let reply = coord_intake::search_briefings(db_path, Some(&project), q, limit).await;
    reply_to_summary_response(&reply)
}

/// Serve `POST /api/briefings/read` with `{ "edition_id": "...", "read": true|false }`.
pub(crate) async fn handle_mark_read(db_path: &str, data: &Value, now_secs: i64) -> Response {
    let Some(edition_id) = data
        .get("edition_id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return (
            StatusCode::BAD_REQUEST,
            Json(json!({
                "error": "invalid_input",
                "message": "edition_id must be a non-empty string"
            })),
        )
            .into_response();
    };
    let read_flag = match data.get("read") {
        None => true,
        Some(Value::Bool(flag)) => *flag,
        Some(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(json!({
                    "error": "invalid_input",
                    "message": "read must be a boolean"
                })),
            )
                .into_response();
        }
    };
    let state = coord_intake::SummaryReadState::from(read_flag);
    let reply = coord_intake::set_summary_read(db_path, edition_id, state, now_secs).await;
    reply_to_summary_response(&reply)
}

fn resolve_project(explicit: Option<&str>) -> String {
    if let Some(trimmed) = explicit.map(str::trim).filter(|s| !s.is_empty()) {
        return trimmed.to_owned();
    }
    for var in ["COORD_TRACKER_REPO", "COORD_REPO"] {
        if let Ok(raw) = std::env::var(var) {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                return trimmed.to_owned();
            }
        }
    }
    coord_intake::DEFAULT_PROJECT.to_owned()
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
