//! End-to-end WebSocket integration tests for the multi-host Paseo live presence subscriber.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coord_domain::LiveWorkerPhase;
use coord_intake::{LivePresenceStore, run_live_presence_subscriber};
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use tokio_tungstenite::accept_async;
use tokio_tungstenite::tungstenite::Message;

fn now_unix_secs() -> i64 {
    i64::try_from(
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock after epoch")
            .as_secs(),
    )
    .expect("unix secs fit in i64")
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

fn route_frame(route_id: &str, inner: &Value) -> Value {
    session_frame(
        "hosts.route.frame",
        &json!({
            "subscriptionId": route_id,
            "data": inner.to_string(),
            "binary": false
        }),
    )
}

struct MockLiveServer {
    port: u16,
    connections: Arc<AtomicUsize>,
    handle: JoinHandle<()>,
}

impl Drop for MockLiveServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn start_multi_host_mock_paseo(
    local_agent: &'static str,
    peer_agent: &'static str,
) -> MockLiveServer {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind mock Paseo listener");
    let port = listener.local_addr().expect("listener addr").port();
    let connections = Arc::new(AtomicUsize::new(0));
    let conn_counter = Arc::clone(&connections);

    let handle = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let conn_num = conn_counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let Ok(mut ws) = accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(msg)) = ws.next().await {
                    let Message::Text(text) = msg else {
                        continue;
                    };
                    let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                        break;
                    };
                    let replies = handle_mock_frame(&frame, local_agent, peer_agent, conn_num);
                    for reply in replies {
                        if ws
                            .send(Message::Text(reply.to_string().into()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    // On connection 0, drop after handling remote timeline subscription so we also
                    // exercise clean reconnect on connection 1 if needed.
                }
            });
        }
    });

    MockLiveServer {
        port,
        connections,
        handle,
    }
}

fn handle_mock_frame(
    frame: &Value,
    local_agent: &str,
    peer_agent: &str,
    _conn_num: usize,
) -> Vec<Value> {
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
                    "self": { "serverId": "srv_local", "label": "rsh-coord-vps" },
                    "hosts": [
                        {
                            "registrationId": "reg-peer",
                            "serverId": "srv_pat_dev2",
                            "label": "pat-dev2",
                            "status": "online"
                        },
                        {
                            "registrationId": "reg-offline",
                            "serverId": "srv_pat_dev3",
                            "label": "pat-dev3",
                            "status": "offline"
                        }
                    ]
                }
            }),
        )],
        Some("fetch_agents_request") => {
            assert_eq!(msg["scope"], "active", "fetch_agents scope must be active");
            assert_eq!(msg["page"]["limit"], 100, "fetch_agents page limit");
            assert!(
                msg["subscribe"].is_object(),
                "fetch_agents must include subscribe object"
            );
            vec![session_frame(
                "fetch_agents_response",
                &json!({
                    "requestId": req_id,
                    "entries": [{
                        "agent": {
                            "id": local_agent,
                            "status": "running",
                            "pendingPermissionCount": 0
                        }
                    }]
                }),
            )]
        }
        Some("agent.timeline.set_subscription.request") => vec![
            session_frame(
                "agent_stream",
                &json!({
                    "agentId": local_agent,
                    "event": {
                        "type": "timeline",
                        "item": { "type": "tool_call", "name": "edit_file", "status": "running" }
                    }
                }),
            ),
            session_frame(
                "agent_stream",
                &json!({
                    "agentId": local_agent,
                    "event": {
                        "type": "timeline",
                        "item": { "type": "tool_call", "name": "edit_file", "status": "completed" }
                    }
                }),
            ),
            session_frame(
                "agent_stream",
                &json!({
                    "agentId": local_agent,
                    "event": { "type": "turn_completed" }
                }),
            ),
        ],
        Some("hosts.route.open.request") => {
            assert_eq!(
                msg["serverId"], "srv_pat_dev2",
                "must open route only for online peer host"
            );
            vec![session_frame(
                "hosts.route.open.response",
                &json!({
                    "requestId": req_id,
                    "routeId": "route-pat-dev2"
                }),
            )]
        }
        Some("hosts.route.frame.request") => {
            let route_id = msg["routeId"].as_str().unwrap_or_default();
            let inner: Value = serde_json::from_str(msg["data"].as_str().unwrap_or_default())
                .expect("valid tunneled JSON frame");
            handle_remote_route_inner(route_id, &inner, peer_agent)
        }
        _ => Vec::new(),
    }
}

