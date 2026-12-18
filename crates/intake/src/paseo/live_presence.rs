//! Bounded in-memory Paseo live WebSocket presence store and multi-host subscriber.
//!
//! Subscribes to the local Paseo daemon and every online peer host reachable over
//! `hosts.route` tunnels, classifies real-time tool/turn events into strictly
//! allowlisted [`LiveWorkerPhase`] values, and notifies observers only when visible
//! staff-facing presence actually changes. Never writes to `SQLite`.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use coord_domain::LiveWorkerPhase;
use futures_util::{SinkExt as _, StreamExt as _};
use serde::Serialize;
use serde_json::Value;
use sha2::{Digest as _, Sha256};
use tokio::net::TcpStream;
use tokio::sync::{Notify, watch};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async_with_config};
use uuid::Uuid;

use super::client::{HANDSHAKE_TIMEOUT, PaseoClientError};
use super::protocol::{
    AgentStatusPayload, AgentStreamEvent, AgentStreamPayload, AgentUpdatePayload, FetchAgentsEntry,
    FetchAgentsPage, FetchAgentsRequest, FetchAgentsResponsePayload, FetchAgentsSubscribe,
    HelloMessage, HostsListRequest, HostsListResponse, HostsRouteClosedPayload,
    HostsRouteFramePayload, HostsRouteFrameRequest, HostsRouteOpenRequest, HostsRouteOpenResponse,
    LiveAgentRecord, RpcErrorPayload, ServerInfo, SessionInboundEnvelope, SessionOutboundMessage,
    TimelineSetSubscriptionRequest, WsOutboundEnvelope,
};

/// Duration in seconds a finished turn stays in [`LiveWorkerPhase::Completed`] before idling.
pub const COMPLETED_HOLD_SECS: i64 = 12;

/// Duration in seconds after which an active live phase expires if no event arrives.
pub const STALE_PRESENCE_SECS: i64 = 90;

/// Maximum number of live agent entries retained in memory across all connected hosts.
pub const MAX_LIVE_PRESENCE_AGENTS: usize = 256;

/// Page size requested from each Paseo daemon when subscribing to active agents.
const FETCH_AGENTS_PAGE_LIMIT: u32 = 100;

/// Maximum agent timeline subscriptions requested per host tunnel.
const MAX_SUBSCRIBED_AGENTS_PER_HOST: usize = 100;

/// Initial reconnect delay when the local Paseo daemon is offline or restarting.
const INITIAL_RECONNECT_BACKOFF: Duration = Duration::from_secs(2);

/// Maximum reconnect delay cap under repeated connection failures.
const MAX_RECONNECT_BACKOFF: Duration = Duration::from_secs(30);

/// Periodic cadence for keepalive ping and peer host re-discovery.
const HOST_REFRESH_INTERVAL: Duration = Duration::from_secs(30);

/// Minimum session lifetime after which reconnect backoff resets to [`INITIAL_RECONNECT_BACKOFF`].
const HEALTHY_SESSION_RESET: Duration = Duration::from_secs(10);

/// Upper bound on inbound WebSocket frames, matching the native Paseo RPC client.
const MAX_WS_MESSAGE_BYTES: usize = 4 * 1024 * 1024;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// Point-in-time live presence for one Paseo agent after TTL evaluation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveAgentPresence {
    /// Raw Paseo agent identifier (internal matching only; never emitted to staff JSON).
    pub agent_id: String,
    /// Optional opaque staff roster key when `agent_id` is a non-nil UUID.
    pub roster_key: Option<u64>,
    /// Normalized lowercase 8-character prefix for matching against monitor snapshots.
    pub short_id: Option<String>,
    /// Latest normalized agent status (`"running"`, `"idle"`, `"error"`, etc.).
    pub status: String,
    /// Current allowlisted live phase, or `None` when idle or expired.
    pub live_phase: Option<LiveWorkerPhase>,
}

/// Immutable point-in-time view of active live presence and completion sequence.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LivePresenceSnapshot {
    /// Monotonic counter incremented when a live worker finishes a turn.
    pub swallow_seq: u64,
    /// Live entries keyed by lowercase raw Paseo `agent_id`.
    pub by_agent_id: BTreeMap<String, LiveAgentPresence>,
    /// Index from opaque `staff_roster_key` to lowercase raw `agent_id`.
    pub by_roster_key: BTreeMap<u64, String>,
    /// Unique index from 8-char lowercase prefix to lowercase raw `agent_id`.
    pub by_short_id: BTreeMap<String, String>,
}

