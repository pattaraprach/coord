//! Paseo session target parsing and coordinator pointer resolution.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

/// Errors produced when validating Paseo session target configuration.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum SessionConfigError {
    /// Coordinator server and file options were not paired or had an invalid server ID.
    #[error("Use --coordinator-server srv_id and --coordinator-file path together")]
    InvalidCoordinatorPair,
    /// An agent target did not match `srv_<id>/<agent>`.
    #[error("Expected serverId/agentId")]
    InvalidAgentTarget,
}

/// One resolved Paseo session target.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaseoSessionTarget {
    /// Paseo daemon server identifier (`srv_...`).
    pub server: String,
    /// Paseo agent identifier.
    pub agent: String,
    /// Canonical Coord intake source key (`paseo/<server>/<agent>`).
    pub source: String,
}

impl PaseoSessionTarget {
    /// Construct and validate a target from separate server and agent identifiers.
    ///
    /// # Errors
    /// Returns [`SessionConfigError::InvalidAgentTarget`] when either identifier is malformed.
    pub fn new(server: &str, agent: &str) -> Result<Self, SessionConfigError> {
        if !is_valid_server_id(server) || !is_valid_agent_id(agent) {
            return Err(SessionConfigError::InvalidAgentTarget);
        }
        Ok(Self {
            server: server.to_owned(),
            agent: agent.to_owned(),
            source: format!("paseo/{server}/{agent}"),
        })
    }

    /// Parse a `serverId/agentId` string into a validated target.
    ///
    /// # Errors
    /// Returns [`SessionConfigError::InvalidAgentTarget`] when the string is not `srv_<id>/<agent>`.
    pub fn parse(raw: &str) -> Result<Self, SessionConfigError> {
        let mut parts = raw.split('/');
        let Some(server) = parts.next() else {
            return Err(SessionConfigError::InvalidAgentTarget);
        };
        let Some(agent) = parts.next() else {
            return Err(SessionConfigError::InvalidAgentTarget);
        };
        if parts.next().is_some() {
            return Err(SessionConfigError::InvalidAgentTarget);
        }
        Self::new(server, agent)
    }
}

/// Validated session selection inputs ported from `adapters/paseo/coordinator.mjs`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PaseoSessionsConfig {
    /// Optional server ID hosting the active coordinator agent.
    pub coordinator_server: Option<String>,
    /// Optional file path containing the current coordinator agent UUID.
    pub coordinator_file: Option<PathBuf>,
    /// Deduplicated list of pinned `serverId/agentId` keys.
    pub pinned: Vec<String>,
}

impl PaseoSessionsConfig {
    /// Validate `--coordinator-server`, `--coordinator-file`, and `--agent` inputs.
    ///
    /// # Errors
    /// Returns [`SessionConfigError`] if coordinator flags are unpaired/invalid or any agent key
    /// does not match `srv_<id>/<agent>`.
    pub fn from_options(
        coordinator_server: Option<&str>,
        coordinator_file: Option<&Path>,
        agents: &[String],
    ) -> Result<Self, SessionConfigError> {
        let (server, path) = match (coordinator_server, coordinator_file) {
            (None, None) => (None, None),
            (Some(srv), Some(file)) if !file.as_os_str().is_empty() && is_valid_server_id(srv) => {
                (Some(srv.to_owned()), Some(file.to_path_buf()))
            }
            _ => return Err(SessionConfigError::InvalidCoordinatorPair),
        };
        let mut seen = HashSet::new();
        let mut pinned = Vec::with_capacity(agents.len());
        for raw in agents {
            let _ = PaseoSessionTarget::parse(raw)?;
            if seen.insert(raw.clone()) {
                pinned.push(raw.clone());
            }
        }
        Ok(Self {
            coordinator_server: server,
            coordinator_file: path,
            pinned,
        })
    }
}

/// Result of resolving configured coordinator and pinned Paseo sessions.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedSessions {
    /// Ordered, deduplicated targets to poll (coordinator first when present).
    pub targets: Vec<PaseoSessionTarget>,
    /// Canonical `paseo/<server>/<agent>` source key for the active coordinator, if resolved.
    pub coordinator: Option<String>,
    /// True when a coordinator pointer file was configured but could not yield a valid UUID.
    pub missing: bool,
}

