//! End-to-end TCP HTTP/1.1 integration test for the native Rust owner server (`coord <db> serve`).

use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

use serde_json::{Value, json};
use tempfile::tempdir;

struct ServerGuard(Child);

impl Drop for ServerGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn send_http_with_headers(port: u16, raw_request: &str) -> (u16, String, Value) {
    let mut stream =
        TcpStream::connect(("127.0.0.1", port)).expect("connect to local Rust HTTP server");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set timeout");
    let _ = stream.write_all(raw_request.as_bytes());
    let _ = stream.flush();
    let mut raw = String::new();
    stream.read_to_string(&mut raw).expect("read response");
    let (head, body) = raw
        .split_once("\r\n\r\n")
        .expect("valid HTTP response headers");
    let status: u16 = head
        .lines()
        .next()
        .expect("status line")
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse()
        .expect("u16 status");
    let parsed: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    (status, head.to_ascii_lowercase(), parsed)
}

fn send_http(port: u16, raw_request: &str) -> (u16, Value) {
    let (status, _, parsed) = send_http_with_headers(port, raw_request);
    (status, parsed)
}

fn spawn_test_server(dir: &std::path::Path, key: &str) -> (u16, ServerGuard) {
    let db = dir.join("coord.sqlite");
    let key_file = dir.join("coord.sqlite.owner-key");
    let monitor_file = dir.join("coord.sqlite.monitor.json");
    fs::write(&key_file, format!("{key}\n")).expect("write key");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(&key_file, fs::Permissions::from_mode(0o600)).expect("chmod 600");
    }
    fs::write(
        &monitor_file,
        json!({
            "at": 1_797_480_000_i64,
            "ci": {
                "at": 1_797_480_000_i64,
                "hosts": {
                    "pat-dev-ts": { "at": 1_797_480_000_i64, "state": "clear", "flags": [] }
                },
                "history": []
            }
        })
        .to_string(),
    )
    .expect("write monitor");

    let mut child = Command::new(env!("CARGO_BIN_EXE_coord"))
        .args([
            db.to_str().expect("db"),
            "serve",
            "--port",
            "0",
            "--monitor-json",
            monitor_file.to_str().expect("monitor"),
            "--owner-key-file",
            key_file.to_str().expect("key"),
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn coord serve");

    let stdout = child.stdout.take().expect("stdout");
    let mut line = String::new();
    BufReader::new(stdout)
        .read_line(&mut line)
        .expect("read listening banner");
    let banner: Value = serde_json::from_str(line.trim()).expect("banner json");
    let port = u16::try_from(banner["port"].as_u64().expect("port")).expect("u16");
    (port, ServerGuard(child))
}

#[test]
fn owner_http_server_enforces_security_and_serves_board_and_answers() {
    let dir = tempdir().expect("tempdir");
    let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let (port, _guard) = spawn_test_server(dir.path(), key);

    let (status, headers, health) = send_http_with_headers(
        port,
        &format!("GET /api/health?foo=bar HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    );
    assert_eq!(status, 200);
    assert_eq!(health["status"], "ok");
    for expected in [
        "content-type: application/json",
        "cache-control: no-store",
        "x-content-type-options: nosniff",
        "x-frame-options: deny",
        "referrer-policy: no-referrer",
        "content-security-policy: frame-ancestors 'none'",
    ] {
        assert!(
            headers.contains(expected),
            "missing response header `{expected}` in:\n{headers}"
        );
    }

    let (unauth, _) = send_http(
        port,
        &format!("GET /api/board HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    );
    assert_eq!(unauth, 401);

    let (bad_host, _) = send_http(
        port,
        &format!("GET /api/health HTTP/1.1\r\nHost: evil.example:{port}\r\n\r\n"),
    );
    assert_eq!(bad_host, 403);

    let (bad_origin, _) = send_http(
        port,
        &format!(
            "GET /api/health HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://evil.example\r\n\r\n"
        ),
    );
    assert_eq!(bad_origin, 403);

    let (board_status, board) = send_http(
        port,
        &format!(
            "GET /api/board HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\n\r\n"
        ),
    );
    assert_eq!(board_status, 200);
    assert!(board.is_object());

    let enqueue_body = json!({
        "id": "11111111-2222-3333-4444-555555555555",
        "target": "ebc9cd5f-0a78-466a-9c07-6e7caf200936",
        "answers": [{
            "ref": "main.1",
            "revision": "r1",
            "question": { "kind": "q", "title": "Approve release" },
            "choice": "A",
            "note": "Proceed"
        }]
    })
    .to_string();
    let (enq_status, enq_json) = send_http(
        port,
        &format!(
            "POST /api/answers/enqueue HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{enqueue_body}",
            enqueue_body.len()
        ),
    );
    assert_eq!(enq_status, 200);
    assert_eq!(enq_json["count"], 1);

    let (ans_status, ans_json) = send_http(
        port,
        &format!(
            "GET /api/answers HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\n\r\n"
        ),
    );
    assert_eq!(ans_status, 200);
    assert_eq!(ans_json["answers"].as_array().expect("answers").len(), 1);
}

#[test]
fn owner_http_server_rejects_bad_mutations_and_oversized_bodies() {
    let dir = tempdir().expect("tempdir");
    let key = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
    let (port, _guard) = spawn_test_server(dir.path(), key);

    let (no_origin, _) = send_http(
        port,
        &format!(
            "POST /api/answers/enqueue HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: 2\r\n\r\n{{}}"
        ),
    );
    assert_eq!(no_origin, 403);

    let (bad_ct, _) = send_http(
        port,
        &format!(
            "POST /api/answers/enqueue HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: text/plain\r\nContent-Length: 2\r\n\r\n{{}}"
        ),
    );
    assert_eq!(bad_ct, 403);

    let (bad_method, _) = send_http(
        port,
        &format!(
            "DELETE /api/board HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\n\r\n"
        ),
    );
    assert_eq!(bad_method, 403);

    let (bad_json_status, bad_json) = send_http(
        port,
        &format!(
            "POST /api/answers/enqueue HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: 4\r\n\r\n{{bad"
        ),
    );
    assert_eq!(bad_json_status, 400);
    assert_eq!(bad_json["error"], "invalid json");

    let (not_found, _) = send_http(
        port,
        &format!(
            "GET /api/unknown HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\n\r\n"
        ),
    );
    assert_eq!(not_found, 404);

    let (too_big, _) = send_http(
        port,
        &format!(
            "POST /api/answers/enqueue HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nContent-Length: 200000\r\n\r\n"
        ),
    );
    assert_eq!(too_big, 413);

    let chunk = "a".repeat(132_000);
    let (chunked_too_big, _) = send_http(
        port,
        &format!(
            "POST /api/answers/enqueue HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\nAuthorization: Bearer {key}\r\nContent-Type: application/json\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{chunk}\r\n0\r\n\r\n",
            chunk.len()
        ),
    );
    assert_eq!(chunked_too_big, 413);
}
