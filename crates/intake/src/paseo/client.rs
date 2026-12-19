//! Native async Paseo WebSocket client with correlated RPCs and remote host tunneling.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::Value;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};
use uuid::Uuid;

use super::protocol::{
    AgentDetail, AgentSnapshot, ArchiveAgentParams, ArchiveAgentRequest, ArchiveAgentResponse,
    CreateAgentParams, CreateAgentRequest, CreateAgentResponse, FetchAgentRequest,
    FetchAgentResponse, FetchTimelineRequest, HelloMessage, HostDirectory, HostsListRequest,
    HostsListResponse, HostsRouteCloseRequest, HostsRouteClosedPayload, HostsRouteFramePayload,
    HostsRouteFrameRequest, HostsRouteOpenRequest, HostsRouteOpenResponse, ListAgentsRequest,
    ListAgentsResponse, RawTimelinePage, RpcErrorPayload, SendAgentMessageParams,
    SendAgentMessageRequest, SendAgentMessageResponse, ServerInfo, SessionInboundEnvelope,
    TimelineCursor, WsOutboundEnvelope,
};

/// Maximum duration allowed for WebSocket connect and `hello`/`server_info` handshake.
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(4);

/// Maximum duration allowed for any single correlated Paseo RPC call.
pub const RPC_TIMEOUT: Duration = Duration::from_secs(10);

const CLOSE_TIMEOUT: Duration = Duration::from_secs(2);
const MAX_WS_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

/// Errors returned by [`PaseoClient`] and [`PaseoRoute`].
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum PaseoClientError {
    /// Invalid WebSocket port or URL input.
    #[error("invalid Paseo endpoint: {0}")]
    InvalidEndpoint(String),
    /// Handshake or RPC exceeded its configured deadline.
    #[error("Paseo operation timed out: {0}")]
    Timeout(&'static str),
    /// Underlying WebSocket transport error.
    #[error("Paseo WebSocket transport error: {0}")]
    WebSocket(#[from] tokio_tungstenite::tungstenite::Error),
    /// Failed to serialize or deserialize a protocol message.
    #[error("Paseo JSON codec error: {0}")]
    Json(#[from] serde_json::Error),
    /// Server explicitly rejected the `hello` handshake.
    #[error("Paseo handshake rejected: {reason}")]
    HelloRejected {
        /// Rejection reason reported by the daemon.
        reason: String,
    },
    /// Daemon returned an `rpc_error` or rejected an RPC response.
    #[error("Paseo RPC failed: {message}")]
    Rpc {
        /// Human-readable error text from the daemon.
        message: String,
        /// Optional machine-readable error code.
        code: Option<String>,
    },
    /// Remote host tunnel closed unexpectedly.
    #[error("Paseo host route closed ({code}): {message}")]
    RouteClosed {
        /// Close reason code from `hosts.route.closed`.
        code: String,
        /// Human-readable close message.
        message: String,
    },
    /// Unexpected EOF or close frame before receiving the expected reply.
    #[error("Paseo WebSocket closed unexpectedly")]
    Closed,
    /// Protocol invariant violation.
    #[error("Paseo protocol error: {0}")]
    Protocol(String),
}

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Async WebSocket client connected to a local Paseo daemon.
pub struct PaseoClient {
    stream: WsStream,
    server_info: ServerInfo,
}

impl fmt::Debug for PaseoClient {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaseoClient")
            .field("server_id", &self.server_info.server_id)
            .finish_non_exhaustive()
    }
}

/// Tunneled Paseo session over a `hosts.route.*` channel to a remote peer daemon.
pub struct PaseoRoute<'a> {
    client: &'a mut PaseoClient,
    route_id: String,
    server_info: ServerInfo,
}

impl fmt::Debug for PaseoRoute<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PaseoRoute")
            .field("route_id", &self.route_id)
            .field("server_id", &self.server_info.server_id)
            .finish_non_exhaustive()
    }
}

trait FrameTransport {
    fn send_text<'a>(
        &'a mut self,
        text: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), PaseoClientError>> + Send + 'a>>;

    fn recv_envelope<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn Future<Output = Result<WsOutboundEnvelope, PaseoClientError>> + Send + 'a>>;
}

