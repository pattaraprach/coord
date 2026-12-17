//! HTTP tests for the ledger bus router, compiled from `src/bus_api.rs` before it is wired
//! into the owner server.
#[path = "../src/bus_api.rs"]
mod bus_api;

use std::fmt::Write as _;
use std::io::{Read as _, Write as _};
use std::net::TcpStream;
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::IntoResponse as _;
use serde_json::{Value, json};
use tempfile::tempdir;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";

async fn serve(router: Router) -> u16 {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind loopback");
    let port = listener.local_addr().expect("local addr").port();
    tokio::spawn(async move { axum::serve(listener, router).await });
    port
}

/// Send one HTTP/1.1 request and return the status and JSON body.
async fn call(
    port: u16,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n");
    if let Some(token) = token {
        write!(request, "Authorization: Bearer {token}\r\n").expect("write to String");
    }
    let payload = body.map(|b| b.to_string()).unwrap_or_default();
    if !payload.is_empty() {
        write!(
            request,
            "Content-Type: application/json\r\nContent-Length: {}\r\n",
            payload.len()
        )
        .expect("write to String");
    }
    request.push_str("\r\n");
    request.push_str(&payload);
    tokio::task::spawn_blocking(move || {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .expect("timeout");
        stream.write_all(request.as_bytes()).expect("send");
        let mut raw = String::new();
        stream.read_to_string(&mut raw).expect("read");
        let (head, body) = raw.split_once("\r\n\r\n").expect("headers");
        let status = head
            .split_whitespace()
            .nth(1)
            .expect("status")
            .parse()
            .expect("u16");
        (status, serde_json::from_str(body).unwrap_or(Value::Null))
    })
    .await
    .expect("client task")
}

#[tokio::test]
async fn bus_refuses_missing_wrong_and_unconfigured_tokens() {
    let dir = tempdir().expect("temp dir");
    let db = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("utf-8 path")
        .to_owned();

    let open = serve(bus_api::bus_router(bus_api::BusState::new(
        db.clone(),
        vec![TOKEN.into()],
    )))
    .await;
    assert_eq!(
        call(open, "GET", "/api/bus/ledger", None, None).await.0,
        401
    );
    assert_eq!(
        call(open, "GET", "/api/bus/ledger", Some(&"f".repeat(32)), None)
            .await
            .0,
        401
    );
    assert_eq!(
        call(open, "GET", "/api/bus/ledger", Some(TOKEN), None)
            .await
            .0,
        200
    );

    let weak = serve(bus_api::bus_router(bus_api::BusState::new(
        db.clone(),
        vec!["short".into(), String::new()],
    )))
    .await;
    assert_eq!(
        call(weak, "GET", "/api/bus/train", Some("short"), None)
            .await
            .0,
        401
    );
    assert_eq!(
        call(weak, "GET", "/api/bus/train", Some(""), None).await.0,
        401
    );

    let owner_key = "a".repeat(64);
    let keyed = serve(bus_api::bus_router(bus_api::BusState::from_env(
        db,
        Some(owner_key.clone()),
    )))
    .await;
    assert_eq!(
        call(keyed, "GET", "/api/bus/holds", Some(&owner_key), None)
            .await
            .0,
        200
    );
    assert_eq!(
        call(keyed, "GET", "/api/bus/holds", None, None).await.0,
        401
    );
}

async fn bus() -> (tempfile::TempDir, u16) {
    let dir = tempdir().expect("temp dir");
    let db = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("utf-8 path")
        .to_owned();
    let state = bus_api::BusState::new(db, vec![TOKEN.into()]);
    let port = serve(bus_api::bus_router(state)).await;
    (dir, port)
}

async fn get(port: u16, path: &str) -> (u16, Value) {
    call(port, "GET", path, Some(TOKEN), None).await
}

async fn post(port: u16, path: &str, body: Value) -> (u16, Value) {
    call(port, "POST", path, Some(TOKEN), Some(body)).await
}

async fn delete(port: u16, path: &str) -> (u16, Value) {
    call(port, "DELETE", path, Some(TOKEN), None).await
}

