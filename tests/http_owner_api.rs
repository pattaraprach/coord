//! End-to-end TCP HTTP/1.1 integration tests for owner server security hardening,
//! auto-created keys, board shell validation, `/api/train`, `/api/files`, and `/api/link`.

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use tempfile::tempdir;

struct ServerGuard(Child);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

struct SpawnOptions<'a> {
    envs: &'a [(&'a str, &'a str)],
    unset_envs: &'a [&'a str],
    board_html: Option<&'a Path>,
}

fn spawn_server(dir: &Path, opts: &SpawnOptions<'_>) -> (u16, String, ServerGuard) {
    let db = dir.join("coord.sqlite");
    let key_file = dir.join("coord.sqlite.owner-key");
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_coord"));
    cmd.args([
        db.to_str().expect("db"),
        "serve",
        "--port",
        "0",
        "--owner-key-file",
        key_file.to_str().expect("key"),
    ]);
    if let Some(html) = opts.board_html {
        cmd.args(["--board-html", html.to_str().expect("board html")]);
    }
    // Sending answers delivers them over Paseo at once; a test must never reach a live daemon
    // or accidentally discover the developer's `$HOME/coord/reports`.
    cmd.env("HOME", dir)
        .env("COORD_PASEO_PORT", "1")
        .env_remove("COORD_COORDINATOR_SERVER")
        .env_remove("COORD_COORDINATOR_FILE");
    for name in opts.unset_envs {
        cmd.env_remove(name);
    }
    for (k, v) in opts.envs {
        cmd.env(k, v);
    }
    let mut child = cmd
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
    let key = fs::read_to_string(&key_file).expect("read auto-created key");
    (port, key.trim().to_owned(), ServerGuard(child))
}

fn raw_http(port: u16, raw_request: &str) -> (u16, String, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("timeout");
    let _ = stream.write_all(raw_request.as_bytes());
    let _ = stream.flush();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read response");
    let (head, body) = raw.split_once("\r\n\r\n").expect("valid HTTP response");
    let status: u16 = head
        .lines()
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("u16 status");
    (status, head.to_ascii_lowercase(), body.to_owned())
}

fn get_json(port: u16, path: &str, key: &str) -> (u16, Value) {
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAuthorization: Bearer {key}\r\n\r\n"
    );
    let (status, _, body) = raw_http(port, &req);
    (status, serde_json::from_str(&body).unwrap_or(Value::Null))
}

fn post_json(port: u16, path: &str, key: &str, payload: &Value) -> (u16, Value) {
    let body = payload.to_string();
    let req = format!(
        "POST {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    let (status, _, res_body) = raw_http(port, &req);
    (
        status,
        serde_json::from_str(&res_body).unwrap_or(Value::Null),
    )
}

fn run_cli(db: &Path, subcmd: &str, input: &Value) -> Value {
    let mut child = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([db.to_str().expect("db"), subcmd])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn coord cli");
    child
        .stdin
        .take()
        .expect("stdin")
        .write_all(input.to_string().as_bytes())
        .expect("write stdin");
    let out = child.wait_with_output().expect("wait cli");
    assert!(
        out.status.success(),
        "coord {subcmd} failed: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    serde_json::from_slice(&out.stdout).expect("cli json")
}

#[test]
fn auto_creates_owner_key_and_rejects_broken_board_shell() {
    let dir = tempdir().expect("tempdir");
    let bad_html = dir.path().join("bad-board.html");
    fs::write(&bad_html, "<html><body>missing snapshot</body></html>").expect("write bad html");

    let status = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([
            dir.path().join("coord.sqlite").to_str().expect("db"),
            "serve",
            "--port",
            "0",
            "--owner-key-file",
            dir.path().join("auto.owner-key").to_str().expect("key"),
            "--board-html",
            bad_html.to_str().expect("html"),
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .status()
        .expect("run coord serve");
    assert!(
        !status.success(),
        "missing snapshot marker must fail closed"
    );

    let key_file = dir.path().join("coord.sqlite.owner-key");
    assert!(!key_file.exists());
    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &[
                "COORD_TRAIN_DIR",
                "COORD_TRAIN_HOST",
                "COORD_REPORTS",
                "COORD_HANDOFF",
                "COORD_BRIEFS",
            ],
            board_html: None,
        },
    );
    assert_eq!(key.len(), 64);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::symlink_metadata(&key_file)
            .expect("meta")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
    }
    let (board_status, _) = get_json(port, "/api/board", &key);
    assert_eq!(board_status, 200);
    let (train_status, train_val) = get_json(port, "/api/train", &key);
    assert_eq!(train_status, 200);
    assert_eq!(train_val["queue"], json!([]));
    assert_eq!(train_val["held"], json!([]));
    assert_eq!(train_val["migrations"], json!([]));
    let (files_status, files_val) = get_json(port, "/api/files", &key);
    assert_eq!(files_status, 200);
    assert_eq!(files_val, Value::Null);
}

#[test]
fn enforces_owner_kind_allowlists_and_input_validation() {
    let dir = tempdir().expect("tempdir");
    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &[],
            board_html: None,
        },
    );

    assert_eq!(
        post_json(
            port,
            "/api/track",
            &key,
            &json!({"kind": "observe", "repo": "o/r", "pr": 8, "seq": 1, "state": "merged"})
        )
        .0,
        400
    );
    assert_eq!(
        post_json(port, "/api/track", &key, &json!({"kind": "approve"})).0,
        409
    );

    for bad_kind in ["freeze", "host", "claim", "ack", "resume"] {
        assert_eq!(
            post_json(
                port,
                "/api/dispatch",
                &key,
                &json!({"kind": bad_kind, "host": "lab", "worker": "w1"})
            )
            .0,
            400,
            "dispatch kind `{bad_kind}` must be rejected with 400"
        );
    }
    assert_eq!(
        post_json(port, "/api/dispatch", &key, &json!({"kind": "enqueue"})).0,
        409
    );

    assert_eq!(
        post_json(port, "/api/review", &key, &json!({"kind": "forge"})).0,
        400
    );
    assert_eq!(
        post_json(port, "/api/review", &key, &json!({"kind": "accept"})).0,
        409
    );
    assert_eq!(
        post_json(port, "/api/rotate", &key, &json!({"generation": 0})).0,
        400
    );
    assert_eq!(
        post_json(port, "/api/inspect", &key, &json!({"id": 0})).0,
        400
    );
    assert_eq!(
        post_json(
            port,
            "/api/capture",
            &key,
            &json!({"id": "not-a-uuid", "text": "hi"})
        )
        .0,
        400
    );
    assert_eq!(
        post_json(
            port,
            "/api/capture",
            &key,
            &json!({"id": "11111111-2222-3333-4444-555555555555", "text": "   "})
        )
        .0,
        400
    );
    assert_eq!(
        post_json(
            port,
            "/api/resolve",
            &key,
            &json!({"change_id": "bad-uuid"})
        )
        .0,
        400
    );
}