impl FrameTransport for WsStream {
    fn send_text<'a>(
        &'a mut self,
        text: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), PaseoClientError>> + Send + 'a>> {
        Box::pin(async move {
            self.send(Message::Text(text.into())).await?;
            Ok(())
        })
    }

    fn recv_envelope<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn Future<Output = Result<WsOutboundEnvelope, PaseoClientError>> + Send + 'a>>
    {
        Box::pin(async move {
            loop {
                let Some(next) = self.next().await else {
                    return Err(PaseoClientError::Closed);
                };
                match next? {
                    Message::Text(text) => {
                        let envelope: WsOutboundEnvelope = serde_json::from_str(&text)?;
                        return Ok(envelope);
                    }
                    Message::Ping(payload) => {
                        self.send(Message::Pong(payload)).await?;
                    }
                    Message::Close(_) => return Err(PaseoClientError::Closed),
                    Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {}
                }
            }
        })
    }
}

struct RouteTransport<'a> {
    stream: &'a mut WsStream,
    route_id: &'a str,
}

impl FrameTransport for RouteTransport<'_> {
    fn send_text<'a>(
        &'a mut self,
        text: String,
    ) -> Pin<Box<dyn Future<Output = Result<(), PaseoClientError>> + Send + 'a>> {
        Box::pin(async move {
            let envelope = SessionInboundEnvelope::wrap(HostsRouteFrameRequest {
                msg_type: "hosts.route.frame.request",
                route_id: self.route_id,
                data: text,
                binary: false,
            });
            let encoded = serde_json::to_string(&envelope)?;
            self.stream.send_text(encoded).await
        })
    }

    fn recv_envelope<'a>(
        &'a mut self,
    ) -> Pin<Box<dyn Future<Output = Result<WsOutboundEnvelope, PaseoClientError>> + Send + 'a>>
    {
        Box::pin(async move {
            loop {
                match self.stream.recv_envelope().await? {
                    WsOutboundEnvelope::HelloRejected { reason } => {
                        return Err(PaseoClientError::HelloRejected { reason });
                    }
                    WsOutboundEnvelope::Session { message } => {
                        if message.msg_type == "hosts.route.frame" {
                            let frame: HostsRouteFramePayload =
                                serde_json::from_value(message.payload)?;
                            if frame.subscription_id != self.route_id {
                                continue;
                            }
                            if frame.binary {
                                return Err(PaseoClientError::Protocol(
                                    "unexpected binary route frame".to_owned(),
                                ));
                            }
                            let inner: WsOutboundEnvelope = serde_json::from_str(&frame.data)?;
                            return Ok(inner);
                        }
                        if message.msg_type == "hosts.route.closed" {
                            let closed: HostsRouteClosedPayload =
                                serde_json::from_value(message.payload)?;
                            if closed.subscription_id == self.route_id {
                                return Err(PaseoClientError::RouteClosed {
                                    code: closed.code,
                                    message: closed.message,
                                });
                            }
                        }
                    }
                    WsOutboundEnvelope::Pong {} | WsOutboundEnvelope::Other => {}
                }
            }
        })
    }
}

impl PaseoClient {
    /// Connect to `ws://127.0.0.1:<port>/ws` and complete the `hello`/`server_info` handshake.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on invalid port, timeout, transport failure, or handshake rejection.
    pub async fn connect_port(port: u16) -> Result<Self, PaseoClientError> {
        if port == 0 {
            return Err(PaseoClientError::InvalidEndpoint(
                "port must be between 1 and 65535".to_owned(),
            ));
        }
        Self::connect_url(&format!("ws://127.0.0.1:{port}/ws")).await
    }

