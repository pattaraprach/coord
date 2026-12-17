//! Loopback-only HTTP/1.1 owner server (`127.0.0.1`) powered by `axum` with in-process
//! `coord-intake` calls.

use std::fs;
use std::io::{self, Write};
use std::net::SocketAddr;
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

const MAX_BODY_BYTES: usize = 128 * 1024;

#[derive(Debug, Clone)]
pub(crate) struct ServeConfig {
    pub(crate) db_path: String,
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

pub(crate) async fn serve(config: ServeConfig) -> io::Result<ExitCode> {
    let addr = SocketAddr::from(([127, 0, 0, 1], config.port));
    let listener = TcpListener::bind(addr).await?;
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
    let owner_key = load_owner_key(&config.owner_key_path)?;
    if !Path::new(&config.db_path).exists() {
        let _ = coord_intake::tick(&config.db_path, now_unix_secs()).await;
    }
    let board_html = config
        .board_html_path
        .as_deref()
        .map(load_board_shell)
        .transpose()?;
    let port = listener.local_addr()?.port();
    let expected_host = format!("127.0.0.1:{port}");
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
    for (name, val) in [
        (header::CACHE_CONTROL, "no-store"),
        (header::CONTENT_SECURITY_POLICY, "frame-ancestors 'none'"),
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CONNECTION, "close"),
    ] {
        headers.insert(name, HeaderValue::from_static(val));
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

async fn handle_get(
    State(state): State<Arc<AppState>>,
    RoutePath(endpoint): RoutePath<String>,
) -> Response {
    let now_secs = now_unix_secs();
    let reply = match endpoint.as_str() {
        "board" => coord_intake::board(&state.db_path).await,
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
    let reply = match endpoint.as_str() {
        "rotate" => {
            let Some(generation) = data.get("generation").and_then(Value::as_i64) else {
                return json_response(StatusCode::CONFLICT, json!({"error": "invalid generation"}));
            };
            let cmd = json!({"kind": "signal", "generation": generation, "reason": "owner"});
            coord_intake::administer(&state.db_path, &cmd.to_string()).await
        }
        "inspect" => {
            let Some(id) = data.get("id").and_then(Value::as_i64) else {
                return json_response(StatusCode::CONFLICT, json!({"error": "invalid id"}));
            };
            coord_intake::inspect(&state.db_path, id).await
        }
        "capture" => {
            let Some(id) = data.get("id").and_then(Value::as_str) else {
                return json_response(StatusCode::CONFLICT, json!({"error": "invalid id"}));
            };
            let Some(text) = data.get("text").and_then(Value::as_str) else {
                return json_response(StatusCode::CONFLICT, json!({"error": "invalid text"}));
            };
            let cmd =
                json!({"source": format!("owner/{id}"), "position": 1, "id": id, "text": text});
            coord_intake::capture(&state.db_path, &cmd.to_string()).await
        }
        "track" => {
            inject_owner_actor(&mut data);
            coord_intake::track(&state.db_path, &data.to_string()).await
        }
        "dispatch" => coord_intake::dispatch(&state.db_path, now_secs, &data.to_string()).await,
        "resolve" => {
            inject_owner_actor(&mut data);
            coord_intake::resolve(&state.db_path, &data.to_string()).await
        }
        "review" => {
            inject_owner_actor(&mut data);
            coord_intake::review(&state.db_path, &data.to_string()).await
        }
        "answers/enqueue" => {
            administer_answers(&state, &mut data, "enqueue_answers", now_secs).await
        }
        "answers/move" => administer_answers(&state, &mut data, "move_answers", now_secs).await,
        "answers/report" => administer_answers(&state, &mut data, "report_answer", now_secs).await,
        _ => return json_response(StatusCode::NOT_FOUND, json!({})),
    };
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

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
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

async fn shutdown_signal() {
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

fn load_owner_key(path: &str) -> io::Result<String> {
    let key_path = Path::new(path);
    if !key_path.exists() {
        return Err(io::Error::other(format!(
            "owner key file missing at {path}"
        )));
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

fn load_board_shell(path: &str) -> io::Result<String> {
    let raw = fs::read_to_string(path)?;
    Ok(raw
        .replace(
            "default-src 'none';",
            "default-src 'none'; connect-src 'self'; frame-src blob:;",
        )
        .replace("img-src data:;", "img-src data: blob:;")
        .replace(
            "<script id=\"snapshot\" type=\"application/json\">\"COORD_BOARD_DATA\"</script>",
            "<script id=\"snapshot\" type=\"application/json\">null</script>",
        ))
}

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}