#[test]
fn serves_train_and_sandboxed_artifact_files_with_auth_guards() {
    let dir = tempdir().expect("tempdir");
    let train_dir = dir.path().join("train");
    let handoff_dir = dir.path().join("handoff");
    fs::create_dir_all(&train_dir).expect("mkdir train");
    fs::create_dir_all(&handoff_dir).expect("mkdir handoff");

    let head = "a".repeat(40);
    fs::write(train_dir.join("merge-train.txt"), format!("9:{head}\n")).expect("write train");
    fs::write(train_dir.join("merge-held.txt"), format!("7:{head}\n")).expect("write held");
    fs::write(train_dir.join("migration-line.txt"), "12\n15 dep=12\n").expect("write mig");

    let html = "<script>privatePreview()</script>";
    let preview_file = handoff_dir.join("work-plan.html");
    fs::write(&preview_file, html).expect("write preview");
    fs::write(handoff_dir.join("ignored.svg"), "<svg/>").expect("write svg");

    let train_str = train_dir.to_string_lossy().into_owned();
    let handoff_str = handoff_dir.to_string_lossy().into_owned();
    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[
                ("COORD_TRAIN_DIR", &train_str),
                ("COORD_HANDOFF", &handoff_str),
            ],
            unset_envs: &["COORD_TRAIN_HOST", "COORD_REPORTS", "COORD_BRIEFS"],
            board_html: None,
        },
    );

    let (train_status, train) = get_json(port, "/api/train", &key);
    assert_eq!(train_status, 200);
    // SQLite is the single source of truth for queue/held even when legacy text files exist;
    // migration-line.txt still surfaces alongside empty SQLite tables.
    assert_eq!(train["queue"], json!([]));
    assert_eq!(train["held"], json!([]));
    assert_eq!(
        train["migrations"],
        json!([{ "n": 12 }, { "n": 15, "after": 12 }])
    );

    // Mutating train/holds via the bus immediately invalidates the 60s TrainReader cache.
    let (enq_status, _) = post_json(
        port,
        "/api/bus/train/enqueue",
        &key,
        &json!({"pr": 9, "by": "test"}),
    );
    assert_eq!(enq_status, 200);
    let (hold_status, _) = post_json(
        port,
        "/api/bus/holds",
        &key,
        &json!({"pr": 7, "reason": "owner hold", "held_by": "owner"}),
    );
    assert_eq!(hold_status, 200);
    let (train_status2, train2) = get_json(port, "/api/train", &key);
    assert_eq!(train_status2, 200);
    assert_eq!(train2["queue"][0]["n"], json!(9));
    assert_eq!(train2["held"][0]["n"], json!(7));
    assert_eq!(
        train2["migrations"],
        json!([{ "n": 12 }, { "n": 15, "after": 12 }])
    );

    let (files_status, catalog) = get_json(port, "/api/files", &key);
    assert_eq!(files_status, 200);
    let items = catalog["items"].as_array().expect("items");
    assert_eq!(items.len(), 1);
    assert_eq!(items[0]["path"], "handoff/work-plan.html");
    let id = items[0]["id"].as_str().expect("id");

    for ep in ["/api/train", "/api/files", &format!("/api/files/{id}")] {
        let (unauth, _, _) = raw_http(
            port,
            &format!("GET {ep} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        );
        assert_eq!(unauth, 401);
        let (bad_origin, _, _) = raw_http(
            port,
            &format!(
                "GET {ep} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: https://evil.example\r\nAuthorization: Bearer {key}\r\n\r\n"
            ),
        );
        assert_eq!(bad_origin, 403);
    }

    let (download_status, headers, body) = raw_http(
        port,
        &format!(
            "GET /api/files/{id} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\n\r\n"
        ),
    );
    assert_eq!(download_status, 200);
    assert_eq!(body, html);
    assert!(headers.contains("content-disposition: attachment"));
    assert!(
        headers.contains(
            "content-security-policy: default-src 'none'; sandbox; frame-ancestors 'none'"
        )
    );

    assert_eq!(get_json(port, "/api/files/unknown", &key).0, 404);
    assert_eq!(
        get_json(port, "/api/files/%2e%2e%2fwork-plan.html", &key).0,
        404
    );

    fs::write(&preview_file, "tampered").expect("tamper preview");
    assert_eq!(get_json(port, &format!("/api/files/{id}"), &key).0, 404);
}

#[test]
fn post_link_appends_follow_up_idempotently_and_rejects_stale_or_cross_source() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");

    run_cli(
        &db,
        "capture",
        &json!({
            "source": "demo",
            "position": 1,
            "id": "m1",
            "text": "Give me three mockups, compare them"
        }),
    );
    run_cli(
        &db,
        "suggest",
        &json!({
            "source": "demo",
            "items": [{
                "key": "design-comparison",
                "revision": 1,
                "kind": "request",
                "title": "Compare three designs",
                "outcomes": ["Prepare three mockups", "Compare them"],
                "related": ["W42"],
                "evidence": [{"receipt": 1, "role": "ask", "quote": "Give me three mockups, compare them"}]
            }]
        }),
    );
    for pos in [2, 3] {
        run_cli(
            &db,
            "capture",
            &json!({
                "source": "demo",
                "position": pos,
                "id": format!("m{pos}"),
                "text": "Recheck W42 before measuring tablet layouts."
            }),
        );
    }

    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &[],
            board_html: None,
        },
    );

    let link = json!({"id": 2, "key": "design-comparison", "revision": 1});
    let (first_status, first_body) = post_json(port, "/api/link", &key, &link);
    assert_eq!(first_status, 200);
    assert_eq!(first_body["saved"], 1);

    let (replay_status, replay_body) = post_json(port, "/api/link", &key, &link);
    assert_eq!(replay_status, 200);
    assert_eq!(replay_body["saved"], 0);

    let stale = json!({"id": 3, "key": "design-comparison", "revision": 1});
    assert_eq!(post_json(port, "/api/link", &key, &stale).0, 409);

    let cap = json!({"id": "11111111-2222-3333-4444-555555555555", "text": "Follow up W42"});
    assert_eq!(post_json(port, "/api/capture", &key, &cap).0, 200);
    let cross_source = json!({"id": 4, "key": "design-comparison", "revision": 2});
    assert_eq!(post_json(port, "/api/link", &key, &cross_source).0, 409);

    let (board_status, board) = get_json(port, "/api/board", &key);
    assert_eq!(board_status, 200);
    let sug = board["suggestions"]
        .as_array()
        .expect("suggestions")
        .iter()
        .find(|s| s["key"] == "design-comparison")
        .expect("design-comparison");
    assert_eq!(sug["revision"], 2);
    assert_eq!(sug["evidence"][1]["role"], "follow_up");
    assert_eq!(sug["evidence"][1]["receipt"], 2);
    assert_eq!(board["requests"], json!([]));
}

fn open_sse_stream(port: u16, key: &str) -> (BufReader<TcpStream>, String) {
    open_sse_stream_with(port, key, "")
}

fn open_sse_stream_with(
    port: u16,
    key: &str,
    extra_headers: &str,
) -> (BufReader<TcpStream>, String) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect sse");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set sse timeout");
    let req = format!(
        "GET /api/question-events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\n{extra_headers}\r\n"
    );
    stream.write_all(req.as_bytes()).expect("write sse req");
    stream.flush().expect("flush sse req");
    let mut reader = BufReader::new(stream);
    let mut headers = String::new();
    loop {
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read sse header");
        assert!(n > 0, "unexpected EOF reading SSE headers");
        if line == "\r\n" {
            break;
        }
        headers.push_str(&line);
    }
    (reader, headers.to_ascii_lowercase())
}

fn read_sse_until(reader: &mut BufReader<TcpStream>, needle: &str) -> String {
    let mut buf = String::new();
    while !buf.contains(needle) {
        let mut line = String::new();
        let n = reader.read_line(&mut line).expect("read sse line");
        assert!(n > 0, "SSE stream closed before `{needle}`; got:\n{buf}");
        buf.push_str(&line);
    }
    buf
}

fn run_cli_args(db: &Path, args: &[&str]) -> Value {
    let out = Command::new(env!("CARGO_BIN_EXE_coord"))
        .arg(db.to_str().expect("db"))
        .args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .output()
        .expect("run coord cli");
    assert!(
        out.status.success(),
        "coord {:?} failed: {}",
        args,
        String::from_utf8_lossy(&out.stdout)
    );
    serde_json::from_slice(&out.stdout).expect("cli json")
}

fn advance_answer_to_proof(
    port: u16,
    key: &str,
    batch: &str,
    item_ref: &str,
    sse: &mut BufReader<TcpStream>,
) {
    for (from, to) in [
        ("recording", "recorded"),
        ("recorded", "sending"),
        ("sending", "sent"),
    ] {
        let (st, _) = post_json(
            port,
            "/api/answers/move",
            key,
            &json!({ "id": batch, "from": from, "to": to, "detail": to }),
        );
        assert_eq!(st, 200, "move {from}->{to} must succeed");
        assert!(
            read_sse_until(sse, "data: 1").contains("event: refresh"),
            "SSE must emit refresh after move {from}->{to}"
        );
    }
    for (stage, text) in [("ack", "noted"), ("proof", "PR merged")] {
        let (st, _) = post_json(
            port,
            "/api/answers/report",
            key,
            &json!({ "batch": batch, "ref": item_ref, "stage": stage, "text": text }),
        );
        assert_eq!(st, 200, "report {stage} must succeed");
        assert!(
            read_sse_until(sse, "data: 1").contains("event: refresh"),
            "SSE must emit refresh after report {stage}"
        );
    }
}