/// Resolve the active coordinator file and pinned agent keys into session targets.
pub fn resolve_sessions(config: &PaseoSessionsConfig) -> ResolvedSessions {
    let coordinator_key = config
        .coordinator_file
        .as_deref()
        .zip(config.coordinator_server.as_deref())
        .and_then(|(path, server)| read_coordinator_key(path, server));

    let mut seen = HashSet::new();
    let mut targets = Vec::new();
    for key in coordinator_key.iter().chain(config.pinned.iter()) {
        if seen.insert(key.as_str())
            && let Ok(target) = PaseoSessionTarget::parse(key)
        {
            targets.push(target);
        }
    }

    let coordinator = coordinator_key.as_deref().map(|key| format!("paseo/{key}"));
    let missing = config.coordinator_file.is_some() && coordinator.is_none();
    ResolvedSessions {
        targets,
        coordinator,
        missing,
    }
}

fn read_coordinator_key(path: &Path, server: &str) -> Option<String> {
    let raw = fs::read_to_string(path).ok()?;
    let trimmed = raw.trim();
    if coord_domain::is_valid_uuid(trimmed) {
        Some(format!("{server}/{trimmed}"))
    } else {
        None
    }
}

fn is_valid_server_id(raw: &str) -> bool {
    raw.strip_prefix("srv_")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(is_word_or_hyphen))
}

fn is_valid_agent_id(raw: &str) -> bool {
    !raw.is_empty() && raw.bytes().all(is_word_or_hyphen)
}

const fn is_word_or_hyphen(byte: u8) -> bool {
    byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'-'
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn validates_coordinator_pair_and_agent_keys() {
        assert_eq!(
            PaseoSessionsConfig::from_options(Some("srv_main"), None, &[]),
            Err(SessionConfigError::InvalidCoordinatorPair)
        );
        assert_eq!(
            PaseoSessionsConfig::from_options(
                Some("bad_main"),
                Some(Path::new("/tmp/coord-id")),
                &[]
            ),
            Err(SessionConfigError::InvalidCoordinatorPair)
        );
        assert_eq!(
            PaseoSessionsConfig::from_options(None, None, &["not-a-target".to_owned()]),
            Err(SessionConfigError::InvalidAgentTarget)
        );
    }

    #[test]
    fn resolves_coordinator_pointer_and_deduplicates_targets() {
        let dir = tempdir().unwrap();
        let pointer = dir.path().join("coordinator-id");
        let uuid = "12345678-1234-4123-8123-123456789abc";
        fs::write(&pointer, format!("{uuid}\n")).unwrap();

        let config = PaseoSessionsConfig::from_options(
            Some("srv_alpha"),
            Some(&pointer),
            &[
                format!("srv_alpha/{uuid}"),
                "srv_beta/agent-2".to_owned(),
                "srv_beta/agent-2".to_owned(),
            ],
        )
        .unwrap();

        let resolved = resolve_sessions(&config);
        assert!(!resolved.missing);
        assert_eq!(
            resolved.coordinator.as_deref(),
            Some("paseo/srv_alpha/12345678-1234-4123-8123-123456789abc")
        );
        assert_eq!(resolved.targets.len(), 2);
        assert_eq!(resolved.targets[0].server, "srv_alpha");
        assert_eq!(resolved.targets[0].agent, uuid);
        assert_eq!(resolved.targets[1].source, "paseo/srv_beta/agent-2");
    }

    #[test]
    fn flags_missing_when_pointer_is_absent_or_non_uuid() {
        let dir = tempdir().unwrap();
        let missing_path = dir.path().join("absent");
        let cfg =
            PaseoSessionsConfig::from_options(Some("srv_alpha"), Some(&missing_path), &[]).unwrap();
        let res = resolve_sessions(&cfg);
        assert!(res.missing);
        assert!(res.coordinator.is_none());
        assert_eq!(res.targets.len(), 0);

        let bad_path = dir.path().join("bad");
        fs::write(&bad_path, "not-a-uuid").unwrap();
        let cfg =
            PaseoSessionsConfig::from_options(Some("srv_alpha"), Some(&bad_path), &[]).unwrap();
        let res = resolve_sessions(&cfg);
        assert!(res.missing);
        assert!(res.coordinator.is_none());
    }
}
