//! Bounded cross-host `pr-owners.tsv` sync into canonical `SQLite` `pr_owners`.
//!
//! Fetches `~/coord/pr-owners.tsv` from configured worker hosts over non-interactive SSH
//! (capped at 2 MiB and bounded by a wall-clock timeout), imports strictly newer rows into
//! `pr_owners` via [`super::ledger_bus::import_pr_owners_tsv_text`], and refreshes an optional
//! local compatibility mirror atomically only when at least one row was upserted.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use serde::Serialize;
use serde_json::{Value, json};
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::ledger_bus::{
    PrOwnersImportError, PrOwnersImportSummary, export_pr_owners_tsv_atomic,
    import_pr_owners_tsv_text,
};

/// Comma-separated SSH hostnames from which `pr-owners.tsv` is fetched during watch cycles.
pub const PR_OWNERS_SYNC_HOSTS_ENV: &str = "COORD_PR_OWNERS_SYNC_HOSTS";
/// Remote path to `pr-owners.tsv` on worker hosts (defaults to [`DEFAULT_REMOTE_PR_OWNERS_PATH`]).
pub const PR_OWNERS_REMOTE_PATH_ENV: &str = "COORD_PR_OWNERS_REMOTE_PATH";
/// Optional local compatibility mirror file refreshed atomically when any row upserts.
pub const PR_OWNERS_MIRROR_ENV: &str = "COORD_PR_OWNERS_MIRROR";
/// Optional per-host SSH wall-clock timeout in seconds (default 15, clamped to 1..=30).
pub const PR_OWNERS_TIMEOUT_SECS_ENV: &str = "COORD_PR_OWNERS_SYNC_TIMEOUT_SECS";
/// Default worker-side path for `pr-owners.tsv`.
pub const DEFAULT_REMOTE_PR_OWNERS_PATH: &str = "~/coord/pr-owners.tsv";
/// Default wall-clock timeout in seconds for each SSH host fetch.
pub const DEFAULT_TIMEOUT_SECS: u64 = 15;
/// Hard upper bound in seconds for each SSH host fetch.
pub const MAX_TIMEOUT_SECS: u64 = 30;
/// Maximum remote `pr-owners.tsv` payload accepted over SSH (2 MiB).
pub const MAX_REMOTE_TSV_BYTES: usize = 2 * 1024 * 1024;

const MAX_HOST_LEN: usize = 128;
const MAX_REMOTE_PATH_LEN: usize = 256;
const MAX_STDERR_BYTES: usize = 4 * 1024;
const MAX_WARNING_CHARS: usize = 180;

/// Environment-driven configuration for cross-host `pr-owners.tsv` syncing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrOwnersSyncConfig {
    /// Sanitized SSH hostnames (or `user@host`) to fetch from (empty disables SSH cleanly).
    pub hosts: Vec<String>,
    /// Sanitized remote path to `pr-owners.tsv` (defaults to `~/coord/pr-owners.tsv`).
    pub remote_path: String,
    /// Optional local compatibility mirror refreshed atomically only when any row upserts.
    pub mirror_path: Option<PathBuf>,
    /// Wall-clock timeout in seconds per host fetch (default 15, max 30).
    pub timeout_secs: u64,
}

impl Default for PrOwnersSyncConfig {
    fn default() -> Self {
        Self {
            hosts: Vec::new(),
            remote_path: DEFAULT_REMOTE_PR_OWNERS_PATH.to_owned(),
            mirror_path: None,
            timeout_secs: DEFAULT_TIMEOUT_SECS,
        }
    }
}