#[tokio::test]
async fn ledger_and_verdict_routes() {
    let (_dir, port) = bus().await;
    let verdict = json!({"from": "R3024", "to": "main", "status": "VERDICT",
        "text": "APPROVE #3024 a1b2c3d4: ok"});
    let (status, added) = post(port, "/api/bus/ledger", verdict).await;
    assert_eq!(status, 200, "{added}");
    assert_eq!(added["pr"], 3024);

    let (_, rows) = get(port, "/api/bus/ledger?status=VERDICT&limit=5").await;
    assert_eq!(rows["entries"][0]["source"], "http");
    let (_, decided) = get(
        port,
        "/api/bus/review-verdict?pr=3024&head_sha=a1b2c3d4ffff",
    )
    .await;
    assert_eq!(decided["verdict"], "APPROVE");

    let bad_name = post(port, "/api/bus/ledger", json!({"from": "a b"})).await;
    assert_eq!(bad_name.0, 400);
    let bad_status = json!({"from": "W1", "to": "main", "status": "A B", "text": ""});
    let refused = post(port, "/api/bus/ledger", bad_status).await;
    assert_eq!(refused.0, 400);
    assert_eq!(refused.1["error"], "invalid_input");
    assert_eq!(get(port, "/api/bus/review-verdict?pr=x").await.0, 400);
    assert_eq!(get(port, "/api/bus/ledger?unknown=1").await.0, 400);
}

#[tokio::test]
async fn owner_and_stack_routes() {
    let (_dir, port) = bus().await;
    let claim = json!({"pr": 3024, "owner": "W3024", "host": "pat-dev2"});
    assert_eq!(post(port, "/api/bus/pr-owners", claim).await.0, 200);
    let (_, owners) = get(port, "/api/bus/pr-owners").await;
    assert_eq!(owners["owners"][0]["owner"], "W3024");
    assert_eq!(
        delete(port, "/api/bus/pr-owners/3024").await.1["removed"],
        true
    );

    let slot = json!({"host": "pat-dev2", "worker": "WA"});
    let (_, taken) = post(port, "/api/bus/stack/take", slot.clone()).await;
    assert_eq!(taken["effect"]["stack"][0]["granted"]["worker"], "WA");
    let (_, slots) = get(port, "/api/bus/stack?host=pat-dev2").await;
    assert_eq!(slots["slots"]["pat-dev2"][0]["worker"], "WA");
    let (_, freed) = post(port, "/api/bus/stack/free", slot).await;
    assert_eq!(freed["effect"]["stack"][0]["released_worker"], "WA");
}

#[tokio::test]
async fn train_and_hold_routes() {
    let (_dir, port) = bus().await;
    let hold = json!({"pr": 3030, "reason": "wait"});
    assert_eq!(post(port, "/api/bus/holds", hold).await.0, 200);
    let pr = json!({"pr": 3030});
    assert_eq!(
        post(port, "/api/bus/train/enqueue", pr.clone()).await.0,
        409
    );
    assert_eq!(get(port, "/api/bus/holds").await.1["holds"][0]["pr"], 3030);
    assert_eq!(delete(port, "/api/bus/holds/3030").await.1["cleared"], true);
    assert_eq!(delete(port, "/api/bus/holds/x").await.0, 400);

    assert_eq!(
        post(port, "/api/bus/train/enqueue", pr.clone()).await.0,
        200
    );
    assert_eq!(get(port, "/api/bus/train").await.1["queue"][0]["pr"], 3030);
    assert_eq!(post(port, "/api/bus/train/drop", pr.clone()).await.0, 200);
    assert_eq!(post(port, "/api/bus/train/drop", pr).await.0, 404);
}

#[tokio::test]
async fn bus_merges_beside_an_owner_router_without_its_layers() {
    let dir = tempdir().expect("temp dir");
    let db = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("utf-8 path")
        .to_owned();
    // Stand-in for the owner router: a catch-all API route, a fallback and a layer that refuses everything.
    let owner = Router::new()
        .route("/api/{*endpoint}", axum::routing::get(|| async { "owner" }))
        .fallback(|| async { StatusCode::NOT_FOUND })
        .layer(middleware::from_fn(|_req: Request, _next: Next| async {
            StatusCode::FORBIDDEN.into_response()
        }));
    let merged = owner.merge(bus_api::bus_router(bus_api::BusState::new(
        db,
        vec![TOKEN.into()],
    )));
    let port = serve(merged).await;

    assert_eq!(
        call(port, "GET", "/api/bus/train", Some(TOKEN), None)
            .await
            .0,
        200
    );
    assert_eq!(call(port, "GET", "/api/bus/train", None, None).await.0, 401);
    assert_eq!(
        call(port, "GET", "/api/other", Some(TOKEN), None).await.0,
        403
    );
}
