//! Loopback-only HTTP/1.1 owner server (`127.0.0.1`) powered by `axum` with in-process
//! `coord-intake` calls.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, Path as RoutePath, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::net::TcpListener;

use crate::owner::artifacts::{ARTIFACT_CSP, ArtifactStore};
use crate::owner::questions;
use crate::owner::sse::QuestionEventBus;
use crate::owner::train::TrainReader;

pub(crate) const DEFAULT_PORT: u16 = 7840;
pub(crate) const DEFAULT_BIND: &str = "127.0.0.1";
const MAX_BODY_BYTES: usize = 128 * 1024;
const SNAPSHOT_PLACEHOLDER: &str =
    "<script id=\"snapshot\" type=\"application/json\">\"COORD_BOARD_DATA\"</script>";
const SNAPSHOT_NULL: &str = "<script id=\"snapshot\" type=\"application/json\">null</script>";

#[derive(Debug, Clone)]
pub(crate) struct ServeConfig {
    pub(crate) db_path: String,
    pub(crate) bind: String,
    pub(crate) port: u16,
    pub(crate) monitor_json_path: Option<String>,
    pub(crate) owner_key_path: String,
    pub(crate) board_html_path: Option<String>,
}

struct AppState {
    db_path: String,
    monitor_json_path: Option<String>,
    owner_key: String,
    board_html: Option<String>,
    expected_host: String,
    expected_origin: String,
    train: TrainReader,
    artifacts: ArtifactStore,
    question_events: QuestionEventBus,
}

struct JsonBody(Value);

impl<S: Send + Sync> FromRequest<S> for JsonBody {
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        let bytes = Bytes::from_request(req, state).await.map_err(|err| {
            let status = if err.status() == StatusCode::PAYLOAD_TOO_LARGE {
                StatusCode::PAYLOAD_TOO_LARGE
            } else {
                StatusCode::BAD_REQUEST
            };
            json_response(status, json!({}))
        })?;
        let value = serde_json::from_slice::<Value>(&bytes).map_err(|_| {
            json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid json"}))
        })?;
        Ok(Self(value))
    }
}

/// Format a `--bind` value and `--port` fallback into a `host:port` bind string,
/// preserving any explicit port already present in `bind` (for example `127.0.0.1:7841`).
pub(crate) fn format_bind_addr(bind: &str, port: u16) -> String {
    let trimmed = bind.trim();
    if trimmed.is_empty() {
        return format!("{DEFAULT_BIND}:{port}");
    }
    if trimmed.parse::<SocketAddr>().is_ok() {
        return trimmed.to_owned();
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return SocketAddr::new(ip, port).to_string();
    }
    if let Some((host, raw_port)) = trimmed.rsplit_once(':')
        && !host.is_empty()
        && !host.contains(':')
        && raw_port.parse::<u16>().is_ok()
    {
        return trimmed.to_owned();
    }
    format!("{trimmed}:{port}")
}

pub(crate) async fn bind_listener(bind: &str, port: u16) -> io::Result<TcpListener> {
    TcpListener::bind(format_bind_addr(bind, port)).await
}

pub(crate) async fn serve(config: ServeConfig) -> io::Result<ExitCode> {
    let listener = bind_listener(&config.bind, config.port).await?;
    serve_with_listener(listener, config, shutdown_signal()).await
}

