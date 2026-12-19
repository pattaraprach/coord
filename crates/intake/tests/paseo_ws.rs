//! End-to-end integration tests for the native Paseo WebSocket client, replay prover, and sync.

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use coord_intake::{
    ActiveTurnBehavior, ArchiveAgentParams, CoordinatorRuntime, CreateAgentConfig,
    CreateAgentParams, LivePresenceStore, PaseoClient, PaseoClientError, PaseoCoordinatorRuntime,
    PaseoRuntimeConfig, PaseoSessionTarget, PaseoSyncConfig, SendAgentMessageParams, SessionHealth,
    SpawnCoordinatorRequest, inbox, status, sync_paseo_session,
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
            assert_eq!(frame["capabilities"]["binary_chunking_v1"], false);
            assert_eq!(frame["capabilities"]["all_providers"], true);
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

#[tokio::test]
async fn create_and_archive_agent_ws_rpcs_round_trip_wire_payload() {
    let seen = Arc::new(Mutex::new(Vec::<Value>::new()));
    let seen_ref = Arc::clone(&seen);

    let server = MockServer::start(Arc::new(move |frame| {
        if frame["type"] == "hello" {
            return vec![server_info_frame("srv_local")];
        }
        let msg = &frame["message"];
        let req_id = msg["requestId"].as_str().unwrap_or_default();
        seen_ref.lock().unwrap().push(msg.clone());
        match msg["type"].as_str() {
            Some("create_agent_request") => vec![session_frame(
                "create_agent_response",
                &json!({
                    "requestId": req_id,
                    "agent": {
                        "id": msg["agentId"],
                        "status": "idle",
                        "provider": msg["config"]["provider"],
                        "cwd": msg["config"]["cwd"],
                        "labels": msg["labels"]
                    },
                    "error": null
                }),
            )],
            Some("archive_agent_request") => vec![session_frame(
                "archive_agent_response",
                &json!({
                    "requestId": req_id,
                    "agentId": msg["agentId"],
                    "archived": true,
                    "error": null
                }),
            )],
            other => panic!("unexpected RPC: {other:?}"),
        }
    }))
    .await;

    let mut client = PaseoClient::connect_port(server.port).await.unwrap();
    let mut labels = BTreeMap::new();
    labels.insert("coordTransfer".to_owned(), "op-create-1".to_owned());
    let created = client
        .create_agent(&CreateAgentParams {
            agent_id: Some("op-create-1".to_owned()),
            idempotency_key: Some("op-create-1".to_owned()),
            workspace_id: Some("ws-main".to_owned()),
            config: CreateAgentConfig {
                provider: "claude".to_owned(),
                cwd: "/home/coord/src".to_owned(),
                model: Some("claude-opus-4-6".to_owned()),
                thinking_option_id: Some("high".to_owned()),
                mode_id: Some("bypassPermissions".to_owned()),
                title: Some("Coord #5 (claude-m)".to_owned()),
            },
            labels,
            initial_prompt: Some("Review boot packet".to_owned()),
        })
        .await
        .unwrap();
    assert_eq!(created.resolved_agent_id(), Some("op-create-1"));

    let archived = client
        .archive_agent(&ArchiveAgentParams {
            agent_id: "op-create-1".to_owned(),
            force: true,
        })
        .await
        .unwrap();
    assert_eq!(archived.archived, Some(true));
    client.close().await.unwrap();

    let calls = seen.lock().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["type"], "create_agent_request");
    assert_eq!(calls[0]["agentId"], "op-create-1");
    assert_eq!(calls[0]["idempotencyKey"], "op-create-1");
    assert_eq!(calls[0]["workspaceId"], "ws-main");
    assert_eq!(calls[0]["config"]["provider"], "claude");
    assert_eq!(calls[0]["config"]["cwd"], "/home/coord/src");
    assert_eq!(calls[0]["config"]["title"], "Coord #5 (claude-m)");
    assert_eq!(calls[0]["initialPrompt"], "Review boot packet");
    assert_eq!(calls[1]["type"], "archive_agent_request");
    assert_eq!(calls[1]["agentId"], "op-create-1");
    assert_eq!(calls[1]["force"], true);
}

#[derive(Default)]
struct MockRuntimeDaemon {
    agents: HashMap<String, Value>,
    created_count: usize,
    boot_messages: Vec<Value>,
    archive_calls: Vec<String>,
    fetch_calls: usize,
}

