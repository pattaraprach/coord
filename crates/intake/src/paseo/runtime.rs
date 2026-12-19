//! Paseo WebSocket implementation of [`crate::CoordinatorRuntime`].

use std::collections::BTreeMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use coord_domain::{LiveWorkerPhase, SessionHealth, is_quota_limit_error, truncate_to_chars};
use sha2::{Digest as _, Sha256};

use crate::execution::{CoordinatorRuntime, SpawnCoordinatorRequest, SpawnedCoordinator};

use super::client::{PaseoClient, PaseoClientError};
use super::live_presence::LivePresenceStore;
use super::protocol::{
    ActiveTurnBehavior, AgentDetail, ArchiveAgentParams, CreateAgentConfig, CreateAgentParams,
    RawTimelinePage, SendAgentMessageParams,
};

const ERROR_TIMELINE_TAIL_LIMIT: u32 = 5;
const MAX_HEALTH_ERROR_CHARS: usize = 240;

/// Configuration for [`PaseoCoordinatorRuntime`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaseoRuntimeConfig {
    /// Local Paseo daemon WebSocket URL (for example `ws://127.0.0.1:6767/ws`).
    pub url: String,
    /// Optional target Paseo server identifier (`srv_...`). Discovered on connect when omitted.
    pub server_id: Option<String>,
    /// Working directory passed to `create_agent_request.config.cwd`.
    pub cwd: PathBuf,
    /// Optional Paseo workspace identifier passed to `create_agent_request.workspaceId`.
    pub workspace_id: Option<String>,
}

impl PaseoRuntimeConfig {
    /// Build a runtime configuration targeting `ws://127.0.0.1:<port>/ws`.
    #[must_use]
    pub fn for_port(port: u16, cwd: PathBuf) -> Self {
        Self {
            url: format!("ws://127.0.0.1:{port}/ws"),
            server_id: None,
            cwd,
            workspace_id: None,
        }
    }

    /// Build a runtime configuration targeting an explicit WebSocket URL.
    #[must_use]
    pub fn for_url(url: impl Into<String>, cwd: PathBuf) -> Self {
        Self {
            url: url.into(),
            server_id: None,
            cwd,
            workspace_id: None,
        }
    }

    /// Build a runtime configuration for a local Paseo daemon using `COORD_COORDINATOR_CWD`
    /// and `COORD_COORDINATOR_WORKSPACE_ID` environment overrides when set.
    #[must_use]
    pub fn from_env(port: u16, server_id: Option<String>) -> Self {
        let cwd = read_non_empty_env("COORD_COORDINATOR_CWD")
            .map(PathBuf::from)
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."));
        let workspace_id = read_non_empty_env("COORD_COORDINATOR_WORKSPACE_ID");
        Self {
            url: format!("ws://127.0.0.1:{port}/ws"),
            server_id: server_id
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty()),
            cwd,
            workspace_id,
        }
    }

    /// Attach an explicit target Paseo `server_id`.
    #[must_use]
    pub fn with_server_id(mut self, server_id: impl Into<String>) -> Self {
        let trimmed = server_id.into().trim().to_owned();
        self.server_id = (!trimmed.is_empty()).then_some(trimmed);
        self
    }

    /// Attach an explicit Paseo `workspace_id`.
    #[must_use]
    pub fn with_workspace_id(mut self, workspace_id: impl Into<String>) -> Self {
        let trimmed = workspace_id.into().trim().to_owned();
        self.workspace_id = (!trimmed.is_empty()).then_some(trimmed);
        self
    }
}

/// Paseo WebSocket adapter implementing [`CoordinatorRuntime`] for zero-prose coordinator handoff.
///
/// Uses an optional shared [`LivePresenceStore`] as a zero-RPC fast path for [`Self::check_health`]
/// when a coordinator is actively executing a turn, and falls back to correlated Paseo WebSocket
/// RPCs for authoritative health, spawn, boot delivery, and archival.
#[derive(Debug, Clone)]
pub struct PaseoCoordinatorRuntime {
    config: PaseoRuntimeConfig,
    live_presence: Option<Arc<LivePresenceStore>>,
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<PaseoCoordinatorRuntime>();
};

impl PaseoCoordinatorRuntime {
    /// Construct a runtime without a shared live-presence fast path.
    #[must_use]
    pub fn new(config: PaseoRuntimeConfig) -> Self {
        Self {
            config,
            live_presence: None,
        }
    }

