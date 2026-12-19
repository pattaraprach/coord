//! Canonical multi-coordinator target resolution, deterministic `UUIDv5` message IDs,
//! and unified Paseo WebSocket message routing (local loopback + linked remote hosts).
//!
//! This is the ONE canonical routing owner in `coord`: every coordinator notification path
//! (`ledger_relay`, `digest_store`, `pr_watch`, `answer_store`, `workflow_cli`, `studies`,
//! and `owner/questions`) resolves targets and delivers messages through this module.

use std::time::Duration;

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::execution::coordinator_registry::{
    self, CoordinatorRecord, extract_session_uuid, normalize_coordinator_name,
};
use crate::execution::worker_roster::resolve_project;

use super::client::PaseoClient;
use super::protocol::{ActiveTurnBehavior, HostDirectory, SendAgentMessageParams};
use super::sessions::{PaseoSessionsConfig, resolve_sessions};

/// Default local Paseo daemon WebSocket port (`COORD_PASEO_PORT`).
pub const DEFAULT_PASEO_PORT: u16 = 6767;
/// Default hard timeout wrapping one routed Paseo WebSocket send.
pub const DEFAULT_ROUTED_SEND_TIMEOUT: Duration = Duration::from_secs(30);

/// RFC 4122 OID namespace UUID (`6ba7b812-9dad-11d1-80b4-00c04fd430c8`) for deterministic `UUIDv5` IDs.
const UUID_NAMESPACE_OID: [u8; 16] = [
    0x6b, 0xa7, 0xb8, 0x12, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4, 0x30, 0xc8,
];

/// Where a [`ResolvedCoordinatorTarget`] was discovered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum CoordinatorTargetSource {
    /// Active row in `SQLite` `coordinators`.
    Registry,
    /// Coordinator pointer file (`COORD_COORDINATOR_FILE` or [`PaseoSessionsConfig`]).
    PointerFile,
    /// Fixed session environment variable (`COORD_PASEO_AGENT`).
    EnvAgent,
    /// Explicit session UUID carried by a study, question, or worker record.
    ExplicitSession,
}

/// Resolved target for delivering a message to a coordinator or worker over Paseo.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResolvedCoordinatorTarget {
    /// Normalized lowercase coordinator name (for example `"main"`, `"pp"`, `"alpha"`).
    pub name: String,
    /// Target Paseo agent UUID.
    pub session_id: String,
    /// Optional linked remote Paseo server ID (`None` = local loopback daemon).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub server_id: Option<String>,
    /// Source that resolved this target.
    pub source: CoordinatorTargetSource,
}

impl ResolvedCoordinatorTarget {
    /// Convert an active [`CoordinatorRecord`] from `SQLite` into a delivery target.
    #[must_use]
    pub fn from_record(record: CoordinatorRecord) -> Self {
        let server_id = (!record.host_server_id.trim().is_empty()).then_some(record.host_server_id);
        Self {
            name: record.name,
            session_id: record.session_id,
            server_id,
            source: CoordinatorTargetSource::Registry,
        }
    }

    /// Compact route descriptor (`paseo/<server>/<agent>` when remote, else `local/<agent>`).
    #[must_use]
    pub fn route_label(&self) -> String {
        match self
            .server_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(srv) => format!("paseo/{srv}/{}", self.session_id),
            None => format!("local/{}", self.session_id),
        }
    }
}

/// Message delivery request passed to [`RoutedMessageTransport::send`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutedMessageRequest<'a> {
    /// Resolved destination target.
    pub target: &'a ResolvedCoordinatorTarget,
    /// Message text to deliver.
    pub text: &'a str,
    /// Stable deduplication message identifier (typically from [`deterministic_message_id`]).
    pub message_id: &'a str,
    /// Behavior if the destination agent is mid-turn.
    pub active_turn_behavior: ActiveTurnBehavior,
}

impl<'a> RoutedMessageRequest<'a> {
    /// Build a queued-delivery request (`ActiveTurnBehavior::Queue`).
    #[must_use]
    pub const fn queued(
        target: &'a ResolvedCoordinatorTarget,
        text: &'a str,
        message_id: &'a str,
    ) -> Self {
        Self {
            target,
            text,
            message_id,
            active_turn_behavior: ActiveTurnBehavior::Queue,
        }
    }
}

