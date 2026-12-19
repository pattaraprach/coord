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
use serde_json::{Value, json};

use crate::api_dto::{
    ApiErrorResponse, CreateStudyRequest, CreateStudyResponse, DecideStudyRequest,
    DecideStudyResponse, StudiesListResponse, StudyDetailDto, StudyFindingActionRequest,
    StudyFindingActionResponse,
};
pub(crate) use crate::api_dto::{StudiesListQuery, StudyDocumentQuery};

/// Strict Content-Security-Policy for standalone HTML study documents (zero JavaScript).
pub(crate) const STUDY_DOCUMENT_CSP: &str =
    "default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'self'";

/// Serve `GET /api/studies?kind=&domain=&status=&q=`.
#[utoipa::path(
    get,
    path = "/api/studies",
    operation_id = "listStudies",
    tag = "studies",
    params(StudiesListQuery),
    responses(
        (status = 200, description = "Filtered studies and project counts", body = StudiesListResponse),
        (status = 400, description = "Invalid filter parameter", body = ApiErrorResponse),
    )
)]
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
    typed_reply_to_response::<StudiesListResponse>(&reply)
}

/// Serve `POST /api/studies` (`{ kind, domain, title, owner_request }`).
#[utoipa::path(
    post,
    path = "/api/studies",
    operation_id = "createStudy",
    tag = "studies",
    request_body = CreateStudyRequest,
    responses(
        (status = 200, description = "Created study detail", body = CreateStudyResponse),
        (status = 400, description = "Invalid study payload", body = ApiErrorResponse),
    )
)]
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
    let owner_coordinator = obj
        .get("owner_coordinator")
        .or_else(|| obj.get("coordinator"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let owner_coordinator_session = obj
        .get("owner_coordinator_session")
        .or_else(|| obj.get("coordinator_session"))
        .and_then(Value::as_str)
        .map(ToOwned::to_owned);
    let input = coord_intake::CreateStudyInput {
        project,
        kind: kind.to_owned(),
        domain: domain.to_owned(),
        title: title.to_owned(),
        owner_request,
        assigned_worker: None,
        linked_tasks: Vec::new(),
        linked_prs: Vec::new(),
        linked_issues: Vec::new(),
        linked_adrs: Vec::new(),
        linked_questions: Vec::new(),
        owner_coordinator,
        owner_coordinator_session,
    };
    let reply = coord_intake::create_study(db_path, &input, now_secs).await;
    if !reply.succeeded() {
        return reply_to_response(&reply);
    }
    match serde_json::from_str::<StudyDetailDto>(reply.json()) {
        Ok(study) => (
            StatusCode::OK,
            Json(CreateStudyResponse { ok: true, study }),
        )
            .into_response(),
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

/// Serve `GET /api/studies/{id}`.
#[utoipa::path(
    get,
    path = "/api/studies/{id}",
    operation_id = "getStudy",
    tag = "studies",
    params(("id" = String, Path, description = "Study identifier (AUD-###, PLN-###, or RES-###)")),
    responses(
        (status = 200, description = "Full study detail with findings and visual payload", body = StudyDetailDto),
        (status = 404, description = "Study not found", body = ApiErrorResponse),
    )
)]
pub(crate) async fn handle_show(db_path: &str, id: &str) -> Response {
    let reply = coord_intake::get_study(db_path, id, coord_intake::VisualMode::Include).await;
    typed_reply_to_response::<StudyDetailDto>(&reply)
}

/// Serve `POST /api/studies/{id}/decision`.
///
/// Records the decision in `SQLite`, appends a concise `DECISION` audit row to `ledger_entries`,
/// and immediately pushes to the study's `owner_coordinator` via `paseo::routing` (`queue` mode).
/// Transport failure never fails the persisted `SQLite` decision; it is reported under `delivery`.
#[utoipa::path(
    post,
    path = "/api/studies/{id}/decision",
    operation_id = "decideStudy",
    tag = "studies",
    params(("id" = String, Path, description = "Study identifier")),
    request_body = DecideStudyRequest,
    responses(
        (status = 200, description = "Updated study and coordinator delivery outcome", body = DecideStudyResponse),
        (status = 400, description = "Invalid decision payload", body = ApiErrorResponse),
        (status = 404, description = "Study not found", body = ApiErrorResponse),
    )
)]
pub(crate) async fn handle_decision(
    db_path: &str,
    id: &str,
    data: &Value,
    now_secs: i64,
) -> Response {
    let transport = coord_intake::PaseoRoutedTransport::from_env();
    handle_decision_with_transport(db_path, id, data, now_secs, &transport).await
}