    /// Construct a runtime backed by an optional shared [`LivePresenceStore`].
    #[must_use]
    pub fn with_live_presence(
        config: PaseoRuntimeConfig,
        live_presence: Option<Arc<LivePresenceStore>>,
    ) -> Self {
        Self {
            config,
            live_presence,
        }
    }

    /// Borrow the runtime configuration.
    #[must_use]
    pub const fn config(&self) -> &PaseoRuntimeConfig {
        &self.config
    }

    async fn spawn_inner(
        &self,
        req: &SpawnCoordinatorRequest,
    ) -> Result<SpawnedCoordinator, String> {
        let mut client = PaseoClient::connect_url(&self.config.url)
            .await
            .map_err(|e| e.to_string())?;
        let target_server = self
            .config
            .server_id
            .as_deref()
            .filter(|srv| *srv != client.server_id());

        let result = if let Some(remote_server) = target_server {
            let mut route = client
                .open_host_route(remote_server)
                .await
                .map_err(|e| e.to_string())?;
            let server_id = route.server_id().to_owned();
            let outcome = match find_adoptable_on_route(&mut route, &req.operation_id).await {
                Ok(Some(existing)) => {
                    Ok(spawned_from_detail(&server_id, existing, &req.profile_id))
                }
                Ok(None) => {
                    let params = build_create_params(&self.config, req);
                    route
                        .create_agent(&params)
                        .await
                        .map(|resp| {
                            let runtime_id = resp
                                .resolved_agent_id()
                                .unwrap_or(&req.operation_id)
                                .to_owned();
                            SpawnedCoordinator {
                                session_id: format!("paseo/{server_id}/{runtime_id}"),
                                runtime_id,
                                profile_id: req.profile_id.clone(),
                            }
                        })
                        .map_err(|e| e.to_string())
                }
                Err(err) => Err(err.to_string()),
            };
            let _ = route.close().await;
            outcome
        } else {
            let server_id = self
                .config
                .server_id
                .clone()
                .unwrap_or_else(|| client.server_id().to_owned());
            match find_adoptable_on_client(&mut client, &req.operation_id).await {
                Ok(Some(existing)) => {
                    Ok(spawned_from_detail(&server_id, existing, &req.profile_id))
                }
                Ok(None) => {
                    let params = build_create_params(&self.config, req);
                    client
                        .create_agent(&params)
                        .await
                        .map(|resp| {
                            let runtime_id = resp
                                .resolved_agent_id()
                                .unwrap_or(&req.operation_id)
                                .to_owned();
                            SpawnedCoordinator {
                                session_id: format!("paseo/{server_id}/{runtime_id}"),
                                runtime_id,
                                profile_id: req.profile_id.clone(),
                            }
                        })
                        .map_err(|e| e.to_string())
                }
                Err(err) => Err(err.to_string()),
            }
        };

        let _ = client.close().await;
        result
    }

    async fn find_by_operation_inner(
        &self,
        operation_id: &str,
    ) -> Result<Option<SpawnedCoordinator>, String> {
        let op = operation_id.trim();
        if op.is_empty() {
            return Ok(None);
        }
        let mut client = PaseoClient::connect_url(&self.config.url)
            .await
            .map_err(|e| e.to_string())?;
        let target_server = self
            .config
            .server_id
            .as_deref()
            .filter(|srv| *srv != client.server_id());

        let result = if let Some(remote_server) = target_server {
            let mut route = client
                .open_host_route(remote_server)
                .await
                .map_err(|e| e.to_string())?;
            let server_id = route.server_id().to_owned();
            let outcome = find_adoptable_on_route(&mut route, op)
                .await
                .map(|opt| opt.map(|detail| spawned_from_detail(&server_id, detail, "")))
                .map_err(|e| e.to_string());
            let _ = route.close().await;
            outcome
        } else {
            let server_id = self
                .config
                .server_id
                .clone()
                .unwrap_or_else(|| client.server_id().to_owned());
            find_adoptable_on_client(&mut client, op)
                .await
                .map(|opt| opt.map(|detail| spawned_from_detail(&server_id, detail, "")))
                .map_err(|e| e.to_string())
        };

        let _ = client.close().await;
        result
    }