    /// Connect to a Paseo WebSocket URL and complete the `hello`/`server_info` handshake.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on connect/handshake timeout, transport failure, or `hello.rejected`.
    pub async fn connect_url(url: &str) -> Result<Self, PaseoClientError> {
        let ws_config = WebSocketConfig::default()
            .max_message_size(Some(MAX_WS_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_WS_MESSAGE_BYTES));
        let connect_and_handshake = async {
            let (mut stream, _) = connect_async_with_config(url, Some(ws_config), false).await?;
            let server_info = perform_handshake(&mut stream).await?;
            Ok::<Self, PaseoClientError>(Self {
                stream,
                server_info,
            })
        };
        tokio::time::timeout(HANDSHAKE_TIMEOUT, connect_and_handshake)
            .await
            .map_err(|_| PaseoClientError::Timeout("handshake"))?
    }

    /// Server identifier reported by the connected daemon in `server_info`.
    pub fn server_id(&self) -> &str {
        &self.server_info.server_id
    }

    /// Full `server_info` payload returned during handshake.
    pub const fn server_info(&self) -> &ServerInfo {
        &self.server_info
    }

    /// List the local daemon and its connected peer hosts (`hosts.list.request`).
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on RPC timeout, protocol error, or daemon error.
    pub async fn list_hosts(&mut self) -> Result<HostDirectory, PaseoClientError> {
        let request_id = Uuid::new_v4().to_string();
        let request = HostsListRequest {
            msg_type: "hosts.list.request",
            request_id: request_id.clone(),
        };
        let response: HostsListResponse = correlated_rpc(
            &mut self.stream,
            &request_id,
            &request,
            "hosts.list.response",
        )
        .await?;
        if response.request_id != request_id {
            return Err(PaseoClientError::Protocol(
                "mismatched hosts.list.response requestId".to_owned(),
            ));
        }
        Ok(response.directory)
    }

    /// Open a tunneled session to a remote peer server and run the inner `hello`/`server_info` handshake.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] if route opening or inner handshake fails or times out.
    pub async fn open_host_route(
        &mut self,
        server_id: &str,
    ) -> Result<PaseoRoute<'_>, PaseoClientError> {
        let request_id = Uuid::new_v4().to_string();
        let request = HostsRouteOpenRequest {
            msg_type: "hosts.route.open.request",
            request_id: request_id.clone(),
            server_id,
            scope_id: Uuid::new_v4().to_string(),
        };
        let opened: HostsRouteOpenResponse = correlated_rpc(
            &mut self.stream,
            &request_id,
            &request,
            "hosts.route.open.response",
        )
        .await?;
        if opened.request_id != request_id || opened.route_id.trim().is_empty() {
            return Err(PaseoClientError::Protocol(
                "invalid hosts.route.open.response".to_owned(),
            ));
        }
        let route_id = opened.route_id;
        let inner_handshake = {
            let mut transport = RouteTransport {
                stream: &mut self.stream,
                route_id: &route_id,
            };
            tokio::time::timeout(HANDSHAKE_TIMEOUT, perform_handshake(&mut transport))
                .await
                .map_err(|_| PaseoClientError::Timeout("remote host handshake"))
        };
        match inner_handshake {
            Ok(Ok(server_info)) => Ok(PaseoRoute {
                client: self,
                route_id,
                server_info,
            }),
            Ok(Err(error)) => {
                let _ = send_route_close(&mut self.stream, &route_id).await;
                Err(error)
            }
            Err(timeout_err) => {
                let _ = send_route_close(&mut self.stream, &route_id).await;
                Err(timeout_err)
            }
        }
    }

    /// Fetch the current metadata snapshot for an agent (`fetch_agent_request`).
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, transport failure, or daemon error.
    pub async fn fetch_agent(
        &mut self,
        agent_id: &str,
    ) -> Result<Option<AgentSnapshot>, PaseoClientError> {
        Ok(self.fetch_agent_detail(agent_id).await?.map(Into::into))
    }

    /// Fetch the extended metadata snapshot for an agent (`fetch_agent_request`), including
    /// active-turn, error, and label fields.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, transport failure, or daemon error.
    pub async fn fetch_agent_detail(
        &mut self,
        agent_id: &str,
    ) -> Result<Option<AgentDetail>, PaseoClientError> {
        fetch_agent_detail_over(&mut self.stream, agent_id).await
    }

    /// List visible agents on the connected daemon (`fetch_agents_request`).
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, transport failure, or daemon error.
    pub async fn list_agents_detail(&mut self) -> Result<Vec<AgentDetail>, PaseoClientError> {
        list_agents_detail_over(&mut self.stream).await
    }

    /// Fetch an incremental `after` timeline page for an agent (`fetch_agent_timeline_request`).
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, transport failure, or daemon RPC error.
    pub async fn fetch_timeline(
        &mut self,
        agent_id: &str,
        after_cursor: Option<&TimelineCursor>,
        limit: u32,
    ) -> Result<RawTimelinePage, PaseoClientError> {
        fetch_timeline_over(&mut self.stream, agent_id, "after", after_cursor, limit).await
    }

    /// Fetch the newest `before` timeline entries for an agent (`fetch_agent_timeline_request`).
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, transport failure, or daemon RPC error.
    pub async fn fetch_timeline_tail(
        &mut self,
        agent_id: &str,
        limit: u32,
    ) -> Result<RawTimelinePage, PaseoClientError> {
        fetch_timeline_over(&mut self.stream, agent_id, "before", None, limit).await
    }

    /// Create a new agent session (`create_agent_request`) with optional idempotency key.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] if the RPC fails, times out, or the daemon returns an error.
    pub async fn create_agent(
        &mut self,
        params: &CreateAgentParams,
    ) -> Result<CreateAgentResponse, PaseoClientError> {
        create_agent_over(&mut self.stream, params).await
    }

    /// Archive an agent session (`archive_agent_request`).
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] if the RPC fails, times out, or the daemon returns an error.
    pub async fn archive_agent(
        &mut self,
        params: &ArchiveAgentParams,
    ) -> Result<ArchiveAgentResponse, PaseoClientError> {
        archive_agent_over(&mut self.stream, params).await
    }

    /// Send a user or agent message to an agent (`send_agent_message_request`).
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] if the RPC fails, times out, or is rejected (`accepted == false`).
    pub async fn send_agent_message(
        &mut self,
        params: &SendAgentMessageParams,
    ) -> Result<SendAgentMessageResponse, PaseoClientError> {
        send_agent_message_over(&mut self.stream, params).await
    }

    /// Gracefully close the WebSocket connection.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] if sending the close frame fails.
    pub async fn close(mut self) -> Result<(), PaseoClientError> {
        let _ = tokio::time::timeout(CLOSE_TIMEOUT, self.stream.close(None)).await;
        Ok(())
    }
}