/// Structured outcome of a routed message delivery attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub struct RoutedDeliveryOutcome {
    /// Normalized coordinator or target name.
    pub coordinator: String,
    /// Whether the Paseo daemon accepted the message.
    pub delivered: bool,
    /// Transport method used (`"paseo-local"`, `"paseo-remote"`, or `"none"`).
    pub method: String,
    /// Failure description when `delivered` is `false`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Canonical transport trait for delivering routed Paseo messages.
pub trait RoutedMessageTransport: Sync {
    /// Deliver `request` to its destination target.
    fn send(
        &self,
        request: RoutedMessageRequest<'_>,
    ) -> impl std::future::Future<Output = Result<RoutedDeliveryOutcome, String>> + Send;
}

/// Production [`RoutedMessageTransport`] backed by the native async [`PaseoClient`].
///
/// Supports both co-located local loopback daemons (`server_id == None` or matching local
/// `server_id`) and linked remote peer hosts (`open_host_route(server_id)`), with a hard timeout.
#[derive(Debug, Clone, Copy)]
pub struct PaseoRoutedTransport {
    port: u16,
    timeout: Duration,
}

impl PaseoRoutedTransport {
    /// Create a routed transport targeting `ws://127.0.0.1:<port>/ws` with the default 30s timeout.
    #[must_use]
    pub const fn new(port: u16) -> Self {
        Self {
            port,
            timeout: DEFAULT_ROUTED_SEND_TIMEOUT,
        }
    }

    /// Create a routed transport reading `COORD_PASEO_PORT` (defaulting to `6767`).
    #[must_use]
    pub fn from_env() -> Self {
        Self::new(paseo_port_from_env())
    }

    /// Override the hard deadline applied to one routed delivery attempt.
    #[must_use]
    pub const fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = timeout;
        self
    }

    /// Build wire [`SendAgentMessageParams`] for a [`RoutedMessageRequest`].
    #[must_use]
    pub fn build_message_params(request: &RoutedMessageRequest<'_>) -> SendAgentMessageParams {
        SendAgentMessageParams {
            agent_id: request.target.session_id.clone(),
            text: request.text.to_owned(),
            source_agent_id: None,
            source_agent_server_id: None,
            message_id: Some(request.message_id.to_owned()),
            active_turn_behavior: Some(request.active_turn_behavior),
        }
    }

    /// Resolve a worker target on a host alias (`host_hint`) to its Paseo `server_id` (if remote)
    /// and deliver the message natively over Paseo WS without SSH or Python subprocesses.
    ///
    /// # Errors
    ///
    /// Returns an error message when the Paseo daemon is unreachable, times out, or rejects delivery.
    pub async fn send_to_worker(
        &self,
        host_hint: &str,
        agent_id: &str,
        explicit_server_id: Option<&str>,
        text: &str,
        message_id: &str,
    ) -> Result<RoutedDeliveryOutcome, String> {
        let send_fut = async {
            let mut client = PaseoClient::connect_port(self.port)
                .await
                .map_err(|err| err.to_string())?;
            let server_id =
                if let Some(srv) = explicit_server_id.map(str::trim).filter(|s| !s.is_empty()) {
                    (srv != client.server_id()).then(|| srv.to_owned())
                } else {
                    discover_worker_remote_server(&mut client, host_hint, agent_id).await?
                };
            let target = ResolvedCoordinatorTarget {
                name: host_hint.trim().to_owned(),
                session_id: agent_id.to_owned(),
                server_id: server_id.clone(),
                source: CoordinatorTargetSource::ExplicitSession,
            };
            let req = RoutedMessageRequest::queued(&target, text, message_id);
            let outcome = send_over_connected_client(&mut client, &req).await;
            let _ = client.close().await;
            outcome
        };
        tokio::time::timeout(self.timeout, send_fut)
            .await
            .unwrap_or_else(|_| Err("paseo routed send timed out".to_owned()))
    }
}

