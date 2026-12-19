//! Loopback-only HTTP/1.1 owner server (`127.0.0.1`) powered by `axum` with in-process
//! `coord-intake` calls.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Read as _, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, FromRequest, Path as RoutePath, Query, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::net::TcpListener;
use tower_http::compression::CompressionLayer;
use tower_http::compression::predicate::{NotForContentType, Predicate as _, SizeAbove};

use crate::api_dto::{
    ApiErrorResponse, FilesListQuery, HealthResponse, RotateRequest, RotateResponse,
};
use crate::host_allowlist::{
    build_allowed_hosts_for_addr, build_remote_allowed_hosts, is_allowed_host,
};
use crate::owner::artifacts::{ARTIFACT_CSP, ArtifactCatalogView, ArtifactStore, CacheMode};
use crate::owner::questions;
use crate::owner::sse::QuestionEventBus;
use crate::owner::studies;
use crate::owner::summaries;
use crate::owner::train::{TrainReader, TrainResponse};
use crate::owner::view;

pub(crate) const DEFAULT_PORT: u16 = 7840;
pub(crate) const DEFAULT_BIND: &str = "127.0.0.1";
const MAX_BODY_BYTES: usize = 128 * 1024;
const SNAPSHOT_PLACEHOLDER: &str =
    "<script id=\"snapshot\" type=\"application/json\">\"COORD_BOARD_DATA\"</script>";
const SNAPSHOT_NULL: &str = "<script id=\"snapshot\" type=\"application/json\">null</script>";
/// Responses smaller than this are sent as-is; compressing them costs more than it saves.
const MIN_COMPRESS_BYTES: u16 = 1024;
/// Longest a cached `/api/board` snapshot is served before it is rebuilt, so time-derived
/// fields (staleness, next briefing slot) never lag by more than this.
const BOARD_CACHE_TTL: Duration = Duration::from_secs(10);
/// Minimum debounce window coalescing live Paseo presence bursts into at most one `event: board`
/// SSE push per second (matching the Staff live-presence debouncer).
const BOARD_LIVE_PRESENCE_DEBOUNCE: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub(crate) struct ServeConfig {
    pub(crate) db_path: String,
    pub(crate) bind: String,
    pub(crate) port: u16,
    pub(crate) monitor_json_path: Option<String>,
    pub(crate) owner_key_path: String,
    pub(crate) board_html_path: Option<String>,
    pub(crate) allowed_hosts: Vec<String>,
    pub(crate) allowed_tailscale_users: Vec<String>,
}

pub(crate) struct AppState {
    db_path: String,
    monitor_json_path: Option<String>,
    owner_key: String,
    board_html: Option<BoardShell>,
    board_cache: Arc<BoardCache>,
    allowed_hosts: Vec<String>,
    allowed_tailscale_hosts: Vec<String>,
    allowed_tailscale_users: Vec<String>,
    train: TrainReader,
    artifacts: ArtifactStore,
    question_events: QuestionEventBus,
    live_presence: Option<Arc<coord_intake::LivePresenceStore>>,
    handoff_wakeup: Option<Arc<tokio::sync::Notify>>,
}

/// The built owner UI, held as shared bytes with a content hash so reloads revalidate
/// with `If-None-Match` instead of downloading the page again.
///
/// The tag is weak because gzip, Brotli and identity responses share it.
struct BoardShell {
    html: Bytes,
    /// Quoted content hash, compared against `If-None-Match` with any `W/` prefix removed.
    opaque_tag: String,
    etag: HeaderValue,
}

impl BoardShell {
    fn new(html: String) -> Self {
        let digest = Sha256::digest(html.as_bytes());
        let opaque_tag = format!("\"{}\"", hex::encode(&digest[..16]));
        let etag = HeaderValue::from_str(&format!("W/{opaque_tag}"))
            .expect("a quoted hex digest is a valid header value");
        Self {
            html: Bytes::from(html),
            opaque_tag,
            etag,
        }
    }

    /// Weak comparison (RFC 9110 §13.1.2): `*` or any listed tag with the same opaque value.
    fn matches(&self, if_none_match: &str) -> bool {
        if_none_match
            .split(',')
            .map(str::trim)
            .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == self.opaque_tag)
    }
}

/// Single-flight cache of the serialized `/api/board` snapshot.
///
/// A snapshot is reused only while all three hold: no owner mutation has run since it was
/// built (`generation`), none of the files the board reads has changed size or mtime, and it
/// is younger than [`BOARD_CACHE_TTL`]. The slot lock is held while rebuilding, so concurrent
/// reloads wait for one build instead of each spending a full board read.
#[derive(Default)]
pub(crate) struct BoardCache {
    generation: AtomicU64,
    slot: tokio::sync::Mutex<Option<CachedBoard>>,
}

struct CachedBoard {
    generation: u64,
    presence_version: Option<u64>,
    inputs: Vec<FileStamp>,
    built: Instant,
    body: Bytes,
}

/// Size and modification time of one board input; `None` when the file is absent.
type FileStamp = Option<(u64, SystemTime)>;

impl BoardCache {
    /// Drop the cached snapshot after any owner mutation.
    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
    }
}

fn stamp_files(paths: &[PathBuf]) -> Vec<FileStamp> {
    paths
        .iter()
        .map(|path| {
            fs::metadata(path).ok().map(|meta| {
                (
                    meta.len(),
                    meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                )
            })
        })
        .collect()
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
    if let Some(path) = config.board_html_path.as_deref() {
        let _ = load_board_shell(path)?;
    }
    let listener = bind_listener(&config.bind, config.port).await?;
    serve_with_listener(listener, config, shutdown_signal()).await
}

