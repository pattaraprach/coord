//! Read-only HTTP/1.1 staff status server powered by `axum` with in-process
//! `coord-intake` status reads.

use std::convert::Infallible;
use std::io::{self, Write};
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, LazyLock, Weak};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderName, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::{Mutex, broadcast, watch};
use tokio_stream::Stream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;
use tokio_stream::wrappers::{BroadcastStream, WatchStream};
use tower_http::compression::CompressionLayer;

use crate::api_dto::{ApiErrorResponse, StaffHealthResponse};
use crate::host_allowlist::{
    build_allowed_hosts_for_addr, collect_env_allowed_hosts, is_allowed_host,
};
use coord_domain::StaffStatusSnapshot;

const DEFAULT_BIND_ADDR: &str = "127.0.0.1:7841";
const MAX_BODY_BYTES: usize = 4 * 1024;
/// Poll interval for checking `snapshot_path` metadata `(len, modified, ino)`.
const SSE_WATCH_INTERVAL: Duration = Duration::from_millis(250);
/// Keep-alive comment cadence so Cloudflare Tunnel does not close idle tabs.
const SSE_KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(25);
/// Shared broadcast ring-buffer depth for live status snapshot updates.
const SSE_BROADCAST_CAPACITY: usize = 16;
/// Maximum concurrent SSE streams allowed on `coord-staff`.
const MAX_SSE_CLIENTS: usize = 64;
const SSE_CACHE_CONTROL: &str = "no-cache, no-transform";
const X_ACCEL_BUFFERING: HeaderName = HeaderName::from_static("x-accel-buffering");
const STAFF_HTML: &str = include_str!("../assets/staff.html");
/// The page is built into the binary, so the browser may keep it as long as it revalidates.
const STAFF_PAGE_CACHE: &str = "private, no-cache";
/// Weak tag of [`STAFF_HTML`]: gzip, Brotli and identity responses share it.
static STAFF_ETAG: LazyLock<StaffEtag> = LazyLock::new(|| StaffEtag::new(STAFF_HTML));
const STAFF_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src data:; frame-ancestors 'none'";

struct StaffEtag {
    /// Quoted content hash, compared against `If-None-Match` with any `W/` prefix removed.
    opaque: String,
    header: HeaderValue,
}

impl StaffEtag {
    fn new(html: &str) -> Self {
        let digest = Sha256::digest(html.as_bytes());
        let opaque = format!("\"{}\"", hex::encode(&digest[..16]));
        let header = HeaderValue::from_str(&format!("W/{opaque}"))
            .expect("a quoted hex digest is a valid header value");
        Self { opaque, header }
    }

    /// Weak comparison (RFC 9110 §13.1.2): `*` or any listed tag with the same opaque value.
    fn matches(&self, request_headers: &HeaderMap) -> bool {
        request_headers
            .get_all(header::IF_NONE_MATCH)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .map(str::trim)
            .any(|tag| tag == "*" || tag.strip_prefix("W/").unwrap_or(tag) == self.opaque)
    }
}

#[derive(Debug, Clone)]
pub(crate) struct StaffServeConfig {
    pub(crate) db_path: String,
    pub(crate) snapshot_path: Option<String>,
    pub(crate) bind_addr: String,
    pub(crate) allowed_hosts: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SnapshotFingerprint {
    len: u64,
    modified: Option<SystemTime>,
    ino: u64,
}

#[derive(Clone)]
enum CachedSnapshot {
    Valid {
        payload: Arc<str>,
        fingerprint: SnapshotFingerprint,
    },
    Invalid {
        fingerprint: SnapshotFingerprint,
    },
}

impl CachedSnapshot {
    fn valid_payload(&self) -> Option<Arc<str>> {
        match self {
            Self::Valid { payload, .. } => Some(Arc::clone(payload)),
            Self::Invalid { .. } => None,
        }
    }
}

struct WatcherGuard(tokio::task::AbortHandle);

impl Drop for WatcherGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

struct SseClientGuard {
    active_clients: Arc<AtomicUsize>,
}

impl SseClientGuard {
    fn try_acquire(active_clients: &Arc<AtomicUsize>, max_clients: usize) -> Option<Self> {
        let mut current = active_clients.load(Ordering::Acquire);
        loop {
            if current >= max_clients {
                return None;
            }
            match active_clients.compare_exchange_weak(
                current,
                current + 1,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => {
                    return Some(Self {
                        active_clients: Arc::clone(active_clients),
                    });
                }
                Err(observed) => current = observed,
            }
        }
    }
}

impl Drop for SseClientGuard {
    fn drop(&mut self) {
        self.active_clients.fetch_sub(1, Ordering::AcqRel);
    }
}

struct SseHub {
    snapshot_path: String,
    tx: Arc<broadcast::Sender<Arc<str>>>,
    latest_tx: Arc<watch::Sender<Option<CachedSnapshot>>>,
    latest_rx: watch::Receiver<Option<CachedSnapshot>>,
    refresh_lock: Arc<Mutex<()>>,
    shutdown_rx: watch::Receiver<bool>,
    active_clients: Arc<AtomicUsize>,
    max_clients: usize,
    _watcher: Option<WatcherGuard>,
}

impl SseHub {
    fn new(snapshot_path: String, max_clients: usize, shutdown_rx: watch::Receiver<bool>) -> Self {
        let (tx, _initial_rx) = broadcast::channel(SSE_BROADCAST_CAPACITY);
        let tx = Arc::new(tx);
        let (latest_tx, latest_rx) = watch::channel(None);
        let latest_tx = Arc::new(latest_tx);
        let refresh_lock = Arc::new(Mutex::new(()));
        let watcher = tokio::runtime::Handle::try_current().ok().map(|handle| {
            let task = handle.spawn(watch_snapshot_loop(
                snapshot_path.clone(),
                Arc::clone(&tx),
                Arc::clone(&latest_tx),
                Arc::clone(&refresh_lock),
                shutdown_rx.clone(),
            ));
            WatcherGuard(task.abort_handle())
        });
        Self {
            snapshot_path,
            tx,
            latest_tx,
            latest_rx,
            refresh_lock,
            shutdown_rx,
            active_clients: Arc::new(AtomicUsize::new(0)),
            max_clients,
            _watcher: watcher,
        }
    }

