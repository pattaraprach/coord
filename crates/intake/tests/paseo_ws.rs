//! End-to-end integration tests for the native Paseo WebSocket client, replay prover, and sync.

use std::sync::{Arc, Mutex};

use coord_intake::{
    ActiveTurnBehavior, PaseoClient, PaseoClientError, PaseoSessionTarget, PaseoSyncConfig,
    SendAgentMessageParams, inbox, status, sync_paseo_session,
};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use tempfile::tempdir;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

type ScriptedHandler = Arc<dyn Fn(&Value) -> Vec<Value> + Send + Sync>;

struct MockServer {
    port: u16,
    handle: JoinHandle<()>,
}

impl MockServer {
    async fn start(handler: ScriptedHandler) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock Paseo listener");
        let port = listener
            .local_addr()
            .expect("read mock listener addr")
            .port();
        let handle = tokio::spawn(async move {
            while let Ok((stream, _)) = listener.accept().await {
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let Ok(mut ws) = accept_async(stream).await else {
                        return;
                    };
                    while let Some(Ok(msg)) = ws.next().await {
                        match msg {
                            Message::Text(text) => {
                                let Ok(parsed) = serde_json::from_str::<Value>(&text) else {
                                    break;
                                };
                                for reply in handler(&parsed) {
                                    let encoded = reply.to_string();
                                    if ws.send(Message::Text(encoded.into())).await.is_err() {
                                        return;
                                    }
                                }
                            }
                            Message::Close(_) => break,
                            Message::Ping(data) => {
                                let _ = ws.send(Message::Pong(data)).await;
                            }
                            Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {}
                        }
                    }
                });
            }
        });
        Self { port, handle }
    }
}

impl Drop for MockServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn server_info_frame(server_id: &str) -> Value {
    json!({
        "type": "session",
        "message": {
            "type": "status",
            "payload": {
                "status": "server_info",
                "serverId": server_id,
                "protocolVersion": 1
            }
        }
    })
}

fn session_frame(msg_type: &str, payload: &Value) -> Value {
    json!({
        "type": "session",
        "message": {
            "type": msg_type,
            "payload": payload
        }
    })
}

fn user_entry(seq: i64, text: &str, timestamp: &str) -> Value {
    json!({
        "seqStart": seq,
        "seqEnd": seq,
        "item": { "type": "user_message", "text": text },
        "timestamp": timestamp
    })
}

fn tool_entry(seq: i64, timestamp: &str) -> Value {
    json!({
        "seqStart": seq,
        "seqEnd": seq,
        "item": { "type": "tool_call", "name": "read" },
        "timestamp": timestamp
    })
}

fn timeline_response(
    req_id: &str,
    agent_id: &str,
    epoch: &str,
    entries: &[Value],
    start_seq: Option<i64>,
    end_seq: Option<i64>,
) -> Value {
    session_frame(
        "fetch_agent_timeline_response",
        &json!({
            "requestId": req_id,
            "agentId": agent_id,
            "epoch": epoch,
            "reset": false,
            "staleCursor": false,
            "gap": false,
            "startCursor": start_seq.map(|seq| json!({ "epoch": epoch, "seq": seq })),
            "endCursor": end_seq.map(|seq| json!({ "epoch": epoch, "seq": seq })),
            "hasNewer": false,
            "entries": entries,
            "error": null
        }),
    )
}

fn parse_reply(reply: &coord_intake::Reply) -> Value {
    serde_json::from_str(reply.json()).expect("valid JSON reply")
}