pub(crate) async fn serve_with_listener<F>(
    listener: TcpListener,
    config: ServeConfig,
    shutdown: F,
) -> io::Result<ExitCode>
where
    F: Future<Output = ()> + Send + 'static,
{
    let owner_key = load_or_create_owner_key(&config.owner_key_path)?;
    if !Path::new(&config.db_path).exists() {
        let _ = coord_intake::tick(&config.db_path, now_unix_secs()).await;
    }
    let board_html = config
        .board_html_path
        .as_deref()
        .map(load_board_shell)
        .transpose()?;
    let local_addr = listener.local_addr()?;
    let port = local_addr.port();
    let expected_host = local_addr.to_string();
    let expected_origin = format!("http://{expected_host}");
    writeln!(
        io::stdout().lock(),
        "{}",
        json!({
            "listening": expected_origin,
            "port": port,
            "db": config.db_path
        })
    )?;
    let state = Arc::new(AppState {
        db_path: config.db_path,
        monitor_json_path: config.monitor_json_path,
        owner_key,
        board_html,
        expected_host,
        expected_origin,
        train: TrainReader::from_env(),
        artifacts: ArtifactStore::from_env(),
        question_events: QuestionEventBus::new(),
    });
    axum::serve(listener, build_router(state))
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(ExitCode::SUCCESS)
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route(
            "/",
            get(|State(s): State<Arc<AppState>>| std::future::ready(board_shell(&s))),
        )
        .route("/api/health", get(|| std::future::ready(health())))
        .route("/api/question-events", get(handle_question_events))
        .route(
            "/api/questions",
            get(handle_questions_get).post(handle_questions_post),
        )
        .route("/api/train", get(handle_train))
        .route("/api/files", get(handle_files_list))
        .route("/api/files/{id}", get(handle_file_read))
        .route("/api/{*endpoint}", get(handle_get).post(handle_post))
        .fallback(|| std::future::ready(json_response(StatusCode::NOT_FOUND, json!({}))))
        .method_not_allowed_fallback(|| {
            std::future::ready(json_response(StatusCode::NOT_FOUND, json!({})))
        })
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            security_middleware,
        ))
        .with_state(state)
}

async fn security_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if let Some(rejection) = check_request_security(&state, &req) {
        return with_security_headers(rejection);
    }
    with_security_headers(next.run(req).await)
}

fn check_request_security(state: &AppState, req: &Request) -> Option<Response> {
    let headers = req.headers();
    if let Some(raw_len) = headers.get(header::CONTENT_LENGTH) {
        let Some(len) = raw_len
            .to_str()
            .ok()
            .and_then(|s| s.trim().parse::<usize>().ok())
        else {
            return Some(json_response(StatusCode::BAD_REQUEST, json!({})));
        };
        if len > MAX_BODY_BYTES {
            return Some(json_response(StatusCode::PAYLOAD_TOO_LARGE, json!({})));
        }
    }

    let mut hosts = headers.get_all(header::HOST).iter();
    let host_ok = hosts
        .next()
        .and_then(|v| v.to_str().ok())
        .is_some_and(|h| h.eq_ignore_ascii_case(&state.expected_host))
        && hosts.next().is_none();
    let origin_ok = headers
        .get_all(header::ORIGIN)
        .iter()
        .all(|v| v.to_str().ok() == Some(state.expected_origin.as_str()));
    if !host_ok || !origin_ok {
        return Some(json_response(StatusCode::FORBIDDEN, json!({})));
    }

    let is_public = *req.method() == Method::GET && matches!(req.uri().path(), "/api/health" | "/");
    if is_public {
        return None;
    }

    let auth = headers
        .get(header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("");
    if !coord_intake::verify_owner_bearer(auth, &state.owner_key) {
        return Some(json_response(StatusCode::UNAUTHORIZED, json!({})));
    }

    if *req.method() == Method::GET {
        return None;
    }

    let content_type_ok = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.eq_ignore_ascii_case("application/json"));
    let has_origin = headers.contains_key(header::ORIGIN);
    if *req.method() != Method::POST || !content_type_ok || !has_origin {
        return Some(json_response(StatusCode::FORBIDDEN, json!({})));
    }

    None
}

fn with_security_headers(mut res: Response) -> Response {
    let headers = res.headers_mut();
    let is_event_stream = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| ct.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"));

    for (name, val) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(val));
    }
    if !headers.contains_key(header::CONTENT_SECURITY_POLICY) {
        headers.insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static("frame-ancestors 'none'"),
        );
    }
    if !is_event_stream {
        headers.insert(header::CONNECTION, HeaderValue::from_static("close"));
    }
    res
}

fn health() -> Response {
    json_response(
        StatusCode::OK,
        json!({
            "status": "ok",
            "timestamp": coord_intake::format_utc_iso(now_unix_secs())
        }),
    )
}

fn board_shell(state: &AppState) -> Response {
    match state.board_html.as_deref() {
        Some(html) => Html(html.to_owned()).into_response(),
        None => json_response(
            StatusCode::NOT_FOUND,
            json!({"error": "board UI not built"}),
        ),
    }
}

async fn handle_question_events(State(state): State<Arc<AppState>>) -> Response {
    state.question_events.subscribe_sse().into_response()
}

async fn handle_questions_get(State(state): State<Arc<AppState>>) -> Response {
    questions::handle_get(&state.db_path, now_unix_secs()).await
}

