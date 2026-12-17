//! Read-only HTTP/1.1 staff status server powered by `axum` with in-process
//! `coord-intake` status reads.

use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use tokio::net::TcpListener;
use tokio::sync::Mutex;
use tower_http::compression::CompressionLayer;

const DEFAULT_BIND_ADDR: &str = "127.0.0.1:7841";
const CACHE_TTL: Duration = Duration::from_secs(5);
const MAX_BODY_BYTES: usize = 4 * 1024;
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

struct CachedStaffSnapshot {
    body: Value,
    fetched_at: Instant,
}

struct StaffState {
    db_path: String,
    snapshot_path: Option<String>,
    allowed_hosts: Vec<String>,
    cache: Mutex<Option<CachedStaffSnapshot>>,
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
    let local_addr = listener.local_addr()?;
    let port = local_addr.port();
    let allowed_hosts = build_allowed_hosts(port, &config.allowed_hosts);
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
    let state = Arc::new(StaffState {
        db_path: config.db_path,
        snapshot_path,
        allowed_hosts,
        cache: Mutex::new(None),
    });
    axum::serve(listener, build_router(state))
        .with_graceful_shutdown(shutdown)
        .await
}

fn build_router(state: Arc<StaffState>) -> Router {
    Router::new()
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
        .fallback(|| std::future::ready(not_found()))
        .method_not_allowed_fallback(|| std::future::ready(method_not_allowed()))
        .layer(DefaultBodyLimit::max(MAX_BODY_BYTES))
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            security_middleware,
        ))
        .layer(CompressionLayer::new())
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
        return Some(json_response(
            StatusCode::FORBIDDEN,
            json!({"error": "forbidden"}),
        ));
    }

    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return Some(method_not_allowed());
    }

    None
}

fn build_allowed_hosts(port: u16, configured: &[String]) -> Vec<String> {
    let mut allowed = Vec::new();
    for loopback in [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ] {
        push_unique(&mut allowed, loopback);
    }
    if port == 80 {
        for bare in ["127.0.0.1", "localhost", "[::1]"] {
            push_unique(&mut allowed, bare.to_owned());
        }
    }
    for raw in configured {
        let normalized = raw.trim().to_ascii_lowercase();
        if normalized.is_empty() {
            continue;
        }
        if !has_explicit_port(&normalized) {
            push_unique(&mut allowed, format!("{normalized}:443"));
            push_unique(&mut allowed, format!("{normalized}:80"));
        }
        push_unique(&mut allowed, normalized);
    }
    allowed
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}

fn has_explicit_port(host: &str) -> bool {
    if let Some(rest) = host.strip_prefix('[') {
        rest.contains("]:")
    } else {
        host.contains(':')
    }
}

fn is_allowed_host(allowed_hosts: &[String], candidate: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    allowed_hosts
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(trimmed))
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
    json_response(
        StatusCode::OK,
        json!({
            "ok": true,
            "service": "coord-staff"
        }),
    )
}

fn not_found() -> Response {
    json_response(StatusCode::NOT_FOUND, json!({"error": "not found"}))
}

fn method_not_allowed() -> Response {
    let mut res = json_response(
        StatusCode::METHOD_NOT_ALLOWED,
        json!({"error": "method not allowed"}),
    );
    res.headers_mut()
        .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
    res
}

async fn handle_staff_status(State(state): State<Arc<StaffState>>) -> Response {
    let mut cache = state.cache.lock().await;
    if let Some(cached) = cache.as_ref()
        && cached.fetched_at.elapsed() < CACHE_TTL
    {
        return json_response(StatusCode::OK, cached.body.clone());
    }
    match load_live_staff_status(&state).await {
        Ok(body) => {
            *cache = Some(CachedStaffSnapshot {
                body: body.clone(),
                fetched_at: Instant::now(),
            });
            json_response(StatusCode::OK, body)
        }
        Err(response) => {
            *cache = None;
            response
        }
    }
}

