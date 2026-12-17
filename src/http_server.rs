//! Loopback-only HTTP/1.1 owner server (`127.0.0.1`) replacing `scripts/owner.mjs` with zero
//! extra crate dependencies and in-process `coord-intake` calls.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::Path;
use std::process::ExitCode;
use std::time::Duration;

use serde_json::{Value, json};

const MAX_BODY_BYTES: usize = 128 * 1024;
const MAX_HEADER_LINES: usize = 64;
const IO_TIMEOUT: Duration = Duration::from_secs(8);

#[derive(Debug, Clone)]
pub(crate) struct ServeConfig {
    pub(crate) db_path: String,
    pub(crate) port: u16,
    pub(crate) monitor_json_path: Option<String>,
    pub(crate) owner_key_path: String,
    pub(crate) board_html_path: Option<String>,
}

struct HttpRequest {
    method: String,
    path: String,
    headers: BTreeMap<String, String>,
    body: Vec<u8>,
}

struct HttpResponse {
    status: u16,
    reason: &'static str,
    content_type: &'static str,
    body: Vec<u8>,
}

impl HttpResponse {
    fn json(status: u16, reason: &'static str, value: &Value) -> Self {
        Self {
            status,
            reason,
            content_type: "application/json",
            body: serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec()),
        }
    }

    fn html(body: String) -> Self {
        Self {
            status: 200,
            reason: "OK",
            content_type: "text/html; charset=utf-8",
            body: body.into_bytes(),
        }
    }
}

pub(crate) async fn serve(config: ServeConfig) -> io::Result<ExitCode> {
    let owner_key = load_owner_key(&config.owner_key_path)?;
    if !Path::new(&config.db_path).exists() {
        let _ = coord_intake::tick(&config.db_path, now_unix_secs()).await;
    }
    let board_html = config
        .board_html_path
        .as_deref()
        .map(load_board_shell)
        .transpose()?;
    let addr = SocketAddr::from(([127, 0, 0, 1], config.port));
    let listener = TcpListener::bind(addr)?;
    let bound = listener.local_addr()?;
    writeln!(
        io::stdout().lock(),
        "{}",
        json!({
            "listening": format!("http://127.0.0.1:{}", bound.port()),
            "port": bound.port(),
            "db": config.db_path
        })
    )?;
    for incoming in listener.incoming() {
        let Ok(mut stream) = incoming else {
            continue;
        };
        let _ = handle_connection(
            &mut stream,
            bound.port(),
            &config,
            &owner_key,
            board_html.as_deref(),
        )
        .await;
    }
    Ok(ExitCode::SUCCESS)
}

async fn handle_connection(
    stream: &mut TcpStream,
    local_port: u16,
    config: &ServeConfig,
    owner_key: &str,
    board_html: Option<&str>,
) -> io::Result<()> {
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let response = match read_request(stream) {
        Ok(req) => route_request(&req, local_port, config, owner_key, board_html).await,
        Err(ReadError::PayloadTooLarge) => HttpResponse::json(413, "Payload Too Large", &json!({})),
        Err(ReadError::Malformed) => HttpResponse::json(400, "Bad Request", &json!({})),
    };
    write_response(stream, &response)
}