impl RoutedMessageTransport for PaseoRoutedTransport {
    async fn send(
        &self,
        request: RoutedMessageRequest<'_>,
    ) -> Result<RoutedDeliveryOutcome, String> {
        let send_fut = async {
            let mut client = PaseoClient::connect_port(self.port)
                .await
                .map_err(|err| err.to_string())?;
            let outcome = send_over_connected_client(&mut client, &request).await;
            let _ = client.close().await;
            outcome
        };
        tokio::time::timeout(self.timeout, send_fut)
            .await
            .unwrap_or_else(|_| Err("paseo routed send timed out".to_owned()))
    }
}

async fn send_over_connected_client(
    client: &mut PaseoClient,
    request: &RoutedMessageRequest<'_>,
) -> Result<RoutedDeliveryOutcome, String> {
    let params = PaseoRoutedTransport::build_message_params(request);
    let remote = request
        .target
        .server_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && *s != client.server_id());

    let (method, result) = if let Some(server_id) = remote {
        let sent = match client.open_host_route(server_id).await {
            Ok(mut route) => {
                let res = route.send_agent_message(&params).await.map(|_| ());
                let _ = route.close().await;
                res
            }
            Err(err) => Err(err),
        };
        ("paseo-remote", sent)
    } else {
        (
            "paseo-local",
            client.send_agent_message(&params).await.map(|_| ()),
        )
    };

    result.map_err(|err| err.to_string())?;
    Ok(RoutedDeliveryOutcome {
        coordinator: request.target.name.clone(),
        delivered: true,
        method: method.to_owned(),
        error: None,
    })
}

async fn discover_worker_remote_server(
    client: &mut PaseoClient,
    host_hint: &str,
    agent_id: &str,
) -> Result<Option<String>, String> {
    let Ok(directory) = client.list_hosts().await else {
        return Ok(None);
    };
    match match_host_directory(&directory, host_hint) {
        HostDirectoryMatch::Local => return Ok(None),
        HostDirectoryMatch::Remote(srv) => return Ok(Some(srv)),
        HostDirectoryMatch::Unknown => {}
    }
    if client.fetch_agent(agent_id).await.ok().flatten().is_some() {
        return Ok(None);
    }
    for peer in &directory.hosts {
        if !peer.status.eq_ignore_ascii_case("online") {
            continue;
        }
        let Some(srv) = peer
            .server_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if let Ok(mut route) = client.open_host_route(srv).await {
            let found = route.fetch_agent(agent_id).await.ok().flatten().is_some();
            let _ = route.close().await;
            if found {
                return Ok(Some(srv.to_owned()));
            }
        }
    }
    Ok(None)
}

enum HostDirectoryMatch {
    Local,
    Remote(String),
    Unknown,
}

fn match_host_directory(directory: &HostDirectory, host_hint: &str) -> HostDirectoryMatch {
    let hint = normalize_host_alias(host_hint);
    if hint.is_empty() {
        return HostDirectoryMatch::Unknown;
    }
    if directory
        .self_host
        .server_id
        .eq_ignore_ascii_case(host_hint.trim())
        || normalize_host_alias(&directory.self_host.label) == hint
    {
        return HostDirectoryMatch::Local;
    }
    for peer in &directory.hosts {
        let Some(srv) = peer
            .server_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        if srv.eq_ignore_ascii_case(host_hint.trim())
            || peer
                .label
                .as_deref()
                .is_some_and(|label| normalize_host_alias(label) == hint)
        {
            return HostDirectoryMatch::Remote(srv.to_owned());
        }
    }
    HostDirectoryMatch::Unknown
}

fn normalize_host_alias(raw: &str) -> String {
    let lower = raw.trim().to_ascii_lowercase();
    lower.strip_suffix("-ts").unwrap_or(&lower).to_owned()
}

/// Read `COORD_PASEO_PORT` from environment, falling back to [`DEFAULT_PASEO_PORT`].
#[must_use]
pub fn paseo_port_from_env() -> u16 {
    std::env::var("COORD_PASEO_PORT")
        .ok()
        .and_then(|raw| raw.trim().parse::<u16>().ok())
        .filter(|port| *port > 0)
        .unwrap_or(DEFAULT_PASEO_PORT)
}