#[test]
fn questions_roundtrip_and_sse_stream_broadcasts_on_mutations() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    run_cli_args(
        &db,
        &[
            "oq",
            "add",
            "main.1",
            "Approve VPS phase 1",
            "--task",
            "W1526",
        ],
    );

    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &[],
            board_html: None,
        },
    );

    let (unauth, _, _) = raw_http(
        port,
        &format!("GET /api/question-events HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    );
    assert_eq!(unauth, 401);

    let (board_status, board) = get_json(port, "/api/board", &key);
    assert_eq!(board_status, 200);
    assert_eq!(board["questionsEnabled"], Value::Bool(true));
    assert!(board.get("questionsUntil").is_none());

    let (q_status, initial) = get_json(port, "/api/questions", &key);
    assert_eq!(q_status, 200);
    assert!(initial.get("questionsUntil").is_none());
    assert!(initial["checked"].as_i64().unwrap_or(0) > 0);
    assert_eq!(initial["approvals"], json!([]));
    assert_eq!(initial["history"], json!([]));
    let open = initial["questions"].as_array().expect("questions");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["ref"], "main.1");
    let revision = open[0]["revision"].as_str().expect("revision").to_owned();

    let (mut sse, headers) = open_sse_stream(port, &key);
    assert!(headers.starts_with("http/1.1 200"));
    assert!(headers.contains("content-type: text/event-stream"));
    assert!(!headers.contains("connection: close"));
    assert!(read_sse_until(&mut sse, ": ready").contains(": ready"));

    let batch = "11111111-2222-3333-4444-555555555555";
    let target = "ebc9cd5f-0a78-466a-9c07-6e7caf200936";
    let (send_status, sent) = post_json(
        port,
        "/api/questions",
        &key,
        &json!({
            "op": "send",
            "id": batch,
            "target": target,
            "answers": [{ "ref": "main.1", "revision": revision, "key": "A", "note": "Ship it" }]
        }),
    );
    assert_eq!(send_status, 200);
    assert_eq!(sent["questions"], json!([]));
    assert_eq!(sent["history"].as_array().expect("history").len(), 1);
    assert_eq!(
        sent["history"][0]["notices"]
            .as_array()
            .expect("notices")
            .len(),
        1
    );
    assert!(read_sse_until(&mut sse, "data: 1").contains("event: refresh"));

    advance_answer_to_proof(port, &key, batch, "main.1", &mut sse);

    let (verify_status, verified) = post_json(
        port,
        "/api/questions",
        &key,
        &json!({ "op": "verify", "id": batch, "ref": "main.1" }),
    );
    assert_eq!(verify_status, 200);
    assert_eq!(verified["history"][0]["stage"], "verified");
    assert!(read_sse_until(&mut sse, "data: 1").contains("event: refresh"));
    assert_eq!(
        post_json(port, "/api/questions", &key, &json!({ "op": "refresh" })).0,
        200
    );
    assert_eq!(
        post_json(port, "/api/questions", &key, &json!({ "op": "bogus" })).0,
        400
    );
}

#[test]
fn cli_backup_and_unified_run_work_end_to_end() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let backup_dest = dir.path().join("backups").join("coord.bak.sqlite");

    run_cli_args(&db, &["tick", "1700000000"]);
    let backup = run_cli_args(&db, &["backup", backup_dest.to_str().expect("backup dest")]);
    assert_eq!(backup["ok"], Value::Bool(true));
    assert_eq!(backup["integrity"], "ok");
    assert!(backup_dest.exists());

    let key_file = dir.path().join("run.owner-key");
    let mut child = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([
            db.to_str().expect("db"),
            "run",
            "--port",
            "0",
            "--bind",
            "127.0.0.1",
            "--owner-key-file",
            key_file.to_str().expect("key"),
        ])
        .env_remove("COORD_REPO")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn coord run");
    let stdout = child.stdout.take().expect("stdout");
    let mut line = String::new();
    BufReader::new(stdout)
        .read_line(&mut line)
        .expect("read banner");
    let banner: Value = serde_json::from_str(line.trim()).expect("banner json");
    let port = u16::try_from(banner["port"].as_u64().expect("port")).expect("u16");

    let (status, _, body) = raw_http(
        port,
        &format!("GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    );
    assert_eq!(status, 200);
    let health: Value = serde_json::from_str(&body).expect("health json");
    assert_eq!(health["status"], "ok");

    let _ = child.kill();
    let _ = child.wait();
}

fn seed_workboard_and_monitor(dir: &Path, now_secs: i64) -> i64 {
    let db = dir.join("coord.sqlite");
    let now_ms = now_secs * 1_000;
    run_cli(
        &db,
        "admin",
        &json!({
            "kind": "sync_workboard",
            "project": "royalsilkholidays/rsh-erp",
            "attempt_at": now_ms - 5_000,
            "completed_at": now_ms,
            "tasks": [{
                "id": "W1526",
                "title": "Bug: Package transfers can set the smallest vehicle",
                "lane": "booking",
                "who": "WDBL1",
                "next": "Verify PR #2837",
                "waits": "",
                "state": "building",
                "eta": "2026-12-18T10:00:00Z",
                "created": "2026-12-16T03:00:00Z",
                "touched": "2026-12-17T03:50:00Z"
            }],
            "prs": [{
                "n": 2837,
                "task": "W1526",
                "title": "fix(booking): pick smallest valid transfer vehicle",
                "state": "open",
                "draft": false,
                "merge_state": "CLEAN",
                "checks": "success",
                "branch": "fix/W1526-smallest-vehicle",
                "base": "main",
                "pushed": "2026-12-17T03:45:00Z"
            }]
        }),
    );
    let monitor_path = dir.join("coord.sqlite.monitor.json");
    fs::write(
        &monitor_path,
        json!({
            "at": now_secs - 10,
            "observers": {
                "configured": 2,
                "failed": ["pat-dev2-ts"],
                "workers": [{
                    "host": "pat-dev-ts",
                    "at": now_secs - 10,
                    "status": "ok",
                    "agents": [{
                        "id": "11111111-2222-3333-4444-555555555555",
                        "label": "W1526",
                        "status": "running",
                        "provider": "codex"
                    }]
                }]
            },
            "ci": {
                "at": now_secs - 10,
                "hosts": {
                    "pat-dev-ts": {
                        "at": now_secs - 10,
                        "state": "defer-heavy",
                        "flags": ["High total test memory"]
                    }
                },
                "history": []
            }
        })
        .to_string(),
    )
    .expect("write monitor.json");
    now_ms
}

#[test]
fn get_board_enriches_workboard_briefing_workers_and_monitor() {
    let dir = tempdir().expect("tempdir");
    let now_secs = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    )
    .expect("i64 secs");
    let now_ms = seed_workboard_and_monitor(dir.path(), now_secs);

    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &["COORD_REPO", "COORD_TRACKER_REPO", "COORD_WORKSPACE"],
            board_html: None,
        },
    );

    let (status, board) = get_json(port, "/api/board", &key);
    assert_eq!(status, 200);
    assert_eq!(board["questionsEnabled"], Value::Bool(true));
    assert!(board.get("questionsUntil").is_none());

    assert_eq!(
        board["monitor"],
        json!({ "coordinator": null, "missing": false, "watching": [] })
    );
    assert_eq!(board["relays"], json!([]));
    assert_eq!(board["links"], json!([]));
    assert_eq!(board["related"], json!({}));

    let briefing = &board["briefing"];
    assert_eq!(briefing["unavailable"], Value::Bool(false));
    assert_eq!(briefing["hours"], json!([6, 12, 21]));
    assert_eq!(briefing["freshness"]["status"], "ok");
    assert_eq!(briefing["freshness"]["stale"], Value::Bool(false));
    assert_eq!(briefing["freshness"]["synced_at"], now_ms);
    assert!(briefing["history"].is_array());
    assert_eq!(briefing["latest"]["modified"], now_ms);
    assert_eq!(briefing["latest"]["missing"], json!([]));
    assert_eq!(briefing["latest"]["dropped"], json!([]));
    assert_eq!(briefing["latest"]["changed"], json!([]));

    let tasks = briefing["tasks"].as_array().expect("briefing.tasks");
    assert_eq!(tasks.len(), 1);
    assert_eq!(tasks[0]["id"], "W1526");
    assert_eq!(tasks[0]["display"]["kind"], "Bug");
    assert_eq!(
        tasks[0]["display"]["title"],
        "Package transfers can set the smallest vehicle"
    );
    assert_eq!(tasks[0]["issues"], json!([]));
    let prs = tasks[0]["prs"].as_array().expect("task prs");
    assert_eq!(prs.len(), 1);
    assert_eq!(prs[0]["n"], 2837);
    assert_eq!(prs[0]["rawState"], "open");
    assert_eq!(prs[0]["state"], "checks passed");

    let ops = &board["operations"];
    let workers = ops["workers"].as_array().expect("operations.workers");
    assert_eq!(workers.len(), 1);
    assert_eq!(workers[0]["host"], "pat-dev-ts");
    assert_eq!(workers[0]["status"], "ok");
    assert_eq!(workers[0]["agents"][0]["label"], "W1526");
    assert!(ops["handoff"].is_object());
    assert!(ops["intake"].is_object());
    assert_eq!(ops["stalled"], json!([]));

    let alerts = ops["alerts"].as_array().expect("operations.alerts");
    assert!(
        alerts
            .iter()
            .any(|a| a["kind"] == "host unavailable" && a["id"] == "pat-dev2-ts")
    );
    assert!(
        alerts
            .iter()
            .any(|a| a["kind"] == "CI pressure" && a["id"] == "ci/pat-dev-ts")
    );
}