impl LivePresenceSnapshot {
    /// Look up live presence by raw `agent_id`, opaque `roster_key`, or unique 8-char `short_id`.
    pub fn lookup(
        &self,
        agent_id: Option<&str>,
        roster_key: Option<u64>,
        short_id: Option<&str>,
    ) -> Option<&LiveAgentPresence> {
        if let Some(id) = agent_id {
            let key = id.trim().to_ascii_lowercase();
            if let Some(entry) = self.by_agent_id.get(&key) {
                return Some(entry);
            }
        }
        if let Some(key) = roster_key
            && let Some(id) = self.by_roster_key.get(&key)
            && let Some(entry) = self.by_agent_id.get(id)
        {
            return Some(entry);
        }
        if let Some(prefix) = short_id {
            let key = prefix.trim().to_ascii_lowercase();
            if let Some(id) = self.by_short_id.get(&key)
                && let Some(entry) = self.by_agent_id.get(id)
            {
                return Some(entry);
            }
        }
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PermissionFlag {
    Clear,
    Pending,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentEntry {
    agent_id: String,
    host_key: String,
    roster_key: Option<u64>,
    short_id: Option<String>,
    status: String,
    phase: Option<LiveWorkerPhase>,
    permissions: PermissionFlag,
    updated_at: i64,
    completed_at: Option<i64>,
}

impl AgentEntry {
    fn new(agent_id: String, host_key: String, now_secs: i64) -> Self {
        let roster_key = staff_roster_key(&agent_id);
        let short_id = normalized_short_id(&agent_id);
        Self {
            agent_id,
            host_key,
            roster_key,
            short_id,
            status: "idle".to_owned(),
            phase: None,
            permissions: PermissionFlag::Clear,
            updated_at: now_secs,
            completed_at: None,
        }
    }

    fn effective_status_and_phase(&self, now_secs: i64) -> (&str, Option<LiveWorkerPhase>) {
        match self.phase {
            Some(LiveWorkerPhase::Completed) => {
                let done_at = self.completed_at.unwrap_or(self.updated_at);
                if now_secs.saturating_sub(done_at) < COMPLETED_HOLD_SECS {
                    ("idle", Some(LiveWorkerPhase::Completed))
                } else {
                    ("idle", None)
                }
            }
            Some(active) => {
                if now_secs.saturating_sub(self.updated_at) < STALE_PRESENCE_SECS {
                    (self.status.as_str(), Some(active))
                } else {
                    (self.status.as_str(), None)
                }
            }
            None => (self.status.as_str(), None),
        }
    }

    fn expiry_at(&self) -> Option<i64> {
        match self.phase {
            Some(LiveWorkerPhase::Completed) => Some(
                self.completed_at
                    .unwrap_or(self.updated_at)
                    .saturating_add(COMPLETED_HOLD_SECS),
            ),
            Some(_) => Some(self.updated_at.saturating_add(STALE_PRESENCE_SECS)),
            None => None,
        }
    }

    fn expire_in_place(&mut self, now_secs: i64) -> bool {
        let Some(phase) = self.phase else {
            return false;
        };
        let expired = match phase {
            LiveWorkerPhase::Completed => {
                let done_at = self.completed_at.unwrap_or(self.updated_at);
                now_secs.saturating_sub(done_at) >= COMPLETED_HOLD_SECS
            }
            _ => now_secs.saturating_sub(self.updated_at) >= STALE_PRESENCE_SECS,
        };
        if !expired {
            return false;
        }
        self.phase = None;
        self.completed_at = None;
        self.permissions = PermissionFlag::Clear;
        if phase == LiveWorkerPhase::Completed {
            "idle".clone_into(&mut self.status);
        }
        true
    }
}

#[derive(Debug, Default)]
struct StoreInner {
    entries: BTreeMap<String, AgentEntry>,
    swallow_seq: u64,
    version: u64,
}

impl StoreInner {
    fn ensure_capacity(&mut self, incoming_key: &str, now_secs: i64) {
        if self.entries.contains_key(incoming_key) || self.entries.len() < MAX_LIVE_PRESENCE_AGENTS
        {
            return;
        }
        for entry in self.entries.values_mut() {
            let _ = entry.expire_in_place(now_secs);
        }
        while self.entries.len() >= MAX_LIVE_PRESENCE_AGENTS {
            let victim = self
                .entries
                .iter()
                .min_by_key(|(_, entry)| {
                    (
                        entry.phase.is_some_and(LiveWorkerPhase::is_working),
                        entry.updated_at,
                    )
                })
                .map(|(k, _)| k.clone());
            let Some(key) = victim else {
                break;
            };
            self.entries.remove(&key);
        }
    }

    fn visible_tuple(&self, key: &str, now_secs: i64) -> Option<(String, Option<LiveWorkerPhase>)> {
        let entry = self.entries.get(key)?;
        let (status, phase) = entry.effective_status_and_phase(now_secs);
        Some((status.to_owned(), phase))
    }

    fn upsert_agent_record(
        &mut self,
        host_key: &str,
        record: &LiveAgentRecord,
        now_secs: i64,
    ) -> bool {
        let raw_id = record.id.trim();
        if raw_id.is_empty() {
            return false;
        }
        let key = raw_id.to_ascii_lowercase();
        let status = normalize_agent_status(&record.status);
        if is_terminal_status(&status) {
            return self.entries.remove(&key).is_some();
        }
        let perms = if record.has_pending_permissions() {
            PermissionFlag::Pending
        } else {
            PermissionFlag::Clear
        };
        self.apply_status_transition(host_key, raw_id, &status, perms, now_secs)
    }

    fn apply_status_transition(
        &mut self,
        host_key: &str,
        raw_id: &str,
        status: &str,
        permissions: PermissionFlag,
        now_secs: i64,
    ) -> bool {
        let key = raw_id.to_ascii_lowercase();
        if is_terminal_status(status) {
            return self.entries.remove(&key).is_some();
        }
        let before = self.visible_tuple(&key, now_secs);
        let before_seq = self.swallow_seq;

        self.ensure_capacity(&key, now_secs);
        let entry = self
            .entries
            .entry(key.clone())
            .or_insert_with(|| AgentEntry::new(raw_id.to_owned(), host_key.to_owned(), now_secs));
        host_key.clone_into(&mut entry.host_key);
        let was_working = is_working_status(&entry.status)
            || entry.phase.is_some_and(LiveWorkerPhase::is_working);
        let was_completed = entry.phase == Some(LiveWorkerPhase::Completed);

        entry.permissions = permissions;
        entry.updated_at = now_secs;

        if permissions == PermissionFlag::Pending || status == "error" {
            status.clone_into(&mut entry.status);
            entry.phase = Some(LiveWorkerPhase::Waiting);
            entry.completed_at = None;
        } else if is_working_status(status) {
            status.clone_into(&mut entry.status);
            entry.completed_at = None;
            if matches!(
                entry.phase,
                None | Some(LiveWorkerPhase::Completed | LiveWorkerPhase::Waiting)
            ) {
                entry.phase = Some(LiveWorkerPhase::Thinking);
            }
        } else if was_working && !was_completed {
            "idle".clone_into(&mut entry.status);
            entry.phase = Some(LiveWorkerPhase::Completed);
            entry.completed_at = Some(now_secs);
            self.swallow_seq = self.swallow_seq.saturating_add(1);
        } else if was_completed {
            let done_at = entry.completed_at.unwrap_or(now_secs);
            "idle".clone_into(&mut entry.status);
            if now_secs.saturating_sub(done_at) >= COMPLETED_HOLD_SECS {
                entry.phase = None;
                entry.completed_at = None;
            }
        } else {
            status.clone_into(&mut entry.status);
            entry.phase = None;
            entry.completed_at = None;
        }

        let after = self.visible_tuple(&key, now_secs);
        before != after || self.swallow_seq != before_seq
    }

    fn apply_stream_event(
        &mut self,
        host_key: &str,
        raw_id: &str,
        event: &AgentStreamEvent,
        now_secs: i64,
    ) -> bool {
        let key = raw_id.to_ascii_lowercase();
        let before = self.visible_tuple(&key, now_secs);
        let before_seq = self.swallow_seq;

        self.ensure_capacity(&key, now_secs);
        let entry = self
            .entries
            .entry(key.clone())
            .or_insert_with(|| AgentEntry::new(raw_id.to_owned(), host_key.to_owned(), now_secs));
        host_key.clone_into(&mut entry.host_key);
        entry.updated_at = now_secs;

        match event.event_type.as_str() {
            "turn_started" => {
                "running".clone_into(&mut entry.status);
                entry.phase = Some(LiveWorkerPhase::Thinking);
                entry.permissions = PermissionFlag::Clear;
                entry.completed_at = None;
            }
            "timeline" => {
                if let Some(item) = &event.item
                    && item.item_type == "tool_call"
                {
                    let item_status = item
                        .status
                        .as_deref()
                        .unwrap_or("running")
                        .trim()
                        .to_ascii_lowercase();
                    match item_status.as_str() {
                        "" | "running" | "in_progress" | "started" => {
                            let phase = classify_tool_phase(item.name.as_deref().unwrap_or(""));
                            "running".clone_into(&mut entry.status);
                            entry.phase = Some(phase);
                            entry.completed_at = None;
                        }
                        "completed" | "done" | "failed" | "canceled" => {
                            "running".clone_into(&mut entry.status);
                            entry.phase = Some(LiveWorkerPhase::Thinking);
                            entry.completed_at = None;
                        }
                        _ => {}
                    }
                }
            }
            "permission_request" => {
                entry.permissions = PermissionFlag::Pending;
                entry.phase = Some(LiveWorkerPhase::Waiting);
                entry.completed_at = None;
            }
            "permission_resolved" => {
                entry.permissions = PermissionFlag::Clear;
                if entry.phase == Some(LiveWorkerPhase::Waiting) {
                    "running".clone_into(&mut entry.status);
                    entry.phase = Some(LiveWorkerPhase::Thinking);
                }
            }
            "turn_completed" => {
                "idle".clone_into(&mut entry.status);
                entry.phase = Some(LiveWorkerPhase::Completed);
                entry.permissions = PermissionFlag::Clear;
                entry.completed_at = Some(now_secs);
                self.swallow_seq = self.swallow_seq.saturating_add(1);
            }
            "turn_failed" => {
                "error".clone_into(&mut entry.status);
                entry.phase = Some(LiveWorkerPhase::Waiting);
                entry.completed_at = None;
            }
            "turn_canceled" => {
                "idle".clone_into(&mut entry.status);
                entry.phase = None;
                entry.permissions = PermissionFlag::Clear;
                entry.completed_at = None;
            }
            _ => {}
        }

        let after = self.visible_tuple(&key, now_secs);
        before != after || self.swallow_seq != before_seq
    }

    fn build_snapshot(&self, now_secs: i64) -> LivePresenceSnapshot {
        let mut by_agent_id = BTreeMap::new();
        let mut by_roster_key = BTreeMap::new();
        let mut short_counts: BTreeMap<String, usize> = BTreeMap::new();

        for (key, entry) in &self.entries {
            let (status, live_phase) = entry.effective_status_and_phase(now_secs);
            if let Some(roster_key) = entry.roster_key {
                by_roster_key.insert(roster_key, key.clone());
            }
            if let Some(short_id) = &entry.short_id {
                *short_counts.entry(short_id.clone()).or_default() += 1;
            }
            by_agent_id.insert(
                key.clone(),
                LiveAgentPresence {
                    agent_id: entry.agent_id.clone(),
                    roster_key: entry.roster_key,
                    short_id: entry.short_id.clone(),
                    status: status.to_owned(),
                    live_phase,
                },
            );
        }

        let mut by_short_id = BTreeMap::new();
        for (key, entry) in &self.entries {
            if let Some(short_id) = &entry.short_id
                && short_counts.get(short_id).copied() == Some(1)
            {
                by_short_id.insert(short_id.clone(), key.clone());
            }
        }

        LivePresenceSnapshot {
            swallow_seq: self.swallow_seq,
            by_agent_id,
            by_roster_key,
            by_short_id,
        }
    }
}

/// Thread-safe, bounded in-memory store for real-time Paseo agent presence.
///
/// Updates trigger [`LivePresenceStore::notified`] and [`LivePresenceStore::subscribe_version`]
/// strictly when visible staff-facing state (`status`, `live_phase`, or `swallow_seq`) changes.
#[derive(Debug)]
pub struct LivePresenceStore {
    inner: Mutex<StoreInner>,
    notify: Notify,
    version_tx: watch::Sender<u64>,
}

impl Default for LivePresenceStore {
    fn default() -> Self {
        Self::new()
    }
}

const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<LivePresenceStore>();
};

impl LivePresenceStore {
    /// Create an empty in-memory live presence store.
    pub fn new() -> Self {
        let (version_tx, _) = watch::channel(0_u64);
        Self {
            inner: Mutex::new(StoreInner::default()),
            notify: Notify::new(),
            version_tx,
        }
    }

    /// Wait until visible presence state changes.
    pub async fn notified(&self) {
        self.notify.notified().await;
    }

    /// Subscribe to monotonic visible-presence version changes.
    ///
    /// Every subscriber gets an independent [`watch::Receiver`] so multiple concurrent
    /// consumers (such as the Staff snapshot debouncer and Owner Board SSE broadcaster)
    /// all wake reliably on every visible change.
    pub fn subscribe_version(&self) -> watch::Receiver<u64> {
        self.version_tx.subscribe()
    }

    fn publish_version(&self, new_version: Option<u64>) -> bool {
        let Some(version) = new_version else {
            return false;
        };
        self.version_tx.send_if_modified(|current| {
            if version > *current {
                *current = version;
                true
            } else {
                false
            }
        });
        self.notify.notify_waiters();
        true
    }

    /// Monotonic version incremented whenever visible staff-facing state changes.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn version(&self) -> u64 {
        self.inner
            .lock()
            .expect("live presence lock poisoned")
            .version
    }

    /// Current monotonic completion sequence (`swallow_seq`).
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn swallow_seq(&self) -> u64 {
        self.inner
            .lock()
            .expect("live presence lock poisoned")
            .swallow_seq
    }

    /// Earliest Unix second when any active or completed phase will expire, if any.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn next_expiry_at(&self) -> Option<i64> {
        let guard = self.inner.lock().expect("live presence lock poisoned");
        guard
            .entries
            .values()
            .filter_map(AgentEntry::expiry_at)
            .min()
    }