impl PrOwnersSyncConfig {
    /// Load configuration from `COORD_PR_OWNERS_SYNC_HOSTS`, `COORD_PR_OWNERS_REMOTE_PATH`,
    /// `COORD_PR_OWNERS_MIRROR`, and `COORD_PR_OWNERS_SYNC_TIMEOUT_SECS`.
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Load configuration using an injected environment lookup closure (for deterministic tests).
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut seen = BTreeSet::new();
        let hosts = lookup(PR_OWNERS_SYNC_HOSTS_ENV)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|host| is_valid_ssh_host(host))
            .filter(|host| seen.insert((*host).to_owned()))
            .map(str::to_owned)
            .collect();

        let remote_path = non_empty_lookup(&lookup, PR_OWNERS_REMOTE_PATH_ENV)
            .filter(|path| is_valid_remote_path(path))
            .unwrap_or_else(|| DEFAULT_REMOTE_PR_OWNERS_PATH.to_owned());

        let mirror_path = non_empty_lookup(&lookup, PR_OWNERS_MIRROR_ENV)
            .map(PathBuf::from)
            .filter(|path| path.is_absolute());

        let timeout_secs = non_empty_lookup(&lookup, PR_OWNERS_TIMEOUT_SECS_ENV)
            .and_then(|raw| raw.parse::<u64>().ok())
            .filter(|&secs| secs > 0)
            .map_or(DEFAULT_TIMEOUT_SECS, |secs| secs.min(MAX_TIMEOUT_SECS));

        Self {
            hosts,
            remote_path,
            mirror_path,
            timeout_secs,
        }
    }
}

/// Outcome of syncing one remote worker host's `pr-owners.tsv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostPrOwnersSyncOutcome {
    /// Sanitized SSH host name.
    pub host: String,
    /// Whether SSH fetch and `SQLite` import both succeeded.
    pub ok: bool,
    /// Number of valid rows parsed from the host's TSV.
    pub parsed: usize,
    /// Number of rows inserted or updated in `pr_owners`.
    pub upserted: usize,
    /// Number of malformed lines skipped.
    pub skipped: usize,
    /// Structured warning when fetch, validation, or import failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Outcome of importing `pr-owners.tsv` text directly and optionally refreshing a local mirror.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PrOwnersTextSyncOutcome {
    /// Number of valid rows parsed from the TSV text.
    pub parsed: usize,
    /// Number of rows inserted or updated in `pr_owners`.
    pub upserted: usize,
    /// Number of malformed lines skipped.
    pub skipped: usize,
    /// Whether the optional mirror file was atomically rewritten.
    pub mirror_refreshed: bool,
    /// Structured warning if refreshing the optional mirror failed.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub mirror_warning: Option<String>,
}

/// Validate an SSH host token (`<host>` or `<user>@<host>`): ASCII alphanumeric plus `-._@`,
/// no leading `-`, no `..`, max 128 characters.
pub fn is_valid_ssh_host(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_HOST_LEN || raw.contains("..") {
        return false;
    }
    let Some((user, host)) = raw.split_once('@') else {
        return is_valid_host_part(raw);
    };
    if host.contains('@') {
        return false;
    }
    is_valid_host_part(user) && is_valid_host_part(host)
}

/// Validate a remote `pr-owners.tsv` path (`~/...` or `/...`) without traversal or shell chars.
pub fn is_valid_remote_path(raw: &str) -> bool {
    if raw.is_empty() || raw.len() > MAX_REMOTE_PATH_LEN || raw.contains("..") {
        return false;
    }
    let rest = if let Some(after_tilde) = raw.strip_prefix("~/") {
        after_tilde
    } else if let Some(after_slash) = raw.strip_prefix('/') {
        after_slash
    } else {
        return false;
    };
    if rest.is_empty() || rest.ends_with('/') {
        return false;
    }
    rest.split('/').all(|seg| {
        !seg.is_empty()
            && seg
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
    })
}

/// Import `pr-owners.tsv` text into `SQLite` `pr_owners` and refresh `mirror_path` atomically
/// only when at least one row was upserted.
///
/// Pure offline entry point usable by tests and local callers without spawning SSH.
///
/// # Errors
///
/// Returns [`PrOwnersImportError`] if opening or writing `db_path` fails.
pub async fn sync_pr_owners_from_text_and_mirror(
    db_path: &str,
    default_host: &str,
    tsv_text: &str,
    mirror_path: Option<&Path>,
) -> Result<PrOwnersTextSyncOutcome, PrOwnersImportError> {
    let summary: PrOwnersImportSummary =
        import_pr_owners_tsv_text(db_path, default_host, tsv_text).await?;
    let (mirror_refreshed, mirror_warning) = if summary.upserted > 0
        && let Some(path) = mirror_path
    {
        refresh_mirror(db_path, path).await
    } else {
        (false, None)
    };
    Ok(PrOwnersTextSyncOutcome {
        parsed: summary.parsed,
        upserted: summary.upserted,
        skipped: summary.skipped,
        mirror_refreshed,
        mirror_warning,
    })
}