impl MockRuntimeDaemon {
    fn seeded() -> Arc<Mutex<Self>> {
        let mut s = Self::default();
        for (id, val) in [
            (
                "agent-quota",
                json!({
                    "id": "agent-quota",
                    "status": "error",
                    "lastError": "HTTP 429 You have hit your usage limit",
                    "pendingPermissions": []
                }),
            ),
            (
                "agent-timeline-quota",
                json!({
                    "id": "agent-timeline-quota",
                    "status": "error",
                    "pendingPermissions": []
                }),
            ),
            (
                "agent-err",
                json!({
                    "id": "agent-err",
                    "status": "error",
                    "lastError": "upstream socket closed",
                    "pendingPermissions": []
                }),
            ),
            (
                "agent-archived",
                json!({
                    "id": "agent-archived",
                    "status": "idle",
                    "archivedAt": "2026-12-19T01:00:00Z",
                    "pendingPermissions": []
                }),
            ),
            (
                "agent-active-turn",
                json!({
                    "id": "agent-active-turn",
                    "status": "idle",
                    "activeTurn": { "id": "turn-1" },
                    "pendingPermissions": []
                }),
            ),
        ] {
            s.agents.insert(id.to_owned(), val);
        }
        Arc::new(Mutex::new(s))
    }

    fn handle_frame(&mut self, frame: &Value) -> Vec<Value> {
        if frame["type"] == "hello" {
            return vec![server_info_frame("srv_vps")];
        }
        let msg = &frame["message"];
        let req_id = msg["requestId"].as_str().unwrap_or_default();
        match msg["type"].as_str() {
            Some("fetch_agent_request") => {
                self.fetch_calls += 1;
                let aid = msg["agentId"].as_str().unwrap_or_default();
                let found = self.agents.get(aid).cloned();
                vec![session_frame(
                    "fetch_agent_response",
                    &json!({ "requestId": req_id, "agent": found, "error": null }),
                )]
            }
            Some("fetch_agents_request") => {
                let entries: Vec<Value> = self
                    .agents
                    .values()
                    .map(|agent| json!({ "agent": agent }))
                    .collect();
                vec![session_frame(
                    "fetch_agents_response",
                    &json!({ "requestId": req_id, "entries": entries }),
                )]
            }
            Some("fetch_agent_timeline_request") => {
                let aid = msg["agentId"].as_str().unwrap_or_default();
                let entries = if aid == "agent-timeline-quota" {
                    vec![json!({
                        "seqStart": 10,
                        "seqEnd": 10,
                        "item": { "type": "error", "text": "rate_limit_error: slow down" },
                        "timestamp": "2026-12-19T01:00:00Z"
                    })]
                } else {
                    Vec::new()
                };
                vec![timeline_response(req_id, aid, "ep1", &entries, None, None)]
            }
            Some("create_agent_request") => {
                self.created_count += 1;
                let aid = msg["agentId"]
                    .as_str()
                    .expect("create_agent_request agentId")
                    .to_owned();
                let snapshot = json!({
                    "id": aid,
                    "status": "idle",
                    "provider": msg["config"]["provider"],
                    "cwd": msg["config"]["cwd"],
                    "labels": msg["labels"],
                    "pendingPermissions": []
                });
                self.agents.insert(aid, snapshot.clone());
                vec![session_frame(
                    "create_agent_response",
                    &json!({ "requestId": req_id, "agent": snapshot, "error": null }),
                )]
            }
            Some("send_agent_message_request") => {
                self.boot_messages.push(msg.clone());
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
            Some("archive_agent_request") => {
                let aid = msg["agentId"]
                    .as_str()
                    .expect("archive_agent_request agentId")
                    .to_owned();
                self.archive_calls.push(aid.clone());
                let payload = if self.agents.remove(&aid).is_some() {
                    json!({ "requestId": req_id, "agentId": aid, "archived": true, "error": null })
                } else {
                    json!({
                        "requestId": req_id,
                        "agentId": aid,
                        "archived": false,
                        "error": "agent already archived"
                    })
                };
                vec![session_frame("archive_agent_response", &payload)]
            }
            other => panic!("unexpected RPC: {other:?}"),
        }
    }
}

async fn verify_runtime_health_probes(
    runtime: &PaseoCoordinatorRuntime,
    state: &Arc<Mutex<MockRuntimeDaemon>>,
) {
    let fast = runtime
        .check_health("paseo/srv_vps/fast-working-agent")
        .await
        .expect("fast working check_health");
    assert_eq!(fast, SessionHealth::Running, "fast path must be Running");
    assert_eq!(
        state.lock().expect("lock daemon").fetch_calls,
        0,
        "LivePresenceStore working fast path must make zero WS RPCs"
    );
    assert!(
        matches!(
            runtime
                .check_health("paseo/srv_vps/agent-quota")
                .await
                .expect("quota check_health"),
            SessionHealth::QuotaExhausted(msg) if msg.contains("429")
        ),
        "lastError 429 must classify as QuotaExhausted"
    );
    assert!(
        matches!(
            runtime
                .check_health("paseo/srv_vps/agent-timeline-quota")
                .await
                .expect("timeline quota check_health"),
            SessionHealth::QuotaExhausted(msg) if msg.contains("rate_limit_error")
        ),
        "timeline tail rate_limit_error must classify as QuotaExhausted"
    );
    assert!(
        matches!(
            runtime
                .check_health("paseo/srv_vps/agent-err")
                .await
                .expect("error check_health"),
            SessionHealth::Errored(msg) if msg.contains("socket closed")
        ),
        "non-quota error must classify as Errored"
    );
    assert_eq!(
        runtime
            .check_health("paseo/srv_vps/agent-archived")
            .await
            .expect("archived check_health"),
        SessionHealth::Missing,
        "archived agent must classify as Missing"
    );
    assert_eq!(
        runtime
            .check_health("paseo/srv_vps/nonexistent")
            .await
            .expect("missing check_health"),
        SessionHealth::Missing,
        "absent agent must classify as Missing"
    );
    assert_eq!(
        runtime
            .check_health("paseo/srv_vps/agent-active-turn")
            .await
            .expect("activeTurn check_health"),
        SessionHealth::Running,
        "agent with activeTurn must classify as Running"
    );
}

#[tokio::test]
async fn paseo_coordinator_runtime_end_to_end_lifecycle_and_health_classification() {
    let state = MockRuntimeDaemon::seeded();
    let state_ref = Arc::clone(&state);
    let server = MockServer::start(Arc::new(move |frame| {
        state_ref.lock().unwrap().handle_frame(frame)
    }))
    .await;

    let presence = Arc::new(LivePresenceStore::new());
    let now_secs = i64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    )
    .unwrap();
    presence.apply_session_frame(
        "local",
        "agent_stream",
        &json!({
            "agentId": "fast-working-agent",
            "event": { "type": "turn_started" }
        }),
        now_secs,
    );