    /// Read an immutable snapshot evaluated at `now_secs` (applying 12s/90s TTLs).
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn snapshot_at(&self, now_secs: i64) -> LivePresenceSnapshot {
        self.snapshot_with_version(now_secs).1
    }

    /// Atomically capture `(version, snapshot)` evaluated at `now_secs`.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn snapshot_with_version(&self, now_secs: i64) -> (u64, LivePresenceSnapshot) {
        let guard = self.inner.lock().expect("live presence lock poisoned");
        (guard.version, guard.build_snapshot(now_secs))
    }

    /// Transition any expired 12s completed holds or 90s stale active phases to idle.
    ///
    /// Returns `true` and notifies waiters when any entry's visible state changed.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn expire_stale(&self, now_secs: i64) -> bool {
        let new_version = {
            let mut guard = self.inner.lock().expect("live presence lock poisoned");
            let mut any_changed = false;
            for entry in guard.entries.values_mut() {
                if entry.expire_in_place(now_secs) {
                    any_changed = true;
                }
            }
            if any_changed {
                guard.version = guard.version.saturating_add(1);
                Some(guard.version)
            } else {
                None
            }
        };
        self.publish_version(new_version)
    }

    /// Remove all tracked agents owned by `host_key` (for example when a peer tunnel closes).
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn remove_host(&self, host_key: &str) -> bool {
        let new_version = {
            let mut guard = self.inner.lock().expect("live presence lock poisoned");
            let before = guard.entries.len();
            guard.entries.retain(|_, entry| entry.host_key != host_key);
            if guard.entries.len() == before {
                None
            } else {
                guard.version = guard.version.saturating_add(1);
                Some(guard.version)
            }
        };
        self.publish_version(new_version)
    }

    /// Apply one decoded Paseo session message (`fetch_agents_response`, `agent_update`,
    /// `agent_status`, or `agent_stream`) at `now_secs`.
    ///
    /// Returns `true` and notifies waiters only when visible staff-facing state changed.
    ///
    /// # Panics
    /// Panics if the internal mutex is poisoned.
    pub fn apply_session_frame(
        &self,
        host_key: &str,
        msg_type: &str,
        payload: &Value,
        now_secs: i64,
    ) -> bool {
        match msg_type {
            "fetch_agents_response" => self.apply_fetch_agents(host_key, payload, now_secs),
            "agent_update" => self.apply_agent_update(host_key, payload, now_secs),
            "agent_status" => self.apply_agent_status(host_key, payload, now_secs),
            "agent_stream" => self.apply_agent_stream(host_key, payload, now_secs),
            _ => false,
        }
    }

    fn apply_fetch_agents(&self, host_key: &str, payload: &Value, now_secs: i64) -> bool {
        let Ok(parsed) = serde_json::from_value::<FetchAgentsResponsePayload>(payload.clone())
        else {
            return false;
        };
        let records: Vec<LiveAgentRecord> = parsed
            .entries
            .into_iter()
            .map(FetchAgentsEntry::into_agent)
            .chain(parsed.agents)
            .collect();
        let complete_page = records.len() < usize::try_from(FETCH_AGENTS_PAGE_LIMIT).unwrap_or(100);
        let new_version = {
            let mut guard = self.inner.lock().expect("live presence lock poisoned");
            let mut any_changed = false;
            let mut seen_keys = BTreeSet::new();
            for record in &records {
                let id = record.id.trim();
                if !id.is_empty() {
                    seen_keys.insert(id.to_ascii_lowercase());
                }
                if guard.upsert_agent_record(host_key, record, now_secs) {
                    any_changed = true;
                }
            }
            if complete_page {
                let before = guard.entries.len();
                guard.entries.retain(|key, entry| {
                    if entry.host_key != host_key || seen_keys.contains(key) {
                        return true;
                    }
                    entry.phase == Some(LiveWorkerPhase::Completed)
                        && now_secs.saturating_sub(entry.completed_at.unwrap_or(entry.updated_at))
                            < COMPLETED_HOLD_SECS
                });
                if guard.entries.len() != before {
                    any_changed = true;
                }
            }
            if any_changed {
                guard.version = guard.version.saturating_add(1);
                Some(guard.version)
            } else {
                None
            }
        };
        self.publish_version(new_version)
    }

    fn apply_agent_update(&self, host_key: &str, payload: &Value, now_secs: i64) -> bool {
        let Ok(parsed) = serde_json::from_value::<AgentUpdatePayload>(payload.clone()) else {
            return false;
        };
        let kind = parsed.kind.trim().to_ascii_lowercase();
        let new_version = {
            let mut guard = self.inner.lock().expect("live presence lock poisoned");
            let updated = if kind == "remove" {
                let id = parsed
                    .agent
                    .as_ref()
                    .map(|a| a.id.as_str())
                    .or(parsed.agent_id.as_deref())
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                id.is_some_and(|raw| guard.entries.remove(&raw.to_ascii_lowercase()).is_some())
            } else if let Some(record) = &parsed.agent {
                guard.upsert_agent_record(host_key, record, now_secs)
            } else {
                false
            };
            if updated {
                guard.version = guard.version.saturating_add(1);
                Some(guard.version)
            } else {
                None
            }
        };
        self.publish_version(new_version)
    }

    fn apply_agent_status(&self, host_key: &str, payload: &Value, now_secs: i64) -> bool {
        let Ok(parsed) = serde_json::from_value::<AgentStatusPayload>(payload.clone()) else {
            return false;
        };
        let raw_id = parsed.agent_id.trim();
        if raw_id.is_empty() {
            return false;
        }
        let status = normalize_agent_status(&parsed.status);
        let perms = info_permission_flag(parsed.info.as_ref());
        let new_version = {
            let mut guard = self.inner.lock().expect("live presence lock poisoned");
            let updated = guard.apply_status_transition(host_key, raw_id, &status, perms, now_secs);
            if updated {
                guard.version = guard.version.saturating_add(1);
                Some(guard.version)
            } else {
                None
            }
        };
        self.publish_version(new_version)
    }

    fn apply_agent_stream(&self, host_key: &str, payload: &Value, now_secs: i64) -> bool {
        if !is_relevant_stream_event(payload) {
            return false;
        }
        let Ok(parsed) = serde_json::from_value::<AgentStreamPayload>(payload.clone()) else {
            return false;
        };
        let raw_id = parsed.agent_id.trim();
        if raw_id.is_empty() {
            return false;
        }
        let new_version = {
            let mut guard = self.inner.lock().expect("live presence lock poisoned");
            let updated = guard.apply_stream_event(host_key, raw_id, &parsed.event, now_secs);
            if updated {
                guard.version = guard.version.saturating_add(1);
                Some(guard.version)
            } else {
                None
            }
        };
        self.publish_version(new_version)
    }
}