    async fn check_health_inner(&self, session_id: &str) -> Result<SessionHealth, String> {
        let (target_server, agent_id) = parse_session_target(session_id)?;

        // Zero-RPC fast path: when LivePresenceStore shows a fresh working phase (non-error),
        // avoid opening a WebSocket round-trip.
        if let Some(store) = self.live_presence.as_deref() {
            let now_secs = current_unix_secs();
            let snapshot = store.snapshot_at(now_secs);
            if let Some(entry) = snapshot.lookup(Some(agent_id), None, None)
                && entry.live_phase.is_some_and(LiveWorkerPhase::is_working)
                && !entry.status.eq_ignore_ascii_case("error")
            {
                return Ok(SessionHealth::Running);
            }
        }

        let mut client = PaseoClient::connect_url(&self.config.url)
            .await
            .map_err(|e| e.to_string())?;
        let remote = target_server
            .or(self.config.server_id.as_deref())
            .filter(|srv| *srv != client.server_id());

        let health = if let Some(remote_server) = remote {
            let mut route = client
                .open_host_route(remote_server)
                .await
                .map_err(|e| e.to_string())?;
            let detail = route
                .fetch_agent_detail(agent_id)
                .await
                .map_err(|e| e.to_string());
            let outcome = match detail {
                Ok(Some(ref snap)) if needs_timeline_error_probe(snap) => {
                    let tail = route
                        .fetch_timeline_tail(agent_id, ERROR_TIMELINE_TAIL_LIMIT)
                        .await
                        .ok();
                    Ok(classify_agent_detail(Some(snap), tail.as_ref()))
                }
                Ok(opt) => Ok(classify_agent_detail(opt.as_ref(), None)),
                Err(err) => Err(err),
            };
            let _ = route.close().await;
            outcome
        } else {
            let detail = client
                .fetch_agent_detail(agent_id)
                .await
                .map_err(|e| e.to_string());
            match detail {
                Ok(Some(ref snap)) if needs_timeline_error_probe(snap) => {
                    let tail = client
                        .fetch_timeline_tail(agent_id, ERROR_TIMELINE_TAIL_LIMIT)
                        .await
                        .ok();
                    Ok(classify_agent_detail(Some(snap), tail.as_ref()))
                }
                Ok(opt) => Ok(classify_agent_detail(opt.as_ref(), None)),
                Err(err) => Err(err),
            }
        };

        let _ = client.close().await;
        health
    }

    async fn send_boot_prompt_inner(&self, session_id: &str, prompt: &str) -> Result<(), String> {
        let (target_server, agent_id) = parse_session_target(session_id)?;
        let params = SendAgentMessageParams {
            agent_id: agent_id.to_owned(),
            text: prompt.to_owned(),
            source_agent_id: None,
            source_agent_server_id: None,
            message_id: Some(deterministic_boot_message_id(agent_id, prompt)),
            active_turn_behavior: Some(ActiveTurnBehavior::Queue),
        };
        let mut client = PaseoClient::connect_url(&self.config.url)
            .await
            .map_err(|e| e.to_string())?;
        let remote = target_server
            .or(self.config.server_id.as_deref())
            .filter(|srv| *srv != client.server_id());

        let result = if let Some(remote_server) = remote {
            let mut route = client
                .open_host_route(remote_server)
                .await
                .map_err(|e| e.to_string())?;
            let outcome = route
                .send_agent_message(&params)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string());
            let _ = route.close().await;
            outcome
        } else {
            client
                .send_agent_message(&params)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        };

        let _ = client.close().await;
        result
    }

    async fn archive_session_inner(&self, session_id: &str) -> Result<(), String> {
        let (target_server, agent_id) = parse_session_target(session_id)?;
        let params = ArchiveAgentParams {
            agent_id: agent_id.to_owned(),
            force: true,
        };
        let mut client = PaseoClient::connect_url(&self.config.url)
            .await
            .map_err(|e| e.to_string())?;
        let remote = target_server
            .or(self.config.server_id.as_deref())
            .filter(|srv| *srv != client.server_id());

        let raw = if let Some(remote_server) = remote {
            let mut route = client
                .open_host_route(remote_server)
                .await
                .map_err(|e| e.to_string())?;
            let outcome = route.archive_agent(&params).await;
            let _ = route.close().await;
            outcome
        } else {
            client.archive_agent(&params).await
        };

        let _ = client.close().await;
        match raw {
            Ok(_) => Ok(()),
            Err(err) if is_idempotent_archive_error(&err) => Ok(()),
            Err(err) => Err(err.to_string()),
        }
    }
}