    let runtime = PaseoCoordinatorRuntime::with_live_presence(
        PaseoRuntimeConfig::for_port(server.port, PathBuf::from("/home/coord"))
            .with_workspace_id("ws-coord"),
        Some(Arc::clone(&presence)),
    );

    verify_runtime_health_probes(&runtime, &state).await;

    assert_eq!(
        runtime.find_by_operation("op-handoff-77").await.unwrap(),
        None
    );

    let req = SpawnCoordinatorRequest {
        operation_id: "op-handoff-77".to_owned(),
        project: "org/repo".to_owned(),
        generation: 5,
        profile_id: "claude-p".to_owned(),
        provider: "claude".to_owned(),
        model: "claude-opus-4-6".to_owned(),
        thinking: "high".to_owned(),
        mode_id: "bypassPermissions".to_owned(),
        title: "Coord #5 (claude-p)".to_owned(),
    };
    let first = runtime.spawn_coordinator(&req).await.unwrap();
    assert_eq!(first.session_id, "paseo/srv_vps/op-handoff-77");
    assert_eq!(first.runtime_id, "op-handoff-77");
    assert_eq!(first.profile_id, "claude-p");

    let second = runtime.spawn_coordinator(&req).await.unwrap();
    assert_eq!(second, first);
    assert_eq!(state.lock().unwrap().created_count, 1);

    let found = runtime
        .find_by_operation("op-handoff-77")
        .await
        .unwrap()
        .expect("spawned coordinator must be discoverable by operation_id");
    assert_eq!(found, first);
    assert_eq!(
        runtime.check_health(&first.session_id).await.unwrap(),
        SessionHealth::Idle
    );

    runtime
        .send_boot_prompt(&first.session_id, "[Coord handoff #5] Boot packet")
        .await
        .unwrap();
    runtime
        .send_boot_prompt(&first.session_id, "[Coord handoff #5] Boot packet")
        .await
        .unwrap();
    {
        let s = state.lock().unwrap();
        assert_eq!(s.boot_messages.len(), 2);
        assert_eq!(s.boot_messages[0]["activeTurnBehavior"], "queue");
        assert_eq!(
            s.boot_messages[0]["messageId"],
            s.boot_messages[1]["messageId"]
        );
    }

