//! Paseo WebSocket protocol v1 wire types and envelopes.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Protocol version spoken by the native Paseo WebSocket client.
pub(crate) const PROTOCOL_VERSION: u32 = 1;

/// Client capabilities advertised during the Paseo `hello` handshake.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub(crate) struct HelloCapabilities {
    pub(crate) binary_chunking_v1: bool,
    pub(crate) all_providers: bool,
}

/// Outbound `hello` frame initiating a Paseo WebSocket session.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HelloMessage {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) client_id: String,
    pub(crate) client_type: &'static str,
    pub(crate) protocol_version: u32,
    pub(crate) capabilities: HelloCapabilities,
}

impl HelloMessage {
    /// Construct a CLI `hello` message with a fresh `paseo-rust-<uuid>` client ID.
    pub(crate) fn new_cli(client_uuid: &str) -> Self {
        Self {
            msg_type: "hello",
            client_id: format!("paseo-rust-{client_uuid}"),
            client_type: "cli",
            protocol_version: PROTOCOL_VERSION,
            capabilities: HelloCapabilities {
                binary_chunking_v1: false,
                all_providers: true,
            },
        }
    }
}

/// Outbound session envelope wrapping a daemon RPC request.
#[derive(Debug, Serialize)]
pub(crate) struct SessionInboundEnvelope<T: Serialize> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) message: T,
}

impl<T: Serialize> SessionInboundEnvelope<T> {
    /// Wrap a session message inside `{"type":"session","message":...}`.
    pub(crate) const fn wrap(message: T) -> Self {
        Self {
            msg_type: "session",
            message,
        }
    }
}

/// Decoded inbound WebSocket frame from a Paseo daemon.
#[derive(Debug, Deserialize)]
#[serde(tag = "type")]
pub(crate) enum WsOutboundEnvelope {
    /// Session-scoped daemon message.
    #[serde(rename = "session")]
    Session {
        /// Inner session message payload.
        message: SessionOutboundMessage,
    },
    /// Handshake rejection from the daemon.
    #[serde(rename = "hello.rejected")]
    HelloRejected {
        /// Machine-readable rejection reason.
        reason: String,
    },
    /// Heartbeat pong frame.
    #[serde(rename = "pong")]
    Pong {},
    /// Any other top-level frame type ignored by this client.
    #[serde(other)]
    Other,
}

/// Generic session-level message sent by a Paseo daemon.
#[derive(Debug, Deserialize)]
pub(crate) struct SessionOutboundMessage {
    #[serde(rename = "type")]
    pub(crate) msg_type: String,
    #[serde(default)]
    pub(crate) payload: Value,
}

/// Identity metadata returned by a Paseo daemon in `status` (`server_info`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerInfo {
    /// Status tag (must equal `"server_info"`).
    pub status: String,
    /// Stable Paseo server identifier.
    pub server_id: String,
    /// Optional daemon protocol version.
    #[serde(default)]
    pub protocol_version: Option<i64>,
    /// Optional daemon hostname.
    #[serde(default)]
    pub hostname: Option<String>,
    /// Optional daemon version string.
    #[serde(default)]
    pub version: Option<String>,
}

/// Correlated RPC error payload returned by a Paseo daemon.
#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct RpcErrorPayload {
    pub(crate) request_id: String,
    #[serde(default)]
    pub(crate) error: String,
    #[serde(default)]
    pub(crate) code: Option<String>,
}

/// Local daemon entry inside a host directory response.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSelf {
    /// Server identifier of the directly connected daemon.
    pub server_id: String,
    /// Human-readable label of the local daemon.
    #[serde(default)]
    pub label: String,
}

/// Connected peer host summary returned by `hosts.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostSummary {
    /// Registration identifier for this host entry.
    #[serde(default)]
    pub registration_id: String,
    /// Remote server identifier once resolved.
    #[serde(default)]
    pub server_id: Option<String>,
    /// Optional operator label.
    #[serde(default)]
    pub label: Option<String>,
    /// Current connection status (e.g. `"online"`, `"offline"`).
    pub status: String,
}

/// Host directory returned by `hosts.list.response`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HostDirectory {
    /// Directly connected daemon identity.
    #[serde(rename = "self")]
    pub self_host: HostSelf,
    /// Connected peer hosts known to this daemon.
    #[serde(default)]
    pub hosts: Vec<HostSummary>,
}