#[tokio::test]
async fn local_handshake_and_timeline_capture_persists_receipts_and_checkpoint() {
    let server = MockServer::start(Arc::new(|frame| {
        if frame["type"] == "hello" {
            assert!(
                frame["clientId"]
                    .as_str()
                    .unwrap()
                    .starts_with("paseo-rust-")
            );
            assert_eq!(frame["clientType"], "cli");
            assert_eq!(frame["protocolVersion"], 1);
            assert_eq!(frame["capabilities"]["binaryChunkingV1"], false);
            return vec![server_info_frame("srv_local")];
        }
        let msg = &frame["message"];
        let req_id = msg["requestId"].as_str().unwrap_or_default();
        match msg["type"].as_str() {
            Some("hosts.list.request") => vec![session_frame(
                "hosts.list.response",
                &json!({
                    "requestId": req_id,
                    "directory": {
                        "self": { "serverId": "srv_local", "label": "local" },
                        "hosts": []
                    }
                }),
            )],
            Some("fetch_agent_request") => vec![session_frame(
                "fetch_agent_response",
                &json!({
                    "requestId": req_id,
                    "agent": {
                        "id": "agent-1",
                        "status": "running",
                        "pendingPermissions": [{"id": "perm-1"}]
                    },
                    "error": null
                }),
            )],
            Some("fetch_agent_timeline_request") => {
                let cursor_seq = msg.get("cursor").and_then(|c| c["seq"].as_i64());
                match cursor_seq {
                    None => vec![timeline_response(
                        req_id,
                        "agent-1",
                        "ep1",
                        &[
                            tool_entry(1, "2026-12-17T01:00:00Z"),
                            user_entry(2, "Ship slice 1", "2026-12-17T01:00:05Z"),
                        ],
                        Some(1),
                        Some(2),
                    )],
                    Some(2) => vec![timeline_response(
                        req_id,
                        "agent-1",
                        "ep1",
                        &[user_entry(3, "Confirm tests", "2026-12-17T01:01:00Z")],
                        Some(3),
                        Some(3),
                    )],
                    other => panic!("unexpected cursor seq: {other:?}"),
                }
            }
            other => panic!("unexpected local RPC: {other:?}"),
        }
    }))
    .await;

    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let target = PaseoSessionTarget::new("srv_local", "agent-1").unwrap();
    let config = PaseoSyncConfig::for_port(server.port, target);

    let first = sync_paseo_session(db_str, &config, 1_797_470_000).await;
    assert!(first.succeeded(), "{}", first.json());
    let first_json = parse_reply(&first);
    assert_eq!(first_json["captured"], 1);
    assert_eq!(first_json["feed"]["state"], "permission");
    assert_eq!(first_json["feed"]["epoch"], "ep1");
    assert_eq!(first_json["feed"]["through"], 2);
    assert_eq!(first_json["feed"]["position"], 1);

    let second = sync_paseo_session(db_str, &config, 1_797_470_100).await;
    assert!(second.succeeded(), "{}", second.json());
    let second_json = parse_reply(&second);
    assert_eq!(second_json["captured"], 1);
    assert_eq!(second_json["feed"]["through"], 3);
    assert_eq!(second_json["feed"]["position"], 2);

    let captured = parse_reply(&inbox(db_str).await);
    let receipts = captured["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), 2);
    assert_eq!(receipts[0]["text"], "Ship slice 1");
    assert_eq!(receipts[1]["text"], "Confirm tests");
}

fn handle_remote_inner(inner: &Value) -> Vec<Value> {
    if inner["type"] == "hello" {
        return vec![server_info_frame("srv_remote")];
    }
    let msg = &inner["message"];
    let req_id = msg["requestId"].as_str().unwrap_or_default();
    match msg["type"].as_str() {
        Some("fetch_agent_request") => vec![session_frame(
            "fetch_agent_response",
            &json!({
                "requestId": req_id,
                "agent": {
                    "id": "remote-agent",
                    "status": "idle",
                    "pendingPermissions": []
                },
                "error": null
            }),
        )],
        Some("fetch_agent_timeline_request") => vec![timeline_response(
            req_id,
            "remote-agent",
            "rem-ep1",
            &[user_entry(1, "Remote work order", "2026-12-17T02:00:00Z")],
            Some(1),
            Some(1),
        )],
        other => panic!("unexpected inner RPC: {other:?}"),
    }
}

#[tokio::test]
async fn remote_host_tunnel_captures_timeline_and_closes_route() {
    let route_closed = Arc::new(Mutex::new(Vec::<String>::new()));
    let closed_ref = Arc::clone(&route_closed);

    let server = MockServer::start(Arc::new(move |frame| {
        if frame["type"] == "hello" {
            return vec![server_info_frame("srv_hub")];
        }
        let msg = &frame["message"];
        let req_id = msg["requestId"].as_str().unwrap_or_default();
        match msg["type"].as_str() {
            Some("hosts.list.request") => vec![session_frame(
                "hosts.list.response",
                &json!({
                    "requestId": req_id,
                    "directory": {
                        "self": { "serverId": "srv_hub", "label": "hub" },
                        "hosts": [{
                            "registrationId": "reg-1",
                            "serverId": "srv_remote",
                            "status": "online"
                        }]
                    }
                }),
            )],
            Some("hosts.route.open.request") => {
                assert_eq!(msg["serverId"], "srv_remote");
                vec![session_frame(
                    "hosts.route.open.response",
                    &json!({ "requestId": req_id, "routeId": "route-42" }),
                )]
            }
            Some("hosts.route.frame.request") => {
                assert_eq!(msg["routeId"], "route-42");
                assert_eq!(msg["binary"], false);
                let inner: Value = serde_json::from_str(msg["data"].as_str().unwrap()).unwrap();
                handle_remote_inner(&inner)
                    .into_iter()
                    .map(|reply| {
                        session_frame(
                            "hosts.route.frame",
                            &json!({
                                "subscriptionId": "route-42",
                                "data": reply.to_string(),
                                "binary": false
                            }),
                        )
                    })
                    .collect()
            }
            Some("hosts.route.close.request") => {
                closed_ref
                    .lock()
                    .unwrap()
                    .push(msg["routeId"].as_str().unwrap().to_owned());
                Vec::new()
            }
            other => panic!("unexpected hub RPC: {other:?}"),
        }
    }))
    .await;

    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let target = PaseoSessionTarget::new("srv_remote", "remote-agent").unwrap();
    let config = PaseoSyncConfig::for_port(server.port, target);

    let reply = sync_paseo_session(db_str, &config, 1_797_475_000).await;
    assert!(reply.succeeded(), "{}", reply.json());
    let body = parse_reply(&reply);
    assert_eq!(body["captured"], 1);
    assert_eq!(body["feed"]["source"], "paseo/srv_remote/remote-agent");
    assert_eq!(body["feed"]["state"], "idle");
    assert_eq!(body["feed"]["epoch"], "rem-ep1");
    assert_eq!(body["feed"]["through"], 1);

    let captured = parse_reply(&inbox(db_str).await);
    assert_eq!(captured["receipts"][0]["text"], "Remote work order");
    assert_eq!(*route_closed.lock().unwrap(), vec!["route-42".to_owned()]);
}

#[derive(Clone, Copy)]
enum ReplayScenario {
    MatchingPrefix,
    RewrittenPrefix,
}

fn build_replay_server(scenario: ReplayScenario, phase: Arc<Mutex<u8>>) -> ScriptedHandler {
    Arc::new(move |frame| {
        if frame["type"] == "hello" {
            return vec![server_info_frame("srv_local")];
        }
        let msg = &frame["message"];
        let req_id = msg["requestId"].as_str().unwrap_or_default();
        match msg["type"].as_str() {
            Some("hosts.list.request") => vec![session_frame(
                "hosts.list.response",
                &json!({
                    "requestId": req_id,
                    "directory": {
                        "self": { "serverId": "srv_local", "label": "local" },
                        "hosts": []
                    }
                }),
            )],
            Some("fetch_agent_request") => vec![session_frame(
                "fetch_agent_response",
                &json!({
                    "requestId": req_id,
                    "agent": { "id": "agent-r", "status": "idle", "pendingPermissions": [] },
                    "error": null
                }),
            )],
            Some("fetch_agent_timeline_request") => {
                let stage = *phase.lock().expect("lock replay phase");
                let cursor = msg.get("cursor");
                handle_replay_timeline(scenario, stage, req_id, cursor)
            }
            other => panic!("unexpected replay RPC: {other:?}"),
        }
    })
}

fn handle_replay_timeline(
    scenario: ReplayScenario,
    stage: u8,
    req_id: &str,
    cursor: Option<&Value>,
) -> Vec<Value> {
    if stage == 0 {
        return vec![timeline_response(
            req_id,
            "agent-r",
            "ep1",
            &[
                user_entry(1, "First ask", "2026-12-17T03:00:00Z"),
                user_entry(2, "Second ask", "2026-12-17T03:00:10Z"),
            ],
            Some(1),
            Some(2),
        )];
    }
    if cursor.and_then(|c| c["epoch"].as_str()) == Some("ep1") {
        return vec![session_frame(
            "fetch_agent_timeline_response",
            &json!({
                "requestId": req_id,
                "agentId": "agent-r",
                "epoch": "ep2",
                "reset": true,
                "staleCursor": false,
                "gap": false,
                "startCursor": null,
                "endCursor": null,
                "hasNewer": false,
                "entries": [],
                "error": null
            }),
        )];
    }
    let first_text = match scenario {
        ReplayScenario::MatchingPrefix => "First ask",
        ReplayScenario::RewrittenPrefix => "Tampered ask",
    };
    match cursor.and_then(|c| c["seq"].as_i64()) {
        None => vec![session_frame(
            "fetch_agent_timeline_response",
            &json!({
                "requestId": req_id,
                "agentId": "agent-r",
                "epoch": "ep2",
                "reset": false,
                "staleCursor": false,
                "gap": false,
                "startCursor": { "epoch": "ep2", "seq": 1 },
                "endCursor": { "epoch": "ep2", "seq": 2 },
                "hasNewer": true,
                "entries": [
                    user_entry(1, first_text, "2026-12-17T03:00:00Z"),
                    tool_entry(2, "2026-12-17T03:00:05Z")
                ],
                "error": null
            }),
        )],
        Some(2) => vec![timeline_response(
            req_id,
            "agent-r",
            "ep2",
            &[
                user_entry(3, "Second ask", "2026-12-17T03:00:10Z"),
                user_entry(4, "Third ask after reset", "2026-12-17T03:01:00Z"),
            ],
            Some(3),
            Some(4),
        )],
        other => panic!("unexpected replay cursor seq: {other:?}"),
    }
}

#[tokio::test]
async fn epoch_reset_with_matching_sha256_prefix_proof_advances_and_captures() {
    let phase = Arc::new(Mutex::new(0_u8));
    let server = MockServer::start(build_replay_server(
        ReplayScenario::MatchingPrefix,
        Arc::clone(&phase),
    ))
    .await;

    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let target = PaseoSessionTarget::new("srv_local", "agent-r").unwrap();
    let config = PaseoSyncConfig::for_port(server.port, target);

    let first = sync_paseo_session(db_str, &config, 1_797_480_000).await;
    assert!(first.succeeded(), "{}", first.json());
    assert_eq!(parse_reply(&first)["feed"]["position"], 2);

    *phase.lock().unwrap() = 1;
    let replayed = sync_paseo_session(db_str, &config, 1_797_480_100).await;
    assert!(replayed.succeeded(), "{}", replayed.json());
    let body = parse_reply(&replayed);
    assert_eq!(body["captured"], 1);
    assert_eq!(body["feed"]["epoch"], "ep2");
    assert_eq!(body["feed"]["through"], 4);
    assert_eq!(body["feed"]["position"], 3);
    assert_eq!(body["feed"]["state"], "idle");

    let captured = parse_reply(&inbox(db_str).await);
    let receipts = captured["receipts"].as_array().unwrap();
    assert_eq!(receipts.len(), 3);
    assert_eq!(receipts[2]["text"], "Third ask after reset");
}

#[tokio::test]
async fn epoch_reset_with_rewritten_history_fails_closed_into_gap_state() {
    let phase = Arc::new(Mutex::new(0_u8));
    let server = MockServer::start(build_replay_server(
        ReplayScenario::RewrittenPrefix,
        Arc::clone(&phase),
    ))
    .await;

    let dir = tempdir().unwrap();
    let db = dir.path().join("coord.sqlite");
    let db_str = db.to_str().unwrap();
    let target = PaseoSessionTarget::new("srv_local", "agent-r").unwrap();
    let config = PaseoSyncConfig::for_port(server.port, target);

    let first = sync_paseo_session(db_str, &config, 1_797_480_000).await;
    assert!(first.succeeded(), "{}", first.json());

    *phase.lock().unwrap() = 1;
    let replayed = sync_paseo_session(db_str, &config, 1_797_480_100).await;
    assert!(replayed.succeeded(), "{}", replayed.json());
    let body = parse_reply(&replayed);
    assert_eq!(body["captured"], 0);
    assert_eq!(body["feed"]["state"], "gap");
    assert_eq!(body["feed"]["epoch"], "ep1");
    assert_eq!(body["feed"]["through"], 2);
    assert_eq!(body["feed"]["position"], 2);

    let feeds = parse_reply(&status(db_str).await)["feeds"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(feeds[0]["state"], "gap");

    let captured = parse_reply(&inbox(db_str).await);
    assert_eq!(captured["receipts"].as_array().unwrap().len(), 2);
}

#[tokio::test]
async fn send_agent_message_rpc_correlates_accept_and_reject() {
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_ref = Arc::clone(&seen);

    let server = MockServer::start(Arc::new(move |frame| {
        if frame["type"] == "hello" {
            return vec![server_info_frame("srv_local")];
        }
        let msg = &frame["message"];
        let req_id = msg["requestId"].as_str().unwrap_or_default();
        assert_eq!(msg["type"], "send_agent_message_request");
        seen_ref.lock().unwrap().push(msg.clone());
        if msg["text"] == "reject me" {
            vec![session_frame(
                "send_agent_message_response",
                &json!({
                    "requestId": req_id,
                    "agentId": msg["agentId"],
                    "accepted": false,
                    "error": "agent archived"
                }),
            )]
        } else {
            vec![session_frame(
                "send_agent_message_response",
                &json!({
                    "requestId": req_id,
                    "agentId": msg["agentId"],
                    "accepted": true,
                    "deliveryStatus": "queued",
                    "activeTurnBehavior": "queue",
                    "error": null
                }),
            )]
        }
    }))
    .await;

    let mut client = PaseoClient::connect_port(server.port).await.unwrap();
    assert_eq!(client.server_id(), "srv_local");

    let ok = client
        .send_agent_message(&SendAgentMessageParams {
            agent_id: "target-agent".to_owned(),
            text: "Owner approved PR #12".to_owned(),
            source_agent_id: Some("sender-agent".to_owned()),
            source_agent_server_id: Some("srv_local".to_owned()),
            message_id: Some("11111111-2222-3333-4444-555555555555".to_owned()),
            active_turn_behavior: Some(ActiveTurnBehavior::Queue),
        })
        .await
        .unwrap();
    assert!(ok.accepted);
    assert_eq!(ok.delivery_status.as_deref(), Some("queued"));
    assert_eq!(ok.active_turn_behavior, Some(ActiveTurnBehavior::Queue));

    let err = client
        .send_agent_message(&SendAgentMessageParams {
            agent_id: "target-agent".to_owned(),
            text: "reject me".to_owned(),
            source_agent_id: None,
            source_agent_server_id: None,
            message_id: None,
            active_turn_behavior: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(err, PaseoClientError::Rpc { .. }));
    client.close().await.unwrap();

    let recorded = seen.lock().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(recorded[0]["sourceAgentId"], "sender-agent");
    assert_eq!(recorded[0]["sourceAgentServerId"], "srv_local");
    assert_eq!(recorded[0]["activeTurnBehavior"], "queue");
    assert_eq!(
        recorded[0]["messageId"],
        "11111111-2222-3333-4444-555555555555"
    );
}

#[tokio::test]
async fn handshake_fails_closed_on_hello_rejected() {
    let server = MockServer::start(Arc::new(|frame| {
        assert_eq!(frame["type"], "hello");
        vec![json!({
            "type": "hello.rejected",
            "reason": "password_required",
            "accepts": ["password"]
        })]
    }))
    .await;

    let err = PaseoClient::connect_port(server.port).await.unwrap_err();
    assert!(
        matches!(err, PaseoClientError::HelloRejected { ref reason } if reason == "password_required"),
        "expected HelloRejected, got {err:?}"
    );
}

#[tokio::test]
async fn client_rejects_oversized_ws_messages_above_4mib() {
    let oversized_text = "x".repeat(4 * 1024 * 1024 + 4096);
    let server = MockServer::start(Arc::new(move |frame| {
        if frame["type"] == "hello" {
            return vec![server_info_frame("srv_local")];
        }
        let req_id = frame["message"]["requestId"].as_str().unwrap_or_default();
        vec![session_frame(
            "fetch_agent_response",
            &json!({
                "requestId": req_id,
                "agent": { "id": "big", "status": "idle", "padding": oversized_text },
                "error": null
            }),
        )]
    }))
    .await;

    let mut client = PaseoClient::connect_port(server.port).await.unwrap();
    let err = client.fetch_agent("big").await.unwrap_err();
    assert!(
        matches!(err, PaseoClientError::WebSocket(_)),
        "expected WebSocket size error, got {err:?}"
    );
}

#[tokio::test]
async fn client_close_completes_within_timeout_when_peer_stalls() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let handle = tokio::spawn(async move {
        let Ok((stream, _)) = listener.accept().await else {
            return;
        };
        let Ok(mut ws) = accept_async(stream).await else {
            return;
        };
        if let Some(Ok(Message::Text(_))) = ws.next().await {
            let _ = ws
                .send(Message::Text(
                    server_info_frame("srv_stall").to_string().into(),
                ))
                .await;
        }
        // Hold the socket open without reading/replying to the close frame.
        tokio::time::sleep(std::time::Duration::from_secs(30)).await;
        drop(ws);
    });

    let client = PaseoClient::connect_port(port).await.unwrap();
    let started = std::time::Instant::now();
    client.close().await.unwrap();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(4),
        "close must finish within the 2s close timeout"
    );
    handle.abort();
}