#[test]
fn explicit_missing_board_html_fails_startup_cleanly() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let key = dir.path().join("coord.owner-key");
    let missing = dir.path().join("missing-board.html");

    for subcmd in ["serve", "run"] {
        let out = Command::new(env!("CARGO_BIN_EXE_coord"))
            .args([
                db.to_str().expect("db"),
                subcmd,
                "--port",
                "0",
                "--owner-key-file",
                key.to_str().expect("key"),
                "--board-html",
                missing.to_str().expect("missing"),
            ])
            .env_remove("COORD_REPO")
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .expect("run coord with missing board-html");
        assert!(
            !out.status.success(),
            "coord {subcmd} must fail startup when --board-html is missing"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("failed to load --board-html"),
            "expected clear --board-html error on stderr for `{subcmd}`, got:\n{stderr}"
        );
    }
}

#[cfg(unix)]
#[test]
fn open_sse_client_disconnects_and_server_shuts_down_promptly_on_sigterm() {
    let dir = tempdir().expect("tempdir");
    let (port, key, mut guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &[],
            board_html: None,
        },
    );

    let (mut sse, headers) = open_sse_stream(port, &key);
    assert!(headers.starts_with("http/1.1 200"));
    assert!(read_sse_until(&mut sse, ": ready").contains(": ready"));

    let start = Instant::now();
    let pid = guard.0.id().to_string();
    let kill_status = Command::new("kill")
        .args(["-TERM", &pid])
        .status()
        .expect("send SIGTERM");
    assert!(kill_status.success(), "kill -TERM must succeed");

    let mut tail = Vec::new();
    sse.read_to_end(&mut tail)
        .expect("SSE stream must close cleanly on shutdown");
    let exit_status = guard.0.wait().expect("wait for server exit");
    let elapsed = start.elapsed();

    assert!(
        exit_status.success(),
        "server should exit cleanly on SIGTERM, got {exit_status}"
    );
    assert!(
        elapsed < Duration::from_secs(2),
        "server took {elapsed:?} to shut down with open SSE client (limit 2s)"
    );
}

/// Send one request and return `(status, lowercased head, decoded body bytes)`, undoing
/// chunked transfer encoding (compressed bodies stream without a content length).
fn raw_http_bytes(port: u16, raw_request: &str) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect");
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    stream.write_all(raw_request.as_bytes()).expect("write");
    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).expect("read response");
    let split = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("valid HTTP response");
    let head = String::from_utf8_lossy(&raw[..split]).to_ascii_lowercase();
    let mut body = raw[split + 4..].to_vec();
    if head.contains("transfer-encoding: chunked") {
        let mut decoded = Vec::new();
        let mut rest = &body[..];
        loop {
            let line_end = rest
                .windows(2)
                .position(|w| w == b"\r\n")
                .expect("chunk size line");
            let size_text = String::from_utf8_lossy(&rest[..line_end]).to_string();
            let size = usize::from_str_radix(size_text.trim(), 16).expect("hex chunk size");
            rest = &rest[line_end + 2..];
            if size == 0 {
                break;
            }
            decoded.extend_from_slice(&rest[..size]);
            rest = &rest[size + 2..];
        }
        body = decoded;
    }
    let status = head
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .expect("status code");
    (status, head, body)
}

fn gunzip(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    flate2::read::GzDecoder::new(bytes)
        .read_to_end(&mut out)
        .expect("valid gzip body");
    out
}

/// A server with a seeded board (over the compression threshold) and a large board page.
fn spawn_board_server(dir: &Path) -> (u16, String, ServerGuard) {
    let now_secs = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    )
    .expect("i64 secs");
    seed_workboard_and_monitor(dir, now_secs);
    let db = dir.join("coord.sqlite");
    for n in 0..40 {
        run_cli_args(
            &db,
            &[
                "work",
                "new",
                &format!("W{}", 2000 + n),
                "Bulk task for board size",
                "--state",
                "doing",
            ],
        );
    }
    let html = dir.join("board.html");
    fs::write(
        &html,
        format!(
            "<html><head><meta content=\"default-src 'none'; img-src data:;\"></head><body>{}{}</body></html>",
            "<div class=\"card\">Owner board widget markup</div>".repeat(2_000),
            "<script id=\"snapshot\" type=\"application/json\">\"COORD_BOARD_DATA\"</script>"
        ),
    )
    .expect("write board html");
    spawn_server(
        dir,
        &SpawnOptions {
            envs: &[],
            unset_envs: &["COORD_REPO", "COORD_TRACKER_REPO", "COORD_WORKSPACE"],
            board_html: Some(&html),
        },
    )
}

#[test]
fn board_page_is_compressed_and_revalidated_by_etag() {
    let dir = tempdir().expect("tempdir");
    let (port, _key, _guard) = spawn_board_server(dir.path());
    let host = format!("Host: 127.0.0.1:{port}\r\n");
    // Board page: gzip on request, identical once decoded, revalidated by ETag.
    let (status, plain_head, plain_page) =
        raw_http_bytes(port, &format!("GET / HTTP/1.1\r\n{host}\r\n"));
    assert_eq!(status, 200);
    assert!(!plain_head.contains("content-encoding"), "{plain_head}");
    let (status, gz_head, gz_page) = raw_http_bytes(
        port,
        &format!("GET / HTTP/1.1\r\n{host}Accept-Encoding: gzip\r\n\r\n"),
    );
    assert_eq!(status, 200);
    assert!(gz_head.contains("content-encoding: gzip"), "{gz_head}");
    assert!(gz_head.contains("cache-control: no-cache"), "{gz_head}");
    assert!(
        gz_page.len() * 10 < plain_page.len(),
        "gzip {} vs plain {}",
        gz_page.len(),
        plain_page.len()
    );
    assert_eq!(gunzip(&gz_page), plain_page);
    let etag = gz_head
        .lines()
        .find_map(|l| l.strip_prefix("etag: "))
        .expect("etag")
        .trim()
        // The helper lowercases the head; the weak-tag prefix is case-sensitive.
        .replacen("w/", "W/", 1);
    let (status, not_modified_head, not_modified) = raw_http_bytes(
        port,
        &format!("GET / HTTP/1.1\r\n{host}If-None-Match: {etag}\r\n\r\n"),
    );
    assert_eq!(status, 304, "{not_modified_head}");
    assert_eq!(not_modified.len(), 0);
}

#[test]
fn board_snapshot_is_compressed_and_fresh_while_sse_streams_plain() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let (port, key, _guard) = spawn_board_server(dir.path());
    let host = format!("Host: 127.0.0.1:{port}\r\n");
    let auth = format!("Authorization: Bearer {key}\r\n");

    // Board snapshot: gzip and brotli shrink it; gzip decodes to the same JSON.
    let (status, _, plain_board) = raw_http_bytes(
        port,
        &format!("GET /api/board HTTP/1.1\r\n{host}{auth}\r\n"),
    );
    assert_eq!(status, 200);
    let (status, board_head, gz_board) = raw_http_bytes(
        port,
        &format!("GET /api/board HTTP/1.1\r\n{host}{auth}Accept-Encoding: gzip\r\n\r\n"),
    );
    assert_eq!(status, 200);
    assert!(
        board_head.contains("content-encoding: gzip"),
        "{board_head}"
    );
    assert!(
        board_head.contains("cache-control: no-store"),
        "{board_head}"
    );
    assert!(
        gz_board.len() * 4 < plain_board.len(),
        "gzip {} vs plain {}",
        gz_board.len(),
        plain_board.len()
    );
    let plain_json: Value = serde_json::from_slice(&plain_board).expect("board json");
    let gz_json: Value = serde_json::from_slice(&gunzip(&gz_board)).expect("gzip board json");
    assert_eq!(
        gz_json["briefing"]["tasks"],
        plain_json["briefing"]["tasks"]
    );
    let (_, br_head, _) = raw_http_bytes(
        port,
        &format!("GET /api/board HTTP/1.1\r\n{host}{auth}Accept-Encoding: br\r\n\r\n"),
    );
    assert!(br_head.contains("content-encoding: br"), "{br_head}");

    // A CLI write lands in the very next snapshot despite the cache.
    run_cli_args(
        &db,
        &[
            "work",
            "new",
            "W9001",
            "Fresh after cache",
            "--state",
            "doing",
        ],
    );
    let (_, fresh) = get_json(port, "/api/board", &key);
    assert!(
        fresh["briefing"]["tasks"]
            .as_array()
            .expect("tasks")
            .iter()
            .any(|t| t["id"] == "W9001"),
        "cached board missed a CLI write"
    );

    // SSE ignores Accept-Encoding and flushes each event as it happens.
    let (mut sse, sse_head) = open_sse_stream_with(port, &key, "Accept-Encoding: gzip, br\r\n");
    assert!(
        sse_head.contains("content-type: text/event-stream"),
        "{sse_head}"
    );
    assert!(!sse_head.contains("content-encoding"), "{sse_head}");
    assert!(read_sse_until(&mut sse, ": ready").contains(": ready"));
    let (status, _) = post_json(
        port,
        "/api/answers/enqueue",
        &key,
        &json!({
            "id": "11111111-2222-3333-4444-555555555555",
            "target": "ebc9cd5f-0a78-466a-9c07-6e7caf200936",
            "answers": [{
                "ref": "main.1",
                "revision": "r1",
                "question": { "kind": "q", "title": "Approve release" },
                "choice": "A",
                "note": "Proceed"
            }]
        }),
    );
    assert_eq!(status, 200);
    assert!(read_sse_until(&mut sse, "data: 1").contains("event: refresh"));
}