/// Shared runtime handles passed between `coord run` background tasks and the owner HTTP server.
pub(crate) struct ServerSharedHandles {
    pub(crate) question_events: QuestionEventBus,
    pub(crate) board_cache: Arc<BoardCache>,
    pub(crate) live_presence: Option<Arc<coord_intake::LivePresenceStore>>,
    pub(crate) handoff_wakeup: Option<Arc<tokio::sync::Notify>>,
    pub(crate) ledger_wakeup: Option<Arc<tokio::sync::Notify>>,
}

pub(crate) async fn serve_with_listener<F>(
    listener: TcpListener,
    config: ServeConfig,
    shutdown: F,
) -> io::Result<ExitCode>
where
    F: Future<Output = ()> + Send + 'static,
{
    let shared = ServerSharedHandles {
        question_events: QuestionEventBus::new(),
        board_cache: Arc::new(BoardCache::default()),
        live_presence: None,
        handoff_wakeup: None,
        ledger_wakeup: None,
    };
    serve_with_listener_and_bus(listener, config, shared, shutdown).await
}

pub(crate) async fn serve_with_listener_and_bus<F>(
    listener: TcpListener,
    config: ServeConfig,
    shared: ServerSharedHandles,
    shutdown: F,
) -> io::Result<ExitCode>
where
    F: Future<Output = ()> + Send + 'static,
{
    let ServerSharedHandles {
        question_events,
        board_cache,
        live_presence,
        handoff_wakeup,
        ledger_wakeup,
    } = shared;
    let board_html = config
        .board_html_path
        .as_deref()
        .map(load_board_shell)
        .transpose()?
        .map(BoardShell::new);
    let owner_key = load_or_create_owner_key(&config.owner_key_path)?;
    if !Path::new(&config.db_path).exists() {
        let _ = coord_intake::tick(&config.db_path, now_unix_secs()).await;
    }
    let local_addr = listener.local_addr()?;
    let port = local_addr.port();
    let allowed_hosts = build_allowed_hosts_for_addr(local_addr, &config.allowed_hosts);
    let allowed_tailscale_hosts = build_remote_allowed_hosts(port, &config.allowed_hosts);
    let allowed_tailscale_users = normalize_tailscale_users(&config.allowed_tailscale_users);
    writeln!(
        io::stdout().lock(),
        "{}",
        json!({
            "listening": format!("http://{local_addr}"),
            "port": port,
            "db": config.db_path
        })
    )?;
    let shutdown_bus = question_events.clone();
    let cleanup_bus = question_events.clone();
    let presence_task = live_presence.as_ref().map(|store| {
        tokio::spawn(run_presence_board_notifier(
            Arc::clone(store),
            question_events.clone(),
            BOARD_LIVE_PRESENCE_DEBOUNCE,
        ))
    });
    let artifacts = ArtifactStore::with_db_path(config.db_path.clone());
    let state = Arc::new(AppState {
        db_path: config.db_path,
        monitor_json_path: config.monitor_json_path,
        owner_key,
        board_html,
        board_cache,
        allowed_hosts,
        allowed_tailscale_hosts,
        allowed_tailscale_users,
        train: TrainReader::from_env(),
        artifacts,
        question_events,
        live_presence,
        handoff_wakeup,
    });
    let mut bus =
        crate::bus_api::BusState::from_env(state.db_path.clone(), Some(state.owner_key.clone()))
            .with_artifact_invalidator({
                let s = Arc::clone(&state);
                move || {
                    s.artifacts.invalidate();
                    s.board_cache.invalidate();
                    s.question_events.notify_board();
                }
            })
            .with_train_invalidator({
                let s = Arc::clone(&state);
                move || {
                    s.train.invalidate();
                    s.board_cache.invalidate();
                    s.question_events.notify_board();
                }
            });
    if let Some(wakeup) = ledger_wakeup {
        bus = bus.with_ledger_wakeup(wakeup);
    }
    let serve_result = axum::serve(
        listener,
        build_router(state).merge(crate::bus_api::bus_router(bus)),
    )
    .with_graceful_shutdown(async move {
        shutdown.await;
        shutdown_bus.shutdown();
    })
    .await;
    cleanup_bus.shutdown();
    if let Some(handle) = presence_task {
        let _ = handle.await;
    }
    serve_result?;
    Ok(ExitCode::SUCCESS)
}

async fn run_presence_board_notifier(
    store: Arc<coord_intake::LivePresenceStore>,
    question_events: QuestionEventBus,
    debounce: Duration,
) {
    let mut version_rx = store.subscribe_version();
    let mut shutdown_rx = question_events.subscribe_shutdown();
    if *shutdown_rx.borrow_and_update() {
        return;
    }
    let mut debounce_deadline: Option<tokio::time::Instant> = None;

    loop {
        let expiry_deadline = if debounce_deadline.is_none() {
            next_presence_expiry_deadline(&store, now_unix_secs())
        } else {
            None
        };
        let listen_change = debounce_deadline.is_none();

        tokio::select! {
            biased;
            () = wait_shutdown_flag(&mut shutdown_rx) => break,
            () = wait_optional_instant(debounce_deadline) => {
                debounce_deadline = None;
                let _ = *version_rx.borrow_and_update();
                question_events.notify_board();
            }
            () = wait_optional_instant(expiry_deadline) => {
                let _ = store.expire_stale(now_unix_secs());
            }
            changed = version_rx.changed(), if listen_change => {
                if changed.is_err() {
                    break;
                }
                let _ = *version_rx.borrow_and_update();
                debounce_deadline = Some(tokio::time::Instant::now() + debounce);
            }
        }
    }
}