/// Request payload for `hosts.list.request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostsListRequest {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
}

/// Response payload for `hosts.list.response`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostsListResponse {
    pub(crate) request_id: String,
    pub(crate) directory: HostDirectory,
}

/// Request payload for `hosts.route.open.request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostsRouteOpenRequest<'a> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
    pub(crate) server_id: &'a str,
    pub(crate) scope_id: String,
}

/// Response payload for `hosts.route.open.response`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostsRouteOpenResponse {
    pub(crate) request_id: String,
    pub(crate) route_id: String,
}

/// Outbound tunneled JSON frame (`hosts.route.frame.request`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostsRouteFrameRequest<'a> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) route_id: &'a str,
    pub(crate) data: String,
    pub(crate) binary: bool,
}

/// Inbound tunneled JSON frame (`hosts.route.frame`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostsRouteFramePayload {
    pub(crate) subscription_id: String,
    pub(crate) data: String,
    #[serde(default)]
    pub(crate) binary: bool,
}

/// Inbound tunnel close notification (`hosts.route.closed`).
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostsRouteClosedPayload {
    pub(crate) subscription_id: String,
    #[serde(default)]
    pub(crate) code: String,
    #[serde(default)]
    pub(crate) message: String,
}

/// Outbound tunnel close request (`hosts.route.close.request`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct HostsRouteCloseRequest<'a> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) route_id: &'a str,
}

/// Agent metadata snapshot returned by `fetch_agent_response`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentSnapshot {
    /// Stable agent identifier.
    pub id: String,
    /// Current runtime status (`idle`, `running`, `error`, `stopped`, ...).
    pub status: String,
    /// Pending permission prompts blocking the agent.
    #[serde(default)]
    pub pending_permissions: Vec<Value>,
    /// Optional provider name.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional archive timestamp when archived.
    #[serde(default)]
    pub archived_at: Option<String>,
}

/// Detailed agent snapshot decoded from `fetch_agent_response` or `create_agent_response`.
///
/// Extends [`AgentSnapshot`] with active-turn, error, and label metadata needed by
/// [`super::PaseoCoordinatorRuntime`] without altering existing callers of [`AgentSnapshot`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AgentDetail {
    /// Stable agent identifier.
    pub id: String,
    /// Current runtime status (`idle`, `running`, `error`, `stopped`, ...).
    pub status: String,
    /// Pending permission prompts blocking the agent.
    #[serde(default)]
    pub pending_permissions: Vec<Value>,
    /// Optional provider name.
    #[serde(default)]
    pub provider: Option<String>,
    /// Optional model identifier.
    #[serde(default)]
    pub model: Option<String>,
    /// Optional working directory path.
    #[serde(default)]
    pub cwd: Option<String>,
    /// Optional workspace identifier.
    #[serde(default)]
    pub workspace_id: Option<String>,
    /// Optional active permission mode identifier.
    #[serde(default)]
    pub current_mode_id: Option<String>,
    /// Optional active turn payload while a turn is running.
    #[serde(default)]
    pub active_turn: Option<Value>,
    /// Optional last error text reported by the daemon.
    #[serde(default)]
    pub last_error: Option<String>,
    /// Optional error text field reported by some daemon versions.
    #[serde(default)]
    pub error: Option<String>,
    /// Optional error message field reported by some daemon versions.
    #[serde(default)]
    pub error_message: Option<String>,
    /// Optional archive timestamp when archived.
    #[serde(default)]
    pub archived_at: Option<String>,
    /// Key-value labels attached to the agent (for example `coordTransfer`).
    #[serde(default)]
    pub labels: BTreeMap<String, String>,
}

impl AgentDetail {
    /// First non-empty error string reported on this agent snapshot, if any.
    pub fn error_text(&self) -> Option<&str> {
        [
            self.last_error.as_deref(),
            self.error.as_deref(),
            self.error_message.as_deref(),
        ]
        .into_iter()
        .flatten()
        .map(str::trim)
        .find(|s| !s.is_empty())
    }

    /// Whether the daemon has marked this agent as archived.
    pub fn is_archived(&self) -> bool {
        self.archived_at
            .as_deref()
            .is_some_and(|s| !s.trim().is_empty())
    }
}