/// Resolve a coordinator delivery target using the canonical precedence:
///
/// 1. If `coordinator_name` is given, look up the active row in `SQLite` `coordinators` for `(project, name)`.
/// 2. If `coordinator_name` is `None` or `"main"` and no named row matched, look up the active `role = 'primary'` row.
/// 3. If `coordinator_name` is `None` or `"main"`, fall back cleanly to `COORD_COORDINATOR_FILE` -> `COORD_PASEO_AGENT`.
///
/// # Errors
///
/// Returns an error string if the coordinator name is invalid or `SQLite` cannot be read.
pub async fn resolve_coordinator_target(
    db_path: &str,
    coordinator_name: Option<&str>,
    fallback_sessions: Option<&PaseoSessionsConfig>,
) -> Result<Option<ResolvedCoordinatorTarget>, String> {
    resolve_coordinator_target_for_project(db_path, None, coordinator_name, fallback_sessions).await
}

/// Project-scoped variant of [`resolve_coordinator_target`].
///
/// # Errors
///
/// Returns an error string if the coordinator name is invalid or `SQLite` cannot be read.
pub async fn resolve_coordinator_target_for_project(
    db_path: &str,
    project: Option<&str>,
    coordinator_name: Option<&str>,
    fallback_sessions: Option<&PaseoSessionsConfig>,
) -> Result<Option<ResolvedCoordinatorTarget>, String> {
    resolve_coordinator_target_with_env(
        db_path,
        project,
        coordinator_name,
        fallback_sessions,
        |key| std::env::var(key).ok(),
    )
    .await
}

/// Resolve a coordinator target with an explicit env lookup closure (for hermetic tests).
///
/// # Errors
///
/// Returns an error string if the coordinator name is invalid or `SQLite` cannot be read.
pub async fn resolve_coordinator_target_with_env<F>(
    db_path: &str,
    project: Option<&str>,
    coordinator_name: Option<&str>,
    fallback_sessions: Option<&PaseoSessionsConfig>,
    get_env: F,
) -> Result<Option<ResolvedCoordinatorTarget>, String>
where
    F: Fn(&str) -> Option<String>,
{
    let project_key = resolve_project(project);
    let normalized_name = match coordinator_name.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => Some(normalize_coordinator_name(raw)?),
        None => None,
    };

    if let Some(ref name) = normalized_name
        && let Some(record) =
            coordinator_registry::get_coordinator_inner(db_path, &project_key, name)
                .await
                .map_err(|err| err.message())?
    {
        return Ok(Some(ResolvedCoordinatorTarget::from_record(record)));
    }

    let wants_primary_fallback =
        normalized_name.is_none() || normalized_name.as_deref() == Some("main");
    if !wants_primary_fallback {
        return Ok(None);
    }

    if let Some(primary) =
        coordinator_registry::resolve_primary_coordinator_inner(db_path, &project_key)
            .await
            .map_err(|err| err.message())?
    {
        return Ok(Some(ResolvedCoordinatorTarget::from_record(primary)));
    }

    Ok(resolve_env_fallback_target(fallback_sessions, &get_env))
}

/// Resolve an attributed study or question decision target.
///
/// Checks the canonical `coordinators` registry first, then falls back to `owner_coordinator_session`
/// when a named secondary coordinator is not registered by name, and falls back to primary `main`
/// when `owner_coordinator` is `None` or `"main"`.
///
/// # Errors
///
/// Returns an error string if `SQLite` cannot be read.
pub async fn resolve_attributed_target(
    db_path: &str,
    project: Option<&str>,
    owner_coordinator: Option<&str>,
    owner_coordinator_session: Option<&str>,
    fallback_sessions: Option<&PaseoSessionsConfig>,
) -> Result<Option<ResolvedCoordinatorTarget>, String> {
    resolve_attributed_target_with_env(
        db_path,
        project,
        owner_coordinator,
        owner_coordinator_session,
        fallback_sessions,
        |key| std::env::var(key).ok(),
    )
    .await
}