fn seed_briefings_via_cli(dir: &Path, db: &Path) {
    let edition_file = dir.join("edition.json");
    fs::write(
        &edition_file,
        json!({
            "project": "rsh-erp",
            "date": "2026-04-17",
            "slot": "06:00",
            "headline": {
                "takeaway": "0.26.3 shipped cleanly; Supplier CSV (#3015) queued for 0.26.4.",
                "kpis": {
                    "live_prod": { "value": "0.26.3", "note": "healthy" },
                    "merged_since_last": { "value": "+1", "note": "queued" }
                }
            },
            "moved": {
                "shipped_to_prod": [{ "version": "0.26.3", "commit": "8e4c2a1", "prs": [3004] }],
                "merged_ready": [{ "pr": 3015, "task_id": "RSH-424", "title": "Supplier CSV export" }]
            }
        })
        .to_string(),
    )
    .expect("write edition json");

    let file_str = edition_file.to_str().expect("file");
    let pub_json = run_cli_args(db, &["briefing", "publish", "--file", file_str]);
    assert_eq!(
        pub_json["edition_id"], "2026-04-17-0600",
        "publish morning briefing: {pub_json}"
    );

    let pub_midday = run_cli_args(
        db,
        &["briefing", "publish", "--slot", "12:00", "--file", file_str],
    );
    assert_eq!(
        pub_midday["edition_id"], "2026-04-17-1200",
        "publish midday briefing with --slot override: {pub_midday}"
    );

    let miss_json = run_cli_args(
        db,
        &[
            "briefing",
            "miss",
            "--date",
            "2026-04-14",
            "--slot",
            "06:00",
            "--reason",
            "Host reboot overlapped 06:00 slot.",
        ],
    );
    assert_eq!(
        miss_json["status"], "missed",
        "record missed briefing slot: {miss_json}"
    );

    let list_json = run_cli_args(db, &["briefing", "list", "--date", "2026-04-17"]);
    assert_eq!(
        list_json["editions"].as_array().expect("editions").len(),
        2,
        "list published editions for day: {list_json}"
    );
}

#[test]
fn briefings_endpoints_require_owner_auth() {
    let dir = tempdir().expect("tempdir");
    let (port, _key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &["COORD_REPO", "COORD_TRACKER_REPO"],
            board_html: None,
        },
    );

    for path in [
        "/api/briefings",
        "/api/briefings/calendar?month=2026-04",
        "/api/briefings/search?q=0.26",
    ] {
        let req = format!("GET {path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n");
        let (status, _, _) = raw_http(port, &req);
        assert_eq!(status, 401, "expected 401 on {path}");
    }
    let unauth_post = format!(
        "POST /api/briefings/read HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
    );
    let (status, _, _) = raw_http(port, &unauth_post);
    assert_eq!(status, 401);
}

#[test]
fn briefings_cli_and_authenticated_http_endpoints_work_end_to_end() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &["COORD_REPO", "COORD_TRACKER_REPO"],
            board_html: None,
        },
    );
    seed_briefings_via_cli(dir.path(), &db);

    let (status, day) = get_json(port, "/api/briefings?date=2026-04-17", &key);
    assert_eq!(status, 200);
    assert_eq!(day["schema_version"], "coord.owner_summary.v1");
    assert_eq!(day["date"], "2026-04-17");
    assert_eq!(day["prev_date"], "2026-04-14");
    assert_eq!(day["slots"]["06:00"]["status"], "published");
    assert_eq!(day["slots"]["06:00"]["read"], false);
    assert_eq!(day["slots"]["12:00"]["status"], "published");
    assert_eq!(day["editions"].as_array().expect("editions").len(), 2);

    let (status, cal) = get_json(port, "/api/briefings/calendar?month=2026-04", &key);
    assert_eq!(status, 200);
    assert_eq!(cal["days"]["2026-04-14"]["06:00"]["status"], "missed");
    assert_eq!(cal["days"]["2026-04-17"]["06:00"]["shipped"], true);

    let (status, search) = get_json(port, "/api/briefings/search?q=3015&limit=5", &key);
    assert_eq!(status, 200);
    assert_eq!(search["total"], 2);
    assert_eq!(search["matches"][0]["edition_id"], "2026-04-17-1200");
    assert_eq!(search["matches"][1]["edition_id"], "2026-04-17-0600");

    let (status, read_res) = post_json(
        port,
        "/api/briefings/read",
        &key,
        &json!({ "edition_id": "2026-04-17-0600", "read": true }),
    );
    assert_eq!(status, 200);
    assert_eq!(read_res["read"], true);
    let (_, day_after) = get_json(port, "/api/briefings?date=2026-04-17", &key);
    assert_eq!(day_after["slots"]["06:00"]["read"], true);
    assert_eq!(day_after["editions"][0]["read"], true);

    let (status, not_found) = post_json(
        port,
        "/api/briefings/read",
        &key,
        &json!({ "edition_id": "2099-01-01-0600", "read": true }),
    );
    assert_eq!(status, 404);
    assert_eq!(not_found["error"], "not_found");

    let (status, _) = get_json(port, "/api/briefings?date=not-a-date", &key);
    assert_eq!(status, 400);
    let (status, _) = get_json(port, "/api/briefings/calendar?month=2026-13", &key);
    assert_eq!(status, 400);
    let (status, _) = get_json(port, "/api/briefings/search?limit=abc", &key);
    assert_eq!(status, 400);
}

#[test]
fn questions_manual_reply_validates_note_accepts_manual_and_closes_open_question() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    run_cli_args(
        &db,
        &[
            "oq",
            "add",
            "T1217M.20",
            "Which cache should checkout use?",
            "--task",
            "W1540",
        ],
    );

    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &[],
            board_html: None,
        },
    );

    let (q_status, initial) = get_json(port, "/api/questions", &key);
    assert_eq!(q_status, 200);
    let open = initial["questions"].as_array().expect("questions");
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["ref"], "T1217M.20");
    assert_eq!(open[0]["choices"], json!([]));
    let revision = open[0]["revision"].as_str().expect("revision").to_owned();

    let target = "ebc9cd5f-0a78-466a-9c07-6e7caf200936";
    let (blank_status, blank_body) = post_json(
        port,
        "/api/questions",
        &key,
        &json!({
            "op": "send",
            "id": "22222222-2222-4333-8444-555555555555",
            "target": target,
            "answers": [{ "ref": "T1217M.20", "revision": revision, "key": "manual", "note": "   " }]
        }),
    );
    assert_eq!(
        blank_status, 400,
        "blank manual note must fail: {blank_body}"
    );
    assert_eq!(blank_body["error"], "invalid answer");

    let (custom_blank_status, _) = post_json(
        port,
        "/api/questions",
        &key,
        &json!({
            "op": "send",
            "id": "33333333-2222-4333-8444-555555555555",
            "target": target,
            "answers": [{ "ref": "T1217M.20", "revision": revision, "key": "custom", "note": "" }]
        }),
    );
    assert_eq!(custom_blank_status, 400);

    let batch = "44444444-2222-4333-8444-555555555555";
    let (send_status, sent) = post_json(
        port,
        "/api/questions",
        &key,
        &json!({
            "op": "send",
            "id": batch,
            "target": target,
            "answers": [{
                "ref": "T1217M.20",
                "revision": revision,
                "key": "manual",
                "note": "Hold until Monday"
            }]
        }),
    );
    assert_eq!(send_status, 200, "manual reply must succeed: {sent}");
    assert_eq!(sent["questions"], json!([]));
    assert_eq!(sent["history"].as_array().expect("history").len(), 1);
    assert_eq!(sent["history"][0]["choice"], "manual");
    assert_eq!(sent["history"][0]["note"], "Hold until Monday");
    assert_eq!(
        sent["history"][0]["question"]["title"],
        "Which cache should checkout use?"
    );
}