async fn handle_questions_post(
    State(state): State<Arc<AppState>>,
    JsonBody(data): JsonBody,
) -> Response {
    questions::handle_post(
        &state.db_path,
        &data,
        now_unix_secs(),
        &state.question_events,
    )
    .await
}

async fn handle_train(State(state): State<Arc<AppState>>) -> Response {
    json_response(StatusCode::OK, state.train.read().await)
}

async fn handle_files_list(State(state): State<Arc<AppState>>) -> Response {
    match state.artifacts.list().await {
        Some(view) => match serde_json::to_value(view) {
            Ok(body) => json_response(StatusCode::OK, body),
            Err(_) => json_response(
                StatusCode::SERVICE_UNAVAILABLE,
                json!({"error": "Feature files unavailable."}),
            ),
        },
        None => json_response(StatusCode::OK, Value::Null),
    }
}

async fn handle_file_read(
    State(state): State<Arc<AppState>>,
    RoutePath(id): RoutePath<String>,
) -> Response {
    let Some(file) = state.artifacts.read(&id).await else {
        return json_response(StatusCode::NOT_FOUND, json!({}));
    };
    let mut res = (StatusCode::OK, file.data).into_response();
    let headers = res.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static(file.content_type),
    );
    headers.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(ARTIFACT_CSP),
    );
    headers.insert(
        header::CONTENT_DISPOSITION,
        HeaderValue::from_static("attachment"),
    );
    res
}

async fn handle_get(
    State(state): State<Arc<AppState>>,
    RoutePath(endpoint): RoutePath<String>,
) -> Response {
    let now_secs = now_unix_secs();
    let reply = match endpoint.as_str() {
        "board" => {
            let board_reply = coord_intake::board(&state.db_path).await;
            return board_reply_to_http(&board_reply);
        }
        "status" => coord_intake::status(&state.db_path).await,
        "rotation" => coord_intake::rotation(&state.db_path).await,
        "answers" => {
            let now_ms = now_secs.saturating_mul(1_000);
            let cmd = json!({ "kind": "list_answers", "batch": null, "now_ms": now_ms });
            coord_intake::administer(&state.db_path, &cmd.to_string()).await
        }
        kind @ ("ci" | "admit") => {
            let args = vec![kind.to_owned()];
            coord_intake::feedback(
                &state.db_path,
                &args,
                state.monitor_json_path.as_deref(),
                now_secs,
            )
            .await
        }
        _ => return json_response(StatusCode::NOT_FOUND, json!({})),
    };
    reply_to_http(&reply)
}

async fn handle_post(
    State(state): State<Arc<AppState>>,
    RoutePath(endpoint): RoutePath<String>,
    JsonBody(mut data): JsonBody,
) -> Response {
    let now_secs = now_unix_secs();
    match endpoint.as_str() {
        "rotate" => handle_rotate(&state, &data).await,
        "inspect" => handle_inspect(&state, &data).await,
        "capture" => handle_capture(&state, &data).await,
        "link" => handle_link(&state, &data).await,
        "track" => handle_track(&state, &mut data).await,
        "dispatch" => handle_dispatch(&state, &data, now_secs).await,
        "resolve" => handle_resolve(&state, &mut data).await,
        "review" => handle_review(&state, &mut data).await,
        "answers/enqueue" => {
            handle_answers_mutation(&state, &mut data, "enqueue_answers", now_secs).await
        }
        "answers/move" => {
            handle_answers_mutation(&state, &mut data, "move_answers", now_secs).await
        }
        "answers/report" => {
            handle_answers_mutation(&state, &mut data, "report_answer", now_secs).await
        }
        _ => json_response(StatusCode::NOT_FOUND, json!({})),
    }
}

async fn handle_rotate(state: &AppState, data: &Value) -> Response {
    let Some(generation) = data
        .get("generation")
        .and_then(Value::as_i64)
        .filter(|&g| g > 0)
    else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid generation"}),
        );
    };
    let cmd = json!({"kind": "signal", "generation": generation, "reason": "owner"});
    reply_to_http(&coord_intake::administer(&state.db_path, &cmd.to_string()).await)
}

async fn handle_inspect(state: &AppState, data: &Value) -> Response {
    let Some(id) = data.get("id").and_then(Value::as_i64).filter(|&i| i > 0) else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid id"}));
    };
    reply_to_http(&coord_intake::inspect(&state.db_path, id).await)
}