impl From<AgentDetail> for AgentSnapshot {
    fn from(detail: AgentDetail) -> Self {
        Self {
            id: detail.id,
            status: detail.status,
            pending_permissions: detail.pending_permissions,
            provider: detail.provider,
            archived_at: detail.archived_at,
        }
    }
}

/// Request payload for `fetch_agent_request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FetchAgentRequest<'a> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
    pub(crate) agent_id: &'a str,
}

/// Response payload for `fetch_agent_response`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FetchAgentResponse {
    pub(crate) request_id: String,
    #[serde(default)]
    pub(crate) agent: Option<AgentDetail>,
    #[serde(default)]
    pub(crate) error: Option<String>,
}

/// One-shot (non-subscribing) request payload for `fetch_agents_request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListAgentsRequest {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
}

/// Single agent entry returned in `fetch_agents_response.entries`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListAgentEntry {
    pub(crate) agent: AgentDetail,
}

/// One-shot response payload for `fetch_agents_response`.
#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ListAgentsResponse {
    pub(crate) request_id: String,
    #[serde(default)]
    pub(crate) entries: Vec<ListAgentEntry>,
}

/// Agent creation configuration block sent inside `create_agent_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentConfig {
    /// Provider name (for example `"claude"`).
    pub provider: String,
    /// Working directory path for the new agent.
    pub cwd: String,
    /// Optional model identifier.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    /// Optional thinking option identifier (`thinkingOptionId`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub thinking_option_id: Option<String>,
    /// Optional permission mode identifier (`modeId`).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mode_id: Option<String>,
    /// Optional human-readable session title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
}

/// Parameters for `create_agent_request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateAgentParams {
    /// Optional deterministic agent identifier paired with `idempotency_key`.
    pub agent_id: Option<String>,
    /// Optional idempotency key for daemon-side spawn deduplication.
    pub idempotency_key: Option<String>,
    /// Optional Paseo workspace identifier.
    pub workspace_id: Option<String>,
    /// Provider, working directory, model, thinking, mode, and title settings.
    pub config: CreateAgentConfig,
    /// Optional key-value labels attached to the agent.
    pub labels: BTreeMap<String, String>,
    /// Optional initial prompt delivered immediately upon agent creation.
    pub initial_prompt: Option<String>,
}

/// Wire request for `create_agent_request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct CreateAgentRequest<'a> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) agent_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) idempotency_key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) workspace_id: Option<&'a str>,
    pub(crate) config: &'a CreateAgentConfig,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) labels: &'a BTreeMap<String, String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) initial_prompt: Option<&'a str>,
}

/// Response payload for `create_agent_response` or Paseo `status` (`agent_created` / `agent_create_failed`).
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreateAgentResponse {
    /// Correlated request identifier.
    #[serde(default)]
    pub request_id: String,
    /// Optional status tag (`agent_created` or `agent_create_failed`).
    #[serde(default)]
    pub status: Option<String>,
    /// Created agent snapshot when included by the daemon.
    #[serde(default)]
    pub agent: Option<AgentDetail>,
    /// Optional top-level `agentId` returned by the daemon.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// Optional top-level `id` returned by the daemon.
    #[serde(default)]
    pub id: Option<String>,
    /// Optional daemon error string.
    #[serde(default)]
    pub error: Option<String>,
    /// Optional daemon error code.
    #[serde(default)]
    pub error_code: Option<String>,
}

impl CreateAgentResponse {
    /// Resolve the created agent identifier from `agent.id`, `agent_id`, or `id`.
    pub fn resolved_agent_id(&self) -> Option<&str> {
        self.agent
            .as_ref()
            .map(|a| a.id.as_str())
            .or(self.agent_id.as_deref())
            .or(self.id.as_deref())
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }
}

/// Parameters for `archive_agent_request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ArchiveAgentParams {
    /// Target agent identifier to archive.
    pub agent_id: String,
    /// Whether to force archival even while a turn is active.
    pub force: bool,
}

/// Wire request for `archive_agent_request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct ArchiveAgentRequest<'a> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
    pub(crate) agent_id: &'a str,
    pub(crate) force: bool,
}

/// Response payload for `archive_agent_response` or Paseo `agent_archived`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArchiveAgentResponse {
    /// Correlated request identifier.
    #[serde(default)]
    pub request_id: String,
    /// Archived agent identifier when returned.
    #[serde(default)]
    pub agent_id: Option<String>,
    /// Optional confirmation flag returned by the daemon.
    #[serde(default)]
    pub archived: Option<bool>,
    /// Optional archive timestamp returned by Paseo `agent_archived`.
    #[serde(default)]
    pub archived_at: Option<String>,
    /// Optional daemon error string.
    #[serde(default)]
    pub error: Option<String>,
}