#[test]
fn get_questions_returns_explainer_object_and_omits_when_empty() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let explainer = json!({
        "schema": "coord.question_explainer.v1",
        "summary": "Hotfix #3025 is isolated and reversible.",
        "blocks": [
            {
                "type": "SummaryCallout",
                "tone": "warn",
                "title": "Staging hold",
                "text": "25 PRs await smoke tests."
            },
            {
                "type": "OptionMatrix",
                "criteria": [{ "id": "risk", "label": "Blast radius" }],
                "options": [
                    { "choiceKey": "hotfix", "label": "Hotfix #3025", "scores": { "risk": { "text": "Low", "tone": "good" } } },
                    { "choiceKey": "cut-all", "label": "Cut 0.26.4", "scores": { "risk": { "text": "High", "tone": "risk" } } }
                ]
            }
        ]
    });
    let explainer_str = explainer.to_string();
    run_cli_args(
        &db,
        &[
            "oq",
            "add",
            "T1218M.7",
            "Cut 0.26.4 now or hotfix #3025?",
            "--choice",
            "hotfix:Hotfix #3025",
            "--choice",
            "cut-all:Cut 0.26.4",
            "--explainer-json",
            &explainer_str,
        ],
    );
    run_cli_args(
        &db,
        &["oq", "add", "T1218M.8", "Approve plain yes/no question?"],
    );

    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &[],
            board_html: None,
        },
    );

    let (status, doc) = get_json(port, "/api/questions", &key);
    assert_eq!(status, 200);
    let questions = doc["questions"].as_array().expect("questions");
    assert_eq!(questions.len(), 2);
    let with_exp = questions
        .iter()
        .find(|q| q["ref"] == "T1218M.7")
        .expect("T1218M.7");
    let plain = questions
        .iter()
        .find(|q| q["ref"] == "T1218M.8")
        .expect("T1218M.8");
    assert_eq!(with_exp["explainer"], explainer);
    assert!(plain.get("explainer").is_none(), "{plain}");
    let rev_before = with_exp["revision"].as_str().expect("rev").to_owned();

    run_cli_args(&db, &["oq", "update", "T1218M.7", "--clear-explainer"]);
    let (status_after, doc_after) = get_json(port, "/api/questions", &key);
    assert_eq!(status_after, 200);
    let cleared = doc_after["questions"]
        .as_array()
        .expect("questions")
        .iter()
        .find(|q| q["ref"] == "T1218M.7")
        .expect("T1218M.7");
    assert!(cleared.get("explainer").is_none(), "{cleared}");
    assert_ne!(cleared["revision"].as_str().expect("rev"), rev_before);
}

#[test]
fn sse_streams_board_events_alongside_refresh_and_closes_promptly() {
    let dir = tempdir().expect("tempdir");
    let (port, key, mut guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[],
            unset_envs: &[],
            board_html: None,
        },
    );

    let (mut sse, headers) = open_sse_stream(port, &key);
    assert!(headers.starts_with("http/1.1 200"));
    assert!(headers.contains("content-type: text/event-stream"));
    assert!(read_sse_until(&mut sse, ": ready").contains(": ready"));

    let (cap_status, _) = post_json(
        port,
        "/api/capture",
        &key,
        &json!({
            "id": "11111111-2222-3333-4444-555555555555",
            "text": "Trigger board event over SSE"
        }),
    );
    assert_eq!(cap_status, 200);
    assert!(
        read_sse_until(&mut sse, "data: 1").contains("event: board"),
        "board mutation must emit event: board"
    );

    let (bus_status, _) = post_json(
        port,
        "/api/bus/train/enqueue",
        &key,
        &json!({ "pr": 42, "by": "test" }),
    );
    assert_eq!(bus_status, 200);
    assert!(
        read_sse_until(&mut sse, "data: 1").contains("event: board"),
        "bus train invalidator must emit event: board"
    );

    let (ans_status, _) = post_json(
        port,
        "/api/answers/enqueue",
        &key,
        &json!({
            "id": "22222222-2222-3333-4444-555555555555",
            "target": "ebc9cd5f-0a78-466a-9c07-6e7caf200936",
            "answers": [{
                "ref": "main.1",
                "revision": "r1",
                "question": { "kind": "q", "title": "Approve release" },
                "choice": "A",
                "note": "Proceed"
            }]
        }),
    );
    assert_eq!(ans_status, 200);
    assert!(
        read_sse_until(&mut sse, "data: 1").contains("event: refresh"),
        "answer mutation must still emit event: refresh"
    );

    #[cfg(unix)]
    {
        let start = Instant::now();
        let pid = guard.0.id().to_string();
        assert!(
            Command::new("kill")
                .args(["-TERM", &pid])
                .status()
                .expect("send SIGTERM")
                .success()
        );
        let mut tail = Vec::new();
        sse.read_to_end(&mut tail).expect("SSE closes cleanly");
        assert!(guard.0.wait().expect("wait").success());
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "shutdown exceeded 2s"
        );
    }
}

fn seed_ci_journey_via_cli(db: &Path) {
    run_cli_args(
        db,
        &[
            "ci-journey",
            "reading",
            "add",
            "--end",
            "2026-12-15T00:30:00Z",
            "--minutes",
            "3014",
            "--merged",
            "25",
            "--per-merge",
            "121",
            "--cancelled",
            "2.8",
            "--queue",
            "20.9",
            "--status",
            "RED",
            "--project",
            "acme/board",
        ],
    );
    run_cli_args(
        db,
        &[
            "ci-journey",
            "reading",
            "add",
            "--end",
            "2026-12-15T04:00:00Z",
            "--minutes",
            "400",
            "--merged",
            "10",
            "--cancelled",
            "1.5",
            "--queue",
            "7.0",
            "--status",
            "OK",
            "--project",
            "acme/board",
        ],
    );
    run_cli_args(
        db,
        &[
            "ci-journey",
            "note",
            "add",
            "--date",
            "2026-12-15",
            "--title",
            "Split CI cache by crate",
            "--body",
            "Reduced runner minutes per merged PR in #2957.",
            "--category",
            "change",
            "--prs",
            "#2957",
            "--task",
            "WCOH1",
            "--project",
            "acme/board",
        ],
    );
}

#[test]
fn get_board_includes_ci_journey_from_sqlite() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    seed_ci_journey_via_cli(&db);

    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[("COORD_REPO", "acme/board")],
            unset_envs: &["COORD_TRACKER_REPO"],
            board_html: None,
        },
    );

    let (status, board) = get_json(port, "/api/board", &key);
    assert_eq!(status, 200);
    let journey = board
        .get("ciJourney")
        .expect("ciJourney present on /api/board");
    let days = journey["budget"]["days"].as_array().expect("days");
    assert_eq!(days.len(), 1);
    assert_eq!(days[0]["end"], "2026-12-15T00:30:00Z");
    assert_eq!(days[0]["minutes"], 3014);
    assert_eq!(days[0]["merged"], 25);
    assert_eq!(days[0]["perMerge"], 121);
    assert_eq!(days[0]["cancelled"], 2.8);
    assert_eq!(days[0]["queue"], 20.9);
    assert_eq!(days[0]["status"], "RED");

    let other = journey["budget"]["other"].as_array().expect("other");
    assert_eq!(other.len(), 1);
    assert_eq!(other[0]["end"], "2026-12-15T04:00:00Z");
    assert_eq!(other[0]["perMerge"], 40);
    assert_eq!(other[0]["status"], "OK");

    let entries = journey["entries"].as_array().expect("entries");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["date"], "2026-12-15");
    assert_eq!(entries[0]["title"], "Split CI cache by crate");
    assert_eq!(entries[0]["category"], "change");
    assert_eq!(entries[0]["prs"], "2957");
    assert_eq!(entries[0]["taskId"], "WCOH1");
    assert!(
        journey["journal"]
            .as_str()
            .expect("journal")
            .contains("## Split CI cache by crate")
    );
}