impl PaseoRoute<'_> {
    /// Route identifier assigned by the managing daemon.
    pub fn route_id(&self) -> &str {
        &self.route_id
    }

    /// Server identifier reported by the remote peer's `server_info`.
    pub fn server_id(&self) -> &str {
        &self.server_info.server_id
    }

    /// Fetch an agent snapshot on the tunneled remote host.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, route closure, or daemon error.
    pub async fn fetch_agent(
        &mut self,
        agent_id: &str,
    ) -> Result<Option<AgentSnapshot>, PaseoClientError> {
        Ok(self.fetch_agent_detail(agent_id).await?.map(Into::into))
    }

    /// Fetch an extended agent snapshot on the tunneled remote host.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, route closure, or daemon error.
    pub async fn fetch_agent_detail(
        &mut self,
        agent_id: &str,
    ) -> Result<Option<AgentDetail>, PaseoClientError> {
        let mut transport = RouteTransport {
            stream: &mut self.client.stream,
            route_id: &self.route_id,
        };
        fetch_agent_detail_over(&mut transport, agent_id).await
    }

    /// List visible agents on the tunneled remote host (`fetch_agents_request`).
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, route closure, or daemon error.
    pub async fn list_agents_detail(&mut self) -> Result<Vec<AgentDetail>, PaseoClientError> {
        let mut transport = RouteTransport {
            stream: &mut self.client.stream,
            route_id: &self.route_id,
        };
        list_agents_detail_over(&mut transport).await
    }

    /// Fetch an incremental `after` timeline page on the tunneled remote host.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, route closure, or daemon error.
    pub async fn fetch_timeline(
        &mut self,
        agent_id: &str,
        after_cursor: Option<&TimelineCursor>,
        limit: u32,
    ) -> Result<RawTimelinePage, PaseoClientError> {
        let mut transport = RouteTransport {
            stream: &mut self.client.stream,
            route_id: &self.route_id,
        };
        fetch_timeline_over(&mut transport, agent_id, "after", after_cursor, limit).await
    }

    /// Fetch the newest `before` timeline entries on the tunneled remote host.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, route closure, or daemon error.
    pub async fn fetch_timeline_tail(
        &mut self,
        agent_id: &str,
        limit: u32,
    ) -> Result<RawTimelinePage, PaseoClientError> {
        let mut transport = RouteTransport {
            stream: &mut self.client.stream,
            route_id: &self.route_id,
        };
        fetch_timeline_over(&mut transport, agent_id, "before", None, limit).await
    }

    /// Create an agent session on the tunneled remote host.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, route closure, or daemon error.
    pub async fn create_agent(
        &mut self,
        params: &CreateAgentParams,
    ) -> Result<CreateAgentResponse, PaseoClientError> {
        let mut transport = RouteTransport {
            stream: &mut self.client.stream,
            route_id: &self.route_id,
        };
        create_agent_over(&mut transport, params).await
    }

    /// Archive an agent session on the tunneled remote host.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, route closure, or daemon error.
    pub async fn archive_agent(
        &mut self,
        params: &ArchiveAgentParams,
    ) -> Result<ArchiveAgentResponse, PaseoClientError> {
        let mut transport = RouteTransport {
            stream: &mut self.client.stream,
            route_id: &self.route_id,
        };
        archive_agent_over(&mut transport, params).await
    }

    /// Send a message to an agent on the tunneled remote host.
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] on timeout, route closure, or rejection.
    pub async fn send_agent_message(
        &mut self,
        params: &SendAgentMessageParams,
    ) -> Result<SendAgentMessageResponse, PaseoClientError> {
        let mut transport = RouteTransport {
            stream: &mut self.client.stream,
            route_id: &self.route_id,
        };
        send_agent_message_over(&mut transport, params).await
    }

    /// Close the tunneled host route (`hosts.route.close.request`).
    ///
    /// # Errors
    /// Returns [`PaseoClientError`] if writing the close request fails.
    pub async fn close(self) -> Result<(), PaseoClientError> {
        send_route_close(&mut self.client.stream, &self.route_id).await
    }
}

