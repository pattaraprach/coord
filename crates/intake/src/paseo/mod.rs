//! Native Paseo WebSocket client, timeline normalizer, epoch replay prover, and session sync.

mod client;
mod live_presence;
mod page;
mod protocol;
mod replay;
pub mod routing;
mod runtime;
mod sessions;

use std::path::Path;

use crate::error::AppError;
use crate::{Reply, db, messaging};

pub use client::{HANDSHAKE_TIMEOUT, PaseoClient, PaseoClientError, PaseoRoute, RPC_TIMEOUT};
pub(crate) use live_presence::staff_roster_key;
pub use live_presence::{
    COMPLETED_HOLD_SECS, LiveAgentPresence, LivePresenceSnapshot, LivePresenceStore,
    MAX_LIVE_PRESENCE_AGENTS, STALE_PRESENCE_SECS, classify_tool_phase,
    run_live_presence_subscriber,
};
pub use page::{
    NormalizedMessage, PageNormalizeError, PriorCheckpoint, ReplayProof, SyncPagePayload,
    normalize_page,
};
pub use protocol::{
    ActiveTurnBehavior, AgentDetail, AgentSnapshot, ArchiveAgentParams, ArchiveAgentResponse,
    CreateAgentConfig, CreateAgentParams, CreateAgentResponse, HostDirectory, HostSelf,
    HostSummary, RawTimelineEntry, RawTimelineItem, RawTimelinePage, SendAgentMessageParams,
    SendAgentMessageResponse, ServerInfo, TimelineCursor, TimelineDiscontinuityFlags,
};
pub use replay::{MAX_REPLAY_PAGES, ReadPageError, TIMELINE_PAGE_LIMIT, TimelineReader, read_page};
pub use routing::{
    CoordinatorTargetSource, DEFAULT_PASEO_PORT, DEFAULT_ROUTED_SEND_TIMEOUT, PaseoRoutedTransport,
    ResolvedCoordinatorTarget, RoutedDeliveryOutcome, RoutedMessageRequest, RoutedMessageTransport,
    deliver_best_effort, deterministic_message_id, paseo_port_from_env, resolve_attributed_target,
    resolve_attributed_target_with_env, resolve_coordinator_target,
    resolve_coordinator_target_for_project, resolve_coordinator_target_with_env,
};
pub use runtime::{PaseoCoordinatorRuntime, PaseoRuntimeConfig};
pub use sessions::{
    PaseoSessionTarget, PaseoSessionsConfig, ResolvedSessions, SessionConfigError, resolve_sessions,
};

/// Configuration for synchronizing one Paseo session into Coord intake storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaseoSyncConfig {
    /// Local Paseo daemon WebSocket URL (for example `ws://127.0.0.1:6767/ws`).
    pub url: String,
    /// Validated server and agent target to capture.
    pub target: PaseoSessionTarget,
}

impl PaseoSyncConfig {
    /// Build a sync configuration targeting a local Paseo daemon on `127.0.0.1:<port>`.
    pub fn for_port(port: u16, target: PaseoSessionTarget) -> Self {
        Self {
            url: format!("ws://127.0.0.1:{port}/ws"),
            target,
        }
    }

    /// Build a sync configuration targeting an explicit WebSocket URL.
    pub fn for_url(url: impl Into<String>, target: PaseoSessionTarget) -> Self {
        Self {
            url: url.into(),
            target,
        }
    }
}

/// Connect to Paseo, read one validated timeline page (replaying on epoch reset), and sync into `SQLite`.
///
/// On history discontinuities or replay SHA-256 mismatch, commits a fail-closed `"gap"` state.
/// On transport or host availability failures, commits an `"unavailable"` state.
pub async fn sync_paseo_session(db_path: &str, config: &PaseoSyncConfig, now_secs: i64) -> Reply {
    let prior = match load_prior_checkpoint(db_path, &config.target.source).await {
        Ok(checkpoint) => checkpoint,
        Err(error) => return Err(error).into(),
    };

    let payload = match fetch_target_page(&config.url, &config.target, prior.as_ref(), now_secs)
        .await
    {
        Ok(page) => page,
        Err(ReadPageError::HistoryGap(_)) => SyncPagePayload::gap(&config.target.source, now_secs),
        Err(ReadPageError::Unavailable(_) | ReadPageError::Client(_)) => {
            SyncPagePayload::unavailable(&config.target.source, now_secs)
        }
    };

    let serialized = match serde_json::to_string(&payload) {
        Ok(json) => json,
        Err(error) => return Err(AppError::Json(error)).into(),
    };
    let reply = crate::sync(db_path, &serialized).await;
    if payload.replay.is_some() && !reply.succeeded() {
        let gap = SyncPagePayload::gap(&config.target.source, payload.observed_at);
        let gap_json = match serde_json::to_string(&gap) {
            Ok(json) => json,
            Err(error) => return Err(AppError::Json(error)).into(),
        };
        return crate::sync(db_path, &gap_json).await;
    }
    reply
}

async fn load_prior_checkpoint(
    db_path: &str,
    source: &str,
) -> Result<Option<PriorCheckpoint>, AppError> {
    if !Path::new(db_path).try_exists()? {
        return Ok(None);
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < 4 {
        return Ok(None);
    }
    let checkpoint = messaging::checkpoints::read(&mut conn, source).await?;
    Ok(checkpoint.map(|cp| PriorCheckpoint {
        epoch: cp.epoch,
        through: cp.through,
        position: cp.position,
        activity_at: cp.activity_at,
    }))
}

async fn fetch_target_page(
    url: &str,
    target: &PaseoSessionTarget,
    prior: Option<&PriorCheckpoint>,
    now_secs: i64,
) -> Result<SyncPagePayload, ReadPageError> {
    let mut client = PaseoClient::connect_url(url).await?;
    let outcome = fetch_with_client(&mut client, target, prior, now_secs).await;
    let _ = client.close().await;
    outcome
}

async fn fetch_with_client(
    client: &mut PaseoClient,
    target: &PaseoSessionTarget,
    prior: Option<&PriorCheckpoint>,
    now_secs: i64,
) -> Result<SyncPagePayload, ReadPageError> {
    let directory = client.list_hosts().await?;
    if directory.self_host.server_id == target.server {
        let fetched = client.fetch_agent(&target.agent).await?;
        return replay::read_page_with_optional_agent(
            client,
            target,
            prior,
            now_secs,
            fetched.as_ref(),
        )
        .await;
    }
    let online = directory.hosts.iter().any(|host| {
        host.server_id.as_deref() == Some(target.server.as_str()) && host.status == "online"
    });
    if !online {
        return Err(ReadPageError::Unavailable("host unavailable".to_owned()));
    }
    let mut route = client.open_host_route(&target.server).await?;
    let outcome = async {
        let fetched = route.fetch_agent(&target.agent).await?;
        replay::read_page_with_optional_agent(&mut route, target, prior, now_secs, fetched.as_ref())
            .await
    }
    .await;
    let _ = route.close().await;
    outcome
}