fn next_presence_expiry_deadline(
    store: &coord_intake::LivePresenceStore,
    now_secs: i64,
) -> Option<tokio::time::Instant> {
    let expiry_at = store.next_expiry_at()?;
    let wait_secs = u64::try_from(expiry_at.saturating_sub(now_secs).max(1)).unwrap_or(1);
    Some(tokio::time::Instant::now() + Duration::from_secs(wait_secs))
}

async fn wait_optional_instant(deadline: Option<tokio::time::Instant>) {
    match deadline {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending::<()>().await,
    }
}

async fn wait_shutdown_flag(shutdown_rx: &mut tokio::sync::watch::Receiver<bool>) {
    if *shutdown_rx.borrow_and_update() {
        return;
    }
    while shutdown_rx.changed().await.is_ok() {
        if *shutdown_rx.borrow_and_update() {
            return;
        }
    }
}

fn build_router(state: Arc<AppState>) -> Router {
    Router::new()
        .route(
            "/",
            get(|State(s): State<Arc<AppState>>, headers: HeaderMap| {
                std::future::ready(board_shell(&s, &headers))
            }),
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
        .route("/api/briefings", get(handle_briefings_day))
        .route("/api/briefings/calendar", get(handle_briefings_calendar))
        .route("/api/briefings/search", get(handle_briefings_search))
        .route("/api/briefings/read", post(handle_briefings_read))
        .route(
            "/api/studies",
            get(handle_studies_list).post(handle_studies_create),
        )
        .route("/api/studies/{id}", get(handle_studies_show))
        .route("/api/studies/{id}/decision", post(handle_studies_decision))
        .route(
            "/api/studies/{id}/findings/{code}",
            post(handle_studies_finding_action),
        )
        .route("/api/studies/{id}/document", get(handle_studies_document))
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
        .layer(CompressionLayer::new().compress_when(compression_predicate()))
        .with_state(state)
}

/// Compress large text and JSON bodies (the board page and `/api/board` are megabytes) but
/// never `text/event-stream`: a compressed SSE stream buffers events instead of flushing them.
fn compression_predicate() -> impl tower_http::compression::Predicate {
    SizeAbove::new(MIN_COMPRESS_BYTES)
        .and(NotForContentType::GRPC)
        .and(NotForContentType::IMAGES)
        .and(NotForContentType::SSE)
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
    let host_header = hosts
        .next()
        .and_then(|v| v.to_str().ok())
        .filter(|_| hosts.next().is_none());
    let host_ok = host_header.is_some_and(|h| is_allowed_host(&state.allowed_hosts, h));
    let mut origin_count = 0usize;
    let mut origin_ok = true;
    for val in headers.get_all(header::ORIGIN) {
        origin_count += 1;
        if origin_count > 1
            || !val
                .to_str()
                .is_ok_and(|o| is_allowed_origin(&state.allowed_hosts, o))
        {
            origin_ok = false;
            break;
        }
    }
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
    let auth_ok = coord_intake::verify_owner_bearer(auth, &state.owner_key)
        || host_header.is_some_and(|h| has_valid_tailscale_user(state, headers, h));
    if !auth_ok {
        return Some(json_response(StatusCode::UNAUTHORIZED, json!({})));
    }

    if *req.method() == Method::GET {
        return None;
    }

    let content_type_ok = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|ct| ct.eq_ignore_ascii_case("application/json"));
    let has_origin = origin_count == 1;
    if *req.method() != Method::POST || !content_type_ok || !has_origin {
        return Some(json_response(StatusCode::FORBIDDEN, json!({})));
    }

    None
}

fn normalize_tailscale_users(configured: &[String]) -> Vec<String> {
    let mut users = Vec::new();
    for raw in configured {
        let normalized = raw.trim().to_ascii_lowercase();
        if !normalized.is_empty() {
            push_unique(&mut users, normalized);
        }
    }
    users
}

fn has_valid_tailscale_user(state: &AppState, headers: &axum::http::HeaderMap, host: &str) -> bool {
    if state.allowed_tailscale_users.is_empty()
        || !is_allowed_host(&state.allowed_tailscale_hosts, host)
    {
        return false;
    }
    let mut logins = headers.get_all("tailscale-user-login").iter();
    let Some(login) = logins
        .next()
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return false;
    };
    if logins.next().is_some() {
        return false;
    }
    state
        .allowed_tailscale_users
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(login))
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

fn is_allowed_origin(allowed_hosts: &[String], origin: &str) -> bool {
    let trimmed = origin.trim();
    let Some(authority) = trimmed
        .strip_prefix("http://")
        .or_else(|| trimmed.strip_prefix("https://"))
    else {
        return false;
    };
    if authority.is_empty()
        || authority.contains('/')
        || authority.contains('?')
        || authority.contains('#')
        || authority.contains('@')
        || authority.chars().any(char::is_whitespace)
    {
        return false;
    }
    is_allowed_host(allowed_hosts, authority)
}