async fn send_route_close(stream: &mut WsStream, route_id: &str) -> Result<(), PaseoClientError> {
    let envelope = SessionInboundEnvelope::wrap(HostsRouteCloseRequest {
        msg_type: "hosts.route.close.request",
        route_id,
    });
    let encoded = serde_json::to_string(&envelope)?;
    tokio::time::timeout(CLOSE_TIMEOUT, stream.send_text(encoded))
        .await
        .map_err(|_| PaseoClientError::Timeout("route close"))?
}

async fn perform_handshake<T: FrameTransport>(
    transport: &mut T,
) -> Result<ServerInfo, PaseoClientError> {
    let hello = HelloMessage::new_cli(&Uuid::new_v4().to_string());
    let encoded = serde_json::to_string(&hello)?;
    transport.send_text(encoded).await?;
    loop {
        match transport.recv_envelope().await? {
            WsOutboundEnvelope::HelloRejected { reason } => {
                return Err(PaseoClientError::HelloRejected { reason });
            }
            WsOutboundEnvelope::Session { message } if message.msg_type == "status" => {
                if message.payload.get("status").and_then(Value::as_str) != Some("server_info") {
                    continue;
                }
                let info: ServerInfo = serde_json::from_value(message.payload)?;
                if info.server_id.trim().is_empty() {
                    return Err(PaseoClientError::Protocol(
                        "server_info omitted serverId".to_owned(),
                    ));
                }
                return Ok(info);
            }
            WsOutboundEnvelope::Session { .. }
            | WsOutboundEnvelope::Pong {}
            | WsOutboundEnvelope::Other => {}
        }
    }
}