pub(crate) async fn handle_decision_with_transport<T: coord_intake::RoutedMessageTransport>(
    db_path: &str,
    id: &str,
    data: &Value,
    now_secs: i64,
    transport: &T,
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
    if !reply.succeeded() {
        return reply_to_response(&reply);
    }

    let mut response: DecideStudyResponse = match serde_json::from_str(reply.json()) {
        Ok(parsed) => parsed,
        Err(err) => {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(ApiErrorResponse::with_message(
                    "serialization_error",
                    err.to_string(),
                )),
            )
                .into_response();
        }
    };
    let delivery =
        audit_and_deliver_study_decision(db_path, id, &response.study, &input, now_secs, transport)
            .await;
    response.delivery = Some(delivery);
    (StatusCode::OK, Json(response)).into_response()
}

/// Write a concise `DECISION` audit row to `ledger_entries` and push the decision to the
/// study's owning coordinator via canonical `paseo::routing` (never failing the SQLite write).
async fn audit_and_deliver_study_decision<T: coord_intake::RoutedMessageTransport>(
    db_path: &str,
    fallback_id: &str,
    study: &StudyDetailDto,
    input: &coord_intake::OwnerDecisionInput,
    now_secs: i64,
    transport: &T,
) -> coord_intake::RoutedDeliveryOutcome {
    let study_id = if study.id.is_empty() {
        fallback_id
    } else {
        study.id.as_str()
    };
    let project = (!study.project.is_empty()).then_some(study.project.as_str());
    let trimmed_owner = study.owner_coordinator.trim();
    let owner_coordinator = if trimmed_owner.is_empty() {
        "main".to_owned()
    } else {
        trimmed_owner.to_ascii_lowercase()
    };
    let owner_coordinator_session = study
        .owner_coordinator_session
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let reviewed_at = study.reviewed_at.unwrap_or(now_secs);

    let decision_lower = input.decision.trim().to_ascii_lowercase();
    let note_trimmed = input.note.as_deref().map_or("", str::trim);
    let ledger_text = if note_trimmed.is_empty() {
        format!("STUDY {study_id} {decision_lower}")
    } else {
        format!("STUDY {study_id} {decision_lower}: {note_trimmed}")
    };

    let audit_input = coord_intake::ledger_bus::LedgerAddInput {
        from: "owner".to_owned(),
        to: owner_coordinator.clone(),
        status: "DECISION".to_owned(),
        text: ledger_text.clone(),
        pr: None,
        host: None,
        session_id: None,
        priority: None,
        extra: None,
        source: Some("owner-api".to_owned()),
        request_id: Some(format!(
            "study-decision:{study_id}:{decision_lower}:{reviewed_at}"
        )),
    };
    let _ = coord_intake::ledger_bus::ledger_add(db_path, &audit_input).await;

    let target = coord_intake::resolve_attributed_target(
        db_path,
        project,
        Some(&owner_coordinator),
        owner_coordinator_session,
        None,
    )
    .await
    .ok()
    .flatten();

    let message_id = coord_intake::deterministic_message_id(
        "coord-study-decision-v1",
        &format!("{study_id}:{decision_lower}:{reviewed_at}"),
    );
    let notice_text = format!("[owner-decision] {ledger_text}");
    coord_intake::deliver_best_effort(
        transport,
        &owner_coordinator,
        target.as_ref(),
        &notice_text,
        &message_id,
    )
    .await
}

/// Serve `POST /api/studies/{id}/findings/{code}`.
#[utoipa::path(
    post,
    path = "/api/studies/{id}/findings/{code}",
    operation_id = "actOnStudyFinding",
    tag = "studies",
    params(
        ("id" = String, Path, description = "Study identifier"),
        ("code" = String, Path, description = "Finding code within the study"),
    ),
    request_body = StudyFindingActionRequest,
    responses(
        (status = 200, description = "Updated study and any created task or question reference", body = StudyFindingActionResponse),
        (status = 400, description = "Invalid finding action", body = ApiErrorResponse),
        (status = 404, description = "Study or finding not found", body = ApiErrorResponse),
    )
)]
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
    typed_reply_to_response::<StudyFindingActionResponse>(&reply)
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
                Json(ApiErrorResponse::with_message("not_found", msg)),
            )
                .into_response();
        }
        Err(coord_intake::StudyDocumentError::Invalid(msg)) => {
            return bad_request(&msg);
        }
        Err(err) => {
            return (
                StatusCode::SERVICE_UNAVAILABLE,
                Json(ApiErrorResponse::with_message(
                    "unavailable",
                    err.to_string(),
                )),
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
        Json(ApiErrorResponse::with_message("invalid_input", message)),
    )
        .into_response()
}