async fn handle_capture(state: &AppState, data: &Value) -> Response {
    let Some(id) = data
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| is_valid_uuid(s))
    else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid id"}));
    };
    let Some(text) = data
        .get("text")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid text"}));
    };
    let cmd = json!({"source": format!("owner/{id}"), "position": 1, "id": id, "text": text});
    reply_to_http(&coord_intake::capture(&state.db_path, &cmd.to_string()).await)
}

async fn handle_track(state: &AppState, data: &mut Value) -> Response {
    let allowed = data
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|k| matches!(k, "import" | "confirm" | "approve" | "revoke"));
    if !allowed {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "unsupported track kind"}),
        );
    }
    inject_owner_actor(data);
    reply_to_http(&coord_intake::track(&state.db_path, &data.to_string()).await)
}

async fn handle_dispatch(state: &AppState, data: &Value, now_secs: i64) -> Response {
    let allowed = data
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|k| matches!(k, "enqueue" | "reconcile"));
    if !allowed {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "unsupported dispatch kind"}),
        );
    }
    reply_to_http(&coord_intake::dispatch(&state.db_path, now_secs, &data.to_string()).await)
}

async fn handle_resolve(state: &AppState, data: &mut Value) -> Response {
    let valid_change = data
        .get("change_id")
        .and_then(Value::as_str)
        .is_some_and(is_valid_uuid);
    if !valid_change {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid change_id"}),
        );
    }
    inject_owner_actor(data);
    reply_to_http(&coord_intake::resolve(&state.db_path, &data.to_string()).await)
}

async fn handle_review(state: &AppState, data: &mut Value) -> Response {
    let allowed = data
        .get("kind")
        .and_then(Value::as_str)
        .is_some_and(|k| matches!(k, "accept" | "waive" | "withdraw" | "cancel"));
    if !allowed {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "unsupported review kind"}),
        );
    }
    inject_owner_actor(data);
    reply_to_http(&coord_intake::review(&state.db_path, &data.to_string()).await)
}

async fn handle_link(state: &AppState, data: &Value) -> Response {
    let Some(id) = data.get("id").and_then(Value::as_i64).filter(|&v| v > 0) else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid id"}));
    };
    let Some(key) = data
        .get("key")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
    else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid key"}));
    };
    let Some(revision) = data
        .get("revision")
        .and_then(Value::as_i64)
        .filter(|&v| v >= 0)
    else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid revision"}),
        );
    };

    let board_reply = coord_intake::board(&state.db_path).await;
    if !board_reply.succeeded() {
        return reply_to_http(&board_reply);
    }
    let Ok(board) = serde_json::from_str::<Value>(board_reply.json()) else {
        return json_response(StatusCode::CONFLICT, json!({"error": "board unavailable"}));
    };

    let Some(message) = board
        .get("messages")
        .and_then(Value::as_array)
        .and_then(|msgs| {
            msgs.iter()
                .find(|m| m.get("id").and_then(Value::as_i64) == Some(id))
        })
    else {
        return json_response(StatusCode::CONFLICT, json!({"error": "Unknown topic"}));
    };
    let (Some(msg_source), Some(msg_text)) = (
        message.get("source").and_then(Value::as_str),
        message.get("text").and_then(Value::as_str),
    ) else {
        return json_response(StatusCode::CONFLICT, json!({"error": "Unknown topic"}));
    };

    let Some(prior) = board
        .get("suggestions")
        .and_then(Value::as_array)
        .and_then(|items| {
            items.iter().find(|t| {
                t.get("source").and_then(Value::as_str) == Some(msg_source)
                    && t.get("key").and_then(Value::as_str) == Some(key)
            })
        })
    else {
        return json_response(StatusCode::CONFLICT, json!({"error": "Unknown topic"}));
    };

    let Some(evidence) = prior.get("evidence").and_then(Value::as_array) else {
        return json_response(StatusCode::CONFLICT, json!({"error": "Unknown topic"}));
    };
    let has_earlier = evidence.iter().any(|e| {
        e.get("receipt")
            .and_then(Value::as_i64)
            .is_some_and(|r| r < id)
    });
    if !has_earlier {
        return json_response(StatusCode::CONFLICT, json!({"error": "Unknown topic"}));
    }
    let already_linked = evidence
        .iter()
        .any(|e| e.get("receipt").and_then(Value::as_i64) == Some(id));
    if already_linked {
        return json_response(StatusCode::OK, json!({"saved": 0}));
    }
    if prior.get("revision").and_then(Value::as_i64) != Some(revision) {
        return json_response(StatusCode::CONFLICT, json!({"error": "Topic changed"}));
    }

    let Some(next_revision) = revision.checked_add(1) else {
        return json_response(StatusCode::CONFLICT, json!({"error": "Topic changed"}));
    };
    let Some(mut item) = prior.as_object().cloned() else {
        return json_response(StatusCode::CONFLICT, json!({"error": "Unknown topic"}));
    };
    let Some(source) = item.remove("source") else {
        return json_response(StatusCode::CONFLICT, json!({"error": "Unknown topic"}));
    };
    let Some(ev_list) = item.get_mut("evidence").and_then(Value::as_array_mut) else {
        return json_response(StatusCode::CONFLICT, json!({"error": "Unknown topic"}));
    };
    ev_list.push(json!({
        "receipt": id,
        "quote": msg_text,
        "role": "follow_up"
    }));
    item.insert("revision".to_owned(), json!(next_revision));

    let payload = json!({
        "source": source,
        "items": [Value::Object(item)]
    });
    reply_to_http(&coord_intake::suggest(&state.db_path, &payload.to_string()).await)
}