fn with_security_headers(mut res: Response) -> Response {
    let headers = res.headers_mut();
    let is_event_stream = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|ct| ct.split(';').next())
        .is_some_and(|media| media.trim().eq_ignore_ascii_case("text/event-stream"));

    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    for (name, val) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::REFERRER_POLICY, "no-referrer"),
    ] {
        headers.insert(name, HeaderValue::from_static(val));
    }
    if !headers.contains_key(header::X_FRAME_OPTIONS) {
        headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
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

#[utoipa::path(
    get,
    path = "/api/health",
    operation_id = "getHealth",
    tag = "health",
    responses(
        (status = 200, description = "Owner server health status", body = HealthResponse),
    )
)]
pub(crate) fn health() -> Response {
    typed_json_response(
        StatusCode::OK,
        HealthResponse {
            status: "ok".to_owned(),
            timestamp: coord_intake::format_utc_iso(now_unix_secs()),
        },
    )
}

/// Serve the board page. It carries no owner data (the snapshot slot is `null`), so the
/// browser may keep it as long as it revalidates: an unchanged build answers `304`.
fn board_shell(state: &AppState, request_headers: &HeaderMap) -> Response {
    let Some(shell) = state.board_html.as_ref() else {
        return json_response(
            StatusCode::NOT_FOUND,
            json!({"error": "board UI not built"}),
        );
    };
    let unchanged = request_headers
        .get_all(header::IF_NONE_MATCH)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| shell.matches(v));
    let mut res = if unchanged {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        Html(shell.html.clone()).into_response()
    };
    let headers = res.headers_mut();
    headers.insert(header::ETAG, shell.etag.clone());
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    res
}

/// `GET /api/board`: serve the cached snapshot when still valid, otherwise rebuild it.
async fn board_snapshot(state: &AppState) -> Response {
    let mut slot = state.board_cache.slot.lock().await;
    let now_secs = now_unix_secs();
    let (presence_version, presence_snapshot) = match state.live_presence.as_deref() {
        Some(store) => {
            let _ = store.expire_stale(now_secs);
            let (ver, snap) = store.snapshot_with_version(now_secs);
            (Some(ver), Some(snap))
        }
        None => (None, None),
    };
    let generation = state.board_cache.generation.load(Ordering::Acquire);
    let inputs = stamp_files(&view::board_input_paths(
        &state.db_path,
        state.monitor_json_path.as_deref(),
    ));
    if let Some(cached) = slot.as_ref().filter(|cached| {
        cached.generation == generation
            && cached.presence_version == presence_version
            && cached.inputs == inputs
            && cached.built.elapsed() < BOARD_CACHE_TTL
    }) {
        return json_bytes_response(cached.body.clone());
    }
    let board_reply = coord_intake::board(&state.db_path).await;
    if !board_reply.succeeded() {
        *slot = None;
        return reply_to_http(&board_reply);
    }
    let base: Value = serde_json::from_str(board_reply.json()).unwrap_or_else(|_| json!({}));
    let enriched = view::enrich_board_with_presence(
        &state.db_path,
        state.monitor_json_path.as_deref(),
        base,
        presence_snapshot.as_ref(),
        now_secs,
    )
    .await;
    let Ok(body) = serde_json::to_vec(&enriched).map(Bytes::from) else {
        *slot = None;
        return json_response(StatusCode::INTERNAL_SERVER_ERROR, json!({}));
    };
    *slot = Some(CachedBoard {
        generation,
        presence_version,
        inputs,
        built: Instant::now(),
        body: body.clone(),
    });
    json_bytes_response(body)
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
    let res = questions::handle_post(
        &state.db_path,
        &data,
        now_unix_secs(),
        &state.question_events,
    )
    .await;
    state.board_cache.invalidate();
    res
}

#[utoipa::path(
    get,
    path = "/api/train",
    operation_id = "getTrain",
    tag = "operations",
    responses(
        (status = 200, description = "Merge-train queue, held PRs, and migration line (or null when unconfigured)", body = Option<TrainResponse>),
    )
)]
pub(crate) async fn handle_train(State(state): State<Arc<AppState>>) -> Response {
    typed_json_response(StatusCode::OK, state.train.read_typed().await)
}

async fn handle_briefings_day(
    State(state): State<Arc<AppState>>,
    Query(query): Query<summaries::DayQuery>,
) -> Response {
    summaries::handle_day(&state.db_path, query, now_unix_secs()).await
}

async fn handle_briefings_calendar(
    State(state): State<Arc<AppState>>,
    Query(query): Query<summaries::CalendarQuery>,
) -> Response {
    summaries::handle_calendar(&state.db_path, query, now_unix_secs()).await
}

async fn handle_briefings_search(
    State(state): State<Arc<AppState>>,
    Query(query): Query<summaries::SearchQuery>,
) -> Response {
    summaries::handle_search(&state.db_path, query).await
}

async fn handle_briefings_read(
    State(state): State<Arc<AppState>>,
    JsonBody(data): JsonBody,
) -> Response {
    let res = summaries::handle_mark_read(&state.db_path, &data, now_unix_secs()).await;
    if res.status().is_success() {
        state.board_cache.invalidate();
        state.question_events.notify_board();
    }
    res
}

async fn handle_studies_list(
    State(state): State<Arc<AppState>>,
    Query(query): Query<studies::StudiesListQuery>,
) -> Response {
    studies::handle_list(&state.db_path, query).await
}