async fn correlated_rpc<T, Req, Resp>(
    transport: &mut T,
    request_id: &str,
    request: &Req,
    expected_type: &str,
) -> Result<Resp, PaseoClientError>
where
    T: FrameTransport,
    Req: Serialize,
    Resp: DeserializeOwned,
{
    correlated_rpc_matching(transport, request_id, request, |msg_type, _| {
        msg_type == expected_type
    })
    .await
}

async fn correlated_rpc_matching<T, Req, Resp, Match>(
    transport: &mut T,
    request_id: &str,
    request: &Req,
    mut matches: Match,
) -> Result<Resp, PaseoClientError>
where
    T: FrameTransport,
    Req: Serialize,
    Resp: DeserializeOwned,
    Match: FnMut(&str, &Value) -> bool,
{
    let encoded = serde_json::to_string(&SessionInboundEnvelope::wrap(request))?;
    let call = async {
        transport.send_text(encoded).await?;
        loop {
            match transport.recv_envelope().await? {
                WsOutboundEnvelope::HelloRejected { reason } => {
                    return Err(PaseoClientError::HelloRejected { reason });
                }
                WsOutboundEnvelope::Session { message } => {
                    if message.msg_type == "rpc_error" {
                        if let Ok(err) = serde_json::from_value::<RpcErrorPayload>(message.payload)
                            && err.request_id == request_id
                        {
                            return Err(PaseoClientError::Rpc {
                                message: err.error,
                                code: err.code,
                            });
                        }
                    } else if matches(&message.msg_type, &message.payload)
                        && message.payload.get("requestId").and_then(Value::as_str)
                            == Some(request_id)
                    {
                        let parsed: Resp = serde_json::from_value(message.payload)?;
                        return Ok(parsed);
                    }
                }
                WsOutboundEnvelope::Pong {} | WsOutboundEnvelope::Other => {}
            }
        }
    };
    tokio::time::timeout(RPC_TIMEOUT, call)
        .await
        .map_err(|_| PaseoClientError::Timeout("rpc"))?
}

async fn list_agents_detail_over<T: FrameTransport>(
    transport: &mut T,
) -> Result<Vec<AgentDetail>, PaseoClientError> {
    let request_id = Uuid::new_v4().to_string();
    let request = ListAgentsRequest {
        msg_type: "fetch_agents_request",
        request_id: request_id.clone(),
    };
    let response: ListAgentsResponse =
        correlated_rpc(transport, &request_id, &request, "fetch_agents_response").await?;
    if response.request_id != request_id {
        return Err(PaseoClientError::Protocol(
            "mismatched fetch_agents_response requestId".to_owned(),
        ));
    }
    Ok(response.entries.into_iter().map(|e| e.agent).collect())
}

async fn fetch_agent_detail_over<T: FrameTransport>(
    transport: &mut T,
    agent_id: &str,
) -> Result<Option<AgentDetail>, PaseoClientError> {
    let request_id = Uuid::new_v4().to_string();
    let request = FetchAgentRequest {
        msg_type: "fetch_agent_request",
        request_id: request_id.clone(),
        agent_id,
    };
    let response: FetchAgentResponse =
        correlated_rpc(transport, &request_id, &request, "fetch_agent_response").await?;
    if response.request_id != request_id {
        return Err(PaseoClientError::Protocol(
            "mismatched fetch_agent_response requestId".to_owned(),
        ));
    }
    if let Some(error) = response.error.filter(|msg| !msg.is_empty()) {
        return Err(PaseoClientError::Rpc {
            message: error,
            code: None,
        });
    }
    Ok(response.agent)
}