/// Cursor addressing a specific epoch and sequence number in an agent timeline.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineCursor {
    /// Timeline epoch identifier.
    pub epoch: String,
    /// Sequence number within `epoch`.
    pub seq: i64,
}

/// Request payload for `fetch_agent_timeline_request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FetchTimelineRequest<'a> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
    pub(crate) agent_id: &'a str,
    pub(crate) direction: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) cursor: Option<&'a TimelineCursor>,
    pub(crate) limit: u32,
}

/// Discontinuity flags returned on a Paseo timeline page.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimelineDiscontinuityFlags {
    /// Whether the timeline epoch reset.
    #[serde(default)]
    pub reset: bool,
    /// Whether the supplied cursor was stale.
    #[serde(default)]
    pub stale_cursor: bool,
    /// Whether the daemon detected a history gap.
    #[serde(default)]
    pub gap: bool,
}

/// Raw timeline item payload inside a timeline entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawTimelineItem {
    /// Event kind (e.g. `user_message`, `tool_call`, `assistant_message`).
    #[serde(rename = "type", default)]
    pub item_type: Option<String>,
    /// Message text when present.
    #[serde(default)]
    pub text: Option<String>,
}

/// Single entry returned inside `fetch_agent_timeline_response.entries`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawTimelineEntry {
    /// Starting sequence number of this entry.
    #[serde(default)]
    pub seq_start: Option<i64>,
    /// Optional ending sequence number when an entry spans multiple events.
    #[serde(default)]
    pub seq_end: Option<i64>,
    /// Event payload.
    #[serde(default)]
    pub item: Option<RawTimelineItem>,
    /// RFC 3339 timestamp recorded by the daemon.
    #[serde(default)]
    pub timestamp: Option<String>,
}

/// Raw timeline page returned by `fetch_agent_timeline_response`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RawTimelinePage {
    /// Correlated request identifier.
    #[serde(default)]
    pub request_id: String,
    /// Agent identifier reported by the daemon.
    #[serde(default)]
    pub agent_id: String,
    /// Optional refreshed agent snapshot.
    #[serde(default)]
    pub agent: Option<AgentSnapshot>,
    /// Timeline epoch identifier.
    #[serde(default)]
    pub epoch: String,
    /// Discontinuity markers (`reset`, `staleCursor`, `gap`).
    #[serde(flatten)]
    pub flags: TimelineDiscontinuityFlags,
    /// Inclusive starting cursor for this page.
    #[serde(default)]
    pub start_cursor: Option<TimelineCursor>,
    /// Inclusive ending cursor for this page.
    #[serde(default)]
    pub end_cursor: Option<TimelineCursor>,
    /// Whether newer entries remain beyond `end_cursor`.
    #[serde(default)]
    pub has_newer: Option<bool>,
    /// Entries returned in this page.
    #[serde(default)]
    pub entries: Option<Vec<RawTimelineEntry>>,
    /// Retired sequence records; any non-empty list invalidates continuity.
    #[serde(default)]
    pub retirements: Option<Vec<Value>>,
    /// Daemon-reported error string when timeline reading failed.
    #[serde(default)]
    pub error: Option<String>,
}

/// Behavior when sending a message to an agent with an active turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ActiveTurnBehavior {
    /// Queue the message until the active turn completes.
    Queue,
    /// Steer the currently running turn.
    Steer,
    /// Interrupt the currently running turn.
    Interrupt,
}

/// Parameters for `send_agent_message_request`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SendAgentMessageParams {
    /// Target agent identifier.
    pub agent_id: String,
    /// Message text to deliver.
    pub text: String,
    /// Optional sending agent identifier.
    pub source_agent_id: Option<String>,
    /// Optional sending server identifier.
    pub source_agent_server_id: Option<String>,
    /// Optional deduplication message identifier.
    pub message_id: Option<String>,
    /// Optional behavior if the target agent is mid-turn.
    pub active_turn_behavior: Option<ActiveTurnBehavior>,
}