impl CoordinatorRuntime for PaseoCoordinatorRuntime {
    fn spawn_coordinator<'a>(
        &'a self,
        req: &'a SpawnCoordinatorRequest,
    ) -> Pin<Box<dyn Future<Output = Result<SpawnedCoordinator, String>> + Send + 'a>> {
        Box::pin(self.spawn_inner(req))
    }

    fn find_by_operation<'a>(
        &'a self,
        operation_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<Option<SpawnedCoordinator>, String>> + Send + 'a>> {
        Box::pin(self.find_by_operation_inner(operation_id))
    }

    fn check_health<'a>(
        &'a self,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<SessionHealth, String>> + Send + 'a>> {
        Box::pin(self.check_health_inner(session_id))
    }

    fn send_boot_prompt<'a>(
        &'a self,
        session_id: &'a str,
        prompt: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(self.send_boot_prompt_inner(session_id, prompt))
    }

    fn archive_session<'a>(
        &'a self,
        session_id: &'a str,
    ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>> {
        Box::pin(self.archive_session_inner(session_id))
    }
}

fn read_non_empty_env(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|val| val.trim().to_owned())
        .filter(|val| !val.is_empty())
}

fn non_empty_opt(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn build_create_params(
    config: &PaseoRuntimeConfig,
    req: &SpawnCoordinatorRequest,
) -> CreateAgentParams {
    let mut labels = BTreeMap::new();
    labels.insert("coordTransfer".to_owned(), req.operation_id.clone());
    if !req.profile_id.trim().is_empty() {
        labels.insert("coordProfile".to_owned(), req.profile_id.clone());
    }
    labels.insert("coordGeneration".to_owned(), req.generation.to_string());
    if !req.project.trim().is_empty() {
        labels.insert("coordProject".to_owned(), req.project.clone());
    }
    CreateAgentParams {
        agent_id: Some(req.operation_id.clone()),
        idempotency_key: Some(req.operation_id.clone()),
        workspace_id: config.workspace_id.clone(),
        config: CreateAgentConfig {
            provider: req.provider.clone(),
            cwd: config.cwd.to_string_lossy().into_owned(),
            model: non_empty_opt(&req.model),
            thinking_option_id: non_empty_opt(&req.thinking),
            mode_id: non_empty_opt(&req.mode_id),
            title: non_empty_opt(&req.title),
        },
        labels,
        initial_prompt: None,
    }
}

async fn find_adoptable_on_client(
    client: &mut PaseoClient,
    operation_id: &str,
) -> Result<Option<AgentDetail>, PaseoClientError> {
    if let Some(direct) = client.fetch_agent_detail(operation_id).await?
        && is_adoptable_operation(&direct, operation_id)
    {
        return Ok(Some(direct));
    }
    if let Ok(agents) = client.list_agents_detail().await {
        return Ok(agents
            .into_iter()
            .find(|detail| is_adoptable_operation(detail, operation_id)));
    }
    Ok(None)
}

async fn find_adoptable_on_route(
    route: &mut super::client::PaseoRoute<'_>,
    operation_id: &str,
) -> Result<Option<AgentDetail>, PaseoClientError> {
    if let Some(direct) = route.fetch_agent_detail(operation_id).await?
        && is_adoptable_operation(&direct, operation_id)
    {
        return Ok(Some(direct));
    }
    if let Ok(agents) = route.list_agents_detail().await {
        return Ok(agents
            .into_iter()
            .find(|detail| is_adoptable_operation(detail, operation_id)));
    }
    Ok(None)
}

fn is_adoptable_operation(detail: &AgentDetail, operation_id: &str) -> bool {
    if detail.is_archived() {
        return false;
    }
    if let Some(transfer) = detail.labels.get("coordTransfer") {
        return transfer == operation_id;
    }
    detail.id == operation_id
}

fn spawned_from_detail(
    server_id: &str,
    detail: AgentDetail,
    fallback_profile: &str,
) -> SpawnedCoordinator {
    let profile_id = detail
        .labels
        .get("coordProfile")
        .cloned()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| fallback_profile.to_owned());
    let runtime_id = detail.id;
    SpawnedCoordinator {
        session_id: format!("paseo/{server_id}/{runtime_id}"),
        runtime_id,
        profile_id,
    }
}

fn parse_session_target(session_id: &str) -> Result<(Option<&str>, &str), String> {
    let trimmed = session_id.trim();
    if trimmed.is_empty() {
        return Err("empty coordinator session id".to_owned());
    }
    if let Some(rest) = trimmed.strip_prefix("paseo/") {
        let mut parts = rest.split('/');
        let server = parts.next().map(str::trim).filter(|s| !s.is_empty());
        let agent = parts.next().map(str::trim).filter(|s| !s.is_empty());
        if parts.next().is_some() {
            return Err(format!("invalid Paseo session URI `{trimmed}`"));
        }
        let (Some(srv), Some(aid)) = (server, agent) else {
            return Err(format!("invalid Paseo session URI `{trimmed}`"));
        };
        return Ok((Some(srv), aid));
    }
    Ok((None, trimmed))
}