    async fn current_snapshot(&self) -> Option<Arc<str>> {
        refresh_if_stale(
            &self.snapshot_path,
            &self.tx,
            &self.latest_tx,
            &self.refresh_lock,
        )
        .await
    }
}

struct SseStatusStream {
    initial: Option<Arc<str>>,
    last_sent: Option<Arc<str>>,
    tx: Weak<broadcast::Sender<Arc<str>>>,
    rx: BroadcastStream<Arc<str>>,
    latest_rx: watch::Receiver<Option<CachedSnapshot>>,
    shutdown: WatchStream<bool>,
    _guard: SseClientGuard,
}

impl SseStatusStream {
    fn poll_broadcast(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Event, Infallible>>> {
        loop {
            match Pin::new(&mut self.rx).poll_next(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(None) => return Poll::Ready(None),
                Poll::Ready(Some(Ok(payload))) => {
                    if self.last_sent.as_ref().is_some_and(|prev| {
                        Arc::ptr_eq(prev, &payload) || prev.as_ref() == payload.as_ref()
                    }) {
                        continue;
                    }
                    self.last_sent = Some(Arc::clone(&payload));
                    return Poll::Ready(Some(Ok(status_event(&payload))));
                }
                Poll::Ready(Some(Err(BroadcastStreamRecvError::Lagged(_)))) => {
                    let Some(tx) = self.tx.upgrade() else {
                        return Poll::Ready(None);
                    };
                    self.rx = BroadcastStream::new(tx.subscribe());
                    if let Some(payload) = self
                        .latest_rx
                        .borrow()
                        .as_ref()
                        .and_then(CachedSnapshot::valid_payload)
                    {
                        self.last_sent = Some(Arc::clone(&payload));
                        return Poll::Ready(Some(Ok(status_event(&payload))));
                    }
                }
            }
        }
    }
}

impl Stream for SseStatusStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        loop {
            match Pin::new(&mut this.shutdown).poll_next(cx) {
                Poll::Ready(Some(false)) => {}
                Poll::Ready(Some(true) | None) => return Poll::Ready(None),
                Poll::Pending => break,
            }
        }
        if let Some(payload) = this.initial.take() {
            this.last_sent = Some(Arc::clone(&payload));
            return Poll::Ready(Some(Ok(status_event(&payload))));
        }
        this.poll_broadcast(cx)
    }
}

pub(crate) struct StaffState {
    db_path: String,
    allowed_hosts: Vec<String>,
    sse: Option<SseHub>,
    _shutdown_tx: Option<watch::Sender<bool>>,
}

impl StaffState {
    fn new(
        db_path: String,
        snapshot_path: Option<String>,
        allowed_hosts: Vec<String>,
        max_sse_clients: usize,
        shutdown_rx: Option<watch::Receiver<bool>>,
    ) -> Self {
        let (owned_shutdown_tx, effective_shutdown_rx) = if let Some(rx) = shutdown_rx {
            (None, rx)
        } else {
            let (tx, rx) = watch::channel(false);
            (Some(tx), rx)
        };
        let sse =
            snapshot_path.map(|path| SseHub::new(path, max_sse_clients, effective_shutdown_rx));
        Self {
            db_path,
            allowed_hosts,
            sse,
            _shutdown_tx: owned_shutdown_tx,
        }
    }
}

pub(crate) async fn serve_staff(config: StaffServeConfig) -> io::Result<ExitCode> {
    let bind_addr = if config.bind_addr.trim().is_empty() {
        DEFAULT_BIND_ADDR
    } else {
        config.bind_addr.trim()
    };
    let listener = TcpListener::bind(bind_addr).await?;
    serve_staff_with_listener(listener, config, shutdown_signal()).await?;
    Ok(ExitCode::SUCCESS)
}

pub(crate) async fn serve_staff_with_listener<F>(
    listener: TcpListener,
    config: StaffServeConfig,
    shutdown: F,
) -> io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    serve_staff_with_listener_and_cap(listener, config, MAX_SSE_CLIENTS, shutdown).await
}

async fn serve_staff_with_listener_and_cap<F>(
    listener: TcpListener,
    config: StaffServeConfig,
    max_sse_clients: usize,
    shutdown: F,
) -> io::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    let local_addr = listener.local_addr()?;
    let port = local_addr.port();
    let mut configured_hosts = collect_env_allowed_hosts(|name| std::env::var(name).ok());
    configured_hosts.extend(config.allowed_hosts.iter().cloned());
    let allowed_hosts = build_allowed_hosts_for_addr(local_addr, &configured_hosts);
    let snapshot_path = config
        .snapshot_path
        .map(|raw| raw.trim().to_owned())
        .filter(|trimmed| !trimmed.is_empty());
    writeln!(
        io::stdout().lock(),
        "{}",
        json!({
            "service": "coord-staff",
            "listening": format!("http://{local_addr}"),
            "port": port,
            "db": config.db_path,
            "snapshot": snapshot_path
        })
    )?;
    let (shutdown_tx, shutdown_rx) = watch::channel(false);
    let state = Arc::new(StaffState::new(
        config.db_path,
        snapshot_path,
        allowed_hosts,
        max_sse_clients,
        Some(shutdown_rx),
    ));
    axum::serve(listener, build_router(state))
        .with_graceful_shutdown(async move {
            shutdown.await;
            let _ = shutdown_tx.send(true);
        })
        .await
}

fn build_router(state: Arc<StaffState>) -> Router {
    let compressed = Router::new()
        .route(
            "/",
            get(|headers: HeaderMap| std::future::ready(staff_page(&headers))),
        )
        .route(
            "/staff",
            get(|headers: HeaderMap| std::future::ready(staff_page(&headers))),
        )
        .route("/api/health", get(|| std::future::ready(health())))
        .route("/api/staff-status", get(handle_staff_status))
        .layer(CompressionLayer::new());

    Router::new()
        .route("/api/staff-status/stream", get(handle_staff_status_stream))
        .merge(compressed)
        .fallback(|| std::future::ready(not_found()))
        .method_not_allowed_fallback(|| std::future::ready(method_not_allowed()))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            security_middleware,
        ))
        .with_state(state)
}