fn seed_study_findings_and_visual_via_cli(db: &Path) -> Value {
    let visual = json!({
        "schema": "coord.study_visual.v1",
        "blocks": [
            {
                "type": "MetricStrip",
                "items": [
                    { "label": "p95 PR", "value": "7m 15s", "tone": "good" },
                    { "label": "Savings", "value": "-61%", "tone": "good" }
                ]
            },
            { "type": "FindingCards", "title": "Audit Findings" }
        ]
    });
    for args in [
        [
            "study",
            "finding",
            "add",
            "AUD-001",
            "--code",
            "C1",
            "--severity",
            "critical",
            "--title",
            "Cold EF migrations on 6 shards",
            "--evidence",
            "Adds 4m10s per shard",
            "--fix",
            "Use template DB",
        ],
        [
            "study",
            "finding",
            "add",
            "AUD-001",
            "--code",
            "C2",
            "--severity",
            "high",
            "--title",
            "Uncached NuGet restore",
            "--evidence",
            "420 MB per shard",
            "--fix",
            "Enable lockfile cache",
        ],
    ] {
        let status = Command::new(env!("CARGO_BIN_EXE_coord"))
            .arg(db.to_str().expect("db"))
            .args(args)
            .env("COORD_REPO", "acme/board")
            .status()
            .expect("run study finding add");
        assert!(status.success(), "study finding add must succeed");
    }
    let visual_str = visual.to_string();
    let status = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([
            db.to_str().expect("db"),
            "study",
            "update",
            "AUD-001",
            "--status",
            "ready_for_review",
            "--summary",
            "Cuts p95 PR latency from 18m 40s to 7m 15s.",
            "--recommendation",
            "Approve C1 and C2 for execution.",
            "--visual-json",
            &visual_str,
        ])
        .env("COORD_REPO", "acme/board")
        .status()
        .expect("run study update");
    assert!(status.success(), "study update must succeed");
    visual
}

fn verify_study_document_endpoint(port: u16, key: &str, expected_digest: &str) {
    let doc_req = format!(
        "GET /api/studies/AUD-001/document?theme=studio HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAuthorization: Bearer {key}\r\n\r\n"
    );
    let (doc_status, doc_head, doc_body) = raw_http(port, &doc_req);
    assert_eq!(doc_status, 200, "studio document status");
    assert!(
        doc_head.contains("content-type: text/html; charset=utf-8"),
        "{doc_head}"
    );
    assert!(
        doc_head.contains("content-security-policy: default-src 'none'; style-src 'unsafe-inline'; img-src data:; frame-ancestors 'self'"),
        "{doc_head}"
    );
    let expected_etag = format!("etag: w/\"{expected_digest}\"");
    assert!(
        doc_head.contains(&expected_etag),
        "expected {expected_etag} in:\n{doc_head}"
    );
    assert!(
        doc_body.contains("data-theme=\"studio\""),
        "studio theme attr"
    );
    assert!(!doc_body.contains("<script>"), "zero script tags in HTML");
    assert!(
        doc_body.contains("&lt;script&gt;alert(1)&lt;/script&gt;"),
        "HTML must escape script payloads"
    );

    let not_modified_req = format!(
        "GET /api/studies/AUD-001/document?theme=studio HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAuthorization: Bearer {key}\r\nIf-None-Match: W/\"{expected_digest}\"\r\n\r\n"
    );
    assert_eq!(
        raw_http(port, &not_modified_req).0,
        304,
        "matching ETag returns 304"
    );

    let dark_req = format!(
        "GET /api/studies/AUD-001/document?theme=midnight HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\nAuthorization: Bearer {key}\r\n\r\n"
    );
    let (dark_status, _, dark_body) = raw_http(port, &dark_req);
    assert_eq!(dark_status, 200, "midnight document status");
    assert!(
        dark_body.contains("data-theme=\"midnight\""),
        "midnight theme attr"
    );
}

fn verify_study_owner_actions(db: &Path, port: u16, key: &str) {
    let (dec_status, dec_val) = post_json(
        port,
        "/api/studies/AUD-001/decision",
        key,
        &json!({ "decision": "accept", "note": "Looks great" }),
    );
    assert_eq!(dec_status, 200, "{dec_val}");
    assert_eq!(dec_val["ok"], true, "decision ok flag");
    assert_eq!(dec_val["study"]["status"], "accepted", "accepted status");
    assert!(dec_val["study"]["reviewed_at"].is_i64(), "reviewed_at set");

    let (task_status, task_val) = post_json(
        port,
        "/api/studies/AUD-001/findings/C1",
        key,
        &json!({ "action": "accept_create_task", "note": "Staff on pat-dev2" }),
    );
    assert_eq!(task_status, 200, "{task_val}");
    let created_task_id = task_val["created_task_id"]
        .as_str()
        .expect("created_task_id");
    assert!(created_task_id.starts_with('W'), "{created_task_id}");
    assert_eq!(
        task_val["study"]["findings"][0]["status"], "tasked",
        "finding marked tasked"
    );

    let work_show = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([db.to_str().expect("db"), "work", "show", created_task_id])
        .env("COORD_REPO", "acme/board")
        .output()
        .expect("work show");
    assert!(work_show.status.success(), "work show must succeed");
    let work_val: Value = serde_json::from_slice(&work_show.stdout).expect("work json");
    assert_eq!(work_val["id"], created_task_id, "created task persisted");

    let (q_status, q_val) = post_json(
        port,
        "/api/studies/AUD-001/findings/C2",
        key,
        &json!({ "action": "ask_question", "note": "Cap NuGet cache at 2 GB?" }),
    );
    assert_eq!(q_status, 200, "{q_val}");
    let created_q_ref = q_val["created_question_ref"]
        .as_str()
        .expect("created_question_ref");
    assert_eq!(created_q_ref, "AUD-001-C2", "created question ref");

    let oq_show = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([db.to_str().expect("db"), "oq", "show", created_q_ref])
        .output()
        .expect("oq show");
    assert!(oq_show.status.success(), "oq show must succeed");
    let oq_val: Value = serde_json::from_slice(&oq_show.stdout).expect("oq json");
    assert_eq!(oq_val["ref"], created_q_ref, "created question persisted");

    for (action, expected_status) in [
        ("wontfix", "wontfix"),
        ("reopen", "open"),
        ("fixed", "fixed"),
    ] {
        let (st, val) = post_json(
            port,
            "/api/studies/AUD-001/findings/C2",
            key,
            &json!({ "action": action }),
        );
        assert_eq!(st, 200, "{val}");
        assert_eq!(
            val["study"]["findings"][1]["status"], expected_status,
            "finding status after {action}"
        );
    }
}

#[test]
fn studies_owner_api_lifecycle_actions_and_csp_standalone_document() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[("COORD_REPO", "acme/board")],
            unset_envs: &["COORD_TRACKER_REPO"],
            board_html: None,
        },
    );

    let unauth_req =
        format!("GET /api/studies HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n");
    assert_eq!(raw_http(port, &unauth_req).0, 401);

    let (create_status, created) = post_json(
        port,
        "/api/studies",
        &key,
        &json!({
            "kind": "audit",
            "domain": "ci",
            "title": "Backend CI Latency <script>alert(1)</script>",
            "owner_request": "Audit runner minutes & PR queue time"
        }),
    );
    assert_eq!(create_status, 200, "{created}");
    assert_eq!(created["ok"], true);
    assert_eq!(created["study"]["id"], "AUD-001");
    assert_eq!(created["study"]["status"], "queued");

    let visual = seed_study_findings_and_visual_via_cli(&db);

    let (list_status, list_val) = get_json(port, "/api/studies?kind=audit&domain=ci", &key);
    assert_eq!(list_status, 200, "{list_val}");
    assert_eq!(list_val["items"].as_array().unwrap().len(), 1);
    assert_eq!(list_val["counts"]["ready_for_review"], 1);
    assert_eq!(list_val["counts"]["open_critical_high"], 2);
    assert_eq!(list_val["items"][0]["visual_block_count"], 2);

    let (show_status, detail) = get_json(port, "/api/studies/AUD-001", &key);
    assert_eq!(show_status, 200, "{detail}");
    assert_eq!(detail["visual"], visual);
    assert_eq!(detail["findings"][0]["code"], "C1");
    let expected_digest = detail["html_digest"]
        .as_str()
        .expect("html_digest")
        .to_owned();

    verify_study_document_endpoint(port, &key, &expected_digest);
    verify_study_owner_actions(&db, port, &key);
}

fn seed_active_coordinator(db: &Path, session: &str) {
    let db_str = db.to_str().expect("db path");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    rt.block_on(async {
        let nom = coord_intake::administer(
            db_str,
            &json!({
                "kind": "nominate",
                "session": session,
                "expected": 0,
                "rotate_after": 28800,
                "expires_after": 86400
            })
            .to_string(),
        )
        .await;
        assert!(nom.succeeded(), "nominate failed: {}", nom.json());
        let binding = coord_intake::Coordinator::bind(session.to_owned(), 1);
        let resumed = binding.resume(db_str, None, 0).await;
        assert!(resumed.succeeded(), "resume failed: {}", resumed.json());
        let resumed_val: Value = serde_json::from_str(resumed.json()).expect("resume json");
        let checkpoint = resumed_val["checkpoint"].as_str().expect("checkpoint");
        let activated = binding.ready(db_str, checkpoint).await;
        assert!(activated.succeeded(), "ready failed: {}", activated.json());
    });
}