const TOOL_WRITE_PATTERNS: &[&str] = &[
    "edit",
    "write",
    "replace",
    "insert",
    "patch",
    "apply_patch",
    "notebook",
    "create_file",
    "multi_replace",
    "delete",
];

const TOOL_SHELL_PATTERNS: &[&str] = &[
    "bash",
    "shell",
    "run_command",
    "exec",
    "terminal",
    "command",
    "test",
    "build",
];

const TOOL_READ_PATTERNS: &[&str] = &[
    "read",
    "grep",
    "glob",
    "find",
    "search",
    "list",
    "view",
    "fetch",
    "web",
    "codegraph",
    "get_",
];

/// Classify a raw tool name from Claude, Gemini Neon, Codex, or `OpenCode` into an allowlisted
/// [`LiveWorkerPhase`]. Never returns or stores the raw tool name.
pub fn classify_tool_phase(tool_name: &str) -> LiveWorkerPhase {
    let lower = tool_name.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return LiveWorkerPhase::Thinking;
    }
    if TOOL_WRITE_PATTERNS.iter().any(|pat| lower.contains(pat)) {
        return LiveWorkerPhase::Writing;
    }
    if TOOL_SHELL_PATTERNS.iter().any(|pat| lower.contains(pat)) {
        return LiveWorkerPhase::Testing;
    }
    if TOOL_READ_PATTERNS.iter().any(|pat| lower.contains(pat))
        || has_identifier_token(&lower, "ls")
    {
        return LiveWorkerPhase::Inspecting;
    }
    LiveWorkerPhase::Thinking
}