fn handle_remote_route_inner(route_id: &str, inner: &Value, peer_agent: &str) -> Vec<Value> {
    if inner["type"] == "hello" {
        return vec![route_frame(route_id, &server_info_frame("srv_pat_dev2"))];
    }
    let msg = &inner["message"];
    let req_id = msg["requestId"].as_str().unwrap_or_default();
    match msg["type"].as_str() {
        Some("fetch_agents_request") => vec![route_frame(
            route_id,
            &session_frame(
                "fetch_agents_response",
                &json!({
                    "requestId": req_id,
                    "entries": [{
                        "agent": {
                            "id": peer_agent,
                            "status": "running",
                            "pendingPermissionCount": 0
                        }
                    }]
                }),
            ),
        )],
        Some("agent.timeline.set_subscription.request") => vec![route_frame(
            route_id,
            &session_frame(
                "agent_stream",
                &json!({
                    "agentId": peer_agent,
                    "event": {
                        "type": "timeline",
                        "item": { "type": "tool_call", "name": "read_file", "status": "running" }
                    }
                }),
            ),
        )],
        _ => Vec::new(),
    }
}

#[tokio::test]
async fn live_presence_subscriber_streams_local_and_tunneled_peer_hosts() {
    let local_agent = "11111111-2222-3333-4444-555555555555";
    let peer_agent = "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee";
    let server = start_multi_host_mock_paseo(local_agent, peer_agent).await;
    let store = Arc::new(LivePresenceStore::new());

    let subscriber = tokio::spawn(run_live_presence_subscriber(
        server.port,
        Arc::clone(&store),
    ));

    let mut ready = false;
    for _ in 0..80 {
        let snap = store.snapshot_at(now_unix_secs());
        let local_ok = snap
            .lookup(Some(local_agent), None, None)
            .is_some_and(|e| e.live_phase == Some(LiveWorkerPhase::Completed));
        let peer_ok = snap
            .lookup(Some(peer_agent), None, None)
            .is_some_and(|e| e.live_phase == Some(LiveWorkerPhase::Inspecting));
        if local_ok && peer_ok && snap.swallow_seq == 1 {
            ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    subscriber.abort();
    assert!(
        ready,
        "expected both local (Completed, swallow_seq=1) and peer (Inspecting) live phases; got {:?}",
        store.snapshot_at(now_unix_secs())
    );
    assert_eq!(server.connections.load(Ordering::SeqCst), 1);
}

fn handle_reconnect_frame(frame: &Value, agent_id: &str) -> Vec<Value> {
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
                "directory": { "self": { "serverId": "srv_local", "label": "local" }, "hosts": [] }
            }),
        )],
        Some("fetch_agents_request") => vec![session_frame(
            "fetch_agents_response",
            &json!({
                "requestId": req_id,
                "entries": [{ "agent": { "id": agent_id, "status": "running", "pendingPermissionCount": 0 } }]
            }),
        )],
        Some("agent.timeline.set_subscription.request") => vec![session_frame(
            "agent_stream",
            &json!({
                "agentId": agent_id,
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "Bash", "status": "running" }
                }
            }),
        )],
        _ => Vec::new(),
    }
}

#[tokio::test]
async fn live_presence_subscriber_reconnects_after_daemon_restart() {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .expect("bind reconnect mock listener");
    let port = listener.local_addr().expect("listener addr").port();
    let connections = Arc::new(AtomicUsize::new(0));
    let conn_counter = Arc::clone(&connections);
    let agent_id = "22222222-3333-4444-5555-666666666666";

    let server_task = tokio::spawn(async move {
        while let Ok((stream, _)) = listener.accept().await {
            let conn_num = conn_counter.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                let Ok(mut ws) = accept_async(stream).await else {
                    return;
                };
                if conn_num == 0 {
                    let _ = ws.close(None).await;
                    return;
                }
                while let Some(Ok(Message::Text(text))) = ws.next().await {
                    let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                        break;
                    };
                    for reply in handle_reconnect_frame(&frame, agent_id) {
                        if ws
                            .send(Message::Text(reply.to_string().into()))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                }
            });
        }
    });

    let store = Arc::new(LivePresenceStore::new());
    let subscriber = tokio::spawn(run_live_presence_subscriber(port, Arc::clone(&store)));

    let mut reconnected = false;
    for _ in 0..160 {
        let snap = store.snapshot_at(now_unix_secs());
        if snap
            .lookup(Some(agent_id), None, None)
            .is_some_and(|e| e.live_phase == Some(LiveWorkerPhase::Testing))
        {
            reconnected = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }

    subscriber.abort();
    server_task.abort();
    assert!(
        reconnected,
        "subscriber must reconnect after restart and stream live Testing phase"
    );
    assert!(
        connections.load(Ordering::SeqCst) >= 2,
        "expected reconnect attempt after initial close"
    );
}