/// Fetch `pr-owners.tsv` from all configured hosts over bounded SSH, import strictly newer rows
/// into canonical `SQLite` `pr_owners`, and refresh the optional mirror if any row upserted.
pub async fn sync_all_configured_pr_owners(db_path: &str, config: &PrOwnersSyncConfig) -> Value {
    if config.hosts.is_empty() {
        return json!({
            "ok": true,
            "configured": 0,
            "synced": 0,
            "failed": 0,
            "upserted": 0,
            "mirror_refreshed": false,
            "hosts": []
        });
    }

    let timeout_secs = config.timeout_secs.clamp(1, MAX_TIMEOUT_SECS);
    let mut set = JoinSet::new();
    for host in &config.hosts {
        let host = host.clone();
        let remote_path = config.remote_path.clone();
        set.spawn(async move {
            let fetched = fetch_remote_pr_owners_via_ssh(&host, &remote_path, timeout_secs).await;
            (host, fetched)
        });
    }

    let mut fetched_hosts = Vec::with_capacity(config.hosts.len());
    while let Some(joined) = set.join_next().await {
        if let Ok(item) = joined {
            fetched_hosts.push(item);
        }
    }
    fetched_hosts.sort_by(|a, b| a.0.cmp(&b.0));

    let mut outcomes = Vec::with_capacity(fetched_hosts.len());
    let mut total_upserted = 0_usize;
    for (host, fetched) in fetched_hosts {
        let outcome = match fetched {
            Ok(text) => match import_pr_owners_tsv_text(db_path, &host, &text).await {
                Ok(summary) => {
                    total_upserted = total_upserted.saturating_add(summary.upserted);
                    HostPrOwnersSyncOutcome {
                        host,
                        ok: true,
                        parsed: summary.parsed,
                        upserted: summary.upserted,
                        skipped: summary.skipped,
                        warning: None,
                    }
                }
                Err(err) => failed_outcome(host, format!("import failed: {err}")),
            },
            Err(warning) => failed_outcome(host, warning),
        };
        outcomes.push(outcome);
    }

    let (mirror_refreshed, mirror_warning) = if total_upserted > 0
        && let Some(path) = config.mirror_path.as_deref()
    {
        refresh_mirror(db_path, path).await
    } else {
        (false, None)
    };

    let synced = outcomes.iter().filter(|o| o.ok).count();
    let failed = outcomes.len().saturating_sub(synced);
    let mut summary = json!({
        "ok": failed == 0 && mirror_warning.is_none(),
        "configured": outcomes.len(),
        "synced": synced,
        "failed": failed,
        "upserted": total_upserted,
        "mirror_refreshed": mirror_refreshed,
        "hosts": outcomes
    });
    if let Some(warning) = mirror_warning {
        summary["mirror_warning"] = json!(warning);
    }
    summary
}

async fn refresh_mirror(db_path: &str, mirror_path: &Path) -> (bool, Option<String>) {
    let Some(path_str) = mirror_path.to_str() else {
        return (
            false,
            Some("mirror_path is not valid UTF-8; skipped mirror refresh".to_owned()),
        );
    };
    let reply = export_pr_owners_tsv_atomic(db_path, path_str, None).await;
    if reply.succeeded() {
        (true, None)
    } else {
        (
            false,
            Some(format!(
                "mirror export failed: {}",
                clamp_text(reply.json(), MAX_WARNING_CHARS)
            )),
        )
    }
}