async fn route_request(
    req: &HttpRequest,
    local_port: u16,
    config: &ServeConfig,
    owner_key: &str,
    board_html: Option<&str>,
) -> HttpResponse {
    let expected_host = format!("127.0.0.1:{local_port}");
    let expected_origin = format!("http://{expected_host}");
    let host_ok = req
        .headers
        .get("host")
        .is_some_and(|h| h.eq_ignore_ascii_case(&expected_host));
    let origin_ok = req
        .headers
        .get("origin")
        .is_none_or(|o| o == &expected_origin);
    if !host_ok || !origin_ok {
        return HttpResponse::json(403, "Forbidden", &json!({}));
    }

    if req.method == "GET" && req.path == "/api/health" {
        let now_secs = now_unix_secs();
        return HttpResponse::json(
            200,
            "OK",
            &json!({
                "status": "ok",
                "timestamp": coord_intake::format_utc_iso(now_secs)
            }),
        );
    }

    if req.method == "GET" && req.path == "/" {
        return match board_html {
            Some(html) => HttpResponse::html(html.to_owned()),
            None => HttpResponse::json(404, "Not Found", &json!({"error": "board UI not built"})),
        };
    }

    let auth = req.headers.get("authorization").map_or("", String::as_str);
    if !coord_intake::verify_owner_bearer(auth, owner_key) {
        return HttpResponse::json(401, "Unauthorized", &json!({}));
    }

    if req.method == "GET" {
        return route_get(&req.path, config).await;
    }

    let content_type_ok = req
        .headers
        .get("content-type")
        .is_some_and(|ct| ct.eq_ignore_ascii_case("application/json"));
    let post_origin_ok = req
        .headers
        .get("origin")
        .is_some_and(|o| o == &expected_origin);
    if req.method != "POST" || !content_type_ok || !post_origin_ok {
        return HttpResponse::json(403, "Forbidden", &json!({}));
    }

    let Ok(payload) = serde_json::from_slice::<Value>(&req.body) else {
        return HttpResponse::json(400, "Bad Request", &json!({"error": "invalid json"}));
    };
    route_post(&req.path, payload, config).await
}

async fn route_get(path: &str, config: &ServeConfig) -> HttpResponse {
    let now_secs = now_unix_secs();
    let now_ms = now_secs.saturating_mul(1_000);
    match path {
        "/api/board" => reply_to_http(&coord_intake::board(&config.db_path).await),
        "/api/status" => reply_to_http(&coord_intake::status(&config.db_path).await),
        "/api/rotation" => reply_to_http(&coord_intake::rotation(&config.db_path).await),
        "/api/answers" => {
            let cmd = json!({ "kind": "list_answers", "batch": null, "now_ms": now_ms });
            reply_to_http(&coord_intake::administer(&config.db_path, &cmd.to_string()).await)
        }
        "/api/ci" => {
            let args = vec!["ci".to_owned()];
            reply_to_http(
                &coord_intake::feedback(
                    &config.db_path,
                    &args,
                    config.monitor_json_path.as_deref(),
                    now_secs,
                )
                .await,
            )
        }
        "/api/admit" => {
            let args = vec!["admit".to_owned()];
            reply_to_http(
                &coord_intake::feedback(
                    &config.db_path,
                    &args,
                    config.monitor_json_path.as_deref(),
                    now_secs,
                )
                .await,
            )
        }
        _ => HttpResponse::json(404, "Not Found", &json!({})),
    }
}

async fn route_post(path: &str, mut data: Value, config: &ServeConfig) -> HttpResponse {
    let now_secs = now_unix_secs();
    let reply = match path {
        "/api/rotate" => {
            let Some(generation) = data.get("generation").and_then(Value::as_i64) else {
                return HttpResponse::json(
                    409,
                    "Conflict",
                    &json!({"error": "invalid generation"}),
                );
            };
            let cmd = json!({"kind": "signal", "generation": generation, "reason": "owner"});
            coord_intake::administer(&config.db_path, &cmd.to_string()).await
        }
        "/api/inspect" => {
            let Some(id) = data.get("id").and_then(Value::as_i64) else {
                return HttpResponse::json(409, "Conflict", &json!({"error": "invalid id"}));
            };
            coord_intake::inspect(&config.db_path, id).await
        }
        "/api/capture" => {
            let Some(id) = data.get("id").and_then(Value::as_str) else {
                return HttpResponse::json(409, "Conflict", &json!({"error": "invalid id"}));
            };
            let Some(text) = data.get("text").and_then(Value::as_str) else {
                return HttpResponse::json(409, "Conflict", &json!({"error": "invalid text"}));
            };
            let cmd = json!({
                "source": format!("owner/{id}"),
                "position": 1,
                "id": id,
                "text": text
            });
            coord_intake::capture(&config.db_path, &cmd.to_string()).await
        }
        "/api/track" => {
            if let Some(obj) = data.as_object_mut() {
                obj.insert("actor".to_owned(), json!("owner"));
            }
            coord_intake::track(&config.db_path, &data.to_string()).await
        }
        "/api/dispatch" => {
            coord_intake::dispatch(&config.db_path, now_secs, &data.to_string()).await
        }
        "/api/resolve" => {
            if let Some(obj) = data.as_object_mut() {
                obj.insert("actor".to_owned(), json!("owner"));
            }
            coord_intake::resolve(&config.db_path, &data.to_string()).await
        }
        "/api/review" => {
            if let Some(obj) = data.as_object_mut() {
                obj.insert("actor".to_owned(), json!("owner"));
            }
            coord_intake::review(&config.db_path, &data.to_string()).await
        }
        "/api/answers/enqueue" => {
            inject_kind(&mut data, "enqueue_answers", now_secs.saturating_mul(1_000));
            coord_intake::administer(&config.db_path, &data.to_string()).await
        }
        "/api/answers/move" => {
            inject_kind(&mut data, "move_answers", now_secs.saturating_mul(1_000));
            coord_intake::administer(&config.db_path, &data.to_string()).await
        }
        "/api/answers/report" => {
            inject_kind(&mut data, "report_answer", now_secs.saturating_mul(1_000));
            coord_intake::administer(&config.db_path, &data.to_string()).await
        }
        _ => return HttpResponse::json(404, "Not Found", &json!({})),
    };
    reply_to_http(&reply)
}