/// Env-injectable variant of [`resolve_attributed_target`].
///
/// # Errors
///
/// Returns an error string if `SQLite` cannot be read.
pub async fn resolve_attributed_target_with_env<F>(
    db_path: &str,
    project: Option<&str>,
    owner_coordinator: Option<&str>,
    owner_coordinator_session: Option<&str>,
    fallback_sessions: Option<&PaseoSessionsConfig>,
    get_env: F,
) -> Result<Option<ResolvedCoordinatorTarget>, String>
where
    F: Fn(&str) -> Option<String>,
{
    let normalized = owner_coordinator
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalize_coordinator_name)
        .transpose()?;

    if let Some(target) = resolve_coordinator_target_with_env(
        db_path,
        project,
        normalized.as_deref(),
        fallback_sessions,
        &get_env,
    )
    .await?
    {
        return Ok(Some(target));
    }

    if let Some(session_uuid) = owner_coordinator_session.and_then(extract_session_uuid) {
        let name = normalized.unwrap_or_else(|| "main".to_owned());
        return Ok(Some(ResolvedCoordinatorTarget {
            name,
            session_id: session_uuid,
            server_id: None,
            source: CoordinatorTargetSource::ExplicitSession,
        }));
    }

    Ok(None)
}

/// Deliver a message to an optional resolved target without failing the caller on transport error.
pub async fn deliver_best_effort<T: RoutedMessageTransport>(
    transport: &T,
    coordinator_label: &str,
    target: Option<&ResolvedCoordinatorTarget>,
    text: &str,
    message_id: &str,
) -> RoutedDeliveryOutcome {
    let Some(resolved) = target else {
        return RoutedDeliveryOutcome {
            coordinator: coordinator_label.to_owned(),
            delivered: false,
            method: "none".to_owned(),
            error: Some(format!(
                "no active coordinator session found for '{coordinator_label}'"
            )),
        };
    };
    let req = RoutedMessageRequest::queued(resolved, text, message_id);
    match transport.send(req).await {
        Ok(outcome) => outcome,
        Err(error) => {
            let method = if resolved
                .server_id
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty())
            {
                "paseo-remote"
            } else {
                "paseo-local"
            };
            RoutedDeliveryOutcome {
                coordinator: resolved.name.clone(),
                delivered: false,
                method: method.to_owned(),
                error: Some(error),
            }
        }
    }
}

fn resolve_env_fallback_target<F>(
    fallback_sessions: Option<&PaseoSessionsConfig>,
    get_env: &F,
) -> Option<ResolvedCoordinatorTarget>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(cfg) = fallback_sessions {
        let resolved = resolve_sessions(cfg);
        if resolved.coordinator.is_some()
            && let Some(target) = resolved.targets.into_iter().next()
        {
            return Some(ResolvedCoordinatorTarget {
                name: "main".to_owned(),
                session_id: target.agent,
                server_id: (!target.server.trim().is_empty()).then_some(target.server),
                source: CoordinatorTargetSource::PointerFile,
            });
        }
    }

    let env_server = fallback_sessions
        .and_then(|cfg| cfg.coordinator_server.clone())
        .or_else(|| read_non_empty(get_env, "COORD_COORDINATOR_SERVER"))
        .or_else(|| read_non_empty(get_env, "COORD_PASEO_SERVER"));

    if let Some(file_path) = read_non_empty(get_env, "COORD_COORDINATOR_FILE")
        && let Ok(raw) = std::fs::read_to_string(&file_path)
        && let Some(session_id) = extract_session_uuid(&raw)
    {
        return Some(ResolvedCoordinatorTarget {
            name: "main".to_owned(),
            session_id,
            server_id: env_server,
            source: CoordinatorTargetSource::PointerFile,
        });
    }

    let session_id = read_non_empty(get_env, "COORD_PASEO_AGENT")
        .as_deref()
        .and_then(extract_session_uuid)?;
    Some(ResolvedCoordinatorTarget {
        name: "main".to_owned(),
        session_id,
        server_id: env_server,
        source: CoordinatorTargetSource::EnvAgent,
    })
}

fn read_non_empty<F>(get_env: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    get_env(key)
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
}

/// Compute a deterministic RFC 4122 `UUIDv5` message ID under `UUID_NAMESPACE_OID`.
///
/// The input seed is `"{namespace}:{key}"`, preserving byte-for-byte compatibility with
/// existing `coord-ledger-relay-v1` and `coord-pr-watch-v1` deduplication IDs.
#[must_use]
pub fn deterministic_message_id(namespace: &str, key: &str) -> String {
    let seed = format!("{namespace}:{key}");
    uuid_v5(&UUID_NAMESPACE_OID, seed.as_bytes()).to_string()
}