async fn create_agent_over<T: FrameTransport>(
    transport: &mut T,
    params: &CreateAgentParams,
) -> Result<CreateAgentResponse, PaseoClientError> {
    let request_id = Uuid::new_v4().to_string();
    let request = CreateAgentRequest {
        msg_type: "create_agent_request",
        request_id: request_id.clone(),
        agent_id: params.agent_id.as_deref(),
        idempotency_key: params.idempotency_key.as_deref(),
        workspace_id: params.workspace_id.as_deref(),
        config: &params.config,
        labels: &params.labels,
        initial_prompt: params.initial_prompt.as_deref(),
    };
    let response: CreateAgentResponse =
        correlated_rpc_matching(transport, &request_id, &request, |msg_type, payload| {
            msg_type == "create_agent_response"
                || (msg_type == "status"
                    && matches!(
                        payload.get("status").and_then(Value::as_str),
                        Some("agent_created" | "agent_create_failed")
                    ))
        })
        .await?;
    if response.request_id != request_id {
        return Err(PaseoClientError::Protocol(
            "mismatched create_agent_response requestId".to_owned(),
        ));
    }
    if let Some(error) = response
        .error
        .as_deref()
        .filter(|msg| !msg.trim().is_empty())
    {
        return Err(PaseoClientError::Rpc {
            message: error.to_owned(),
            code: response.error_code.clone(),
        });
    }
    if response.status.as_deref() == Some("agent_create_failed") {
        return Err(PaseoClientError::Rpc {
            message: "agent creation failed".to_owned(),
            code: response.error_code,
        });
    }
    Ok(response)
}

async fn archive_agent_over<T: FrameTransport>(
    transport: &mut T,
    params: &ArchiveAgentParams,
) -> Result<ArchiveAgentResponse, PaseoClientError> {
    let request_id = Uuid::new_v4().to_string();
    let request = ArchiveAgentRequest {
        msg_type: "archive_agent_request",
        request_id: request_id.clone(),
        agent_id: &params.agent_id,
        force: params.force,
    };
    let response: ArchiveAgentResponse =
        correlated_rpc_matching(transport, &request_id, &request, |msg_type, _| {
            msg_type == "archive_agent_response" || msg_type == "agent_archived"
        })
        .await?;
    if response.request_id != request_id {
        return Err(PaseoClientError::Protocol(
            "mismatched archive_agent_response requestId".to_owned(),
        ));
    }
    if let Some(error) = response
        .error
        .as_deref()
        .filter(|msg| !msg.trim().is_empty())
    {
        return Err(PaseoClientError::Rpc {
            message: error.to_owned(),
            code: None,
        });
    }
    Ok(response)
}

async fn fetch_timeline_over<T: FrameTransport>(
    transport: &mut T,
    agent_id: &str,
    direction: &'static str,
    cursor: Option<&TimelineCursor>,
    limit: u32,
) -> Result<RawTimelinePage, PaseoClientError> {
    let request_id = Uuid::new_v4().to_string();
    let request = FetchTimelineRequest {
        msg_type: "fetch_agent_timeline_request",
        request_id: request_id.clone(),
        agent_id,
        direction,
        cursor,
        limit,
    };
    let page: RawTimelinePage = correlated_rpc(
        transport,
        &request_id,
        &request,
        "fetch_agent_timeline_response",
    )
    .await?;
    if page.request_id != request_id {
        return Err(PaseoClientError::Protocol(
            "mismatched fetch_agent_timeline_response requestId".to_owned(),
        ));
    }
    Ok(page)
}

async fn send_agent_message_over<T: FrameTransport>(
    transport: &mut T,
    params: &SendAgentMessageParams,
) -> Result<SendAgentMessageResponse, PaseoClientError> {
    let request_id = Uuid::new_v4().to_string();
    let message_id = params
        .message_id
        .clone()
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let request = SendAgentMessageRequest {
        msg_type: "send_agent_message_request",
        request_id: request_id.clone(),
        agent_id: &params.agent_id,
        text: &params.text,
        source_agent_id: params.source_agent_id.as_deref(),
        source_agent_server_id: params.source_agent_server_id.as_deref(),
        message_id,
        active_turn_behavior: params.active_turn_behavior,
    };
    let response: SendAgentMessageResponse = correlated_rpc(
        transport,
        &request_id,
        &request,
        "send_agent_message_response",
    )
    .await?;
    if response.request_id != request_id {
        return Err(PaseoClientError::Protocol(
            "mismatched send_agent_message_response requestId".to_owned(),
        ));
    }
    if !response.accepted {
        return Err(PaseoClientError::Rpc {
            message: response
                .error
                .unwrap_or_else(|| "sendAgentMessage rejected".to_owned()),
            code: None,
        });
    }
    Ok(response)
}