async fn fetch_remote_pr_owners_via_ssh(
    host: &str,
    remote_path: &str,
    timeout_secs: u64,
) -> Result<String, String> {
    if !is_valid_ssh_host(host) {
        return Err(format!("rejected invalid ssh host: {host}"));
    }
    if !is_valid_remote_path(remote_path) {
        return Err(format!("rejected invalid remote path: {remote_path}"));
    }
    let mut cmd = Command::new("ssh");
    cmd.args([
        "-o",
        "BatchMode=yes",
        "-o",
        "ControlMaster=no",
        "-o",
        "ConnectTimeout=10",
        "--",
        host,
        "cat",
        remote_path,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let mut child = cmd
        .spawn()
        .map_err(|err| format!("failed to spawn ssh: {err}"))?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| "ssh stdout pipe unavailable".to_owned())?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| "ssh stderr pipe unavailable".to_owned())?;

    let stdout_limit = u64::try_from(MAX_REMOTE_TSV_BYTES)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let stderr_limit = u64::try_from(MAX_STDERR_BYTES).unwrap_or(4_096);

    let read_and_wait = async move {
        let mut out_buf = Vec::new();
        let mut err_buf = Vec::new();
        let mut out_reader = stdout.take(stdout_limit);
        let mut err_reader = stderr.take(stderr_limit);
        let (out_res, err_res) = tokio::join!(
            out_reader.read_to_end(&mut out_buf),
            err_reader.read_to_end(&mut err_buf),
        );
        out_res.map_err(|err| format!("ssh stdout read error: {err}"))?;
        let _ = err_res;
        if out_buf.len() > MAX_REMOTE_TSV_BYTES {
            let _ = child.kill().await;
            return Err(format!(
                "remote pr-owners.tsv exceeded {MAX_REMOTE_TSV_BYTES} byte limit"
            ));
        }
        let status = child
            .wait()
            .await
            .map_err(|err| format!("ssh wait error: {err}"))?;
        if !status.success() {
            let stderr_text = String::from_utf8_lossy(&err_buf);
            let detail = stderr_text.trim();
            let code = status
                .code()
                .map_or_else(|| "signal".to_owned(), |c| c.to_string());
            return if detail.is_empty() {
                Err(format!("ssh exited with status {code}"))
            } else {
                Err(format!(
                    "ssh exited with status {code}: {}",
                    clamp_text(detail, MAX_WARNING_CHARS)
                ))
            };
        }
        String::from_utf8(out_buf)
            .map_err(|_| "remote pr-owners.tsv contained invalid UTF-8".to_owned())
    };

    timeout(Duration::from_secs(timeout_secs), read_and_wait)
        .await
        .map_err(|_| format!("ssh timed out after {timeout_secs}s"))?
}

fn failed_outcome(host: String, warning: String) -> HostPrOwnersSyncOutcome {
    HostPrOwnersSyncOutcome {
        host,
        ok: false,
        parsed: 0,
        upserted: 0,
        skipped: 0,
        warning: Some(warning),
    }
}

fn non_empty_lookup<F>(lookup: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    lookup(key)
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
}

fn is_valid_host_part(part: &str) -> bool {
    let bytes = part.as_bytes();
    !bytes.is_empty()
        && bytes[0].is_ascii_alphanumeric()
        && bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_'))
}

fn clamp_text(raw: &str, max_chars: usize) -> String {
    let collapsed = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    for ch in collapsed.chars().take(max_chars) {
        out.push(ch);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ssh_host_validation_accepts_safe_hosts_and_rejects_injection() {
        for valid in [
            "pat-dev",
            "pat-dev-ts",
            "pat@pat-dev2.internal",
            "pat_user@100.64.0.1",
            "a",
        ] {
            assert!(is_valid_ssh_host(valid), "expected valid host: {valid}");
        }
        for invalid in [
            "",
            "-oProxyCommand=id",
            "-pat-dev",
            "pat-dev;id",
            "pat-dev$(whoami)",
            "pat dev",
            "pat@host@extra",
            "@pat-dev",
            "pat@",
            "pat@-bad",
            "pat..dev",
            &"a".repeat(MAX_HOST_LEN + 1),
        ] {
            assert!(
                !is_valid_ssh_host(invalid),
                "expected invalid host to be rejected: {invalid}"
            );
        }
    }

    #[test]
    fn remote_path_validation_accepts_tilde_and_absolute_paths_only() {
        assert!(is_valid_remote_path("~/coord/pr-owners.tsv"));
        assert!(is_valid_remote_path("/home/pat/coord/pr-owners.tsv"));
        for invalid in [
            "",
            "coord/pr-owners.tsv",
            "~/../etc/passwd",
            "/home/pat/coord/pr-owners.tsv; id",
            "~/coord/pr-owners.tsv`id`",
            "~/coord/",
            "/",
            "~/",
        ] {
            assert!(
                !is_valid_remote_path(invalid),
                "expected invalid remote path to be rejected: {invalid}"
            );
        }
    }
}