/// RFC 4122 `UUIDv5` (SHA-1) without adding extra Cargo features or crates.
fn uuid_v5(namespace: &[u8; 16], name: &[u8]) -> Uuid {
    let mut input = Vec::with_capacity(namespace.len() + name.len());
    input.extend_from_slice(namespace);
    input.extend_from_slice(name);
    let digest = sha1_digest(&input);
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    Uuid::from_bytes(bytes)
}

fn sha1_digest(data: &[u8]) -> [u8; 20] {
    let mut state: [u32; 5] = [
        0x6745_2301,
        0xEFCD_AB89,
        0x98BA_DCFE,
        0x1032_5476,
        0xC3D2_E1F0,
    ];
    let bit_len = u64::try_from(data.len()).unwrap_or(0).saturating_mul(8);
    let mut padded = Vec::with_capacity(data.len() + 72);
    padded.extend_from_slice(data);
    padded.push(0x80);
    while padded.len() % 64 != 56 {
        padded.push(0);
    }
    padded.extend_from_slice(&bit_len.to_be_bytes());

    let (blocks, _) = padded.as_chunks::<64>();
    for block in blocks {
        sha1_compress(&mut state, block);
    }
    let mut out = [0_u8; 20];
    for (idx, word) in state.iter().enumerate() {
        out[idx * 4..idx * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

fn sha1_compress(state: &mut [u32; 5], block: &[u8; 64]) {
    let mut schedule = [0_u32; 80];
    let (words, _) = block.as_chunks::<4>();
    for (idx, word_bytes) in words.iter().enumerate() {
        schedule[idx] = u32::from_be_bytes(*word_bytes);
    }
    for idx in 16..80 {
        schedule[idx] =
            (schedule[idx - 3] ^ schedule[idx - 8] ^ schedule[idx - 14] ^ schedule[idx - 16])
                .rotate_left(1);
    }
    let [mut reg_a, mut reg_b, mut reg_c, mut reg_d, mut reg_e] = *state;
    for (round, &word) in schedule.iter().enumerate() {
        let (mixed, round_k) = match round {
            0..=19 => ((reg_b & reg_c) | ((!reg_b) & reg_d), 0x5A82_7999_u32),
            20..=39 => (reg_b ^ reg_c ^ reg_d, 0x6ED9_EBA1_u32),
            40..=59 => (
                (reg_b & reg_c) | (reg_b & reg_d) | (reg_c & reg_d),
                0x8F1B_BCDC_u32,
            ),
            _ => (reg_b ^ reg_c ^ reg_d, 0xCA62_C1D6_u32),
        };
        let next_a = reg_a
            .rotate_left(5)
            .wrapping_add(mixed)
            .wrapping_add(reg_e)
            .wrapping_add(round_k)
            .wrapping_add(word);
        reg_e = reg_d;
        reg_d = reg_c;
        reg_c = reg_b.rotate_left(30);
        reg_b = reg_a;
        reg_a = next_a;
    }
    state[0] = state[0].wrapping_add(reg_a);
    state[1] = state[1].wrapping_add(reg_b);
    state[2] = state[2].wrapping_add(reg_c);
    state[3] = state[3].wrapping_add(reg_d);
    state[4] = state[4].wrapping_add(reg_e);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::execution::coordinator_registry::{
        CoordinatorRole, RegisterCoordinatorInput, register_coordinator,
    };
    use tempfile::tempdir;

    const MAIN_UUID: &str = "81a6317a-1111-4222-8333-444444444444";
    const PP_UUID: &str = "92b7428b-2222-4333-8444-555555555555";
    const FALLBACK_UUID: &str = "a3c8539c-3333-4444-8555-666666666666";

    #[test]
    fn sha1_and_uuid_v5_match_rfc4122_test_vectors() {
        assert_eq!(
            hex::encode(sha1_digest(b"abc")),
            "a9993e364706816aba3e25717850c26c9cd0d89d"
        );
        let dns_ns: [u8; 16] = [
            0x6b, 0xa7, 0xb8, 0x10, 0x9d, 0xad, 0x11, 0xd1, 0x80, 0xb4, 0x00, 0xc0, 0x4f, 0xd4,
            0x30, 0xc8,
        ];
        assert_eq!(
            uuid_v5(&dns_ns, b"python.org").to_string(),
            "886313e1-3b8a-5372-9b90-0c9aee199e5d"
        );
    }

    #[test]
    fn deterministic_message_id_is_stable_uuid_v5() {
        let a = deterministic_message_id("coord-ledger-relay-v1", "acme/repo:10:25");
        let b = deterministic_message_id("coord-ledger-relay-v1", "acme/repo:10:25");
        let c = deterministic_message_id("coord-ledger-relay-v1", "acme/repo:10:26");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(Uuid::parse_str(&a).unwrap().get_version_num(), 5);
    }

    #[tokio::test]
    async fn resolve_target_precedence_registry_then_pointer_then_env() {
        let dir = tempdir().unwrap();
        let db = dir.path().join("coord.sqlite").to_str().unwrap().to_owned();
        let pointer = dir.path().join("coordinator-id");
        std::fs::write(&pointer, format!("{FALLBACK_UUID}\n")).unwrap();

        // 1. Before any registry rows, falls back to pointer file -> env agent.
        let from_file =
            resolve_coordinator_target_with_env(&db, Some("acme/demo"), None, None, |k| match k {
                "COORD_COORDINATOR_FILE" => Some(pointer.to_str().unwrap().to_owned()),
                "COORD_PASEO_AGENT" => Some(PP_UUID.to_owned()),
                _ => None,
            })
            .await
            .unwrap()
            .expect("pointer file target");
        assert_eq!(from_file.name, "main");
        assert_eq!(from_file.session_id, FALLBACK_UUID);
        assert_eq!(from_file.source, CoordinatorTargetSource::PointerFile);

        let from_env =
            resolve_coordinator_target_with_env(&db, Some("acme/demo"), None, None, |k| {
                (k == "COORD_PASEO_AGENT").then(|| FALLBACK_UUID.to_owned())
            })
            .await
            .unwrap()
            .expect("env target");
        assert_eq!(from_env.session_id, FALLBACK_UUID);
        assert_eq!(from_env.source, CoordinatorTargetSource::EnvAgent);

        // 2. Register primary main + secondary pp; registry wins over env.
        let r1 = register_coordinator(
            &db,
            &RegisterCoordinatorInput {
                project: Some("acme/demo".to_owned()),
                name: "main".to_owned(),
                role: CoordinatorRole::Primary,
                host_server_id: None,
                session_id: MAIN_UUID.to_owned(),
            },
            100,
        )
        .await;
        assert!(r1.succeeded(), "{}", r1.json());

        let r2 = register_coordinator(
            &db,
            &RegisterCoordinatorInput {
                project: Some("acme/demo".to_owned()),
                name: "pp".to_owned(),
                role: CoordinatorRole::Secondary,
                host_server_id: Some("srv_remote1".to_owned()),
                session_id: PP_UUID.to_owned(),
            },
            101,
        )
        .await;
        assert!(r2.succeeded(), "{}", r2.json());

        let resolved_main =
            resolve_coordinator_target_with_env(&db, Some("acme/demo"), None, None, |_| {
                Some(FALLBACK_UUID.to_owned())
            })
            .await
            .unwrap()
            .expect("registry main");
        assert_eq!(resolved_main.name, "main");
        assert_eq!(resolved_main.session_id, MAIN_UUID);
        assert_eq!(resolved_main.server_id, None);
        assert_eq!(resolved_main.source, CoordinatorTargetSource::Registry);

        let resolved_pp =
            resolve_coordinator_target_with_env(&db, Some("acme/demo"), Some("PP"), None, |_| None)
                .await
                .unwrap()
                .expect("registry pp");
        assert_eq!(resolved_pp.name, "pp");
        assert_eq!(resolved_pp.session_id, PP_UUID);
        assert_eq!(resolved_pp.server_id.as_deref(), Some("srv_remote1"));

        // 3. Unregistered non-main name returns None (never hijacks to main).
        let unknown = resolve_coordinator_target_with_env(
            &db,
            Some("acme/demo"),
            Some("alpha"),
            None,
            |_| Some(FALLBACK_UUID.to_owned()),
        )
        .await
        .unwrap();
        assert_eq!(unknown, None);
    }
}