fn verify_rotate_set_auto(port: u16, key: &str, policy: &str) {
    assert_eq!(
        post_json(
            port,
            "/api/rotate",
            key,
            &json!({ "action": "set_auto", "generation": 99, "automatic": false })
        )
        .0,
        409
    );
    assert_eq!(
        post_json(
            port,
            "/api/rotate",
            key,
            &json!({
                "action": "set_auto",
                "generation": 1,
                "policy": "ring:v1:00000000",
                "automatic": false
            })
        )
        .0,
        409
    );
    assert_eq!(
        post_json(
            port,
            "/api/rotate",
            key,
            &json!({
                "action": "set_auto",
                "generation": 1,
                "automatic": true,
                "hygieneIntervalSecs": 60
            })
        )
        .0,
        400
    );

    let (st, auto_val) = post_json(
        port,
        "/api/rotate",
        key,
        &json!({
            "action": "set_auto",
            "generation": 1,
            "policy": policy,
            "automatic": false,
            "hygieneIntervalSecs": 14400
        }),
    );
    assert_eq!(st, 200, "{auto_val}");
    assert_eq!(auto_val["ok"], true);
    assert_eq!(auto_val["continuity"]["automatic"], false);
    assert_eq!(auto_val["continuity"]["minutes"], 240);
    assert_eq!(auto_val["continuity"]["hygieneIntervalSecs"], 14400);
}

fn verify_rotate_clear_cooldown(db: &Path, port: u16, key: &str) {
    let far_future = (SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("clock")
        .as_secs()
        + 3600)
        .to_string();
    let cd_out = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([
            db.to_str().expect("db"),
            "handoff",
            "profile",
            "cooldown",
            "claude-m",
            "--until",
            &far_future,
            "--error",
            "429 usage limit reached",
        ])
        .env("COORD_REPO", "acme/board")
        .output()
        .expect("cooldown cli");
    assert!(
        cd_out.status.success(),
        "{}",
        String::from_utf8_lossy(&cd_out.stderr)
    );

    let (_, board_cd) = get_json(port, "/api/board", key);
    let profiles = board_cd["operations"]["continuity"]["profiles"]
        .as_array()
        .expect("profiles");
    let claude_m = profiles.iter().find(|p| p["id"] == "claude-m").unwrap();
    assert_eq!(claude_m["status"], "cooldown");

    assert_eq!(
        post_json(
            port,
            "/api/rotate",
            key,
            &json!({ "action": "clear_cooldown", "profile": "no-such-profile" })
        )
        .0,
        400
    );

    let (clear_st, clear_val) = post_json(
        port,
        "/api/rotate",
        key,
        &json!({ "action": "clear_cooldown", "profile": "claude-m" }),
    );
    assert_eq!(clear_st, 200, "{clear_val}");
    assert_eq!(clear_val["ok"], true);
    let cleared_profiles = clear_val["continuity"]["profiles"].as_array().unwrap();
    let cleared_m = cleared_profiles
        .iter()
        .find(|p| p["id"] == "claude-m")
        .unwrap();
    assert_ne!(cleared_m["status"], "cooldown");
}

#[test]
fn board_continuity_and_unified_rotate_endpoint_support_all_actions_and_errors() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    seed_active_coordinator(&db, "paseo/srv_vps/81a6317a");

    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[("COORD_REPO", "acme/board")],
            unset_envs: &["COORD_TRACKER_REPO"],
            board_html: None,
        },
    );

    let (board_st, board) = get_json(port, "/api/board", &key);
    assert_eq!(board_st, 200);
    let continuity = &board["operations"]["continuity"];
    assert_eq!(continuity["phase"], "active");
    assert_eq!(continuity["generation"], 1);
    assert_eq!(continuity["automatic"], false);
    let policy = continuity["policy"].as_str().expect("policy").to_owned();
    assert!(policy.starts_with("ring:v1:"), "{policy}");
    assert_eq!(continuity["profiles"].as_array().unwrap().len(), 3);

    verify_rotate_set_auto(port, &key, &policy);
    verify_rotate_clear_cooldown(&db, port, &key);

    let (_, board_after) = get_json(port, "/api/board", &key);
    let updated_policy = board_after["operations"]["continuity"]["policy"]
        .as_str()
        .expect("updated policy")
        .to_owned();

    assert_eq!(
        post_json(
            port,
            "/api/rotate",
            &key,
            &json!({ "action": "rotate", "generation": 1, "profile": "bogus-profile" })
        )
        .0,
        400
    );
    assert_eq!(
        post_json(
            port,
            "/api/rotate",
            &key,
            &json!({ "action": "rotate", "generation": 99 })
        )
        .0,
        409
    );
    assert_eq!(
        post_json(port, "/api/rotate", &key, &json!({ "action": "explode" })).0,
        400
    );

    let (rot_st, rot_val) = post_json(
        port,
        "/api/rotate",
        &key,
        &json!({
            "action": "rotate",
            "generation": 1,
            "policy": updated_policy,
            "profile": "claude-p",
            "force": true
        }),
    );
    assert_eq!(rot_st, 200, "{rot_val}");
    assert_eq!(rot_val["ok"], true);
    assert_eq!(rot_val["continuity"]["phase"], "queued");
    assert_eq!(rot_val["continuity"]["targetProfile"], "claude-p");

    assert_eq!(
        post_json(
            port,
            "/api/rotate",
            &key,
            &json!({ "action": "rotate", "generation": 1 })
        )
        .0,
        409
    );
}

struct IdleTestRuntime;

impl coord_intake::CoordinatorRuntime for IdleTestRuntime {
    fn spawn_coordinator<'a>(
        &'a self,
        _: &'a coord_intake::SpawnCoordinatorRequest,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<coord_intake::SpawnedCoordinator, String>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async { Err("should not spawn".to_owned()) })
    }
    fn find_by_operation<'a>(
        &'a self,
        _: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<
                    Output = Result<Option<coord_intake::SpawnedCoordinator>, String>,
                > + Send
                + 'a,
        >,
    > {
        Box::pin(async { Ok(None) })
    }
    fn check_health<'a>(
        &'a self,
        _: &'a str,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = Result<coord_intake::SessionHealth, String>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async { Ok(coord_intake::SessionHealth::Idle) })
    }
    fn send_boot_prompt<'a>(
        &'a self,
        _: &'a str,
        _: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
    fn archive_session<'a>(
        &'a self,
        _: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

#[test]
fn legacy_rotate_payload_and_failed_handoff_alert_surface_on_board() {
    let dir = tempdir().expect("tempdir");
    let db = dir.path().join("coord.sqlite");
    seed_active_coordinator(&db, "paseo/srv_vps/legacy01");

    let (port, key, _guard) = spawn_server(
        dir.path(),
        &SpawnOptions {
            envs: &[("COORD_REPO", "acme/board")],
            unset_envs: &["COORD_TRACKER_REPO"],
            board_html: None,
        },
    );

    let now_secs = i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_secs(),
    )
    .expect("i64 secs");
    let until = (now_secs + 3600).to_string();
    for prof in ["claude-m", "claude-p", "claude"] {
        let out = Command::new(env!("CARGO_BIN_EXE_coord"))
            .args([
                db.to_str().expect("db"),
                "handoff",
                "profile",
                "cooldown",
                prof,
                "--until",
                &until,
                "--error",
                "429 quota",
            ])
            .env("COORD_REPO", "acme/board")
            .output()
            .expect("cooldown cli");
        assert!(out.status.success());
    }

    let (legacy_st, legacy_val) = post_json(port, "/api/rotate", &key, &json!({ "generation": 1 }));
    assert_eq!(legacy_st, 200, "{legacy_val}");
    assert_eq!(legacy_val["ok"], true);
    assert_eq!(legacy_val["continuity"]["phase"], "queued");

    let pointer = dir.path().join("coord-id");
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("tokio rt");
    let outcome = rt
        .block_on(async {
            coord_intake::HandoffSupervisor::with_project(Some("acme/board"))
                .step_once(
                    db.to_str().expect("db"),
                    &IdleTestRuntime,
                    &pointer,
                    now_secs + 1,
                )
                .await
        })
        .expect("step_once");
    assert_eq!(outcome.phase, coord_intake::HandoffPhase::Failed);

    let (board_st, board) = get_json(port, "/api/board", &key);
    assert_eq!(board_st, 200);
    assert_eq!(board["operations"]["continuity"]["phase"], "failed");
    let alerts = board["operations"]["alerts"].as_array().expect("alerts");
    assert!(
        alerts
            .iter()
            .any(|a| a["kind"] == "handoff halted" && a["id"] == "coordinator/handoff"),
        "expected urgent handoff halted alert in {alerts:?}"
    );
}