fn typed_reply_to_response<T>(reply: &coord_intake::Reply) -> Response
where
    T: serde::de::DeserializeOwned + serde::Serialize,
{
    if !reply.succeeded() {
        return reply_to_response(reply);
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

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::to_bytes;
    use std::sync::Mutex;
    use tempfile::tempdir;

    const MAIN_UUID: &str = "81a6317a-1111-4222-8333-444444444444";
    const PP_UUID: &str = "92b7428b-2222-4333-8444-555555555555";
    const EXPLICIT_UUID: &str = "b4d9640d-4444-4555-8666-777777777777";

    #[derive(Clone)]
    struct SentDecision {
        coordinator: String,
        session_id: String,
        text: String,
        active_turn_behavior: coord_intake::ActiveTurnBehavior,
    }

    #[derive(Default)]
    struct FakeRoutedTransport {
        fail_with: Mutex<Option<String>>,
        sent: Mutex<Vec<SentDecision>>,
    }

    impl FakeRoutedTransport {
        fn failing(msg: &str) -> Self {
            Self {
                fail_with: Mutex::new(Some(msg.to_owned())),
                sent: Mutex::default(),
            }
        }

        fn records(&self) -> Vec<SentDecision> {
            self.sent.lock().expect("lock").clone()
        }
    }

    impl coord_intake::RoutedMessageTransport for FakeRoutedTransport {
        fn send(
            &self,
            request: coord_intake::RoutedMessageRequest<'_>,
        ) -> impl std::future::Future<Output = Result<coord_intake::RoutedDeliveryOutcome, String>> + Send
        {
            self.sent.lock().expect("lock").push(SentDecision {
                coordinator: request.target.name.clone(),
                session_id: request.target.session_id.clone(),
                text: request.text.to_owned(),
                active_turn_behavior: request.active_turn_behavior,
            });
            let err = self.fail_with.lock().expect("lock").clone();
            let method = if request.target.server_id.is_some() {
                "paseo-remote"
            } else {
                "paseo-local"
            };
            let coordinator = request.target.name.clone();
            std::future::ready(match err {
                Some(e) => Err(e),
                None => Ok(coord_intake::RoutedDeliveryOutcome {
                    coordinator,
                    delivered: true,
                    method: method.to_owned(),
                    error: None,
                }),
            })
        }
    }

    async fn response_json(resp: Response) -> (StatusCode, Value) {
        let status = resp.status();
        let bytes = to_bytes(resp.into_body(), 1024 * 1024).await.unwrap();
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    }

    async fn register_main_and_pp(db: &str) {
        for (name, role, sess) in [
            ("main", coord_intake::CoordinatorRole::Primary, MAIN_UUID),
            ("pp", coord_intake::CoordinatorRole::Secondary, PP_UUID),
        ] {
            let reg = coord_intake::register_coordinator(
                db,
                &coord_intake::RegisterCoordinatorInput {
                    project: Some("acme/demo".to_owned()),
                    name: name.to_owned(),
                    role,
                    host_server_id: None,
                    session_id: sess.to_owned(),
                },
                100,
            )
            .await;
            assert!(reg.succeeded(), "{}", reg.json());
        }
    }

    #[tokio::test]
    async fn study_decision_routes_to_owner_coordinator_and_writes_ledger_audit() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("coord.sqlite").to_str().unwrap().to_owned();
        register_main_and_pp(&db).await;

        let created = coord_intake::create_study(
            &db,
            &coord_intake::CreateStudyInput {
                project: Some("acme/demo".to_owned()),
                kind: "audit".to_owned(),
                domain: "ux".to_owned(),
                title: "Owner board delivery feedback".to_owned(),
                owner_request: "Audit studies UX".to_owned(),
                owner_coordinator: Some("pp".to_owned()),
                ..coord_intake::CreateStudyInput::default()
            },
            200,
        )
        .await;
        assert!(created.succeeded(), "{}", created.json());
        let created_doc: Value = serde_json::from_str(created.json()).unwrap();
        let study_id = created_doc["id"].as_str().unwrap().to_owned();
        assert_eq!(created_doc["owner_coordinator"], "pp");

        let ok_transport = FakeRoutedTransport::default();
        let resp = handle_decision_with_transport(
            &db,
            &study_id,
            &json!({ "decision": "accept", "note": "Ship phase 1" }),
            210,
            &ok_transport,
        )
        .await;
        let (status, body) = response_json(resp).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(body["study"]["status"], "accepted");
        assert_eq!(body["delivery"]["coordinator"], "pp");
        assert_eq!(body["delivery"]["delivered"], true);
        assert_eq!(body["delivery"]["method"], "paseo-local");

        let sent = ok_transport.records();
        assert_eq!(sent.len(), 1);
        assert_eq!(sent[0].coordinator, "pp");
        assert_eq!(sent[0].session_id, PP_UUID);
        assert_eq!(
            sent[0].active_turn_behavior,
            coord_intake::ActiveTurnBehavior::Queue
        );
        assert!(
            sent[0]
                .text
                .contains(&format!("STUDY {study_id} accept: Ship phase 1"))
        );

        let tail = coord_intake::ledger_bus::ledger_tail(
            &db,
            &coord_intake::ledger_bus::LedgerTailQuery {
                from: Some("owner".to_owned()),
                to: Some("pp".to_owned()),
                status: Some("DECISION".to_owned()),
                ..coord_intake::ledger_bus::LedgerTailQuery::default()
            },
        )
        .await;
        assert!(tail.succeeded(), "{}", tail.json());
        let tail_doc: Value = serde_json::from_str(tail.json()).unwrap();
        let rows = tail_doc["entries"].as_array().unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0]["text"],
            format!("STUDY {study_id} accept: Ship phase 1")
        );
    }

    #[tokio::test]
    async fn study_decision_handles_offline_transport_and_explicit_session_fallback() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("coord.sqlite").to_str().unwrap().to_owned();
        register_main_and_pp(&db).await;

        let created_main = coord_intake::create_study(
            &db,
            &coord_intake::CreateStudyInput {
                project: Some("acme/demo".to_owned()),
                kind: "plan".to_owned(),
                domain: "architecture".to_owned(),
                title: "Canonical routing plan".to_owned(),
                owner_request: "Unify routing".to_owned(),
                ..coord_intake::CreateStudyInput::default()
            },
            220,
        )
        .await;
        assert!(created_main.succeeded(), "{}", created_main.json());
        let main_study_id = serde_json::from_str::<Value>(created_main.json()).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();

        let offline = FakeRoutedTransport::failing("connection refused");
        let resp_off = handle_decision_with_transport(
            &db,
            &main_study_id,
            &json!({ "decision": "accept" }),
            230,
            &offline,
        )
        .await;
        let (off_status, off_body) = response_json(resp_off).await;
        assert_eq!(
            off_status,
            StatusCode::OK,
            "offline delivery must not fail decision"
        );
        assert_eq!(off_body["study"]["status"], "accepted");
        assert_eq!(off_body["delivery"]["coordinator"], "main");
        assert_eq!(off_body["delivery"]["delivered"], false);
        assert!(
            off_body["delivery"]["error"]
                .as_str()
                .unwrap_or("")
                .contains("connection refused")
        );

        let created_beta = coord_intake::create_study(
            &db,
            &coord_intake::CreateStudyInput {
                project: Some("acme/demo".to_owned()),
                kind: "research".to_owned(),
                domain: "ci".to_owned(),
                title: "Beta study".to_owned(),
                owner_request: "Check beta".to_owned(),
                owner_coordinator: Some("beta".to_owned()),
                owner_coordinator_session: Some(EXPLICIT_UUID.to_owned()),
                ..coord_intake::CreateStudyInput::default()
            },
            240,
        )
        .await;
        let beta_id = serde_json::from_str::<Value>(created_beta.json()).unwrap()["id"]
            .as_str()
            .unwrap()
            .to_owned();
        let beta_transport = FakeRoutedTransport::default();
        let resp_beta = handle_decision_with_transport(
            &db,
            &beta_id,
            &json!({ "decision": "request_revision", "note": "Add benchmarks" }),
            250,
            &beta_transport,
        )
        .await;
        let (beta_status, beta_body) = response_json(resp_beta).await;
        assert_eq!(beta_status, StatusCode::OK);
        assert_eq!(beta_body["delivery"]["coordinator"], "beta");
        assert_eq!(beta_body["delivery"]["delivered"], true);
        assert_eq!(beta_transport.records()[0].session_id, EXPLICIT_UUID);
    }
}
