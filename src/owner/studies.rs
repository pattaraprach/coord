//! Authenticated Owner Board HTTP adapters for Studies:
//! - `GET /api/studies?kind=&domain=&status=&q=`
//! - `POST /api/studies`
//! - `GET /api/studies/{id}`
//! - `POST /api/studies/{id}/decision`
//! - `POST /api/studies/{id}/findings/{code}`
//! - `GET /api/studies/{id}/document?theme=studio|midnight`

use std::str::FromStr as _;

use axum::Json;
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

/// Strict Content-Security-Policy for standalone HTML study documents (zero JavaScript).
pub(crate) const STUDY_DOCUMENT_CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'self'";

#[derive(Debug, Default, Deserialize)]
pub(crate) struct StudiesListQuery {
    pub(crate) kind: Option<String>,
    pub(crate) domain: Option<String>,
    pub(crate) status: Option<String>,
    pub(crate) q: Option<String>,
    pub(crate) project: Option<String>,
    pub(crate) limit: Option<String>,
    pub(crate) open_only: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub(crate) struct StudyDocumentQuery {
    pub(crate) theme: Option<String>,
}

/// Serve `GET /api/studies?kind=&domain=&status=&q=`.
pub(crate) async fn handle_list(db_path: &str, query: StudiesListQuery) -> Response {
    let limit = match query
        .limit
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        None => None,
        Some(raw) => match raw.parse::<usize>() {
            Ok(n) if n > 0 => Some(n),
            _ => {
                return bad_request("limit must be a positive integer");
            }
        },
    };
    let open_only = match query.open_only.as_deref().map(str::trim) {
        Some("1" | "true") => coord_intake::OpenOnlyFilter::OpenOnly,
        _ => coord_intake::OpenOnlyFilter::All,
    };
    let filter = coord_intake::StudyListFilter {
        project: query.project,
        kind: query.kind,
        domain: query.domain,
        status: query.status,
        q: query.q,
        open_only,
        limit,
    };
    let reply = coord_intake::list_studies(db_path, &filter).await;
    reply_to_response(&reply)
}

/// Serve `POST /api/studies` (`{ kind, domain, title, owner_request }`).
pub(crate) async fn handle_create(db_path: &str, data: &Value, now_secs: i64) -> Response {
    let Some(obj) = data.as_object() else {
        return bad_request("request body must be a JSON object");
    };
    let Some(kind) = req_non_empty_str(obj, "kind") else {
        return bad_request("kind must be a non-empty string");
    };
    let Some(domain) = req_non_empty_str(obj, "domain") else {
        return bad_request("domain must be a non-empty string");
    };
    let Some(title) = req_non_empty_str(obj, "title") else {
        return bad_request("title must be a non-empty string");
    };
    let owner_request = obj
        .get("owner_request")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let project = obj
        .get("project")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let input = coord_intake::CreateStudyInput {
        project,
        kind: kind.to_owned(),
        domain: domain.to_owned(),
        title: title.to_owned(),
        owner_request,
        assigned_worker: None,
        ..coord_intake::CreateStudyInput::default()
    };
    let reply = coord_intake::create_study(db_path, &input, now_secs).await;
    if !reply.succeeded() {
        return reply_to_response(&reply);
    }
    let study: Value = serde_json::from_str(reply.json()).unwrap_or_else(|_| json!({}));
    (StatusCode::OK, Json(json!({ "ok": true, "study": study }))).into_response()
}

/// Serve `GET /api/studies/{id}`.
pub(crate) async fn handle_show(db_path: &str, id: &str) -> Response {
    let reply = coord_intake::get_study(db_path, id, coord_intake::VisualMode::Include).await;
    reply_to_response(&reply)
}

/// Serve `POST /api/studies/{id}/decision`.
pub(crate) async fn handle_decision(
    db_path: &str,
    id: &str,
    data: &Value,
    now_secs: i64,
) -> Response {
    let Some(obj) = data.as_object() else {
        return bad_request("request body must be a JSON object");
    };
    let Some(decision) = req_non_empty_str(obj, "decision") else {
        return bad_request("decision must be a non-empty string");
    };
    let input = coord_intake::OwnerDecisionInput {
        decision: decision.to_owned(),
        note: obj
            .get("note")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
        superseded_by: obj
            .get("superseded_by")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    };
    let reply = coord_intake::apply_owner_study_decision(db_path, id, &input, now_secs).await;
    reply_to_response(&reply)
}

/// Serve `POST /api/studies/{id}/findings/{code}`.
pub(crate) async fn handle_finding_action(
    db_path: &str,
    id: &str,
    code: &str,
    data: &Value,
    now_secs: i64,
) -> Response {
    let Some(obj) = data.as_object() else {
        return bad_request("request body must be a JSON object");
    };
    let Some(action) = req_non_empty_str(obj, "action") else {
        return bad_request("action must be a non-empty string");
    };
    let input = coord_intake::OwnerFindingActionInput {
        action: action.to_owned(),
        note: obj
            .get("note")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned),
    };
    let reply = coord_intake::apply_owner_finding_action(db_path, id, code, &input, now_secs).await;
    reply_to_response(&reply)
}

/// Serve `GET /api/studies/{id}/document?theme=studio|midnight`.
pub(crate) async fn handle_document(
    db_path: &str,
    id: &str,
    query: StudyDocumentQuery,
    request_headers: &HeaderMap,
) -> Response {
    let theme =
        match coord_intake::StudyHtmlTheme::from_str(query.theme.as_deref().unwrap_or("studio")) {
            Ok(parsed) => parsed,
            Err(msg) => return bad_request(&msg),
        };
    let doc = match coord_intake::render_study_document_html(db_path, id, theme).await {
        Ok(rendered) => rendered,
        Err(coord_intake::StudyDocumentError::NotFound(msg)) => {
            return (
                StatusCode::NOT_FOUND,
                Json(json!({ "error": "not_found", "message": msg })),
            )
                .into_response();
        }
        Err(coord_intake::StudyDocumentError::Invalid(msg)) => {
            return bad_request(&msg);
        }
        Err(err) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(json!({ "error": "unavailable", "message": err.to_string() })),
            )
                .into_response();
        }
    };

    let opaque_tag = format!("\"{}\"", doc.digest);
    let etag_value = HeaderValue::from_str(&format!("W/{opaque_tag}"))
        .expect("hex digest produces valid ETag header");
    let unchanged = request_headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|header_val| weak_etag_matches(header_val, &opaque_tag));

    let mut res = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        (StatusCode::OK, doc.html).into_response()
    };
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/html; charset=utf-8"),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(STUDY_DOCUMENT_CSP),
    );
    headers.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    headers.insert(header::ETAG, etag_value);
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

fn weak_etag_matches(if_none_match: &str, opaque_tag: &str) -> bool {
    if_none_match
        .split(',')
        .map(str::trim)
        .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == opaque_tag)
}

fn req_non_empty_str<'a>(obj: &'a serde_json::Map<String, Value>, key: &str) -> Option<&'a str> {
    obj.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
}

fn bad_request(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        Json(json!({ "error": "invalid_input", "message": message })),
    )
        .into_response()
}

fn reply_to_response(reply: &coord_intake::Reply) -> Response {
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
