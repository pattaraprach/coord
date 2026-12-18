//! HTTP tests for the ledger bus router, compiled from `src/bus_api.rs` before it is wired
//! into the owner server.
#[path = "../src/bus_api.rs"]
mod bus_api;

use std::fmt::Write as _;
use std::io::{BufRead as _, BufReader, Read as _, Write as _};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use axum::Router;
use axum::extract::Request;
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::IntoResponse as _;
use serde_json::{Value, json};
use tempfile::tempdir;

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const OWNER: &str = "fedcba9876543210fedcba9876543210";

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
        format!("{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n");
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
        vec![OWNER.into()],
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
        vec![],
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
    let state = bus_api::BusState::new(db, vec![TOKEN.into()], vec![OWNER.into()]);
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
    assert_eq!(
        get(port, "/api/bus/review-verdict?pr=3024&head_sha=")
            .await
            .0,
        400
    );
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
    let (status, refused) = post(port, "/api/bus/holds", hold.clone()).await;
    assert_eq!(status, 403, "a worker token cannot place an owner hold");
    assert_eq!(refused["error"], "denied");
    let owner = Some(OWNER);
    let placed = call(port, "POST", "/api/bus/holds", owner, Some(hold)).await;
    assert_eq!(placed.0, 200);
    let pr = json!({"pr": 3030});
    assert_eq!(
        post(port, "/api/bus/train/enqueue", pr.clone()).await.0,
        409
    );
    assert_eq!(get(port, "/api/bus/holds").await.1["holds"][0]["pr"], 3030);
    let (clear_status, clear_refused) = delete(port, "/api/bus/holds/3030").await;
    assert_eq!(
        clear_status, 403,
        "a worker token cannot clear an owner hold"
    );
    assert_eq!(clear_refused["error"], "denied");
    let cleared = call(port, "DELETE", "/api/bus/holds/3030", owner, None).await;
    assert_eq!(cleared.1["cleared"], true);
    assert_eq!(
        call(port, "DELETE", "/api/bus/holds/x", owner, None)
            .await
            .0,
        400
    );

    assert_eq!(
        post(port, "/api/bus/train/enqueue", pr.clone()).await.0,
        200
    );
    assert_eq!(get(port, "/api/bus/train").await.1["queue"][0]["pr"], 3030);
    assert_eq!(post(port, "/api/bus/train/drop", pr.clone()).await.0, 200);
    assert_eq!(post(port, "/api/bus/train/drop", pr).await.0, 404);
}

#[tokio::test]
async fn train_state_routes_respect_owner_holds() {
    let (_dir, port) = bus().await;
    let pr = json!({"pr": 3030});
    assert_eq!(
        post(port, "/api/bus/train/enqueue", pr.clone()).await.0,
        200
    );

    // State transitions via POST /api/bus/train/state
    let (st, body) = post(
        port,
        "/api/bus/train/state",
        json!({"pr": 3030, "state": "waiting", "by": "main", "note": "hold off"}),
    )
    .await;
    assert_eq!(st, 200, "{body}");
    assert_eq!(body["state"], "waiting");

    let (st_run, body_run) = post(
        port,
        "/api/bus/train/state",
        json!({"pr": 3030, "state": "running", "by": "runner"}),
    )
    .await;
    assert_eq!(st_run, 200, "{body_run}");
    assert_eq!(body_run["state"], "running");

    // Owner hold blocks queued/running via /api/bus/train/state.
    assert_eq!(
        call(
            port,
            "POST",
            "/api/bus/holds",
            Some(OWNER),
            Some(json!({"pr": 3031, "reason": "stop"}))
        )
        .await
        .0,
        200
    );
    assert_eq!(
        post(
            port,
            "/api/bus/train/state",
            json!({"pr": 3031, "state": "running"})
        )
        .await
        .0,
        409
    );
    assert_eq!(
        post(
            port,
            "/api/bus/train/state",
            json!({"pr": 3031, "state": "waiting"})
        )
        .await
        .0,
        200
    );
    assert_eq!(
        post(
            port,
            "/api/bus/train/state",
            json!({"pr": 3031, "state": "invalid"})
        )
        .await
        .0,
        400
    );
    assert_eq!(
        post(
            port,
            "/api/bus/train/state",
            json!({"pr": 9999, "state": "merged"})
        )
        .await
        .0,
        404
    );
    assert_eq!(post(port, "/api/bus/train/drop", pr).await.0, 200);
    assert_eq!(
        post(
            port,
            "/api/bus/train/state",
            json!({"pr": 3030, "state": "running"})
        )
        .await
        .0,
        409
    );
}

