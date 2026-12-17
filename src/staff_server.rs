//! Read-only HTTP/1.1 staff status server powered by `axum` with in-process
//! `coord-intake` status reads.

use std::io::{self, Write};
use std::process::ExitCode;
use std::sync::Arc;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{Value, json};
use tokio::net::TcpListener;

const DEFAULT_BIND_ADDR: &str = "127.0.0.1:7841";
const MAX_BODY_BYTES: usize = 4 * 1024;
const STAFF_HTML: &str = include_str!("../assets/staff.html");
const STAFF_CSP: &str = "default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; connect-src 'self'; img-src data:; frame-ancestors 'none'";

#[derive(Debug, Clone)]
pub(crate) struct StaffServeConfig {
    pub(crate) db_path: String,
    pub(crate) bind_addr: String,
    pub(crate) allowed_hosts: Vec<String>,
}

struct StaffState {
    db_path: String,
    allowed_hosts: Vec<String>,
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
    writeln!(
        io::stdout().lock(),
        "{}",
        json!({
            "service": "coord-staff",
            "listening": format!("http://{local_addr}"),
            "port": port,
            "db": config.db_path
        })
    )?;
    let state = Arc::new(StaffState {
        db_path: config.db_path,
        allowed_hosts,
    });
    axum::serve(listener, build_router(state))
        .with_graceful_shutdown(shutdown)
        .await
}

fn build_router(state: Arc<StaffState>) -> Router {
    Router::new()
        .route("/", get(|| std::future::ready(staff_page())))
        .route("/staff", get(|| std::future::ready(staff_page())))
        .route("/api/health", get(|| std::future::ready(health())))
        .route("/api/staff-status", get(handle_staff_status))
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

fn with_security_headers(mut res: Response) -> Response {
    let headers = res.headers_mut();
    for (name, val) in [
        (header::CACHE_CONTROL, "no-store"),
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

fn staff_page() -> Response {
    Html(STAFF_HTML).into_response()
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
    let reply = coord_intake::staff_status(&state.db_path, now_unix_secs()).await;
    reply_to_http(&reply)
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
        let page = staff_page();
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
}