fn has_identifier_token(lower: &str, token: &str) -> bool {
    lower
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .any(|part| part == token)
}

fn is_relevant_stream_event(payload: &Value) -> bool {
    let Some(event) = payload.get("event") else {
        return false;
    };
    let Some(event_type) = event.get("type").and_then(Value::as_str) else {
        return false;
    };
    match event_type {
        "turn_started"
        | "permission_request"
        | "permission_resolved"
        | "turn_completed"
        | "turn_failed"
        | "turn_canceled" => true,
        "timeline" => {
            event
                .get("item")
                .and_then(|item| item.get("type"))
                .and_then(Value::as_str)
                == Some("tool_call")
        }
        _ => false,
    }
}

fn info_permission_flag(info: Option<&Value>) -> PermissionFlag {
    let Some(obj) = info else {
        return PermissionFlag::Clear;
    };
    let count = obj
        .get("pendingPermissionCount")
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let non_empty_list = obj
        .get("pendingPermissions")
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty());
    if count > 0 || non_empty_list {
        PermissionFlag::Pending
    } else {
        PermissionFlag::Clear
    }
}

fn normalize_agent_status(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        "idle".to_owned()
    } else {
        trimmed
    }
}

fn is_working_status(status: &str) -> bool {
    matches!(status, "running" | "initializing" | "working" | "active")
}

fn is_terminal_status(status: &str) -> bool {
    matches!(status, "closed" | "stopped" | "archived")
}

/// Compute the deterministic opaque 64-bit staff roster key from a non-nil session UUID.
pub(crate) fn staff_roster_key(session: &str) -> Option<u64> {
    let id = Uuid::parse_str(session.trim()).ok()?;
    if id.is_nil() {
        return None;
    }
    let digest = Sha256::new()
        .chain_update(b"coord/staff/roster/v1\0")
        .chain_update(id.as_bytes())
        .finalize();
    digest.first_chunk().copied().map(u64::from_be_bytes)
}

fn normalized_short_id(agent_id: &str) -> Option<String> {
    let trimmed = agent_id.trim();
    if trimmed.is_empty() {
        return None;
    }
    Some(
        trimmed
            .chars()
            .take(8)
            .collect::<String>()
            .to_ascii_lowercase(),
    )
}

/// Run the background Paseo WebSocket live presence subscriber with exponential backoff.
///
/// Connects to `ws://127.0.0.1:<port>/ws`, subscribes to active agents and their timelines
/// on both the local daemon and all online `hosts.route` peers, and keeps `store` updated.
/// Never panics and reconnects automatically if Paseo restarts or is temporarily offline.
pub async fn run_live_presence_subscriber(port: u16, store: Arc<LivePresenceStore>) {
    if port == 0 {
        std::future::pending::<()>().await;
        return;
    }
    let url = format!("ws://127.0.0.1:{port}/ws");
    let mut backoff = INITIAL_RECONNECT_BACKOFF;

    loop {
        let connected_at = Instant::now();
        if let Ok(mut session) = LiveWsSession::connect(&url, Arc::clone(&store)).await {
            let _ = session.run().await;
            if connected_at.elapsed() >= HEALTHY_SESSION_RESET {
                backoff = INITIAL_RECONNECT_BACKOFF;
            }
        }
        tokio::time::sleep(backoff).await;
        backoff = backoff
            .checked_mul(2)
            .map_or(MAX_RECONNECT_BACKOFF, |next| {
                next.min(MAX_RECONNECT_BACKOFF)
            });
    }
}

#[derive(Debug, Default)]
struct HostSubState {
    host_key: String,
    active_agents: BTreeSet<String>,
    subscribed_agents: Vec<String>,
}

impl HostSubState {
    fn new(host_key: String) -> Self {
        Self {
            host_key,
            active_agents: BTreeSet::new(),
            subscribed_agents: Vec::new(),
        }
    }

    fn desired_subscription(&self) -> Vec<String> {
        self.active_agents
            .iter()
            .take(MAX_SUBSCRIBED_AGENTS_PER_HOST)
            .cloned()
            .collect()
    }
}

#[derive(Debug)]
struct RemoteRouteState {
    server_id: String,
    handshaken: bool,
    sub: HostSubState,
}

#[derive(Clone, Copy)]
enum HostTarget<'a> {
    Local,
    Remote(&'a str),
}

struct LiveWsSession {
    stream: WsStream,
    store: Arc<LivePresenceStore>,
    local_server_id: String,
    local_sub: HostSubState,
    routes: BTreeMap<String, RemoteRouteState>,
    pending_route_opens: BTreeMap<String, String>,
}

impl LiveWsSession {
    async fn connect(url: &str, store: Arc<LivePresenceStore>) -> Result<Self, PaseoClientError> {
        let ws_config = WebSocketConfig::default()
            .max_message_size(Some(MAX_WS_MESSAGE_BYTES))
            .max_frame_size(Some(MAX_WS_MESSAGE_BYTES));
        let connect_fut = async {
            let (mut stream, _) = connect_async_with_config(url, Some(ws_config), false).await?;
            let hello = HelloMessage::new_cli(&Uuid::new_v4().to_string());
            let encoded = serde_json::to_string(&hello)?;
            stream.send(Message::Text(encoded.into())).await?;
            let server_info = recv_server_info(&mut stream).await?;
            Ok::<_, PaseoClientError>((stream, server_info))
        };
        let (stream, server_info) = tokio::time::timeout(HANDSHAKE_TIMEOUT, connect_fut)
            .await
            .map_err(|_| PaseoClientError::Timeout("live presence handshake"))??;
        let local_server_id = server_info.server_id;
        Ok(Self {
            stream,
            store,
            local_sub: HostSubState::new(local_server_id.clone()),
            local_server_id,
            routes: BTreeMap::new(),
            pending_route_opens: BTreeMap::new(),
        })
    }

    async fn run(&mut self) -> Result<(), PaseoClientError> {
        self.send_hosts_list_request().await?;
        self.send_fetch_agents(HostTarget::Local).await?;

        let mut refresh = tokio::time::interval_at(
            tokio::time::Instant::now() + HOST_REFRESH_INTERVAL,
            HOST_REFRESH_INTERVAL,
        );
        refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);