async fn security_middleware(
    State(state): State<Arc<StaffState>>,
    req: Request,
    next: Next,
) -> Response {
    if let Some(rejection) = check_request_security(&state, &req) {
        return with_security_headers(rejection);
    }
    with_security_headers(next.run(req).await)
}

fn check_request_security(state: &StaffState, req: &Request) -> Option<Response> {
    let mut hosts = req.headers().get_all(header::HOST).iter();
    let host_ok = hosts
        .next()
        .and_then(|val| val.to_str().ok())
        .is_some_and(|host| is_allowed_host(&state.allowed_hosts, host))
        && hosts.next().is_none();
    if !host_ok {
        return Some(typed_json_response(
            StatusCode::FORBIDDEN,
            ApiErrorResponse::code("forbidden"),
        ));
    }

    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return Some(method_not_allowed());
    }

    None
}

/// Add the security headers. A response that chose its own `Cache-Control` keeps it; every
/// other response, live status included, is `no-store`.
fn with_security_headers(mut res: Response) -> Response {
    let headers = res.headers_mut();
    headers
        .entry(header::CACHE_CONTROL)
        .or_insert(HeaderValue::from_static("no-store"));
    for (name, val) in [
        (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
        (header::X_FRAME_OPTIONS, "DENY"),
        (header::REFERRER_POLICY, "no-referrer"),
        (header::CONTENT_SECURITY_POLICY, STAFF_CSP),
        (header::CONNECTION, "close"),
    ] {
        headers.insert(name, HeaderValue::from_static(val));
    }
    res
}

/// Serve the embedded page, answering `304` when the browser already holds this build.
fn staff_page(request_headers: &HeaderMap) -> Response {
    let etag = &*STAFF_ETAG;
    let mut res = if etag.matches(request_headers) {
        StatusCode::NOT_MODIFIED.into_response()
    } else {
        Html(STAFF_HTML).into_response()
    };
    let headers = res.headers_mut();
    headers.insert(header::ETAG, etag.header.clone());
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(STAFF_PAGE_CACHE),
    );
    res
}

fn health() -> Response {
    typed_json_response(
        StatusCode::OK,
        StaffHealthResponse {
            ok: true,
            service: "coord-staff".to_owned(),
        },
    )
}

fn not_found() -> Response {
    typed_json_response(StatusCode::NOT_FOUND, ApiErrorResponse::code("not found"))
}

fn method_not_allowed() -> Response {
    let mut res = typed_json_response(
        StatusCode::METHOD_NOT_ALLOWED,
        ApiErrorResponse::code("method not allowed"),
    );
    res.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
    res
}

async fn handle_staff_status_stream(State(state): State<Arc<StaffState>>) -> Response {
    let Some(hub) = state.sse.as_ref() else {
        return staff_status_unavailable();
    };
    let Some(guard) = SseClientGuard::try_acquire(&hub.active_clients, hub.max_clients) else {
        return too_many_streams();
    };
    let rx = BroadcastStream::new(hub.tx.subscribe());
    let initial = hub.current_snapshot().await;
    let stream = SseStatusStream {
        initial,
        last_sent: None,
        tx: Arc::downgrade(&hub.tx),
        rx,
        latest_rx: hub.latest_rx.clone(),
        shutdown: WatchStream::new(hub.shutdown_rx.clone()),
        _guard: guard,
    };
    let mut res = Sse::new(stream)
        .keep_alive(
            KeepAlive::new()
                .interval(SSE_KEEP_ALIVE_INTERVAL)
                .text("keepalive"),
        )
        .into_response();
    let headers = res.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(SSE_CACHE_CONTROL),
    );
    headers.insert(X_ACCEL_BUFFERING, HeaderValue::from_static("no"));
    res
}

fn status_event(payload: &str) -> Event {
    Event::default().event("status").data(payload)
}

fn too_many_streams() -> Response {
    let mut res = typed_json_response(
        StatusCode::SERVICE_UNAVAILABLE,
        ApiErrorResponse::code("too_many_streams"),
    );
    res.headers_mut()
        .insert(header::RETRY_AFTER, HeaderValue::from_static("30"));
    res
}

async fn watch_snapshot_loop(
    path: String,
    tx: Arc<broadcast::Sender<Arc<str>>>,
    latest_tx: Arc<watch::Sender<Option<CachedSnapshot>>>,
    refresh_lock: Arc<Mutex<()>>,
    mut shutdown_rx: watch::Receiver<bool>,
) {
    let mut interval = tokio::time::interval(SSE_WATCH_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            biased;
            changed = shutdown_rx.changed() => {
                if changed.is_err() || *shutdown_rx.borrow() {
                    break;
                }
            }
            _ = interval.tick() => {
                let _ = refresh_if_stale(&path, &tx, &latest_tx, &refresh_lock).await;
            }
        }
    }
}

enum CacheLookup {
    Hit(Arc<str>),
    Invalid,
    Miss,
}

fn lookup_cached_snapshot(
    cached: Option<&CachedSnapshot>,
    fingerprint: SnapshotFingerprint,
) -> CacheLookup {
    match cached {
        Some(CachedSnapshot::Valid {
            payload,
            fingerprint: cached_fp,
        }) if *cached_fp == fingerprint => CacheLookup::Hit(Arc::clone(payload)),
        Some(CachedSnapshot::Invalid {
            fingerprint: cached_fp,
        }) if *cached_fp == fingerprint => CacheLookup::Invalid,
        _ => CacheLookup::Miss,
    }
}