fn needs_timeline_error_probe(detail: &AgentDetail) -> bool {
    if detail.is_archived() {
        return false;
    }
    let status = detail.status.trim().to_ascii_lowercase();
    let is_error_status = matches!(status.as_str(), "error" | "failed");
    match detail.error_text() {
        Some(text) => !is_quota_limit_error(text),
        None => is_error_status,
    }
}

fn classify_agent_detail(
    detail: Option<&AgentDetail>,
    timeline_tail: Option<&RawTimelinePage>,
) -> SessionHealth {
    let Some(agent) = detail else {
        return SessionHealth::Missing;
    };
    if agent.is_archived() {
        return SessionHealth::Missing;
    }
    let status = agent.status.trim().to_ascii_lowercase();
    if matches!(
        status.as_str(),
        "stopped" | "archived" | "removed" | "closed" | "deleted"
    ) {
        return SessionHealth::Missing;
    }

    let snapshot_error = agent.error_text();
    let is_error_status = matches!(status.as_str(), "error" | "failed");
    if is_error_status || snapshot_error.is_some() {
        let detail_msg = resolve_error_detail(snapshot_error, timeline_tail);
        if is_quota_limit_error(&detail_msg) {
            return SessionHealth::QuotaExhausted(detail_msg);
        }
        return SessionHealth::Errored(detail_msg);
    }

    if matches!(
        status.as_str(),
        "running" | "busy" | "working" | "streaming"
    ) || agent.active_turn.is_some()
        || !agent.pending_permissions.is_empty()
    {
        return SessionHealth::Running;
    }

    SessionHealth::Idle
}

fn resolve_error_detail(
    snapshot_error: Option<&str>,
    timeline_tail: Option<&RawTimelinePage>,
) -> String {
    if let Some(msg) = snapshot_error
        && is_quota_limit_error(msg)
    {
        return truncate_to_chars(msg, MAX_HEALTH_ERROR_CHARS);
    }
    if let Some(page) = timeline_tail
        && let Some(entries) = page.entries.as_deref()
    {
        for entry in entries.iter().rev() {
            if let Some(text) = entry
                .item
                .as_ref()
                .and_then(|item| item.text.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && is_quota_limit_error(text)
            {
                return truncate_to_chars(text, MAX_HEALTH_ERROR_CHARS);
            }
        }
    }
    if let Some(msg) = snapshot_error {
        return truncate_to_chars(msg, MAX_HEALTH_ERROR_CHARS);
    }
    if let Some(page) = timeline_tail
        && let Some(entries) = page.entries.as_deref()
    {
        for entry in entries.iter().rev() {
            if let Some(text) = entry
                .item
                .as_ref()
                .and_then(|item| item.text.as_deref())
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                return truncate_to_chars(text, MAX_HEALTH_ERROR_CHARS);
            }
        }
    }
    "agent reported error status".to_owned()
}

fn is_idempotent_archive_error(err: &PaseoClientError) -> bool {
    let PaseoClientError::Rpc { message, code } = err else {
        return false;
    };
    let lower_msg = message.to_ascii_lowercase();
    let lower_code = code
        .as_deref()
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    lower_msg.contains("not found")
        || lower_msg.contains("already archived")
        || lower_msg.contains("unknown agent")
        || lower_code.contains("not_found")
        || lower_code.contains("already_archived")
}

fn deterministic_boot_message_id(agent_id: &str, prompt: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"coord-boot-v1:");
    hasher.update(agent_id.as_bytes());
    hasher.update(b":");
    hasher.update(prompt.as_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0_u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    bytes[6] = (bytes[6] & 0x0f) | 0x50;
    bytes[8] = (bytes[8] & 0x3f) | 0x80;
    let hex_str = hex::encode(bytes);
    format!(
        "{}-{}-{}-{}-{}",
        &hex_str[0..8],
        &hex_str[8..12],
        &hex_str[12..16],
        &hex_str[16..20],
        &hex_str[20..32]
    )
}

fn current_unix_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| i64::try_from(d.as_secs()).ok())
        .unwrap_or(0)
}