async fn handle_studies_create(
    State(state): State<Arc<AppState>>,
    JsonBody(data): JsonBody,
) -> Response {
    let res = studies::handle_create(&state.db_path, &data, now_unix_secs()).await;
    if res.status().is_success() {
        state.board_cache.invalidate();
        state.question_events.notify_board();
    }
    res
}

async fn handle_studies_show(
    State(state): State<Arc<AppState>>,
    RoutePath(id): RoutePath<String>,
) -> Response {
    studies::handle_show(&state.db_path, &id).await
}

async fn handle_studies_decision(
    State(state): State<Arc<AppState>>,
    RoutePath(id): RoutePath<String>,
    JsonBody(data): JsonBody,
) -> Response {
    let res = studies::handle_decision(&state.db_path, &id, &data, now_unix_secs()).await;
    if res.status().is_success() {
        state.board_cache.invalidate();
        state.question_events.notify_board();
    }
    res
}

async fn handle_studies_finding_action(
    State(state): State<Arc<AppState>>,
    RoutePath((id, code)): RoutePath<(String, String)>,
    JsonBody(data): JsonBody,
) -> Response {
    let res =
        studies::handle_finding_action(&state.db_path, &id, &code, &data, now_unix_secs()).await;
    if res.status().is_success() {
        state.board_cache.invalidate();
        state.question_events.notify_board();
        state.question_events.notify_refresh();
    }
    res
}

async fn handle_studies_document(
    State(state): State<Arc<AppState>>,
    RoutePath(id): RoutePath<String>,
    Query(query): Query<studies::StudyDocumentQuery>,
    headers: HeaderMap,
) -> Response {
    studies::handle_document(&state.db_path, &id, query, &headers).await
}

#[utoipa::path(
    get,
    path = "/api/files",
    operation_id = "listFiles",
    tag = "files",
    params(FilesListQuery),
    responses(
        (status = 200, description = "Indexed artifact catalog (or null when no artifact roots are configured)", body = Option<ArtifactCatalogView>),
        (status = 503, description = "Artifact catalog unavailable", body = ApiErrorResponse),
    )
)]
pub(crate) async fn handle_files_list(
    State(state): State<Arc<AppState>>,
    Query(query): Query<FilesListQuery>,
) -> Response {
    let mode = match query.refresh.as_deref().map(str::trim) {
        Some("1" | "true") => CacheMode::Refresh,
        _ => CacheMode::Cached,
    };
    let view: Option<ArtifactCatalogView> = state.artifacts.list_with_mode(mode).await;
    typed_json_response(StatusCode::OK, view)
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
        "board" => return board_snapshot(&state).await,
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
    let res = match endpoint.as_str() {
        "rotate" => handle_rotate(&state, &data, now_secs).await,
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
        _ => return json_response(StatusCode::NOT_FOUND, json!({})),
    };
    let is_answers = matches!(
        endpoint.as_str(),
        "answers/enqueue" | "answers/move" | "answers/report"
    );
    state.board_cache.invalidate();
    if !is_answers && res.status().is_success() {
        state.question_events.notify_board();
    }
    res
}

#[utoipa::path(
    post,
    path = "/api/rotate",
    operation_id = "postRotate",
    tag = "rotation",
    request_body = RotateRequest,
    responses(
        (status = 200, description = "Updated coordinator continuity view", body = RotateResponse),
        (status = 400, description = "Invalid rotation request", body = ApiErrorResponse),
        (status = 409, description = "Generation or policy conflict", body = ApiErrorResponse),
    )
)]
pub(crate) async fn handle_rotate(state: &AppState, data: &Value, now_secs: i64) -> Response {
    let Some(obj) = data.as_object() else {
        return typed_json_response(
            StatusCode::BAD_REQUEST,
            ApiErrorResponse::code("invalid body"),
        );
    };
    let action = match obj.get("action") {
        None | Some(Value::Null) => "rotate",
        Some(Value::String(raw)) => raw.trim(),
        Some(_) => {
            return typed_json_response(
                StatusCode::BAD_REQUEST,
                ApiErrorResponse::code("invalid action"),
            );
        }
    };
    match action {
        "" | "rotate" => handle_rotate_enqueue(state, obj, now_secs).await,
        "set_auto" => handle_rotate_set_auto(state, obj, now_secs).await,
        "clear_cooldown" => handle_rotate_clear_cooldown(state, obj, now_secs).await,
        _ => typed_json_response(
            StatusCode::BAD_REQUEST,
            ApiErrorResponse::code("unsupported rotate action"),
        ),
    }
}

async fn handle_rotate_enqueue(
    state: &AppState,
    obj: &serde_json::Map<String, Value>,
    now_secs: i64,
) -> Response {
    let Some(generation) = obj
        .get("generation")
        .and_then(Value::as_i64)
        .filter(|&g| g > 0)
    else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid generation"}),
        );
    };
    let target_profile = match obj.get("profile") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Some(_) => {
            return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid profile"}));
        }
    };
    let force = match obj.get("force") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(val)) => *val,
        Some(_) => {
            return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid force"}));
        }
    };
    if let Some(rejection) = validate_rotate_policy(state, obj, now_secs).await {
        return rejection;
    }

    let input = coord_intake::EnqueueHandoffInput {
        project: None,
        trigger: coord_intake::HandoffTrigger::Owner,
        target_profile,
        force,
        expected_generation: Some(generation),
        from_session: None,
        from_profile: None,
    };
    let reply = coord_intake::enqueue_handoff(&state.db_path, &input, now_secs).await;
    if !reply.succeeded() {
        return handoff_error_to_http(&reply);
    }
    wake_handoff_supervisor(state);
    continuity_ok_response(state, now_secs).await
}