fn run_coord(db: &str, args: &[&str]) -> (bool, Value) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_coord"))
        .arg(db)
        .args(args)
        .output()
        .expect("spawn coord");
    let stdout = String::from_utf8_lossy(&out.stdout);
    let parsed = serde_json::from_str(stdout.trim()).unwrap_or(Value::Null);
    (out.status.success(), parsed)
}

#[test]
fn cli_ledger_verbs_work_end_to_end() {
    let dir = tempdir().expect("temp dir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db");
    let lock = dir.path().join("coord.lock");
    let lock_str = lock.to_str().expect("lock");
    let waiting_out = dir.path().join("waiting.tsv");
    let waiting_str = waiting_out.to_str().expect("waiting");

    let (ok, appended) = run_coord(
        db_str,
        &[
            "ledger",
            "append",
            "R3024->main",
            "REVIEW",
            "APPROVE #3024 @394ad4c4: cli test",
            "--request-id",
            "cli-req-1",
            "--export",
            waiting_str,
            "--lock-file",
            lock_str,
        ],
    );
    assert!(ok, "{appended}");
    assert_eq!(appended["inserted"], true);
    assert_eq!(appended["export"]["rows"], 1);
    assert!(waiting_out.exists());

    let (ok, verdict) = run_coord(
        db_str,
        &[
            "ledger",
            "verdict",
            "--pr",
            "3024",
            "--head-sha",
            "394ad4c4",
        ],
    );
    assert!(ok, "{verdict}");
    assert_eq!(verdict["verdict"], "APPROVE");
    assert_eq!(verdict["sha"], "394ad4c4");

    let (ok, found) = run_coord(
        db_str,
        &[
            "ledger",
            "find",
            "--pr",
            "3024",
            "--verdict",
            "--head-sha",
            "394ad4c4",
        ],
    );
    assert!(ok, "{found}");
    assert_eq!(found["verdict"], "APPROVE");

    let (ok, tailed) = run_coord(db_str, &["ledger", "tail", "--limit", "5", "--pr", "3024"]);
    assert!(ok, "{tailed}");
    assert_eq!(tailed["entries"].as_array().expect("entries").len(), 1);

    let (ok, imported) = run_coord(
        db_str,
        &["ledger", "import", waiting_str, "--source", "test-import"],
    );
    assert!(ok, "{imported}");
    assert_eq!(imported["inserted"], 0);

    let (ok, exported) = run_coord(
        db_str,
        &[
            "ledger",
            "export",
            waiting_str,
            "--limit",
            "10",
            "--lock-file",
            lock_str,
        ],
    );
    assert!(ok, "{exported}");
    assert_eq!(exported["rows"], 1);
}