async fn load_live_staff_status(state: &StaffState) -> Result<Value, Response> {
    if let Some(path) = state.snapshot_path.as_deref() {
        return read_snapshot_file(path)
            .await
            .ok_or_else(staff_status_unavailable);
    }
    let reply = coord_intake::staff_status(&state.db_path, now_unix_secs()).await;
    if !reply.succeeded() {
        return Err(reply_to_http(&reply));
    }
    serde_json::from_str::<Value>(reply.json()).map_err(|_| staff_status_unavailable())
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
    json_response(
        StatusCode::SERVICE_UNAVAILABLE,
        json!({"error": "staff status unavailable"}),
    )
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
    use super::*;

    #[test]
    fn default_allowed_hosts_permit_only_bound_loopback_port() {
        let allowed = build_allowed_hosts(7841, &[]);
        assert!(is_allowed_host(&allowed, "127.0.0.1:7841"));
        assert!(is_allowed_host(&allowed, "localhost:7841"));
        assert!(is_allowed_host(&allowed, "LOCALHOST:7841"));
        assert!(is_allowed_host(&allowed, "[::1]:7841"));
        assert!(!is_allowed_host(&allowed, "127.0.0.1:9999"));
        assert!(!is_allowed_host(&allowed, "localhost"));
        assert!(!is_allowed_host(&allowed, "evil.example.com"));
        assert!(!is_allowed_host(&allowed, ""));
    }

    #[test]
    fn configured_allowed_hosts_support_public_proxy_hostnames() {
        let configured = vec![
            " Status.Example.COM ".to_owned(),
            "custom.example.com:8443".to_owned(),
            String::new(),
        ];
        let allowed = build_allowed_hosts(7841, &configured);
        assert!(is_allowed_host(&allowed, "status.example.com"));
        assert!(is_allowed_host(&allowed, "STATUS.EXAMPLE.COM:443"));
        assert!(is_allowed_host(&allowed, "status.example.com:80"));
        assert!(!is_allowed_host(&allowed, "status.example.com:9999"));
        assert!(is_allowed_host(&allowed, "custom.example.com:8443"));
        assert!(!is_allowed_host(&allowed, "custom.example.com"));
        assert!(is_allowed_host(&allowed, "127.0.0.1:7841"));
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

    async fn expire_cache(state: &StaffState) {
        if let Some(entry) = state.cache.lock().await.as_mut() {
            entry.fetched_at = Instant::now()
                .checked_sub(CACHE_TTL + Duration::from_secs(1))
                .expect("monotonic clock supports subtracting cache TTL");
        }
    }

    #[tokio::test]
    async fn snapshot_path_serves_file_with_five_second_cache_without_opening_db() {
        let dir = tempfile::tempdir().unwrap();
        let snapshot_file = dir.path().join("staff-status.json");
        std::fs::write(
            &snapshot_file,
            json!({
                "generated_at": 1_797_480_000_i64,
                "summary": {"all": 1},
                "items": [{"id": "item-1", "title": "First version"}]
            })
            .to_string(),
        )
        .unwrap();

        let state = Arc::new(StaffState {
            db_path: dir
                .path()
                .join("missing/coord.sqlite")
                .display()
                .to_string(),
            snapshot_path: Some(snapshot_file.display().to_string()),
            allowed_hosts: Vec::new(),
            cache: Mutex::new(None),
        });

        let (status, first_body) =
            read_json_response(handle_staff_status(State(Arc::clone(&state))).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(first_body["items"][0]["title"], "First version");

        std::fs::write(
            &snapshot_file,
            json!({
                "generated_at": 1_797_480_010_i64,
                "summary": {"all": 1},
                "items": [{"id": "item-1", "title": "Second version"}]
            })
            .to_string(),
        )
        .unwrap();
        let (status, cached_body) =
            read_json_response(handle_staff_status(State(Arc::clone(&state))).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(cached_body["items"][0]["title"], "First version");

        expire_cache(&state).await;
        let (status, refreshed_body) =
            read_json_response(handle_staff_status(State(Arc::clone(&state))).await).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(refreshed_body["items"][0]["title"], "Second version");

        std::fs::write(&snapshot_file, "{not valid json").unwrap();
        expire_cache(&state).await;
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

    /// Raw HTTP/1.1 GET against a live staff server; returns the status line and headers.
    async fn raw_get(addr: std::net::SocketAddr, path: &str, extra: &str) -> (String, HeaderMap) {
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
}