async fn handle_rotate_set_auto(
    state: &AppState,
    obj: &serde_json::Map<String, Value>,
    now_secs: i64,
) -> Response {
    let Some(generation) = obj
        .get("generation")
        .and_then(Value::as_i64)
        .filter(|&g| g > 0)
    else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid generation"}),
        );
    };
    let Some(automatic) = obj.get("automatic").and_then(Value::as_bool) else {
        return json_response(
            StatusCode::BAD_REQUEST,
            json!({"error": "invalid automatic"}),
        );
    };
    let hygiene_interval_secs = match obj
        .get("hygieneIntervalSecs")
        .or_else(|| obj.get("hygiene_interval_secs"))
    {
        None | Some(Value::Null) => None,
        Some(val) => match val.as_i64() {
            Some(secs) => Some(secs),
            None => {
                return json_response(
                    StatusCode::BAD_REQUEST,
                    json!({"error": "invalid hygieneIntervalSecs"}),
                );
            }
        },
    };
    if let Some(rejection) = validate_rotate_policy(state, obj, now_secs).await {
        return rejection;
    }
    let active_gen = current_active_generation(&state.db_path).await;
    if active_gen != generation {
        return json_response(
            StatusCode::CONFLICT,
            json!({
                "error": "conflict",
                "message": format!("stale generation {generation}: active generation is {active_gen}")
            }),
        );
    }

    let input = coord_intake::AutoPolicyInput {
        project: None,
        automatic,
        hygiene_interval_secs,
    };
    let reply = coord_intake::set_auto_policy(&state.db_path, &input, now_secs).await;
    if !reply.succeeded() {
        return handoff_error_to_http(&reply);
    }
    wake_handoff_supervisor(state);
    let continuity = serde_json::from_str::<coord_intake::ContinuityView>(reply.json()).ok();
    typed_json_response(
        StatusCode::OK,
        RotateResponse {
            ok: true,
            continuity,
        },
    )
}

async fn handle_rotate_clear_cooldown(
    state: &AppState,
    obj: &serde_json::Map<String, Value>,
    now_secs: i64,
) -> Response {
    let Some(profile) = obj
        .get("profile")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    else {
        return json_response(StatusCode::BAD_REQUEST, json!({"error": "invalid profile"}));
    };
    let reply = coord_intake::clear_profile_cooldown(&state.db_path, profile, now_secs).await;
    if !reply.succeeded() {
        return clear_cooldown_error_to_http(&reply);
    }
    wake_handoff_supervisor(state);
    continuity_ok_response(state, now_secs).await
}

async fn validate_rotate_policy(
    state: &AppState,
    obj: &serde_json::Map<String, Value>,
    now_secs: i64,
) -> Option<Response> {
    let expected = match obj.get("policy") {
        None | Some(Value::Null) => return None,
        Some(Value::String(raw)) => {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                return None;
            }
            trimmed
        }
        Some(_) => {
            return Some(json_response(
                StatusCode::BAD_REQUEST,
                json!({"error": "invalid policy"}),
            ));
        }
    };
    let view_reply = coord_intake::read_continuity_view(&state.db_path, None, now_secs).await;
    let current = view_reply
        .succeeded()
        .then(|| serde_json::from_str::<Value>(view_reply.json()).ok())
        .flatten()
        .and_then(|v| v.get("policy").and_then(Value::as_str).map(str::to_owned));
    if current.as_deref() != Some(expected) {
        return Some(json_response(
            StatusCode::CONFLICT,
            json!({
                "error": "conflict",
                "message": "stale continuity policy"
            }),
        ));
    }
    None
}

async fn current_active_generation(db_path: &str) -> i64 {
    let reply = coord_intake::rotation(db_path).await;
    reply
        .succeeded()
        .then(|| serde_json::from_str::<Value>(reply.json()).ok())
        .flatten()
        .and_then(|v| v.get("active")?.get("generation")?.as_i64())
        .unwrap_or(0)
}

async fn continuity_ok_response(state: &AppState, now_secs: i64) -> Response {
    let view_reply = coord_intake::read_continuity_view(&state.db_path, None, now_secs).await;
    let continuity = view_reply
        .succeeded()
        .then(|| serde_json::from_str::<coord_intake::ContinuityView>(view_reply.json()).ok())
        .flatten();
    typed_json_response(
        StatusCode::OK,
        RotateResponse {
            ok: true,
            continuity,
        },
    )
}

fn wake_handoff_supervisor(state: &AppState) {
    if let Some(notify) = state.handoff_wakeup.as_deref() {
        notify.notify_one();
    }
}

fn handoff_error_to_http(reply: &coord_intake::Reply) -> Response {
    let body: Value = serde_json::from_str(reply.json()).unwrap_or_else(|_| json!({}));
    let status = match body.get("error").and_then(Value::as_str) {
        Some("invalid_input" | "invalid_json") => StatusCode::BAD_REQUEST,
        _ => StatusCode::CONFLICT,
    };
    json_response(status, body)
}