async fn refresh_if_stale(
    path: &str,
    tx: &broadcast::Sender<Arc<str>>,
    latest_tx: &watch::Sender<Option<CachedSnapshot>>,
    refresh_lock: &Mutex<()>,
) -> Option<Arc<str>> {
    let Some(fingerprint) = snapshot_fingerprint(path).await else {
        if latest_tx.borrow().is_some() {
            let _ = latest_tx.send_replace(None);
        }
        return None;
    };
    match lookup_cached_snapshot(latest_tx.borrow().as_ref(), fingerprint) {
        CacheLookup::Hit(payload) => return Some(payload),
        CacheLookup::Invalid => return None,
        CacheLookup::Miss => {}
    }

    let _guard = refresh_lock.lock().await;
    let Some(fingerprint) = snapshot_fingerprint(path).await else {
        if latest_tx.borrow().is_some() {
            let _ = latest_tx.send_replace(None);
        }
        return None;
    };
    match lookup_cached_snapshot(latest_tx.borrow().as_ref(), fingerprint) {
        CacheLookup::Hit(payload) => return Some(payload),
        CacheLookup::Invalid => return None,
        CacheLookup::Miss => {}
    }

    if let Some(payload) = read_compact_snapshot(path).await {
        let _ = latest_tx.send_replace(Some(CachedSnapshot::Valid {
            payload: Arc::clone(&payload),
            fingerprint,
        }));
        let _ = tx.send(Arc::clone(&payload));
        Some(payload)
    } else {
        let _ = latest_tx.send_replace(Some(CachedSnapshot::Invalid { fingerprint }));
        None
    }
}

async fn snapshot_fingerprint(path: &str) -> Option<SnapshotFingerprint> {
    let meta = tokio::fs::metadata(path).await.ok()?;
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt as _;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0;
    Some(SnapshotFingerprint {
        len: meta.len(),
        modified: meta.modified().ok(),
        ino,
    })
}

async fn read_compact_snapshot(path: &str) -> Option<Arc<str>> {
    let value = read_snapshot_file(path).await?;
    let compact = serde_json::to_string(&value).ok()?;
    Some(Arc::from(compact))
}

#[utoipa::path(
    get,
    path = "/api/staff-status",
    operation_id = "getStaffStatus",
    tag = "staff",
    responses(
        (status = 200, description = "Read-only sanitized staff status snapshot", body = StaffStatusSnapshot),
        (status = 503, description = "Staff status snapshot unavailable", body = ApiErrorResponse),
    )
)]
pub(crate) async fn handle_staff_status(State(state): State<Arc<StaffState>>) -> Response {
    if let Some(hub) = state.sse.as_ref() {
        return match hub.current_snapshot().await {
            Some(payload) => raw_json_response(StatusCode::OK, &payload),
            None => staff_status_unavailable(),
        };
    }
    let reply = coord_intake::staff_status(&state.db_path, now_unix_secs()).await;
    if !reply.succeeded() {
        return reply_to_http(&reply);
    }
    match serde_json::from_str::<Value>(reply.json()) {
        Ok(body) => json_response(StatusCode::OK, body),
        Err(_) => staff_status_unavailable(),
    }
}

fn raw_json_response(status: StatusCode, payload: &str) -> Response {
    (
        status,
        [(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        )],
        payload.to_owned(),
    )
        .into_response()
}

async fn read_snapshot_file(path: &str) -> Option<Value> {
    let raw = match tokio::fs::read_to_string(path).await {
        Ok(raw) => raw,
        Err(err) => {
            let _ = writeln!(
                io::stderr().lock(),
                "coord-staff: failed to read snapshot {path}: {err}"
            );
            return None;
        }
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(value) if value.is_object() => Some(value),
        Ok(_) => {
            let _ = writeln!(
                io::stderr().lock(),
                "coord-staff: invalid snapshot JSON object in {path}"
            );
            None
        }
        Err(err) => {
            let _ = writeln!(
                io::stderr().lock(),
                "coord-staff: invalid snapshot JSON in {path}: {err}"
            );
            None
        }
    }
}

fn staff_status_unavailable() -> Response {
    typed_json_response(
        StatusCode::SERVICE_UNAVAILABLE,
        ApiErrorResponse::code("staff status unavailable"),
    )
}

fn typed_json_response<T: serde::Serialize>(status: StatusCode, value: T) -> Response {
    (status, Json(value)).into_response()
}

fn json_response(status: StatusCode, value: Value) -> Response {
    (status, Json(value)).into_response()
}