#[test]
fn cli_pr_owner_and_train_verbs_work_end_to_end() {
    let dir = tempdir().expect("temp dir");
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().expect("db");
    let lock = dir.path().join("coord.lock");
    let lock_str = lock.to_str().expect("lock");
    let owners_out = dir.path().join("pr-owners.tsv");
    let owners_str = owners_out.to_str().expect("owners");

    let (ok, owner_set) = run_coord(
        db_str,
        &[
            "pr-owner",
            "set",
            "3024",
            "W3024",
            "--host",
            "pat-dev2",
            "--session",
            "sess-1",
            "--note",
            "working",
            "--export",
            owners_str,
            "--lock-file",
            lock_str,
        ],
    );
    assert!(ok, "{owner_set}");
    assert_eq!(owner_set["export"]["rows"], 1);

    let (ok, owner_get) = run_coord(db_str, &["pr-owner", "get", "3024"]);
    assert!(ok, "{owner_get}");
    assert_eq!(owner_get["owner"], "W3024");

    let (ok, owner_ls) = run_coord(db_str, &["pr-owner", "ls"]);
    assert!(ok, "{owner_ls}");
    assert_eq!(owner_ls["owners"].as_array().expect("owners").len(), 1);

    let (ok, owner_export) = run_coord(
        db_str,
        &["pr-owner", "export", owners_str, "--lock-file", lock_str],
    );
    assert!(ok, "{owner_export}");
    assert_eq!(owner_export["rows"], 1);

    assert!(run_coord(db_str, &["train", "enqueue", "3024", "--by", "main"]).0);
    assert_eq!(
        run_coord(db_str, &["train", "wait", "3024"]).1["state"],
        "waiting"
    );
    assert_eq!(
        run_coord(db_str, &["train", "go", "3024"]).1["state"],
        "queued"
    );
    assert_eq!(
        run_coord(db_str, &["train", "running", "3024"]).1["state"],
        "running"
    );
    assert_eq!(
        run_coord(db_str, &["train", "ls"]).1["queue"][0]["state"],
        "running"
    );
    assert_eq!(
        run_coord(db_str, &["train", "failed", "3024"]).1["state"],
        "failed"
    );
    assert_eq!(
        run_coord(db_str, &["train", "go", "3024"]).1["state"],
        "queued"
    );
    assert_eq!(
        run_coord(db_str, &["train", "merged", "3024"]).1["state"],
        "merged"
    );
    assert!(run_coord(db_str, &["train", "enqueue", "3025"]).0);
    assert_eq!(
        run_coord(db_str, &["train", "drop", "3025"]).1["state"],
        "dropped"
    );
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
        vec![OWNER.into()],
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

struct ServerGuard(Child);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn spawn_owner_server_with_reports(
    dir: &std::path::Path,
    reports: &std::path::Path,
) -> (u16, String, ServerGuard) {
    let db = dir.join("coord.sqlite");
    let key_file = dir.join("coord.sqlite.owner-key");
    let mut child = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([
            db.to_str().expect("db"),
            "serve",
            "--port",
            "0",
            "--owner-key-file",
            key_file.to_str().expect("key"),
        ])
        .env("COORD_REPORTS", reports)
        .env("COORD_BUS_TOKEN", TOKEN)
        .env("COORD_PASEO_PORT", "1")
        .env_remove("COORD_HANDOFF")
        .env_remove("COORD_BRIEFS")
        .env_remove("COORD_COORDINATOR_SERVER")
        .env_remove("COORD_COORDINATOR_FILE")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn coord serve");

    let stdout = child.stdout.take().expect("stdout");
    let mut line = String::new();
    BufReader::new(stdout)
        .read_line(&mut line)
        .expect("read banner");
    let banner: Value = serde_json::from_str(line.trim()).expect("banner json");
    let port = u16::try_from(banner["port"].as_u64().expect("port")).expect("u16");
    let key = std::fs::read_to_string(&key_file).expect("read owner key");
    (port, key.trim().to_owned(), ServerGuard(child))
}

const TINY_PNG_B64: &str =
    "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
const TINY_PNG_BYTES: &[u8] = &[
    0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 0x00, 0x00, 0x00, 0x0D, 0x49, 0x48, 0x44, 0x52,
    0x00, 0x00, 0x00, 0x01, 0x00, 0x00, 0x00, 0x01, 0x08, 0x04, 0x00, 0x00, 0x00, 0xB5, 0x1C, 0x0C,
    0x02, 0x00, 0x00, 0x00, 0x0B, 0x49, 0x44, 0x41, 0x54, 0x78, 0xDA, 0x63, 0x64, 0xF8, 0x0F, 0x00,
    0x01, 0x05, 0x01, 0x01, 0x27, 0x18, 0xE3, 0x66, 0x00, 0x00, 0x00, 0x00, 0x49, 0x45, 0x4E, 0x44,
    0xAE, 0x42, 0x60, 0x82,
];

#[tokio::test]
async fn bus_artifact_upload_rejects_unauth_and_invalid_inputs() {
    let dir = tempdir().expect("temp dir");
    let reports = dir.path().join("reports");
    std::fs::create_dir_all(&reports).expect("mkdir");
    let db = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("db")
        .to_owned();
    let state = bus_api::BusState::new(db, vec![TOKEN.into()], vec![OWNER.into()])
        .with_reports_dir(reports);
    let port = serve(bus_api::bus_router(state)).await;

    let valid = json!({
        "slug": "w1582-field-messages",
        "filename": "a-new.png",
        "content_base64": TINY_PNG_B64
    });
    assert_eq!(
        call(port, "POST", "/api/bus/artifacts", None, Some(valid))
            .await
            .0,
        401
    );
    for bad in [
        json!({ "slug": "../escape", "filename": "a-new.png", "content_base64": TINY_PNG_B64 }),
        json!({ "slug": "w1582", "filename": "run.sh", "content_base64": TINY_PNG_B64 }),
        json!({ "slug": "w1582", "filename": "fake.png", "content_base64": "SGVsbG8=" }),
        json!({ "slug": "w1582", "filename": "bad.png", "content_base64": "not!base64" }),
    ] {
        assert_eq!(post(port, "/api/bus/artifacts", bad).await.0, 400);
    }
}

fn fetch_raw_bytes(port: u16, path: &str, token: &str) -> (u16, Vec<u8>) {
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect owner");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    stream.write_all(req.as_bytes()).expect("send");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let sep = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("http header split");
    let head = String::from_utf8_lossy(&raw[..sep]);
    let status = head
        .split_whitespace()
        .nth(1)
        .expect("status")
        .parse()
        .expect("u16");
    (status, raw[sep + 4..].to_vec())
}

#[tokio::test]
async fn bus_artifact_upload_matches_artifact_store_file_id_and_feeds_oq_add() {
    let dir = tempdir().expect("temp dir");
    let reports = dir.path().join("reports");
    std::fs::create_dir_all(reports.join("mockups/pat-dev/field-messages")).expect("mkdir");
    std::fs::write(
        reports.join("mockups/pat-dev/field-messages/a-new.png"),
        TINY_PNG_BYTES,
    )
    .expect("write synced png");

    let db_str = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("db")
        .to_owned();
    let state = bus_api::BusState::new(db_str.clone(), vec![TOKEN.into()], vec![OWNER.into()])
        .with_reports_dir(reports.clone());
    let bus_port = serve(bus_api::bus_router(state)).await;

    let (st_new, uploaded_new) = post(
        bus_port,
        "/api/bus/artifacts",
        json!({
            "slug": "w1582-field-messages",
            "filename": "a-new.png",
            "content_base64": TINY_PNG_B64
        }),
    )
    .await;
    assert_eq!(st_new, 200, "{uploaded_new}");
    assert_eq!(uploaded_new["ok"], true);
    assert_eq!(
        uploaded_new["path"],
        "reports/mockups/uploads/w1582-field-messages/a-new.png"
    );
    assert_eq!(uploaded_new["bytes"], TINY_PNG_BYTES.len());
    let uploaded_new_id = uploaded_new["file_id"].as_str().expect("id").to_owned();

    let (st_today, uploaded_today) = post(
        bus_port,
        "/api/bus/artifacts",
        json!({
            "slug": "w1582-field-messages",
            "filename": "a-today.png",
            "content_base64": TINY_PNG_B64
        }),
    )
    .await;
    assert_eq!(st_today, 200, "{uploaded_today}");
    let uploaded_today_id = uploaded_today["file_id"].as_str().expect("id").to_owned();

    // Verify BIT-FOR-BIT fileId parity between mockup_sync.rs and real ArtifactStore (`GET /api/files`).
    let synced_calc_id = coord_intake::mockup_sync::compute_report_file_id(
        &reports,
        "mockups/pat-dev/field-messages/a-new.png",
    )
    .expect("computed synced fileId");
    let (owner_port, owner_key, _guard) = spawn_owner_server_with_reports(dir.path(), &reports);
    let (files_status, catalog) =
        call(owner_port, "GET", "/api/files", Some(&owner_key), None).await;
    assert_eq!(files_status, 200, "{catalog}");
    let items = catalog["items"].as_array().expect("catalog items");

    let synced_item = items
        .iter()
        .find(|item| item["path"] == "reports/mockups/pat-dev/field-messages/a-new.png")
        .expect("synced PNG indexed by ArtifactStore");
    assert_eq!(synced_item["id"].as_str(), Some(synced_calc_id.as_str()));

    let uploaded_item = items
        .iter()
        .find(|item| item["path"] == "reports/mockups/uploads/w1582-field-messages/a-new.png")
        .expect("uploaded PNG indexed by ArtifactStore");
    assert_eq!(uploaded_item["id"].as_str(), Some(uploaded_new_id.as_str()));

    let (raw_status, raw_body) = fetch_raw_bytes(
        owner_port,
        &format!("/api/files/{uploaded_new_id}"),
        &owner_key,
    );
    assert_eq!(raw_status, 200);
    assert_eq!(raw_body, TINY_PNG_BYTES);

    // `coord oq add --mockup <slug>` immediately pairs the uploaded PNGs with exact fileIds.
    let oq_out = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([
            &db_str,
            "oq",
            "add",
            "T1582.9",
            "Approve uploaded field messages mockup?",
            "--mockup",
            "w1582-field-messages",
        ])
        .env("COORD_REPORTS", &reports)
        .env_remove("COORD_MOCKUP_SYNC_HOSTS")
        .output()
        .expect("run coord oq add");
    assert!(
        oq_out.status.success(),
        "coord oq add failed: {}",
        String::from_utf8_lossy(&oq_out.stdout)
    );
    let oq_doc: Value = serde_json::from_slice(&oq_out.stdout).expect("oq json");
    let compare = &oq_doc["explainer"]["blocks"][0];
    assert_eq!(compare["type"], "ScreenshotCompare", "{oq_doc}");
    assert_eq!(compare["before"]["fileId"], uploaded_today_id);
    assert_eq!(compare["after"]["fileId"], uploaded_new_id);
}

#[tokio::test]
async fn bus_artifact_upload_invokes_artifact_invalidator_only_on_success() {
    let dir = tempdir().expect("temp dir");
    let reports = dir.path().join("reports");
    std::fs::create_dir_all(&reports).expect("mkdir");
    let db = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("db")
        .to_owned();

    let artifact_hits = Arc::new(AtomicUsize::new(0));
    let state = bus_api::BusState::new(db, vec![TOKEN.into()], vec![OWNER.into()])
        .with_reports_dir(reports)
        .with_artifact_invalidator({
            let hits = Arc::clone(&artifact_hits);
            move || {
                hits.fetch_add(1, Ordering::AcqRel);
            }
        });
    let port = serve(bus_api::bus_router(state)).await;

    assert_eq!(
        post(
            port,
            "/api/bus/artifacts",
            json!({ "slug": "../bad", "filename": "a.png", "content_base64": TINY_PNG_B64 })
        )
        .await
        .0,
        400
    );
    assert_eq!(artifact_hits.load(Ordering::Acquire), 0);

    assert_eq!(
        post(
            port,
            "/api/bus/artifacts",
            json!({ "slug": "w1582-hook", "filename": "a.png", "content_base64": TINY_PNG_B64 })
        )
        .await
        .0,
        200
    );
    assert_eq!(artifact_hits.load(Ordering::Acquire), 1);
}

#[tokio::test]
async fn bus_train_and_hold_mutations_invoke_train_invalidator_only_on_success() {
    let dir = tempdir().expect("temp dir");
    let db = dir
        .path()
        .join("coord.sqlite")
        .to_str()
        .expect("db")
        .to_owned();

    let train_hits = Arc::new(AtomicUsize::new(0));
    let state = bus_api::BusState::new(db, vec![TOKEN.into()], vec![OWNER.into()])
        .with_train_invalidator({
            let hits = Arc::clone(&train_hits);
            move || {
                hits.fetch_add(1, Ordering::AcqRel);
            }
        });
    let port = serve(bus_api::bus_router(state)).await;

    assert_eq!(get(port, "/api/bus/train").await.0, 200);
    assert_eq!(get(port, "/api/bus/holds").await.0, 200);
    assert_eq!(
        post(port, "/api/bus/holds", json!({ "pr": 3040 })).await.0,
        403
    );
    assert_eq!(train_hits.load(Ordering::Acquire), 0);

    let owner = Some(OWNER);
    assert_eq!(
        call(
            port,
            "POST",
            "/api/bus/holds",
            owner,
            Some(json!({ "pr": 3040, "reason": "check" }))
        )
        .await
        .0,
        200
    );
    assert_eq!(train_hits.load(Ordering::Acquire), 1);

    assert_eq!(
        call(port, "DELETE", "/api/bus/holds/3040", owner, None)
            .await
            .0,
        200
    );
    assert_eq!(train_hits.load(Ordering::Acquire), 2);

    assert_eq!(
        post(port, "/api/bus/train/enqueue", json!({ "pr": 3040 }))
            .await
            .0,
        200
    );
    assert_eq!(train_hits.load(Ordering::Acquire), 3);

    assert_eq!(
        post(
            port,
            "/api/bus/train/state",
            json!({ "pr": 3040, "state": "running", "by": "runner" })
        )
        .await
        .0,
        200
    );
    assert_eq!(train_hits.load(Ordering::Acquire), 4);

    assert_eq!(
        post(port, "/api/bus/train/drop", json!({ "pr": 3040 }))
            .await
            .0,
        200
    );
    assert_eq!(train_hits.load(Ordering::Acquire), 5);
}