fn clear_cooldown_error_to_http(reply: &coord_intake::Reply) -> Response {
    let body: Value = serde_json::from_str(reply.json()).unwrap_or_else(|_| json!({}));
    let status = match body.get("error").and_then(Value::as_str) {
        Some("invalid_input" | "invalid_json" | "not_found") => StatusCode::BAD_REQUEST,
        _ => StatusCode::CONFLICT,
    };
    json_response(status, body)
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
        obj.insert("now_ms".to_owned(), json!(now_ms));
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

fn typed_json_response<T: serde::Serialize>(status: StatusCode, value: T) -> Response {
    (status, Json(value)).into_response()
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

fn json_bytes_response(body: Bytes) -> Response {
    (
        StatusCode::OK,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        body,
    )
        .into_response()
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

struct TempFileCleanup(PathBuf);

impl Drop for TempFileCleanup {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

fn load_or_create_owner_key(path: &str) -> io::Result<String> {
    let key_path = Path::new(path);
    if fs::symlink_metadata(key_path).is_err() {
        create_owner_key_file(key_path)?;
    }
    let key = read_verified_owner_key(key_path)?.trim().to_owned();
    if !coord_intake::is_valid_owner_key(&key) {
        return Err(io::Error::other("invalid 64-hex owner key"));
    }
    Ok(key)
}

#[cfg(unix)]
fn read_verified_owner_key(key_path: &Path) -> io::Result<String> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
    let sym_meta = fs::symlink_metadata(key_path)?;
    if !sym_meta.file_type().is_file() || (sym_meta.permissions().mode() & 0o077) != 0 {
        return Err(io::Error::other("unsafe owner key file permissions"));
    }
    let euid = current_euid()?;
    if sym_meta.uid() != euid {
        return Err(io::Error::other("unsafe owner key file ownership"));
    }
    let mut file = File::open(key_path)?;
    let fd_meta = file.metadata()?;
    if !fd_meta.file_type().is_file()
        || (fd_meta.permissions().mode() & 0o077) != 0
        || fd_meta.uid() != euid
        || fd_meta.dev() != sym_meta.dev()
        || fd_meta.ino() != sym_meta.ino()
    {
        return Err(io::Error::other("unsafe owner key file metadata"));
    }
    let mut raw = String::new();
    file.read_to_string(&mut raw)?;
    Ok(raw)
}

#[cfg(not(unix))]
fn read_verified_owner_key(key_path: &Path) -> io::Result<String> {
    fs::read_to_string(key_path)
}

#[cfg(unix)]
fn current_euid() -> io::Result<u32> {
    use std::os::unix::fs::MetadataExt as _;
    if let Ok(meta) = fs::metadata("/proc/self") {
        return Ok(meta.uid());
    }
    let out = std::process::Command::new("id").arg("-u").output()?;
    if !out.status.success() {
        return Err(io::Error::other(
            "failed to determine current effective uid",
        ));
    }
    let raw = String::from_utf8_lossy(&out.stdout);
    raw.trim()
        .parse::<u32>()
        .map_err(|_| io::Error::other("invalid uid from id -u"))
}

fn create_owner_key_file(key_path: &Path) -> io::Result<()> {
    let key = generate_random_owner_key()?;
    let parent = key_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let base_name = key_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("owner-key");
    let tmp_path = parent.join(format!(".{base_name}.tmp.{}", uuid::Uuid::new_v4()));
    let _cleanup = TempFileCleanup(tmp_path.clone());

    let mut opts = OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        opts.mode(0o600);
    }
    {
        let mut file = opts.open(&tmp_path)?;
        file.write_all(key.as_bytes())?;
        file.sync_all()?;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(0o600))?;
    }
    match fs::hard_link(&tmp_path, key_path) {
        Ok(()) => Ok(()),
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

pub(crate) fn load_board_shell(path: &str) -> io::Result<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return Err(io::Error::other(
            "explicit --board-html path is empty; provide a built board.html file",
        ));
    }
    let raw = fs::read_to_string(trimmed).map_err(|err| {
        io::Error::new(
            err.kind(),
            format!("failed to load --board-html at {trimmed}: {err}"),
        )
    })?;
    if !raw.contains(SNAPSHOT_PLACEHOLDER) {
        return Err(io::Error::other(format!(
            "board shell at {trimmed} is missing snapshot placeholder; build the owner UI first"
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
            "board shell at {trimmed} failed snapshot placeholder replacement"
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

    #[test]
    fn allowed_hosts_and_origins_cover_loopback_and_tailscale() {
        let local_addr: SocketAddr = "127.0.0.1:7840".parse().expect("addr");
        let allowed = build_allowed_hosts_for_addr(
            local_addr,
            &[
                " Coord.Tailnet.ts.net ".to_owned(),
                "custom.ts.net:8443".to_owned(),
                String::new(),
            ],
        );
        assert!(is_allowed_host(&allowed, "127.0.0.1:7840"));
        assert!(is_allowed_host(&allowed, "localhost:7840"));
        assert!(is_allowed_host(&allowed, "[::1]:7840"));
        assert!(is_allowed_host(&allowed, "coord.tailnet.ts.net"));
        assert!(is_allowed_host(&allowed, "coord.tailnet.ts.net:443"));
        assert!(is_allowed_host(&allowed, "coord.tailnet.ts.net:7840"));
        assert!(is_allowed_host(&allowed, "custom.ts.net:8443"));
        assert!(!is_allowed_host(&allowed, "custom.ts.net"));
        assert!(!is_allowed_host(&allowed, "evil.example.com"));

        assert!(is_allowed_origin(&allowed, "http://127.0.0.1:7840"));
        assert!(is_allowed_origin(&allowed, "http://localhost:7840"));
        assert!(is_allowed_origin(&allowed, "https://coord.tailnet.ts.net"));
        assert!(!is_allowed_origin(&allowed, "https://evil.example.com"));
        assert!(!is_allowed_origin(
            &allowed,
            "https://coord.tailnet.ts.net/path"
        ));
        assert!(!is_allowed_origin(&allowed, "null"));
    }

    #[test]
    fn board_shell_etag_is_weak_and_matches_either_form() {
        let shell = BoardShell::new("<html>board</html>".to_owned());
        let etag = shell.etag.to_str().expect("ascii etag");
        assert!(etag.starts_with("W/\""), "{etag}");
        assert!(shell.matches(etag));
        assert!(shell.matches(&shell.opaque_tag));
        assert!(shell.matches(&format!("\"other\", {etag}")));
        assert!(shell.matches("*"));
        assert!(!shell.matches("W/\"other\""));
        let rebuilt = BoardShell::new("<html>new build</html>".to_owned());
        assert!(!rebuilt.matches(etag), "a new build must not revalidate");
    }

    #[test]
    fn board_shell_reports_clear_error_for_missing_file() {
        let dir = tempdir().expect("tempdir");
        let missing = dir.path().join("does-not-exist.html");
        let err = load_board_shell(missing.to_str().expect("path")).unwrap_err();
        assert!(err.to_string().contains("failed to load --board-html"));
        assert!(load_board_shell("   ").is_err());
    }

    #[test]
    fn tailscale_user_auth_requires_allowlisted_user_single_header_and_remote_host() {
        let local_addr: SocketAddr = "127.0.0.1:7840".parse().expect("addr");
        let configured = vec!["rsh-coord-vps.taila732f9.ts.net".to_owned()];
        let state = AppState {
            db_path: ":memory:".to_owned(),
            monitor_json_path: None,
            owner_key: "a".repeat(64),
            board_html: None,
            board_cache: Arc::new(BoardCache::default()),
            allowed_hosts: build_allowed_hosts_for_addr(local_addr, &configured),
            allowed_tailscale_hosts: build_remote_allowed_hosts(7840, &configured),
            allowed_tailscale_users: normalize_tailscale_users(&["Pattaraprach@GitHub".to_owned()]),
            train: TrainReader::from_env(),
            artifacts: ArtifactStore::from_env(),
            question_events: QuestionEventBus::new(),
            live_presence: None,
            handoff_wakeup: None,
        };

        let make_req = |host: &str, ts_users: &[&str]| {
            let mut builder = Request::builder()
                .method(Method::GET)
                .uri("/api/board")
                .header(header::HOST, host);
            for user in ts_users {
                builder = builder.header("Tailscale-User-Login", *user);
            }
            builder.body(axum::body::Body::empty()).expect("req")
        };

        assert!(
            check_request_security(
                &state,
                &make_req("rsh-coord-vps.taila732f9.ts.net", &["pattaraprach@github"])
            )
            .is_none()
        );
        assert_eq!(
            check_request_security(
                &state,
                &make_req("rsh-coord-vps.taila732f9.ts.net", &["other@github"])
            )
            .expect("wrong user rejected")
            .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            check_request_security(
                &state,
                &make_req(
                    "rsh-coord-vps.taila732f9.ts.net",
                    &["pattaraprach@github", "pattaraprach@github"]
                )
            )
            .expect("duplicate header rejected")
            .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            check_request_security(
                &state,
                &make_req("127.0.0.1:7840", &["pattaraprach@github"])
            )
            .expect("loopback host cannot bypass bearer auth")
            .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            check_request_security(&state, &make_req("rsh-coord-vps.taila732f9.ts.net", &[]))
                .expect("missing header rejected")
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[tokio::test]
    async fn presence_board_notifier_debounces_burst_into_board_sse_and_exits_on_shutdown() {
        let store = Arc::new(coord_intake::LivePresenceStore::new());
        let bus = QuestionEventBus::new();
        let response = bus.subscribe_sse().into_response();
        let handle = tokio::spawn(run_presence_board_notifier(
            Arc::clone(&store),
            bus.clone(),
            Duration::from_millis(60),
        ));
        tokio::task::yield_now().await;

        let coord_uuid = "81a6317a-0000-4000-8000-000000000001";
        let now = now_unix_secs();
        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({ "agentId": coord_uuid, "event": { "type": "turn_started" } }),
            now,
        ));
        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({
                "agentId": coord_uuid,
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "run_command", "status": "running" }
                }
            }),
            now,
        ));
        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({
                "agentId": coord_uuid,
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "edit_file", "status": "running" }
                }
            }),
            now,
        ));

        tokio::time::sleep(Duration::from_millis(140)).await;
        bus.shutdown();

        tokio::time::timeout(Duration::from_secs(1), handle)
            .await
            .expect("presence notifier exits promptly on shutdown")
            .expect("notifier join");

        let body = tokio::time::timeout(
            Duration::from_secs(1),
            axum::body::to_bytes(response.into_body(), 64 * 1024),
        )
        .await
        .expect("SSE stream closes promptly")
        .expect("SSE bytes");
        let wire = String::from_utf8(body.to_vec()).expect("utf8 wire");
        assert!(wire.contains(": ready"), "missing ready:\n{wire}");
        assert_eq!(
            wire.matches("event: board\ndata: 1").count(),
            1,
            "burst of 3 updates should coalesce into 1 board event:\n{wire}"
        );
    }
}