fn reply_to_http(reply: &coord_intake::Reply) -> Response {
    let body: Value = serde_json::from_str(reply.json()).unwrap_or_else(|_| json!({}));
    let status = if reply.succeeded() {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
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

fn now_unix_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use std::time::Instant;

    use super::*;
    use crate::host_allowlist::build_allowed_hosts;

    #[test]
    fn default_allowed_hosts_permit_only_bound_loopback_port() {
        let allowed = build_allowed_hosts(7841, &[]);
        assert!(is_allowed_host(&allowed, "127.0.0.1:7841"));
        assert!(is_allowed_host(&allowed, "localhost:7841"));
        assert!(is_allowed_host(&allowed, "LOCALHOST:7841"));
        assert!(is_allowed_host(&allowed, "[::1]:7841"));
        assert!(!is_allowed_host(&allowed, "127.0.0.1:9999"));
        assert!(!is_allowed_host(&allowed, "localhost"));
        assert!(!is_allowed_host(&allowed, "[::1]"));
        assert!(!is_allowed_host(&allowed, "evil.example.com"));
        assert!(!is_allowed_host(&allowed, ""));

        let port_80 = build_allowed_hosts(80, &[]);
        assert!(is_allowed_host(&port_80, "[::1]"));
        assert!(is_allowed_host(&port_80, "localhost"));
    }

    #[test]
    fn configured_allowed_hosts_support_bare_host_port_ipv6_and_env() {
        let configured = vec![
            " Status.Example.COM ".to_owned(),
            "custom.example.com:8443".to_owned(),
            "[2001:db8::1]".to_owned(),
            "2001:db8::2".to_owned(),
            "[2001:db8::3]:8443".to_owned(),
            String::new(),
        ];
        let allowed = build_allowed_hosts(7841, &configured);
        assert!(is_allowed_host(&allowed, "status.example.com"));
        assert!(is_allowed_host(&allowed, "STATUS.EXAMPLE.COM:443"));
        assert!(is_allowed_host(&allowed, "status.example.com:80"));
        assert!(is_allowed_host(&allowed, "status.example.com:7841"));
        assert!(!is_allowed_host(&allowed, "status.example.com:9999"));
        assert!(is_allowed_host(&allowed, "custom.example.com:8443"));
        assert!(!is_allowed_host(&allowed, "custom.example.com"));
        assert!(!is_allowed_host(&allowed, "custom.example.com:7841"));
        assert!(is_allowed_host(&allowed, "[2001:db8::1]"));
        assert!(is_allowed_host(&allowed, "[2001:db8::1]:443"));
        assert!(is_allowed_host(&allowed, "[2001:db8::1]:80"));
        assert!(is_allowed_host(&allowed, "[2001:db8::1]:7841"));
        assert!(!is_allowed_host(&allowed, "[2001:db8::1]:9999"));
        assert!(is_allowed_host(&allowed, "[2001:db8::2]"));
        assert!(is_allowed_host(&allowed, "[2001:db8::2]:7841"));
        assert!(is_allowed_host(&allowed, "[2001:db8::3]:8443"));
        assert!(!is_allowed_host(&allowed, "[2001:db8::3]"));
        assert!(is_allowed_host(&allowed, "127.0.0.1:7841"));

        let env_hosts = collect_env_allowed_hosts(|name| match name {
            "COORD_ALLOWED_HOSTS" => {
                Some(" staff.example.com , [2001:db8::4]:9443 , edge.example.com:8443 ".to_owned())
            }
            "COORD_ALLOW_HOSTS" => Some("legacy.example.com".to_owned()),
            _ => None,
        });
        let from_env = build_allowed_hosts(7841, &env_hosts);
        assert!(is_allowed_host(&from_env, "staff.example.com"));
        assert!(is_allowed_host(&from_env, "staff.example.com:7841"));
        assert!(is_allowed_host(&from_env, "staff.example.com:443"));
        assert!(is_allowed_host(&from_env, "staff.example.com:80"));
        assert!(!is_allowed_host(&from_env, "staff.example.com:9999"));
        assert!(is_allowed_host(&from_env, "[2001:db8::4]:9443"));
        assert!(!is_allowed_host(&from_env, "[2001:db8::4]"));
        assert!(is_allowed_host(&from_env, "edge.example.com:8443"));
        assert!(is_allowed_host(&from_env, "legacy.example.com:7841"));
    }

    #[test]
    fn security_headers_cover_every_required_directive() {
        let res = with_security_headers(health());
        let headers = res.headers();
        assert_eq!(
            headers.get(header::CACHE_CONTROL),
            Some(&HeaderValue::from_static("no-store"))
        );
        assert_eq!(
            headers.get(header::X_CONTENT_TYPE_OPTIONS),
            Some(&HeaderValue::from_static("nosniff"))
        );
        assert_eq!(
            headers.get(header::X_FRAME_OPTIONS),
            Some(&HeaderValue::from_static("DENY"))
        );
        assert_eq!(
            headers.get(header::REFERRER_POLICY),
            Some(&HeaderValue::from_static("no-referrer"))
        );
        assert_eq!(
            headers.get(header::CONTENT_SECURITY_POLICY),
            Some(&HeaderValue::from_static(STAFF_CSP))
        );
    }

    #[test]
    fn static_responses_have_expected_status_and_headers() {
        let page = staff_page(&HeaderMap::new());
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(
            page.headers().get(header::CONTENT_TYPE),
            Some(&HeaderValue::from_static("text/html; charset=utf-8"))
        );

        let missing = not_found();
        assert_eq!(missing.status(), StatusCode::NOT_FOUND);

        let denied = method_not_allowed();
        assert_eq!(denied.status(), StatusCode::METHOD_NOT_ALLOWED);
        assert_eq!(
            denied.headers().get(header::ALLOW),
            Some(&HeaderValue::from_static("GET, HEAD"))
        );
    }

    async fn read_json_response(res: Response) -> (StatusCode, Value) {
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        let body = serde_json::from_slice(&bytes).unwrap();
        (status, body)
    }

    #[tokio::test]
    async fn snapshot_path_serves_live_shared_cache_without_opening_db() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot_file = dir.path().join("staff-status.json");
        write_atomic(
            &snapshot_file,
            &json!({
                "generated_at": 1_797_480_000_i64,
                "summary": {"all": 1},
                "items": [{"id": "item-1", "title": "First version"}]
            })
            .to_string(),
        );

        let state = Arc::new(StaffState::new(
            dir.path()
                .join("missing/coord.sqlite")
                .display()
                .to_string(),
            Some(snapshot_file.display().to_string()),
            Vec::new(),
            MAX_SSE_CLIENTS,
            None,
        ));

        let (status, first_body) =
            read_json_response(handle_staff_status(State(Arc::clone(&state))).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first_body["items"][0]["title"], "First version");

        write_atomic(
            &snapshot_file,
            &json!({
                "generated_at": 1_797_480_010_i64,
                "summary": {"all": 1},
                "items": [{"id": "item-1", "title": "Second version"}]
            })
            .to_string(),
        );
        let (status, refreshed_body) =
            read_json_response(handle_staff_status(State(Arc::clone(&state))).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(refreshed_body["items"][0]["title"], "Second version");

        write_atomic(&snapshot_file, "{not valid json");
        let (status, corrupt_body) =
            read_json_response(handle_staff_status(State(Arc::clone(&state))).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(corrupt_body["error"], "staff status unavailable");

        std::fs::remove_file(&snapshot_file).unwrap();
        let (status, missing_body) =
            read_json_response(handle_staff_status(State(state)).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(missing_body["error"], "staff status unavailable");
    }

    /// Raw HTTP/1.1 GET against a live staff server; returns status line, headers, and raw body.
    async fn raw_get_full(
        addr: std::net::SocketAddr,
        path: &str,
        extra: &str,
    ) -> (String, HeaderMap, Vec<u8>) {
        use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let request =
            format!("GET {path} HTTP/1.1\r\nHost: {addr}\r\n{extra}Connection: close\r\n\r\n");
        stream.write_all(request.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let end = raw
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .expect("response head");
        let head = String::from_utf8(raw[..end].to_vec()).unwrap();
        let body = raw[end + 4..].to_vec();
        let mut lines = head.split("\r\n");
        let status = lines.next().unwrap().to_owned();
        let mut headers = HeaderMap::new();
        for line in lines {
            let (name, value) = line.split_once(':').unwrap();
            headers.append(
                header::HeaderName::from_bytes(name.trim().as_bytes()).unwrap(),
                HeaderValue::from_str(value.trim()).unwrap(),
            );
        }
        (status, headers, body)
    }

    /// Raw HTTP/1.1 GET against a live staff server; returns the status line and headers.
    async fn raw_get(addr: std::net::SocketAddr, path: &str, extra: &str) -> (String, HeaderMap) {
        let (status, headers, _body) = raw_get_full(addr, path, extra).await;
        (status, headers)
    }

    #[tokio::test]
    async fn staff_page_is_compressed_tagged_and_revalidates() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("staff-status.json");
        std::fs::write(
            &snapshot,
            json!({"summary": {"all": 0}, "items": []}).to_string(),
        )
        .unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let config = StaffServeConfig {
            db_path: dir.path().join("coord.sqlite").display().to_string(),
            snapshot_path: Some(snapshot.display().to_string()),
            bind_addr: String::new(),
            allowed_hosts: Vec::new(),
        };
        let server = tokio::spawn(serve_staff_with_listener(listener, config, async {
            let _ = stopped.await;
        }));

        let (status, headers) = raw_get(addr, "/staff", "Accept-Encoding: gzip\r\n").await;
        assert!(status.contains(" 200 "), "{status}");
        assert_eq!(headers.get(header::CONTENT_ENCODING).unwrap(), "gzip");
        assert_eq!(
            headers.get(header::CACHE_CONTROL).unwrap(),
            STAFF_PAGE_CACHE
        );
        let etag = headers
            .get(header::ETAG)
            .expect("ETag")
            .to_str()
            .unwrap()
            .to_owned();
        assert!(etag.starts_with("W/\""), "{etag}");

        let (status, headers) =
            raw_get(addr, "/staff", &format!("If-None-Match: {etag}\r\n")).await;
        assert!(status.contains(" 304 "), "{status}");
        assert_eq!(headers.get(header::ETAG).unwrap(), etag.as_str());

        let (status, headers) = raw_get(addr, "/staff", "If-None-Match: \"other-build\"\r\n").await;
        assert!(
            status.contains(" 200 "),
            "a different build downloads again: {status}"
        );
        assert!(
            headers.get(header::CONTENT_ENCODING).is_none(),
            "identity without Accept-Encoding"
        );

        let (status, headers) = raw_get(addr, "/api/staff-status", "Accept-Encoding: br\r\n").await;
        assert!(status.contains(" 200 "), "{status}");
        assert_eq!(headers.get(header::CACHE_CONTROL).unwrap(), "no-store");
        assert!(headers.get(header::ETAG).is_none());

        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    }

    struct SseTestClient {
        stream: tokio::net::TcpStream,
        raw: Vec<u8>,
        decoded: String,
        chunked: bool,
    }

    impl SseTestClient {
        async fn connect(
            addr: std::net::SocketAddr,
            host: &str,
            extra: &str,
        ) -> (String, HeaderMap, Self) {
            use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
            let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
            let request =
                format!("GET /api/staff-status/stream HTTP/1.1\r\nHost: {host}\r\n{extra}\r\n");
            stream.write_all(request.as_bytes()).await.unwrap();
            let mut raw = Vec::new();
            let mut buf = [0_u8; 4096];
            let head_end = loop {
                if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
                    break pos;
                }
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0, "unexpected EOF before response head");
                raw.extend_from_slice(&buf[..n]);
            };
            let head = String::from_utf8(raw[..head_end].to_vec()).unwrap();
            raw.drain(..head_end + 4);
            let mut lines = head.split("\r\n");
            let status = lines.next().unwrap().to_owned();
            let mut headers = HeaderMap::new();
            for line in lines {
                let (name, value) = line.split_once(':').unwrap();
                headers.append(
                    HeaderName::from_bytes(name.trim().as_bytes()).unwrap(),
                    HeaderValue::from_str(value.trim()).unwrap(),
                );
            }
            let chunked = headers
                .get(header::TRANSFER_ENCODING)
                .and_then(|v| v.to_str().ok())
                .is_some_and(|v| v.to_ascii_lowercase().contains("chunked"));
            (
                status,
                headers,
                Self {
                    stream,
                    raw,
                    decoded: String::new(),
                    chunked,
                },
            )
        }

        fn drain_chunks(&mut self) {
            if !self.chunked {
                if !self.raw.is_empty() {
                    let text = String::from_utf8(std::mem::take(&mut self.raw)).unwrap();
                    self.decoded.push_str(&text);
                }
                return;
            }
            while let Some(crlf) = self.raw.windows(2).position(|w| w == b"\r\n") {
                let size_str = std::str::from_utf8(&self.raw[..crlf])
                    .unwrap()
                    .split(';')
                    .next()
                    .unwrap()
                    .trim();
                let size = usize::from_str_radix(size_str, 16).unwrap();
                if size == 0 {
                    break;
                }
                let needed = crlf + 2 + size + 2;
                if self.raw.len() < needed {
                    break;
                }
                let chunk = std::str::from_utf8(&self.raw[crlf + 2..crlf + 2 + size]).unwrap();
                self.decoded.push_str(chunk);
                self.raw.drain(..needed);
            }
        }

        async fn next_event(&mut self, timeout: Duration) -> (String, String) {
            use tokio::io::AsyncReadExt as _;
            tokio::time::timeout(timeout, async {
                let mut buf = [0_u8; 4096];
                loop {
                    self.drain_chunks();
                    while let Some(end) = self.decoded.find("\n\n") {
                        let frame = self.decoded[..end].to_owned();
                        self.decoded.drain(..end + 2);
                        if frame.trim().is_empty() || frame.starts_with(':') {
                            continue;
                        }
                        return parse_sse_frame(&frame);
                    }
                    let n = self.stream.read(&mut buf).await.unwrap();
                    assert!(n > 0, "SSE stream closed before next event");
                    self.raw.extend_from_slice(&buf[..n]);
                }
            })
            .await
            .expect("timed out waiting for SSE event")
        }

        async fn read_body_json(mut self) -> Value {
            use tokio::io::AsyncReadExt as _;
            let mut buf = [0_u8; 4096];
            loop {
                let n = self.stream.read(&mut buf).await.unwrap();
                if n == 0 {
                    break;
                }
                self.raw.extend_from_slice(&buf[..n]);
            }
            self.drain_chunks();
            serde_json::from_str(&self.decoded).unwrap()
        }
    }

    fn parse_sse_frame(frame: &str) -> (String, String) {
        let mut event = None;
        let mut data_lines = Vec::new();
        for line in frame.lines() {
            if let Some(val) = line.strip_prefix("event:") {
                event = Some(val.trim().to_owned());
            } else if let Some(val) = line.strip_prefix("data:") {
                data_lines.push(val.trim_start().to_owned());
            }
        }
        assert_eq!(
            data_lines.len(),
            1,
            "SSE frame must have exactly one data line: {frame:?}"
        );
        (
            event.expect("SSE frame missing event line"),
            data_lines.pop().unwrap(),
        )
    }

    fn write_atomic(target: &std::path::Path, content: &str) {
        let tmp = target.with_extension("json.tmp");
        std::fs::write(&tmp, content).unwrap();
        std::fs::rename(&tmp, target).unwrap();
    }

    async fn spawn_test_server(
        dir: &std::path::Path,
        snapshot: Option<String>,
        max_sse_clients: usize,
    ) -> (
        std::net::SocketAddr,
        tokio::sync::oneshot::Sender<()>,
        tokio::task::JoinHandle<io::Result<()>>,
    ) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let config = StaffServeConfig {
            db_path: dir.join("missing/coord.sqlite").display().to_string(),
            snapshot_path: snapshot,
            bind_addr: String::new(),
            allowed_hosts: Vec::new(),
        };
        let server = tokio::spawn(serve_staff_with_listener_and_cap(
            listener,
            config,
            max_sse_clients,
            async {
                let _ = stopped.await;
            },
        ));
        (addr, stop, server)
    }

    #[tokio::test]
    async fn sse_stream_sets_uncompressed_headers_and_pushes_atomic_updates() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("staff-status.json");
        let pretty_v1 = serde_json::to_string_pretty(&json!({
            "version": 1,
            "note": "line1\nline2",
            "items": []
        }))
        .unwrap();
        write_atomic(&snapshot, &pretty_v1);

        let (addr, stop, server) =
            spawn_test_server(dir.path(), Some(snapshot.display().to_string()), 8).await;

        let host = addr.to_string();
        let (status, headers, mut client) =
            SseTestClient::connect(addr, &host, "Accept-Encoding: br, gzip\r\n").await;
        assert!(status.contains(" 200 "), "{status}");
        assert_eq!(
            headers.get(header::CONTENT_TYPE).unwrap(),
            "text/event-stream"
        );
        assert_eq!(
            headers.get(header::CACHE_CONTROL).unwrap(),
            "no-cache, no-transform"
        );
        assert_eq!(headers.get(&X_ACCEL_BUFFERING).unwrap(), "no");
        assert!(
            headers.get(header::CONTENT_ENCODING).is_none(),
            "SSE response must never be compressed"
        );

        let (event, data) = client.next_event(Duration::from_secs(1)).await;
        assert_eq!(event, "status");
        let parsed: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(parsed["version"], 1);
        assert_eq!(parsed["note"], "line1\nline2");

        write_atomic(&snapshot, "{not valid json");
        tokio::time::sleep(Duration::from_millis(300)).await;
        write_atomic(
            &snapshot,
            &json!({"version": 2, "items": [{"id": "req-2"}]}).to_string(),
        );
        let (event, data) = client.next_event(Duration::from_secs(1)).await;
        assert_eq!(event, "status");
        let parsed: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(parsed["version"], 2);
        assert_eq!(parsed["items"][0]["id"], "req-2");

        drop(client);
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn sse_stream_rejects_disallowed_host_header() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("staff-status.json");
        write_atomic(&snapshot, &json!({"version": 1}).to_string());

        let (addr, stop, server) =
            spawn_test_server(dir.path(), Some(snapshot.display().to_string()), 8).await;

        let (status, _headers, client) = SseTestClient::connect(addr, "evil.example.com", "").await;
        assert!(status.contains(" 403 "), "{status}");
        let body = client.read_body_json().await;
        assert_eq!(body["error"], "forbidden");

        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn sse_stream_enforces_client_cap_and_releases_on_disconnect() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("staff-status.json");
        write_atomic(&snapshot, &json!({"version": 1}).to_string());

        let (addr, stop, server) =
            spawn_test_server(dir.path(), Some(snapshot.display().to_string()), 2).await;
        let host = addr.to_string();

        let (s1, _, mut c1) = SseTestClient::connect(addr, &host, "").await;
        assert!(s1.contains(" 200 "), "{s1}");
        let _ = c1.next_event(Duration::from_secs(1)).await;

        let (s2, _, mut c2) = SseTestClient::connect(addr, &host, "").await;
        assert!(s2.contains(" 200 "), "{s2}");
        let _ = c2.next_event(Duration::from_secs(1)).await;

        let (s3, h3, c3) = SseTestClient::connect(addr, &host, "").await;
        assert!(s3.contains(" 503 "), "{s3}");
        assert_eq!(h3.get(header::RETRY_AFTER).unwrap(), "30");
        assert_eq!(c3.read_body_json().await["error"], "too_many_streams");

        drop(c1);

        let deadline = Instant::now() + Duration::from_secs(2);
        let mut c4 = loop {
            let (status, _, client) = SseTestClient::connect(addr, &host, "").await;
            if status.contains(" 200 ") {
                break client;
            }
            assert!(
                Instant::now() < deadline,
                "client slot was not released after disconnect; last status: {status}"
            );
            tokio::time::sleep(Duration::from_millis(25)).await;
        };
        let (event, data) = c4.next_event(Duration::from_secs(1)).await;
        assert_eq!(event, "status");
        assert_eq!(serde_json::from_str::<Value>(&data).unwrap()["version"], 1);

        drop(c2);
        drop(c4);
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn sse_stream_recovers_from_broadcast_lag_without_disconnecting() {
        use tokio_stream::StreamExt as _;

        let (tx, _rx0) = broadcast::channel::<Arc<str>>(SSE_BROADCAST_CAPACITY);
        let tx = Arc::new(tx);
        let (latest_tx, latest_rx) = watch::channel(None);
        let (_shutdown_tx, shutdown_rx) = watch::channel(false);
        let active = Arc::new(AtomicUsize::new(0));
        let guard = SseClientGuard::try_acquire(&active, 4).unwrap();
        assert_eq!(active.load(Ordering::Acquire), 1);

        let mut stream = SseStatusStream {
            initial: Some(Arc::from(r#"{"version":0}"#)),
            last_sent: None,
            tx: Arc::downgrade(&tx),
            rx: BroadcastStream::new(tx.subscribe()),
            latest_rx,
            shutdown: WatchStream::new(shutdown_rx),
            _guard: guard,
        };

        let first = stream.next().await.unwrap().unwrap();
        let first_debug = format!("{first:?}");
        assert!(first_debug.contains("version"), "{first_debug}");

        for version in 1..=(SSE_BROADCAST_CAPACITY + 5) {
            let payload: Arc<str> = Arc::from(format!(r#"{{"version":{version}}}"#));
            let _ = latest_tx.send_replace(Some(CachedSnapshot::Valid {
                payload: Arc::clone(&payload),
                fingerprint: SnapshotFingerprint {
                    len: u64::try_from(payload.len()).unwrap(),
                    modified: None,
                    ino: u64::try_from(version).unwrap(),
                },
            }));
            let _ = tx.send(payload);
        }

        let recovered = stream
            .next()
            .await
            .expect("lagged stream must not disconnect")
            .unwrap();
        let expected_version = SSE_BROADCAST_CAPACITY + 5;
        let recovered_debug = format!("{recovered:?}");
        assert!(
            recovered_debug.contains(&format!(r#"\"version\":{expected_version}"#))
                || recovered_debug.contains(&format!(r#""version":{expected_version}"#)),
            "expected latest version {expected_version} after lag, got {recovered_debug}"
        );

        let after: Arc<str> = Arc::from(r#"{"version":999}"#);
        let _ = latest_tx.send_replace(Some(CachedSnapshot::Valid {
            payload: Arc::clone(&after),
            fingerprint: SnapshotFingerprint {
                len: u64::try_from(after.len()).unwrap(),
                modified: None,
                ino: 999,
            },
        }));
        let _ = tx.send(after);
        let next_live = stream.next().await.unwrap().unwrap();
        let next_debug = format!("{next_live:?}");
        assert!(next_debug.contains("999"), "{next_debug}");

        drop(stream);
        assert_eq!(active.load(Ordering::Acquire), 0);
    }

    #[tokio::test]
    async fn sse_update_and_get_staff_status_share_canonical_snapshot_with_zero_lag() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot = dir.path().join("staff-status.json");
        let v1 = json!({
            "generated_at": 1_797_480_001_i64,
            "summary": {
                "all": 1,
                "received": 1,
                "working": 0,
                "checking": 0,
                "almost_ready": 0,
                "ready": 0
            },
            "items": [{"id": "item-1", "title": "Initial item"}]
        });
        write_atomic(&snapshot, &v1.to_string());

        let (addr, stop, server) =
            spawn_test_server(dir.path(), Some(snapshot.display().to_string()), 8).await;

        let (status, _headers, raw_v1) = raw_get_full(addr, "/api/staff-status", "").await;
        assert!(status.contains(" 200 "), "{status}");
        let http_v1: Value = serde_json::from_slice(&raw_v1).unwrap();
        assert_eq!(http_v1["generated_at"], 1_797_480_001_i64);

        let host = addr.to_string();
        let (sse_status, _headers, mut client) = SseTestClient::connect(addr, &host, "").await;
        assert!(sse_status.contains(" 200 "), "{sse_status}");
        let (event, data) = client.next_event(Duration::from_secs(1)).await;
        assert_eq!(event, "status");
        let sse_v1: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(sse_v1["generated_at"], http_v1["generated_at"]);
        assert_eq!(sse_v1["summary"], http_v1["summary"]);

        let v2 = json!({
            "generated_at": 1_797_480_222_i64,
            "summary": {
                "all": 4,
                "received": 1,
                "working": 1,
                "checking": 1,
                "almost_ready": 0,
                "ready": 1
            },
            "items": [{"id": "item-2", "title": "Updated item"}]
        });
        write_atomic(&snapshot, &v2.to_string());

        let (event, data) = client.next_event(Duration::from_secs(1)).await;
        assert_eq!(event, "status");
        let sse_v2: Value = serde_json::from_str(&data).unwrap();
        assert_eq!(sse_v2["generated_at"], 1_797_480_222_i64);

        let (status, _headers, raw_v2) = raw_get_full(addr, "/api/staff-status", "").await;
        assert!(status.contains(" 200 "), "{status}");
        let http_v2: Value = serde_json::from_slice(&raw_v2).unwrap();
        assert_eq!(
            http_v2["generated_at"], sse_v2["generated_at"],
            "GET /api/staff-status must match SSE generated_at with zero lag"
        );
        assert_eq!(
            http_v2["summary"], sse_v2["summary"],
            "GET /api/staff-status must match SSE summary with zero lag"
        );
        assert_eq!(http_v2, sse_v2);

        drop(client);
        stop.send(()).unwrap();
        server.await.unwrap().unwrap();
    }

    #[tokio::test]
    async fn sse_stream_without_snapshot_path_returns_service_unavailable() {
        let dir = tempfile::tempdir().unwrap();
        let state = Arc::new(StaffState::new(
            dir.path()
                .join("missing/coord.sqlite")
                .display()
                .to_string(),
            None,
            Vec::new(),
            MAX_SSE_CLIENTS,
            None,
        ));
        let (status, body) =
            read_json_response(handle_staff_status_stream(State(state)).await).await;
        assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
        assert_eq!(body["error"], "staff status unavailable");
    }
}