fn inject_kind(data: &mut Value, kind: &str, now_ms: i64) {
    if let Some(obj) = data.as_object_mut() {
        obj.insert("kind".to_owned(), json!(kind));
        obj.entry("now_ms").or_insert_with(|| json!(now_ms));
    }
}

fn reply_to_http(reply: &coord_intake::Reply) -> HttpResponse {
    let body: Value = serde_json::from_str(reply.json()).unwrap_or_else(|_| json!({}));
    if reply.succeeded() {
        HttpResponse::json(200, "OK", &body)
    } else {
        HttpResponse::json(409, "Conflict", &body)
    }
}

enum ReadError {
    Malformed,
    PayloadTooLarge,
}

fn read_request(stream: &mut TcpStream) -> Result<HttpRequest, ReadError> {
    let mut reader = BufReader::new(stream);
    let mut request_line = String::new();
    let read = reader
        .read_line(&mut request_line)
        .map_err(|_| ReadError::Malformed)?;
    if read == 0 {
        return Err(ReadError::Malformed);
    }
    let parts: Vec<&str> = request_line.split_whitespace().collect();
    if parts.len() != 3 || !parts[2].starts_with("HTTP/1.") {
        return Err(ReadError::Malformed);
    }
    let method = parts[0].to_owned();
    let path = parts[1].to_owned();

    let mut headers = BTreeMap::new();
    for _ in 0..MAX_HEADER_LINES {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .map_err(|_| ReadError::Malformed)?;
        if n == 0 || line == "\r\n" || line == "\n" {
            break;
        }
        let Some((name, val)) = line.trim_end().split_once(':') else {
            return Err(ReadError::Malformed);
        };
        headers.insert(name.trim().to_ascii_lowercase(), val.trim().to_owned());
    }

    let content_length: usize = match headers.get("content-length") {
        Some(raw) => raw.parse().map_err(|_| ReadError::Malformed)?,
        None => 0,
    };
    if content_length > MAX_BODY_BYTES {
        return Err(ReadError::PayloadTooLarge);
    }
    let mut body = vec![0_u8; content_length];
    if content_length > 0 {
        reader
            .read_exact(&mut body)
            .map_err(|_| ReadError::Malformed)?;
    }

    Ok(HttpRequest {
        method,
        path,
        headers,
        body,
    })
}

fn write_response(stream: &mut TcpStream, res: &HttpResponse) -> io::Result<()> {
    let header = format!(
        "HTTP/1.1 {} {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nCache-Control: no-store\r\nContent-Security-Policy: frame-ancestors 'none'\r\nX-Content-Type-Options: nosniff\r\nReferrer-Policy: no-referrer\r\nConnection: close\r\n\r\n",
        res.status,
        res.reason,
        res.content_type,
        res.body.len()
    );
    stream.write_all(header.as_bytes())?;
    stream.write_all(&res.body)?;
    stream.flush()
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