    runtime.archive_session(&first.session_id).await.unwrap();
    runtime.archive_session(&first.session_id).await.unwrap();
    assert_eq!(
        runtime.check_health(&first.session_id).await.unwrap(),
        SessionHealth::Missing
    );
}

fn handle_paseo_021_frame(created: &Arc<Mutex<Option<Value>>>, frame: &Value) -> Vec<Value> {
    if frame["type"] == "hello" {
        assert_eq!(
            frame["capabilities"]["all_providers"], true,
            "hello must advertise all_providers for extended Paseo profiles"
        );
        return vec![server_info_frame("srv_vps")];
    }
    let msg = &frame["message"];
    let req_id = msg["requestId"].as_str().unwrap_or_default();
    match msg["type"].as_str() {
        Some("fetch_agent_request") => {
            let aid = msg["agentId"].as_str().unwrap_or_default();
            let found = created
                .lock()
                .expect("lock created")
                .clone()
                .filter(|a| a["id"].as_str() == Some(aid));
            vec![session_frame(
                "fetch_agent_response",
                &json!({ "requestId": req_id, "agent": found, "error": null }),
            )]
        }
        Some("fetch_agents_request") => {
            let entries: Vec<Value> = created
                .lock()
                .expect("lock created")
                .clone()
                .into_iter()
                .map(|agent| json!({ "agent": agent }))
                .collect();
            vec![session_frame(
                "fetch_agents_response",
                &json!({ "requestId": req_id, "entries": entries }),
            )]
        }
        Some("create_agent_request") => {
            let agent = json!({
                "id": "daemon-generated-uuid-999",
                "status": "idle",
                "provider": msg["config"]["provider"],
                "labels": msg["labels"],
                "pendingPermissions": []
            });
            *created.lock().expect("lock created") = Some(agent.clone());
            vec![session_frame(
                "status",
                &json!({
                    "status": "agent_created",
                    "requestId": req_id,
                    "agentId": "daemon-generated-uuid-999",
                    "agent": agent
                }),
            )]
        }
        Some("archive_agent_request") => {
            *created.lock().expect("lock created") = None;
            vec![session_frame(
                "agent_archived",
                &json!({
                    "requestId": req_id,
                    "agentId": msg["agentId"],
                    "archivedAt": "2026-12-19T06:30:00Z"
                }),
            )]
        }
        other => panic!("unexpected RPC: {other:?}"),
    }
}

#[tokio::test]
async fn paseo_021_status_agent_created_label_discovery_and_agent_archived() {
    let created = Arc::new(Mutex::new(Option::<Value>::None));
    let created_cb = Arc::clone(&created);
    let server = MockServer::start(Arc::new(move |frame| {
        handle_paseo_021_frame(&created_cb, frame)
    }))
    .await;

    let runtime = PaseoCoordinatorRuntime::new(
        PaseoRuntimeConfig::for_port(server.port, "/home/coord/src/rsh-erp".into())
            .with_server_id("srv_vps"),
    );
    let req = SpawnCoordinatorRequest {
        operation_id: "op-paseo021-uuid".to_owned(),
        project: "royalsilkholidays/rsh-erp".to_owned(),
        generation: 5,
        profile_id: "claude-p".to_owned(),
        provider: "claude-p".to_owned(),
        model: String::new(),
        thinking: "high".to_owned(),
        mode_id: "bypassPermissions".to_owned(),
        title: "Coord #5 (claude-p)".to_owned(),
    };
    let spawned = runtime.spawn_coordinator(&req).await.unwrap();
    assert_eq!(spawned.runtime_id, "daemon-generated-uuid-999");
    assert_eq!(
        spawned.session_id,
        "paseo/srv_vps/daemon-generated-uuid-999"
    );

    // Crash recovery: daemon UUID != operation_id, must be found via fetch_agents_request coordTransfer label.
    let adopted = runtime
        .find_by_operation("op-paseo021-uuid")
        .await
        .unwrap()
        .expect("must adopt by coordTransfer label");
    assert_eq!(adopted, spawned);

    let retry = runtime.spawn_coordinator(&req).await.unwrap();
    assert_eq!(retry, spawned);

    runtime.archive_session(&spawned.session_id).await.unwrap();
    assert_eq!(
        runtime.check_health(&spawned.session_id).await.unwrap(),
        SessionHealth::Missing
    );
}