        loop {
            tokio::select! {
                next = self.stream.next() => {
                    let Some(frame) = next else {
                        return Err(PaseoClientError::Closed);
                    };
                    self.handle_ws_message(frame?).await?;
                }
                _ = refresh.tick() => {
                    self.stream.send(Message::Ping(Vec::new().into())).await?;
                    self.send_hosts_list_request().await?;
                }
            }
        }
    }

    async fn handle_ws_message(&mut self, msg: Message) -> Result<(), PaseoClientError> {
        match msg {
            Message::Text(text) => {
                if let Ok(envelope) = serde_json::from_str::<WsOutboundEnvelope>(&text) {
                    self.handle_outer_envelope(envelope).await?;
                }
                Ok(())
            }
            Message::Ping(payload) => {
                self.stream.send(Message::Pong(payload)).await?;
                Ok(())
            }
            Message::Close(_) => Err(PaseoClientError::Closed),
            Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => Ok(()),
        }
    }

    async fn handle_outer_envelope(
        &mut self,
        envelope: WsOutboundEnvelope,
    ) -> Result<(), PaseoClientError> {
        match envelope {
            WsOutboundEnvelope::HelloRejected { reason } => {
                Err(PaseoClientError::HelloRejected { reason })
            }
            WsOutboundEnvelope::Session { message } => self.handle_outer_session(message).await,
            WsOutboundEnvelope::Pong {} | WsOutboundEnvelope::Other => Ok(()),
        }
    }

    async fn handle_outer_session(
        &mut self,
        message: SessionOutboundMessage,
    ) -> Result<(), PaseoClientError> {
        match message.msg_type.as_str() {
            "hosts.list.response" => self.handle_hosts_list(&message.payload).await,
            "hosts.route.open.response" => self.handle_route_opened(&message.payload).await,
            "hosts.route.frame" => self.handle_route_frame(&message.payload).await,
            "hosts.route.closed" => {
                self.handle_route_closed(&message.payload);
                Ok(())
            }
            "rpc_error" => {
                if let Ok(err) = serde_json::from_value::<RpcErrorPayload>(message.payload) {
                    self.pending_route_opens.remove(&err.request_id);
                }
                Ok(())
            }
            _ => {
                self.handle_presence_message(HostTarget::Local, &message)
                    .await
            }
        }
    }

    async fn handle_hosts_list(&mut self, payload: &Value) -> Result<(), PaseoClientError> {
        let Ok(response) = serde_json::from_value::<HostsListResponse>(payload.clone()) else {
            return Ok(());
        };
        let online_peers: Vec<String> = response
            .directory
            .hosts
            .into_iter()
            .filter(|host| host.status.eq_ignore_ascii_case("online"))
            .filter_map(|host| host.server_id)
            .filter(|server_id| !server_id.trim().is_empty() && server_id != &self.local_server_id)
            .collect();

        for server_id in online_peers {
            let already_open = self.routes.values().any(|r| r.server_id == server_id);
            let already_pending = self
                .pending_route_opens
                .values()
                .any(|pending| pending == &server_id);
            if already_open || already_pending {
                continue;
            }
            let request_id = Uuid::new_v4().to_string();
            let req = HostsRouteOpenRequest {
                msg_type: "hosts.route.open.request",
                request_id: request_id.clone(),
                server_id: &server_id,
                scope_id: Uuid::new_v4().to_string(),
            };
            self.send_local_session(&req).await?;
            self.pending_route_opens.insert(request_id, server_id);
        }
        Ok(())
    }

    async fn handle_route_opened(&mut self, payload: &Value) -> Result<(), PaseoClientError> {
        let Ok(opened) = serde_json::from_value::<HostsRouteOpenResponse>(payload.clone()) else {
            return Ok(());
        };
        let Some(server_id) = self.pending_route_opens.remove(&opened.request_id) else {
            return Ok(());
        };
        if opened.route_id.trim().is_empty() {
            return Ok(());
        }
        let route_id = opened.route_id;
        self.routes.insert(
            route_id.clone(),
            RemoteRouteState {
                sub: HostSubState::new(server_id.clone()),
                server_id,
                handshaken: false,
            },
        );
        let hello = HelloMessage::new_cli(&Uuid::new_v4().to_string());
        let encoded = serde_json::to_string(&hello)?;
        self.send_route_raw_text(&route_id, encoded).await
    }

    async fn handle_route_frame(&mut self, payload: &Value) -> Result<(), PaseoClientError> {
        let Ok(frame) = serde_json::from_value::<HostsRouteFramePayload>(payload.clone()) else {
            return Ok(());
        };
        if frame.binary || !self.routes.contains_key(&frame.subscription_id) {
            return Ok(());
        }
        let Ok(WsOutboundEnvelope::Session { message }) =
            serde_json::from_str::<WsOutboundEnvelope>(&frame.data)
        else {
            return Ok(());
        };
        let route_id = frame.subscription_id;
        let needs_handshake = self
            .routes
            .get(&route_id)
            .is_some_and(|route| !route.handshaken);
        if needs_handshake {
            if message.msg_type == "status"
                && message.payload.get("status").and_then(Value::as_str) == Some("server_info")
            {
                if let Some(route) = self.routes.get_mut(&route_id) {
                    route.handshaken = true;
                }
                self.send_fetch_agents(HostTarget::Remote(&route_id))
                    .await?;
            }
            return Ok(());
        }
        self.handle_presence_message(HostTarget::Remote(&route_id), &message)
            .await
    }

    fn handle_route_closed(&mut self, payload: &Value) {
        let Ok(closed) = serde_json::from_value::<HostsRouteClosedPayload>(payload.clone()) else {
            return;
        };
        if let Some(removed) = self.routes.remove(&closed.subscription_id) {
            let _ = self.store.remove_host(&removed.sub.host_key);
        }
    }

    async fn handle_presence_message(
        &mut self,
        target: HostTarget<'_>,
        message: &SessionOutboundMessage,
    ) -> Result<(), PaseoClientError> {
        let now_secs = crate::unix_seconds().unwrap_or(0);
        let host_key = match target {
            HostTarget::Local => self.local_sub.host_key.clone(),
            HostTarget::Remote(route_id) => match self.routes.get(route_id) {
                Some(route) => route.sub.host_key.clone(),
                None => return Ok(()),
            },
        };
        let _ = self.store.apply_session_frame(
            &host_key,
            &message.msg_type,
            &message.payload,
            now_secs,
        );
        self.update_active_agent_set(target, message);
        self.sync_timeline_subscription(target).await
    }

    fn update_active_agent_set(
        &mut self,
        target: HostTarget<'_>,
        message: &SessionOutboundMessage,
    ) {
        let sub = match target {
            HostTarget::Local => &mut self.local_sub,
            HostTarget::Remote(route_id) => match self.routes.get_mut(route_id) {
                Some(route) => &mut route.sub,
                None => return,
            },
        };
        match message.msg_type.as_str() {
            "fetch_agents_response" => {
                if let Ok(parsed) =
                    serde_json::from_value::<FetchAgentsResponsePayload>(message.payload.clone())
                {
                    sub.active_agents.clear();
                    for record in parsed
                        .entries
                        .into_iter()
                        .map(FetchAgentsEntry::into_agent)
                        .chain(parsed.agents)
                    {
                        let id = record.id.trim();
                        let status = normalize_agent_status(&record.status);
                        if !id.is_empty() && !is_terminal_status(&status) {
                            sub.active_agents.insert(id.to_owned());
                        }
                    }
                }
            }
            "agent_update" => {
                if let Ok(parsed) =
                    serde_json::from_value::<AgentUpdatePayload>(message.payload.clone())
                {
                    let kind = parsed.kind.trim().to_ascii_lowercase();
                    if kind == "remove" {
                        let id = parsed
                            .agent
                            .as_ref()
                            .map(|a| a.id.as_str())
                            .or(parsed.agent_id.as_deref())
                            .map(str::trim);
                        if let Some(id) = id {
                            sub.active_agents.remove(id);
                        }
                    } else if let Some(record) = parsed.agent {
                        let id = record.id.trim();
                        let status = normalize_agent_status(&record.status);
                        if !id.is_empty() {
                            if is_terminal_status(&status) {
                                sub.active_agents.remove(id);
                            } else {
                                sub.active_agents.insert(id.to_owned());
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }

    async fn sync_timeline_subscription(
        &mut self,
        target: HostTarget<'_>,
    ) -> Result<(), PaseoClientError> {
        let next_ids = {
            let sub = match target {
                HostTarget::Local => &mut self.local_sub,
                HostTarget::Remote(route_id) => match self.routes.get_mut(route_id) {
                    Some(route) => &mut route.sub,
                    None => return Ok(()),
                },
            };
            let desired = sub.desired_subscription();
            if desired == sub.subscribed_agents {
                return Ok(());
            }
            sub.subscribed_agents.clone_from(&desired);
            desired
        };
        let req = TimelineSetSubscriptionRequest {
            msg_type: "agent.timeline.set_subscription.request",
            request_id: Uuid::new_v4().to_string(),
            agent_ids: &next_ids,
        };
        self.send_session_for(target, &req).await
    }

    async fn send_hosts_list_request(&mut self) -> Result<(), PaseoClientError> {
        let req = HostsListRequest {
            msg_type: "hosts.list.request",
            request_id: Uuid::new_v4().to_string(),
        };
        self.send_local_session(&req).await
    }

    async fn send_fetch_agents(&mut self, target: HostTarget<'_>) -> Result<(), PaseoClientError> {
        let req = FetchAgentsRequest {
            msg_type: "fetch_agents_request",
            request_id: Uuid::new_v4().to_string(),
            scope: "active",
            page: FetchAgentsPage {
                limit: FETCH_AGENTS_PAGE_LIMIT,
            },
            subscribe: FetchAgentsSubscribe {},
        };
        self.send_session_for(target, &req).await
    }

    async fn send_session_for<T: Serialize>(
        &mut self,
        target: HostTarget<'_>,
        message: &T,
    ) -> Result<(), PaseoClientError> {
        match target {
            HostTarget::Local => self.send_local_session(message).await,
            HostTarget::Remote(route_id) => {
                let inner = serde_json::to_string(&SessionInboundEnvelope::wrap(message))?;
                self.send_route_raw_text(route_id, inner).await
            }
        }
    }

    async fn send_local_session<T: Serialize>(
        &mut self,
        message: &T,
    ) -> Result<(), PaseoClientError> {
        let encoded = serde_json::to_string(&SessionInboundEnvelope::wrap(message))?;
        self.stream.send(Message::Text(encoded.into())).await?;
        Ok(())
    }

    async fn send_route_raw_text(
        &mut self,
        route_id: &str,
        data: String,
    ) -> Result<(), PaseoClientError> {
        let envelope = SessionInboundEnvelope::wrap(HostsRouteFrameRequest {
            msg_type: "hosts.route.frame.request",
            route_id,
            data,
            binary: false,
        });
        let encoded = serde_json::to_string(&envelope)?;
        self.stream.send(Message::Text(encoded.into())).await?;
        Ok(())
    }
}

async fn recv_server_info(stream: &mut WsStream) -> Result<ServerInfo, PaseoClientError> {
    loop {
        let Some(frame) = stream.next().await else {
            return Err(PaseoClientError::Closed);
        };
        match frame? {
            Message::Text(text) => {
                let envelope: WsOutboundEnvelope = serde_json::from_str(&text)?;
                match envelope {
                    WsOutboundEnvelope::HelloRejected { reason } => {
                        return Err(PaseoClientError::HelloRejected { reason });
                    }
                    WsOutboundEnvelope::Session { message } if message.msg_type == "status" => {
                        if message.payload.get("status").and_then(Value::as_str)
                            != Some("server_info")
                        {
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
            Message::Ping(payload) => {
                stream.send(Message::Pong(payload)).await?;
            }
            Message::Close(_) => return Err(PaseoClientError::Closed),
            Message::Binary(_) | Message::Pong(_) | Message::Frame(_) => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn classifies_tool_names_across_claude_gemini_codex_opencode_and_unknown() {
        for name in [
            "Edit",
            "Write",
            "NotebookEdit",
            "edit_file",
            "write_file",
            "replace_file_content",
            "multi_replace_file_content",
            "apply_patch",
            "patch",
            "create_file",
            "delete_file",
            "insert_lines",
        ] {
            assert_eq!(
                classify_tool_phase(name),
                LiveWorkerPhase::Writing,
                "expected Writing for {name}"
            );
        }

        for name in [
            "Bash",
            "shell",
            "run_command",
            "exec_command",
            "terminal",
            "command_status",
            "run_tests",
            "cargo_build",
        ] {
            assert_eq!(
                classify_tool_phase(name),
                LiveWorkerPhase::Testing,
                "expected Testing for {name}"
            );
        }

        for name in [
            "Read",
            "read_file",
            "Grep",
            "Glob",
            "find_by_name",
            "grep_search",
            "list_dir",
            "ls",
            "view_file",
            "fetch_url",
            "WebSearch",
            "codegraph_explore",
            "get_agent_status",
        ] {
            assert_eq!(
                classify_tool_phase(name),
                LiveWorkerPhase::Inspecting,
                "expected Inspecting for {name}"
            );
        }

        for name in ["", "think", "custom_mcp_tool", "plan_details", "pulse"] {
            assert_eq!(
                classify_tool_phase(name),
                LiveWorkerPhase::Thinking,
                "expected Thinking fallback for {name}"
            );
        }
    }

    #[test]
    fn parses_paseo_tool_and_permission_stream_frames() {
        let store = LivePresenceStore::new();
        let id = "72b1a6d9-1234-4567-89ab-cdef01234567";
        let t0 = 1_797_500_000_i64;

        assert!(store.apply_session_frame(
            "srv_local",
            "agent_update",
            &json!({
                "kind": "upsert",
                "agent": { "id": id, "status": "running", "pendingPermissionCount": 0 }
            }),
            t0
        ));
        assert_eq!(store.version(), 1);

        // Duplicate running update and turn_started on already-thinking agent do NOT bump version.
        assert!(!store.apply_session_frame(
            "srv_local",
            "agent_update",
            &json!({
                "kind": "upsert",
                "agent": { "id": id, "status": "running", "pendingPermissionCount": 0 }
            }),
            t0 + 1
        ));
        assert!(!store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({ "agentId": id, "event": { "type": "turn_started" } }),
            t0 + 2
        ));
        assert_eq!(store.version(), 1);

        // tool_call running -> Writing; assistant_message chunks ignored; tool_call completed -> Thinking.
        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({
                "agentId": id,
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "edit_file", "status": "running" }
                }
            }),
            t0 + 3
        ));
        let snap = store.snapshot_at(t0 + 3);
        assert_eq!(
            snap.lookup(None, staff_roster_key(id), None)
                .unwrap()
                .live_phase,
            Some(LiveWorkerPhase::Writing)
        );
        assert!(!store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({
                "agentId": id,
                "event": {
                    "type": "timeline",
                    "item": { "type": "assistant_message", "text": "token delta" }
                }
            }),
            t0 + 4
        ));
        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({
                "agentId": id,
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "edit_file", "status": "completed" }
                }
            }),
            t0 + 5
        ));
        assert_eq!(
            store
                .snapshot_at(t0 + 5)
                .lookup(Some(id), None, None)
                .unwrap()
                .live_phase,
            Some(LiveWorkerPhase::Thinking)
        );

        // permission_request -> Waiting.
        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({ "agentId": id, "event": { "type": "permission_request" } }),
            t0 + 6
        ));
        assert_eq!(
            store
                .snapshot_at(t0 + 6)
                .lookup(None, None, Some("72b1a6d9"))
                .unwrap()
                .live_phase,
            Some(LiveWorkerPhase::Waiting)
        );
    }

    #[test]
    fn tracks_turn_completion_hold_and_swallow_seq_dedup() {
        let store = LivePresenceStore::new();
        let id = "72b1a6d9-1234-4567-89ab-cdef01234567";
        let t0 = 1_797_500_000_i64;

        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({ "agentId": id, "event": { "type": "turn_started" } }),
            t0
        ));
        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({ "agentId": id, "event": { "type": "turn_completed" } }),
            t0 + 7
        ));
        let done_snap = store.snapshot_at(t0 + 7);
        assert_eq!(done_snap.swallow_seq, 1);
        assert_eq!(
            done_snap.lookup(Some(id), None, None).unwrap().live_phase,
            Some(LiveWorkerPhase::Completed)
        );

        // Follow-up agent_status idle does NOT clear hold or double-count swallow_seq.
        assert!(!store.apply_session_frame(
            "srv_local",
            "agent_status",
            &json!({ "agentId": id, "status": "idle" }),
            t0 + 8
        ));
        assert_eq!(store.swallow_seq(), 1);
        assert_eq!(
            store
                .snapshot_at(t0 + 7 + COMPLETED_HOLD_SECS - 1)
                .lookup(Some(id), None, None)
                .unwrap()
                .live_phase,
            Some(LiveWorkerPhase::Completed)
        );

        // After 12s hold expires -> falls back to idle cleanly.
        assert_eq!(
            store
                .snapshot_at(t0 + 7 + COMPLETED_HOLD_SECS)
                .lookup(Some(id), None, None)
                .unwrap()
                .live_phase,
            None
        );
        assert!(store.expire_stale(t0 + 7 + COMPLETED_HOLD_SECS));
        assert!(!store.expire_stale(t0 + 7 + COMPLETED_HOLD_SECS + 1));
    }

    #[test]
    fn expires_stale_active_presence_after_90_seconds_and_caps_entry_count() {
        let store = LivePresenceStore::new();
        let t0 = 1_797_600_000_i64;
        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({
                "agentId": "agent-stale",
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "Bash", "status": "running" }
                }
            }),
            t0
        ));
        assert_eq!(
            store
                .snapshot_at(t0 + STALE_PRESENCE_SECS - 1)
                .lookup(Some("agent-stale"), None, None)
                .unwrap()
                .live_phase,
            Some(LiveWorkerPhase::Testing)
        );
        assert_eq!(
            store
                .snapshot_at(t0 + STALE_PRESENCE_SECS)
                .lookup(Some("agent-stale"), None, None)
                .unwrap()
                .live_phase,
            None
        );

        for idx in 0..(MAX_LIVE_PRESENCE_AGENTS + 32) {
            let agent_id = format!("agent-{idx:04}");
            let _ = store.apply_session_frame(
                "srv_local",
                "agent_update",
                &json!({
                    "kind": "upsert",
                    "agent": { "id": agent_id, "status": "running" }
                }),
                t0 + i64::try_from(idx).unwrap_or(0),
            );
        }
        let snap = store.snapshot_at(t0 + 400);
        assert!(
            snap.by_agent_id.len() <= MAX_LIVE_PRESENCE_AGENTS,
            "store exceeded hard entry cap: {}",
            snap.by_agent_id.len()
        );
    }

    #[tokio::test]
    async fn two_concurrent_subscribers_both_wake_on_presence_change() {
        let store = Arc::new(LivePresenceStore::new());
        let mut sub_a = store.subscribe_version();
        let mut sub_b = store.subscribe_version();
        assert_eq!(*sub_a.borrow(), 0);
        assert_eq!(*sub_b.borrow(), 0);

        let notify_store_a = Arc::clone(&store);
        let notify_store_b = Arc::clone(&store);
        let waiter_a = tokio::spawn(async move {
            notify_store_a.notified().await;
        });
        let waiter_b = tokio::spawn(async move {
            notify_store_b.notified().await;
        });
        let watch_a = tokio::spawn(async move {
            sub_a.changed().await.expect("sub_a changed");
            *sub_a.borrow_and_update()
        });
        let watch_b = tokio::spawn(async move {
            sub_b.changed().await.expect("sub_b changed");
            *sub_b.borrow_and_update()
        });

        // Yield so both notified() waiters register before the update fires.
        tokio::task::yield_now().await;
        tokio::task::yield_now().await;

        assert!(store.apply_session_frame(
            "srv_local",
            "agent_stream",
            &json!({
                "agentId": "81a6317a-0000-4000-8000-000000000001",
                "event": {
                    "type": "timeline",
                    "item": { "type": "tool_call", "name": "run_command", "status": "running" }
                }
            }),
            1_797_600_000,
        ));

        let timeout = Duration::from_secs(1);
        let ver_a = tokio::time::timeout(timeout, watch_a)
            .await
            .expect("watch_a woke in time")
            .expect("watch_a join");
        let ver_b = tokio::time::timeout(timeout, watch_b)
            .await
            .expect("watch_b woke in time")
            .expect("watch_b join");
        assert_eq!(ver_a, 1);
        assert_eq!(ver_b, 1);

        tokio::time::timeout(timeout, waiter_a)
            .await
            .expect("waiter_a woke in time")
            .expect("waiter_a join");
        tokio::time::timeout(timeout, waiter_b)
            .await
            .expect("waiter_b woke in time")
            .expect("waiter_b join");
    }
}