async fn handle_answers_mutation(
    state: &AppState,
    data: &mut Value,
    kind: &str,
    now_secs: i64,
) -> Response {
    let reply = administer_answers(state, data, kind, now_secs).await;
    if reply.succeeded() {
        state.question_events.notify_refresh();
    }
    reply_to_http(&reply)
}

async fn administer_answers(
    state: &AppState,
    data: &mut Value,
    kind: &str,
    now_secs: i64,
) -> coord_intake::Reply {
    if let Some(obj) = data.as_object_mut() {
        let now_ms = now_secs.saturating_mul(1_000);
        obj.insert("kind".to_owned(), json!(kind));
        obj.entry("now_ms").or_insert_with(|| json!(now_ms));
    }
    coord_intake::administer(&state.db_path, &data.to_string()).await
}

fn inject_owner_actor(data: &mut Value) {
    if let Some(obj) = data.as_object_mut() {
        obj.insert("actor".to_owned(), json!("owner"));
    }
}

fn is_valid_uuid(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    bytes.iter().enumerate().all(|(idx, &b)| {
        if matches!(idx, 8 | 13 | 18 | 23) {
            b == b'-'
        } else {
            b.is_ascii_hexdigit()
        }
    })
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

fn board_reply_to_http(reply: &coord_intake::Reply) -> Response {
    let mut body: Value = serde_json::from_str(reply.json()).unwrap_or_else(|_| json!({}));
    if reply.succeeded()
        && let Some(obj) = body.as_object_mut()
    {
        obj.insert("questionsEnabled".to_owned(), Value::Bool(true));
    }
    let status = if reply.succeeded() {
        StatusCode::OK
    } else {
        StatusCode::CONFLICT
    };
    json_response(status, body)
}

fn reply_to_http(reply: &coord_intake::Reply) -> Response {
    let body: Value = serde_json::from_str(reply.json()).unwrap_or_else(|_| json!({}));
    let status = if reply.succeeded() {
        StatusCode::OK
    } else {
        StatusCode::CONFLICT
    };
    json_response(status, body)
}

pub(crate) async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut stream) => {
                let _ = stream.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

fn load_or_create_owner_key(path: &str) -> io::Result<String> {
    let key_path = Path::new(path);
    if fs::symlink_metadata(key_path).is_err() {
        create_owner_key_file(key_path)?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let meta = fs::symlink_metadata(key_path)?;
        if !meta.file_type().is_file() || (meta.permissions().mode() & 0o077) != 0 {
            return Err(io::Error::other("unsafe owner key file permissions"));
        }
    }
    let key = fs::read_to_string(key_path)?.trim().to_owned();
    if !coord_intake::is_valid_owner_key(&key) {
        return Err(io::Error::other("invalid 64-hex owner key"));
    }
    Ok(key)
}

fn create_owner_key_file(key_path: &Path) -> io::Result<()> {
    let key = generate_random_owner_key()?;
    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    match opts.open(key_path) {
        Ok(mut file) => {
            file.write_all(key.as_bytes())?;
            file.sync_all()?;
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt as _;
                fs::set_permissions(key_path, fs::Permissions::from_mode(0o600))?;
            }
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(unix)]
fn generate_random_owner_key() -> io::Result<String> {
    let mut random = [0_u8; 32];
    let mut urandom = File::open("/dev/urandom")?;
    urandom.read_exact(&mut random)?;
    Ok(hex::encode(random))
}

#[cfg(not(unix))]
fn generate_random_owner_key() -> io::Result<String> {
    Err(io::Error::other(
        "automatic owner key creation requires unix /dev/urandom",
    ))
}

fn load_board_shell(path: &str) -> io::Result<String> {
    let raw = fs::read_to_string(path)?;
    if !raw.contains(SNAPSHOT_PLACEHOLDER) {
        return Err(io::Error::other(format!(
            "board shell at {path} is missing snapshot placeholder; build the owner UI first"
        )));
    }
    let shell = raw
        .replace(
            "default-src 'none';",
            "default-src 'none'; connect-src 'self'; frame-src blob:;",
        )
        .replace("img-src data:;", "img-src data: blob:;")
        .replace(SNAPSHOT_PLACEHOLDER, SNAPSHOT_NULL);
    if !shell.contains("application/json\">null</script>") {
        return Err(io::Error::other(format!(
            "board shell at {path} failed snapshot placeholder replacement"
        )));
    }
    Ok(shell)
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn security_headers_preserve_existing_csp_and_sse_connection() {
        let mut artifact_res = (StatusCode::OK, "ok").into_response();
        artifact_res.headers_mut().insert(
            header::CONTENT_SECURITY_POLICY,
            HeaderValue::from_static(ARTIFACT_CSP),
        );
        let secured = with_security_headers(artifact_res);
        assert_eq!(
            secured.headers().get(header::CONTENT_SECURITY_POLICY),
            Some(&HeaderValue::from_static(ARTIFACT_CSP))
        );
        assert_eq!(
            secured.headers().get(header::CONNECTION),
            Some(&HeaderValue::from_static("close"))
        );

        let mut sse_res = (StatusCode::OK, "data: hi\n\n").into_response();
        sse_res.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/event-stream; charset=utf-8"),
        );
        let secured_sse = with_security_headers(sse_res);
        assert!(secured_sse.headers().get(header::CONNECTION).is_none());
        assert_eq!(
            secured_sse.headers().get(header::CONTENT_SECURITY_POLICY),
            Some(&HeaderValue::from_static("frame-ancestors 'none'"))
        );
    }

    #[test]
    fn board_shell_validates_snapshot_marker_fail_closed() {
        let dir = tempdir().expect("tempdir");
        let bad = dir.path().join("bad.html");
        fs::write(&bad, "<html><body>no snapshot marker</body></html>").expect("write bad");
        assert!(load_board_shell(bad.to_str().expect("path")).is_err());

        let pre_null = dir.path().join("pre-null.html");
        fs::write(&pre_null, format!("<html>{SNAPSHOT_NULL}</html>")).expect("write pre-null");
        assert!(load_board_shell(pre_null.to_str().expect("path")).is_err());

        let good = dir.path().join("good.html");
        fs::write(
            &good,
            format!("<html><meta content=\"default-src 'none'; img-src data:;\">{SNAPSHOT_PLACEHOLDER}</html>"),
        )
        .expect("write good");
        let shell = load_board_shell(good.to_str().expect("path")).expect("load valid shell");
        assert!(shell.contains(SNAPSHOT_NULL));
        assert!(shell.contains("connect-src 'self'"));
        assert!(shell.contains("img-src data: blob:;"));
    }

    #[test]
    fn owner_key_auto_creates_mode_0600_and_reloads() {
        let dir = tempdir().expect("tempdir");
        let key_path = dir.path().join("coord.sqlite.owner-key");
        let created = load_or_create_owner_key(key_path.to_str().expect("path")).expect("create");
        assert!(coord_intake::is_valid_owner_key(&created));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let mode = fs::symlink_metadata(&key_path)
                .expect("meta")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
        }
        let reloaded = load_or_create_owner_key(key_path.to_str().expect("path")).expect("reload");
        assert_eq!(reloaded, created);
    }
}