/// Wire request for `send_agent_message_request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct SendAgentMessageRequest<'a> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
    pub(crate) agent_id: &'a str,
    pub(crate) text: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) source_agent_id: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) source_agent_server_id: Option<&'a str>,
    pub(crate) message_id: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) active_turn_behavior: Option<ActiveTurnBehavior>,
}

/// Response payload for `send_agent_message_response`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SendAgentMessageResponse {
    /// Correlated request identifier.
    pub request_id: String,
    /// Target agent identifier.
    #[serde(default)]
    pub agent_id: String,
    /// Whether the daemon accepted the message.
    pub accepted: bool,
    /// Optional delivery status such as `"queued"`.
    #[serde(default)]
    pub delivery_status: Option<String>,
    /// Effective active-turn behavior applied by the daemon.
    #[serde(default)]
    pub active_turn_behavior: Option<ActiveTurnBehavior>,
    /// Optional daemon guidance for queued deliveries.
    #[serde(default)]
    pub guidance: Option<String>,
    /// Optional rejection error message.
    #[serde(default)]
    pub error: Option<String>,
}

/// Pagination options for `fetch_agents_request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FetchAgentsPage {
    pub(crate) limit: u32,
}

/// Empty subscription marker object (`{}`) enabling live `agent_update` streaming.
#[derive(Debug, Serialize)]
pub(crate) struct FetchAgentsSubscribe {}

/// Request payload for `fetch_agents_request` with live subscription enabled.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FetchAgentsRequest {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
    pub(crate) scope: &'static str,
    pub(crate) page: FetchAgentsPage,
    pub(crate) subscribe: FetchAgentsSubscribe,
}

/// Request payload for `agent.timeline.set_subscription.request`.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct TimelineSetSubscriptionRequest<'a> {
    #[serde(rename = "type")]
    pub(crate) msg_type: &'static str,
    pub(crate) request_id: String,
    pub(crate) agent_ids: &'a [String],
}

/// Minimal live agent metadata decoded from `fetch_agents_response` or `agent_update`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct LiveAgentRecord {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) pending_permission_count: Option<u64>,
    #[serde(default)]
    pub(crate) pending_permissions: Vec<Value>,
}

impl LiveAgentRecord {
    pub(crate) fn has_pending_permissions(&self) -> bool {
        self.pending_permission_count.unwrap_or(0) > 0 || !self.pending_permissions.is_empty()
    }
}

/// Single entry in `fetch_agents_response.entries`, supporting wrapped or flat agent shapes.
#[derive(Debug, Clone, Deserialize)]
#[serde(untagged)]
pub(crate) enum FetchAgentsEntry {
    Wrapped { agent: LiveAgentRecord },
    Flat(LiveAgentRecord),
}

impl FetchAgentsEntry {
    pub(crate) fn into_agent(self) -> LiveAgentRecord {
        match self {
            Self::Wrapped { agent } | Self::Flat(agent) => agent,
        }
    }
}

/// Payload decoded from `fetch_agents_response`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct FetchAgentsResponsePayload {
    #[serde(default)]
    pub(crate) entries: Vec<FetchAgentsEntry>,
    #[serde(default)]
    pub(crate) agents: Vec<LiveAgentRecord>,
}

/// Payload decoded from live `agent_update` notifications.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentUpdatePayload {
    #[serde(default)]
    pub(crate) kind: String,
    #[serde(default)]
    pub(crate) agent: Option<LiveAgentRecord>,
    #[serde(default)]
    pub(crate) agent_id: Option<String>,
}

/// Payload decoded from live `agent_status` notifications.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentStatusPayload {
    #[serde(default)]
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) status: String,
    #[serde(default)]
    pub(crate) info: Option<Value>,
}

/// Timeline item inside a live `agent_stream` event (`event.type == "timeline"`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct StreamTimelineItem {
    #[serde(rename = "type", default)]
    pub(crate) item_type: String,
    #[serde(default)]
    pub(crate) name: Option<String>,
    #[serde(default)]
    pub(crate) status: Option<String>,
}

/// Event payload inside a live `agent_stream` notification.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentStreamEvent {
    #[serde(rename = "type", default)]
    pub(crate) event_type: String,
    #[serde(default)]
    pub(crate) item: Option<StreamTimelineItem>,
}

/// Payload decoded from live `agent_stream` notifications.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct AgentStreamPayload {
    #[serde(default)]
    pub(crate) agent_id: String,
    #[serde(default)]
    pub(crate) event: AgentStreamEvent,
}
