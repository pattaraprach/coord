//! Shared HTTP `Host` header allowlist normalization and matching.

use std::net::{Ipv6Addr, SocketAddr};

/// Environment variable names accepted for comma-separated allowed `Host` headers.
pub(crate) const ALLOWED_HOSTS_ENV_VARS: [&str; 2] = ["COORD_ALLOW_HOSTS", "COORD_ALLOWED_HOSTS"];

/// Collect comma-separated allowed host entries from [`ALLOWED_HOSTS_ENV_VARS`].
pub(crate) fn collect_env_allowed_hosts(get_env: impl Fn(&str) -> Option<String>) -> Vec<String> {
    let mut hosts = Vec::new();
    for var_name in ALLOWED_HOSTS_ENV_VARS {
        if let Some(raw) = get_env(var_name) {
            for item in raw.split(',') {
                let trimmed = item.trim();
                if !trimmed.is_empty() {
                    push_unique(&mut hosts, trimmed.to_owned());
                }
            }
        }
    }
    hosts
}

/// Build the full `Host` header allowlist for a bound socket address and configured remote hosts.
pub(crate) fn build_allowed_hosts_for_addr(
    local_addr: SocketAddr,
    configured: &[String],
) -> Vec<String> {
    let mut allowed = Vec::new();
    if !local_addr.ip().is_unspecified() {
        push_unique(&mut allowed, local_addr.to_string().to_ascii_lowercase());
    }
    for host in build_allowed_hosts(local_addr.port(), configured) {
        push_unique(&mut allowed, host);
    }
    allowed
}

/// Build the `Host` header allowlist for a listening `port` and configured remote hosts.
///
/// Loopback hosts (`127.0.0.1`, `localhost`, `[::1]`) are permitted on the bound port (and bare
/// when `port == 80`). Remote hosts without an explicit port are expanded to `:443`, `:80`,
/// `:{port}`, and the bare host, matching `http_server.rs`.
pub(crate) fn build_allowed_hosts(port: u16, configured: &[String]) -> Vec<String> {
    let mut allowed = Vec::new();
    for loopback in [
        format!("127.0.0.1:{port}"),
        format!("localhost:{port}"),
        format!("[::1]:{port}"),
    ] {
        push_unique(&mut allowed, loopback);
    }
    if port == 80 {
        for bare in ["127.0.0.1", "localhost", "[::1]"] {
            push_unique(&mut allowed, bare.to_owned());
        }
    }
    for host in build_remote_allowed_hosts(port, configured) {
        push_unique(&mut allowed, host);
    }
    allowed
}

/// Build the remote-only `Host` header allowlist, excluding loopback entries.
pub(crate) fn build_remote_allowed_hosts(port: u16, configured: &[String]) -> Vec<String> {
    let mut allowed = Vec::new();
    for raw in configured {
        for item in raw.split(',') {
            let normalized = normalize_host_entry(item);
            if normalized.is_empty() || is_loopback_host(&normalized) {
                continue;
            }
            if !has_explicit_port(&normalized) {
                push_unique(&mut allowed, format!("{normalized}:443"));
                push_unique(&mut allowed, format!("{normalized}:80"));
                push_unique(&mut allowed, format!("{normalized}:{port}"));
            }
            push_unique(&mut allowed, normalized);
        }
    }
    allowed
}

/// Return `true` when `candidate` matches any entry in `allowed_hosts` (ASCII case-insensitive).
pub(crate) fn is_allowed_host(allowed_hosts: &[String], candidate: &str) -> bool {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return false;
    }
    allowed_hosts
        .iter()
        .any(|allowed| allowed.eq_ignore_ascii_case(trimmed))
}

fn normalize_host_entry(raw: &str) -> String {
    let trimmed = raw.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        return trimmed;
    }
    if !trimmed.starts_with('[') && trimmed.parse::<Ipv6Addr>().is_ok() {
        return format!("[{trimmed}]");
    }
    trimmed
}

fn is_loopback_host(normalized: &str) -> bool {
    let bare = normalized
        .strip_prefix('[')
        .and_then(|rest| rest.split(']').next())
        .unwrap_or_else(|| normalized.split(':').next().unwrap_or(normalized));
    matches!(bare, "127.0.0.1" | "localhost" | "::1")
}

fn has_explicit_port(host: &str) -> bool {
    if let Some(rest) = host.strip_prefix('[') {
        rest.contains("]:")
    } else {
        host.contains(':')
    }
}

fn push_unique(list: &mut Vec<String>, value: String) {
    if !list.contains(&value) {
        list.push(value);
    }
}
