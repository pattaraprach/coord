//! Zero-touch worker mockup sync, before/after screenshot pairing, and portable upload storage.
//!
//! Files live under `<COORD_REPORTS>/mockups/<host>/<slug>/` (synced via `rsync`) or
//! `<COORD_REPORTS>/mockups/uploads/<slug>/` (uploaded via `POST /api/bus/artifacts`).
//! Because `"mockup"` is always present in the relative path under `reports/`, the owner
//! server's `ArtifactStore` indexes every image/HTML artifact automatically with the exact
//! same SHA-256 `fileId` computed by [`compute_report_file_id`].

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, OpenOptions};
use std::io::Write as _;
#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use coord_domain::{
    EXPLAINER_MAX_BLOCKS, EXPLAINER_MAX_BYTES, EXPLAINER_MAX_NODES, EXPLAINER_SCHEMA_VERSION,
};
use serde::Serialize;
use serde_json::{Map, Value, json};
use sha2::{Digest as _, Sha256};
use tokio::process::Command;
use tokio::task::JoinSet;
use tokio::time::timeout;

/// Primary environment variable matching `ArtifactConfig::from_env()` (`COORD_REPORTS`).
pub const REPORTS_DIR_ENV: &str = "COORD_REPORTS";
/// Fallback environment variable name if `COORD_REPORTS` is unset.
pub const REPORTS_DIR_FALLBACK_ENV: &str = "COORD_REPORTS_DIR";
/// Environment variable pointing to the study source artifacts root outside git-tracked `~/coord`.
pub const STUDIES_DIR_ENV: &str = "COORD_STUDIES_DIR";
/// Default VPS directory for study source artifacts when `COORD_STUDIES_DIR` is unset and it exists.
pub const DEFAULT_STUDIES_DIR: &str = "/var/lib/coord/studies";
/// Comma-separated SSH hostnames synced during watch cycles and on-demand `oq` resolution.
pub const MOCKUP_SYNC_HOSTS_ENV: &str = "COORD_MOCKUP_SYNC_HOSTS";
/// Remote worker mockup root directory (defaults to [`DEFAULT_REMOTE_DIR`]).
pub const MOCKUP_REMOTE_DIR_ENV: &str = "COORD_MOCKUP_REMOTE_DIR";
/// Default worker-side mockup root directory.
pub const DEFAULT_REMOTE_DIR: &str = "/home/pat/mockups";
/// Maximum decoded byte size accepted by `POST /api/bus/artifacts` (4 MiB).
pub const MAX_UPLOAD_BYTES: usize = 4 * 1024 * 1024;

/// Maximum artifact byte size indexed by `ArtifactStore` (12 MiB).
const MAX_ARTIFACT_BYTES: u64 = 12 * 1024 * 1024;
/// Maximum relative path length accepted by `ArtifactStore`.
const MAX_REL_PATH_LEN: usize = 380;
/// Maximum host or slug token length (`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`).
const MAX_SLUG_LEN: usize = 64;
/// Maximum uploaded filename length (`^[A-Za-z0-9][A-Za-z0-9._-]{0,95}$`).
const MAX_FILENAME_LEN: usize = 96;
/// Hard wall-clock timeout wrapping each `rsync` child process.
const RSYNC_PROCESS_TIMEOUT: Duration = Duration::from_secs(12);
/// Maximum summary characters accepted by the frontend Zod schema.
const MAX_SUMMARY_CHARS: usize = 220;
/// Maximum `ScreenshotCompare.title` characters accepted by the frontend Zod schema.
const MAX_TITLE_CHARS: usize = 120;
/// Maximum `FileRef.label` characters accepted by the frontend Zod schema.
const MAX_FILE_REF_LABEL_CHARS: usize = 80;
/// Maximum `FileRef.caption` characters accepted by the frontend Zod schema.
const MAX_FILE_REF_CAPTION_CHARS: usize = 160;
/// Maximum `ScreenshotCompare.{before,after}.label` characters accepted by the frontend Zod schema.
const MAX_COMPARE_SIDE_LABEL_CHARS: usize = 48;
/// Upload subdirectory under `<reports_root>/mockups/`.
const UPLOADS_HOST_DIR: &str = "uploads";

static UPLOAD_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Environment-driven configuration for incremental worker mockup syncing and resolution.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MockupSyncConfig {
    /// Sanitized SSH hostnames to sync (empty disables SSH syncing cleanly).
    pub hosts: Vec<String>,
    /// Sanitized remote worker mockup directory (defaults to `/home/pat/mockups`).
    pub remote_dir: String,
    /// Local reports root directory (`COORD_REPORTS`, `COORD_REPORTS_DIR`, or `$HOME/coord/reports`),
    /// matching `ArtifactStore`.
    pub reports_root: Option<PathBuf>,
}

impl MockupSyncConfig {
    /// Load configuration from `COORD_MOCKUP_SYNC_HOSTS`, `COORD_MOCKUP_REMOTE_DIR`,
    /// and `COORD_REPORTS` (falling back to `COORD_REPORTS_DIR`, then `$HOME/coord/reports`
    /// when present).
    pub fn from_env() -> Self {
        Self::from_lookup(|key| std::env::var(key).ok())
    }

    /// Load configuration using an injected environment lookup closure (for deterministic tests).
    pub fn from_lookup<F>(lookup: F) -> Self
    where
        F: Fn(&str) -> Option<String>,
    {
        let mut seen = BTreeSet::new();
        let hosts = lookup(MOCKUP_SYNC_HOSTS_ENV)
            .unwrap_or_default()
            .split(',')
            .map(str::trim)
            .filter(|host| is_valid_host(host))
            .filter(|host| seen.insert((*host).to_owned()))
            .map(str::to_owned)
            .collect();

        let remote_dir = lookup(MOCKUP_REMOTE_DIR_ENV)
            .map(|raw| raw.trim().trim_end_matches('/').to_owned())
            .filter(|dir| is_valid_remote_dir(dir))
            .unwrap_or_else(|| DEFAULT_REMOTE_DIR.to_owned());

        let reports_root = reports_root_from_lookup(&lookup);

        Self {
            hosts,
            remote_dir,
            reports_root,
        }
    }
}

/// Read the local reports root directory from `COORD_REPORTS` (falling back to
/// `COORD_REPORTS_DIR`, then `$HOME/coord/reports` when that directory exists).
pub fn reports_root_from_env() -> Option<PathBuf> {
    reports_root_from_lookup(&|key| std::env::var(key).ok())
}

/// Read the study source artifacts root directory from `COORD_STUDIES_DIR` (if non-empty and
/// absolute), falling back to `/var/lib/coord/studies` only when it exists as a directory.
pub fn studies_root_from_env() -> Option<PathBuf> {
    studies_root_from_lookup(&|key| std::env::var(key).ok())
}

/// Resolve the study source artifacts root using an injected environment lookup closure.
///
/// Checks `COORD_STUDIES_DIR` first (accepting non-empty absolute paths and rejecting relative
/// paths), falling back to [`DEFAULT_STUDIES_DIR`] only when that path exists as a directory.
pub fn studies_root_from_lookup<F>(lookup: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    studies_root_from_lookup_with(lookup, Path::is_dir)
}

fn studies_root_from_lookup_with<F, D>(lookup: &F, is_dir: D) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
    D: Fn(&Path) -> bool,
{
    if let Some(explicit) = non_empty_lookup(lookup, STUDIES_DIR_ENV) {
        let path = PathBuf::from(explicit);
        return path.is_absolute().then_some(path);
    }
    let fallback = PathBuf::from(DEFAULT_STUDIES_DIR);
    is_dir(&fallback).then_some(fallback)
}

fn non_empty_lookup<F>(lookup: &F, key: &str) -> Option<String>
where
    F: Fn(&str) -> Option<String>,
{
    lookup(key)
        .map(|raw| raw.trim().to_owned())
        .filter(|raw| !raw.is_empty())
}

fn reports_root_from_lookup<F>(lookup: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<String>,
{
    if let Some(explicit) = non_empty_lookup(lookup, REPORTS_DIR_ENV)
        .or_else(|| non_empty_lookup(lookup, REPORTS_DIR_FALLBACK_ENV))
    {
        let path = PathBuf::from(explicit);
        return path.is_absolute().then_some(path);
    }
    let home = non_empty_lookup(lookup, "HOME")?;
    let candidate = PathBuf::from(home).join("coord").join("reports");
    (candidate.is_absolute() && candidate.is_dir()).then_some(candidate)
}

/// Outcome of syncing one remote worker host's mockup directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HostSyncOutcome {
    /// Sanitized SSH host name.
    pub host: String,
    /// Whether `rsync` exited cleanly with status 0.
    pub ok: bool,
    /// Structured warning when `rsync` failed, timed out, or input was rejected.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
}

/// Parsed mockup reference from `--mockup` or question body prose.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MockupReference {
    /// Explicit worker host and mockup slug (e.g., `pat-dev:/home/pat/mockups/field-messages`).
    HostSlug {
        /// Worker SSH host name.
        host: String,
        /// Mockup folder slug.
        slug: String,
    },
    /// Mockup slug resolved across `uploads/` and synced worker hosts.
    Slug(String),
    /// Relative folder directly under `COORD_REPORTS` (without leading `reports/`).
    ReportsRelDir(String),
}

/// One scanned image file under `COORD_REPORTS` with its exact `ArtifactStore` `fileId`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScannedImage {
    /// File basename (e.g., `a-new.png`).
    pub filename: String,
    /// Relative path under `COORD_REPORTS` using `/` separators.
    pub rel_path: String,
    /// Exact 64-character lowercase hex `ArtifactStore` `fileId`.
    pub file_id: String,
}

/// Error returned when validating or storing an uploaded mockup artifact.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum MockupUploadError {
    /// Caller input failed slug, filename, extension, base64, size, or magic-byte validation.
    #[error("{0}")]
    InvalidInput(String),
    /// Reports root is unavailable or atomic filesystem storage failed.
    #[error("{0}")]
    Storage(String),
}

/// Result returned after storing an uploaded artifact under `<COORD_REPORTS>/mockups/uploads/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct UploadedArtifact {
    /// Catalog path (`reports/mockups/uploads/<slug>/<filename>`).
    pub path: String,
    /// Exact 64-character lowercase hex `ArtifactStore` `fileId`.
    pub file_id: String,
    /// Decoded byte length written to disk.
    pub bytes: usize,
}

/// Validate a worker SSH host token (`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`, no `..`).
pub fn is_valid_host(raw: &str) -> bool {
    is_safe_token(raw, MAX_SLUG_LEN)
}

/// Validate a mockup folder slug (`^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$`, no `..` or reserved names).
pub fn is_valid_slug(raw: &str) -> bool {
    is_safe_token(raw, MAX_SLUG_LEN) && !is_reserved_segment(raw)
}

/// Validate an uploaded artifact filename (`^[A-Za-z0-9][A-Za-z0-9._-]{0,95}$` + allowlisted ext).
pub fn is_valid_upload_filename(raw: &str) -> bool {
    if !is_safe_token(raw, MAX_FILENAME_LEN) {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    if matches!(lower.as_str(), "owner-questions.html" | "work.html") {
        return false;
    }
    upload_extension(&lower).is_some()
}

/// Validate an absolute remote Unix directory path without traversal or shell metacharacters.
pub fn is_valid_remote_dir(raw: &str) -> bool {
    if !raw.starts_with('/') || raw.len() > 256 || raw.contains("..") {
        return false;
    }
    let trimmed = raw.trim_end_matches('/');
    if trimmed.is_empty() {
        return false;
    }
    trimmed[1..]
        .split('/')
        .all(|seg| !seg.is_empty() && seg.bytes().all(is_token_char))
}

fn is_safe_token(raw: &str, max_len: usize) -> bool {
    if raw.is_empty() || raw.len() > max_len || raw.contains("..") {
        return false;
    }
    let bytes = raw.as_bytes();
    bytes[0].is_ascii_alphanumeric() && bytes.iter().copied().all(is_token_char)
}

const fn is_token_char(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')
}

fn is_reserved_segment(seg: &str) -> bool {
    matches!(
        seg.to_ascii_lowercase().as_str(),
        "node_modules" | "private" | "secrets"
    )
}

fn is_skipped_scan_dir(name: &str) -> bool {
    matches!(
        name,
        "node_modules" | "archive" | "target" | "dist" | "private" | "reference"
    )
}

fn is_allowed_report_rel_path(path: &str) -> bool {
    if path.is_empty() || path.len() > MAX_REL_PATH_LEN {
        return false;
    }
    if path
        .bytes()
        .any(|b| b < 0x20 || matches!(b, b'\\' | b':' | b'?' | b'#' | b'%'))
    {
        return false;
    }
    let segments_ok = path
        .split('/')
        .all(|seg| !seg.is_empty() && !seg.starts_with('.') && !is_reserved_segment(seg));
    if !segments_ok {
        return false;
    }
    let base = path.rsplit_once('/').map_or(path, |(_, name)| name);
    !matches!(
        base.to_ascii_lowercase().as_str(),
        "owner-questions.html" | "work.html"
    )
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum UploadKind {
    Png,
    Jpeg,
    Webp,
    TextDoc,
}

fn upload_extension(lower_name: &str) -> Option<UploadKind> {
    let (_, ext) = lower_name.rsplit_once('.')?;
    match ext {
        "png" => Some(UploadKind::Png),
        "jpg" | "jpeg" => Some(UploadKind::Jpeg),
        "webp" => Some(UploadKind::Webp),
        "html" | "md" => Some(UploadKind::TextDoc),
        _ => None,
    }
}

fn is_image_filename(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    matches!(
        upload_extension(&lower),
        Some(UploadKind::Png | UploadKind::Jpeg | UploadKind::Webp)
    )
}

/// Compute the exact 64-character `ArtifactStore` `fileId` for `reports/<rel_path>`.
///
/// Mirrors `src/owner/artifacts.rs` (`inspect_file` + `IndexBuilder::finish`):
/// canonicalizes `reports_root`, rejects symlinks, hardlinks (`nlink != 1`), paths outside
/// `reports_root`, or files over 12 MiB, and hashes
/// `[canonical_root, "reports/<rel_path>", ino, size, updated_ms, null]` with SHA-256.
pub fn compute_report_file_id(reports_root: &Path, rel_path: &str) -> Option<String> {
    compute_catalog_file_id(reports_root, "reports", rel_path)
}

/// Compute the exact 64-character `ArtifactStore` `fileId` for `studies/<rel_path>`.
pub fn compute_study_file_id(studies_root: &Path, rel_path: &str) -> Option<String> {
    compute_catalog_file_id(studies_root, "studies", rel_path)
}

fn compute_catalog_file_id(root: &Path, prefix: &str, rel_path: &str) -> Option<String> {
    if !root.is_absolute() || !is_allowed_report_rel_path(rel_path) {
        return None;
    }
    let root_meta = fs::symlink_metadata(root).ok()?;
    if !root_meta.file_type().is_dir() {
        return None;
    }
    let canonical_root = fs::canonicalize(root).ok()?;
    let full = canonical_root.join(rel_path);
    let meta = fs::symlink_metadata(&full).ok()?;
    if !meta.file_type().is_file() || meta.len() > MAX_ARTIFACT_BYTES {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt as _;
        if meta.nlink() != 1 {
            return None;
        }
    }
    if fs::canonicalize(&full).ok()? != full {
        return None;
    }
    let updated_ms = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0_u64, |d| u64::try_from(d.as_millis()).unwrap_or(0));
    #[cfg(unix)]
    let ino = {
        use std::os::unix::fs::MetadataExt as _;
        meta.ino()
    };
    #[cfg(not(unix))]
    let ino = 0_u64;
    let payload = json!([
        canonical_root.to_string_lossy(),
        format!("{prefix}/{rel_path}"),
        ino,
        meta.len(),
        updated_ms,
        Option::<String>::None
    ])
    .to_string();
    Some(hex::encode(Sha256::digest(payload.as_bytes())))
}

/// Incrementally sync mockups from one worker host into `<reports_root>/mockups/<host>/[slug/]`.
///
/// Failures (unreachable host, missing remote folder, timeout, invalid host/slug) are returned
/// as structured warnings rather than hard errors so watch cycles and `oq` commands degrade
/// cleanly.
pub async fn sync_host_mockups(
    host: &str,
    remote_dir: &str,
    reports_root: &Path,
    slug_filter: Option<&str>,
) -> HostSyncOutcome {
    if !is_valid_host(host) {
        return HostSyncOutcome {
            host: host.to_owned(),
            ok: false,
            warning: Some(format!("rejected invalid mockup sync host: {host}")),
        };
    }
    if !is_valid_remote_dir(remote_dir) {
        return HostSyncOutcome {
            host: host.to_owned(),
            ok: false,
            warning: Some(format!("rejected invalid remote mockup dir: {remote_dir}")),
        };
    }
    if let Some(slug) = slug_filter
        && !is_valid_slug(slug)
    {
        return HostSyncOutcome {
            host: host.to_owned(),
            ok: false,
            warning: Some(format!("rejected invalid mockup slug: {slug}")),
        };
    }
    if !reports_root.is_absolute() {
        return HostSyncOutcome {
            host: host.to_owned(),
            ok: false,
            warning: Some("reports_root must be an absolute path".to_owned()),
        };
    }

    let trimmed_remote = remote_dir.trim_end_matches('/');
    let (remote_spec, local_dest) = match slug_filter {
        Some(slug) => (
            format!("{host}:{trimmed_remote}/{slug}/"),
            reports_root.join("mockups").join(host).join(slug),
        ),
        None => (
            format!("{host}:{trimmed_remote}/"),
            reports_root.join("mockups").join(host),
        ),
    };
    let created_slug_dir = slug_filter.is_some() && !local_dest.exists();
    if let Err(err) = tokio::fs::create_dir_all(&local_dest).await {
        return HostSyncOutcome {
            host: host.to_owned(),
            ok: false,
            warning: Some(format!("failed to create local mockup dir: {err}")),
        };
    }
    let dest_arg = format!("{}/", local_dest.to_string_lossy().trim_end_matches('/'));
    let outcome = run_rsync_command(host, &remote_spec, &dest_arg).await;
    if !outcome.ok && created_slug_dir {
        // Avoid leaving empty slug directories behind when a host does not own that slug.
        let _ = tokio::fs::remove_dir(&local_dest).await;
    }
    outcome
}

async fn run_rsync_command(host: &str, remote_spec: &str, dest_arg: &str) -> HostSyncOutcome {
    let mut cmd = Command::new("rsync");
    cmd.args([
        "-az",
        "--timeout=8",
        "--max-size=10m",
        "--include=*/",
        "--include=*.png",
        "--include=*.jpg",
        "--include=*.jpeg",
        "--include=*.webp",
        "--include=*.html",
        "--include=*.md",
        "--exclude=*",
        "-e",
        "ssh -o BatchMode=yes -o ConnectTimeout=5",
        "--",
        remote_spec,
        dest_arg,
    ])
    .stdin(Stdio::null())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .kill_on_drop(true);

    let child = match cmd.spawn() {
        Ok(child) => child,
        Err(err) => {
            return HostSyncOutcome {
                host: host.to_owned(),
                ok: false,
                warning: Some(format!("failed to spawn rsync: {err}")),
            };
        }
    };

    match timeout(RSYNC_PROCESS_TIMEOUT, child.wait_with_output()).await {
        Ok(Ok(output)) if output.status.success() => HostSyncOutcome {
            host: host.to_owned(),
            ok: true,
            warning: None,
        },
        Ok(Ok(output)) => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr.trim();
            let code = output
                .status
                .code()
                .map_or_else(|| "signal".to_owned(), |c| c.to_string());
            let warning = if detail.is_empty() {
                format!("rsync exited with status {code}")
            } else {
                format!(
                    "rsync exited with status {code}: {}",
                    clamp_text(detail, 180)
                )
            };
            HostSyncOutcome {
                host: host.to_owned(),
                ok: false,
                warning: Some(warning),
            }
        }
        Ok(Err(err)) => HostSyncOutcome {
            host: host.to_owned(),
            ok: false,
            warning: Some(format!("rsync wait error: {err}")),
        },
        Err(_) => HostSyncOutcome {
            host: host.to_owned(),
            ok: false,
            warning: Some(format!(
                "rsync timed out after {}s",
                RSYNC_PROCESS_TIMEOUT.as_secs()
            )),
        },
    }
}

/// Sync all configured worker hosts concurrently and return a watch-cycle summary JSON.
///
/// Returns `None` when `COORD_MOCKUP_SYNC_HOSTS` or `COORD_REPORTS` is unset so local tests
/// and unconfigured hosts never attempt SSH.
pub async fn sync_all_configured_mockups(config: &MockupSyncConfig) -> Option<Value> {
    if config.hosts.is_empty() {
        return None;
    }
    let reports_root = config.reports_root.as_ref()?;
    let mut set = JoinSet::new();
    for host in &config.hosts {
        let host = host.clone();
        let remote_dir = config.remote_dir.clone();
        let reports_root = reports_root.clone();
        set.spawn(async move { sync_host_mockups(&host, &remote_dir, &reports_root, None).await });
    }
    let mut outcomes = Vec::with_capacity(config.hosts.len());
    while let Some(joined) = set.join_next().await {
        if let Ok(outcome) = joined {
            outcomes.push(outcome);
        }
    }
    outcomes.sort_by(|a, b| a.host.cmp(&b.host));
    let synced = outcomes.iter().filter(|o| o.ok).count();
    let failed = outcomes.len().saturating_sub(synced);
    Some(json!({
        "ok": failed == 0,
        "configured": outcomes.len(),
        "synced": synced,
        "failed": failed,
        "hosts": outcomes
    }))
}

/// Parse an explicit `--mockup <spec>` CLI/MCP value into a sanitized [`MockupReference`].
pub fn parse_mockup_spec(spec: &str, remote_dir: &str) -> Option<MockupReference> {
    let trimmed = spec.trim().trim_end_matches('/');
    if trimmed.is_empty() || trimmed.contains("..") || trimmed.contains('\\') {
        return None;
    }
    if let Some(rel) = trimmed.strip_prefix("reports/") {
        return validate_reports_rel_dir(rel).map(MockupReference::ReportsRelDir);
    }
    if trimmed.starts_with("mockups/") {
        return validate_reports_rel_dir(trimmed).map(MockupReference::ReportsRelDir);
    }
    if let Some(slug) = trimmed.strip_prefix("uploads/") {
        return is_valid_slug(slug)
            .then(|| MockupReference::ReportsRelDir(format!("mockups/{UPLOADS_HOST_DIR}/{slug}")));
    }
    if let Some((host, rest)) = trimmed.split_once(':') {
        if !is_valid_host(host) {
            return None;
        }
        let slug = extract_slug_from_remote_or_plain(rest, remote_dir)?;
        return Some(MockupReference::HostSlug {
            host: host.to_owned(),
            slug,
        });
    }
    if trimmed.starts_with('/') {
        let slug = strip_remote_dir_slug(trimmed, remote_dir)?;
        return Some(MockupReference::Slug(slug));
    }
    if let Some((host, slug)) = trimmed.split_once('/') {
        if is_valid_host(host) && is_valid_slug(slug) {
            return Some(MockupReference::HostSlug {
                host: host.to_owned(),
                slug: slug.to_owned(),
            });
        }
        return None;
    }
    is_valid_slug(trimmed).then(|| MockupReference::Slug(trimmed.to_owned()))
}

fn validate_reports_rel_dir(rel: &str) -> Option<String> {
    let trimmed = rel.trim_matches('/');
    if trimmed.is_empty() || trimmed.contains("..") || !is_allowed_report_rel_path(trimmed) {
        return None;
    }
    if trimmed
        .split('/')
        .all(|seg| is_safe_token(seg, MAX_FILENAME_LEN) && !is_reserved_segment(seg))
    {
        Some(trimmed.to_owned())
    } else {
        None
    }
}

fn extract_slug_from_remote_or_plain(raw: &str, remote_dir: &str) -> Option<String> {
    let trimmed = raw.trim().trim_end_matches('/');
    if trimmed.starts_with('/') {
        strip_remote_dir_slug(trimmed, remote_dir)
    } else {
        is_valid_slug(trimmed).then(|| trimmed.to_owned())
    }
}

fn strip_remote_dir_slug(path: &str, remote_dir: &str) -> Option<String> {
    let trimmed_remote = remote_dir.trim_end_matches('/');
    let candidates = if trimmed_remote == DEFAULT_REMOTE_DIR {
        vec![DEFAULT_REMOTE_DIR]
    } else {
        vec![trimmed_remote, DEFAULT_REMOTE_DIR]
    };
    for prefix in candidates {
        let with_slash = format!("{prefix}/");
        if let Some(rest) = path.strip_prefix(&with_slash) {
            let slug = rest.trim_end_matches('/');
            if is_valid_slug(slug) {
                return Some(slug.to_owned());
            }
        }
    }
    None
}

/// Auto-detect a mockup reference mentioned inside question `--body` prose.
///
/// Recognizes:
/// - `on <host> in /home/pat/mockups/<slug>/` (and `at`)
/// - `<host>:/home/pat/mockups/<slug>`
/// - `/home/pat/mockups/<slug>`
/// - `reports/<folder-with-mockup>/`
pub fn detect_mockup_reference_in_body(body: &str, remote_dir: &str) -> Option<MockupReference> {
    let trimmed_remote = remote_dir.trim_end_matches('/');
    let prefixes = if trimmed_remote == DEFAULT_REMOTE_DIR {
        vec![format!("{DEFAULT_REMOTE_DIR}/")]
    } else {
        vec![
            format!("{trimmed_remote}/"),
            format!("{DEFAULT_REMOTE_DIR}/"),
        ]
    };
    for prefix in &prefixes {
        if let Some(found) = find_remote_dir_reference(body, prefix) {
            return Some(found);
        }
    }
    find_local_reports_reference(body)
}

fn find_remote_dir_reference(body: &str, prefix: &str) -> Option<MockupReference> {
    let mut cursor = 0_usize;
    while let Some(rel_idx) = body[cursor..].find(prefix) {
        let start = cursor + rel_idx;
        let after_prefix = &body[start + prefix.len()..];
        let slug_len = after_prefix
            .bytes()
            .take_while(|b| is_token_char(*b))
            .count();
        let raw_slug = after_prefix[..slug_len].trim_end_matches('.');
        if is_valid_slug(raw_slug) {
            let before = &body[..start];
            if let Some(host) = extract_preceding_host(before) {
                return Some(MockupReference::HostSlug {
                    host,
                    slug: raw_slug.to_owned(),
                });
            }
            return Some(MockupReference::Slug(raw_slug.to_owned()));
        }
        cursor = start + prefix.len();
    }
    None
}

fn extract_preceding_host(before: &str) -> Option<String> {
    // Pattern 1: `<host>:/home/pat/mockups/<slug>`
    if let Some(head) = before.strip_suffix(':') {
        let host_rev_len = head.bytes().rev().take_while(|b| is_token_char(*b)).count();
        let host = &head[head.len() - host_rev_len..];
        if is_valid_host(host) {
            return Some(host.to_owned());
        }
    }
    // Pattern 2: `on <host> in /home/pat/mockups/<slug>` (or `at`, allowing backticks/quotes)
    let stripped = before.trim_end_matches(['`', '\'', '"', '(', ' ', '\t']);
    let words: Vec<&str> = stripped
        .split_whitespace()
        .map(|w| w.trim_matches(['`', '\'', '"', ',', '(', ')']))
        .filter(|w| !w.is_empty())
        .collect();
    if words.len() >= 3 {
        let prep = words[words.len() - 1];
        let host = words[words.len() - 2];
        let on_kw = words[words.len() - 3];
        if on_kw.eq_ignore_ascii_case("on")
            && (prep.eq_ignore_ascii_case("in") || prep.eq_ignore_ascii_case("at"))
            && is_valid_host(host)
        {
            return Some(host.to_owned());
        }
    }
    None
}

fn find_local_reports_reference(body: &str) -> Option<MockupReference> {
    let mut cursor = 0_usize;
    while let Some(rel_idx) = body[cursor..].find("reports/") {
        let start = cursor + rel_idx;
        let left_ok = start == 0
            || !body.as_bytes()[start - 1].is_ascii_alphanumeric()
                && body.as_bytes()[start - 1] != b'_';
        if left_ok {
            let after = &body[start + "reports/".len()..];
            let len = after
                .bytes()
                .take_while(|b| is_token_char(*b) || *b == b'/')
                .count();
            let raw = after[..len].trim_end_matches(['.', '/']);
            let dir_candidate = strip_known_file_leaf(raw);
            let lower = dir_candidate.to_ascii_lowercase();
            if (lower.contains("mock") || lower.contains("preview"))
                && let Some(valid) = validate_reports_rel_dir(dir_candidate)
            {
                return Some(MockupReference::ReportsRelDir(valid));
            }
        }
        cursor = start + "reports/".len();
    }
    None
}

fn strip_known_file_leaf(rel: &str) -> &str {
    if let Some((parent, leaf)) = rel.rsplit_once('/')
        && upload_extension(&leaf.to_ascii_lowercase()).is_some()
    {
        return parent;
    }
    rel
}

/// Resolve a [`MockupReference`] under `config.reports_root` (triggering bounded on-demand
/// `rsync` only when `COORD_MOCKUP_SYNC_HOSTS` includes the host and local images are missing)
/// and build paired `ScreenshotCompare` / `FileRef` blocks.
pub async fn resolve_and_build_mockup_blocks(
    config: &MockupSyncConfig,
    reference: &MockupReference,
) -> Vec<Value> {
    let Some(reports_root) = config.reports_root.as_deref() else {
        return Vec::new();
    };
    let images = resolve_images_for_reference(config, reports_root, reference).await;
    if images.is_empty() {
        return Vec::new();
    }
    build_mockup_blocks(&images)
}

async fn resolve_images_for_reference(
    config: &MockupSyncConfig,
    reports_root: &Path,
    reference: &MockupReference,
) -> Vec<ScannedImage> {
    match reference {
        MockupReference::ReportsRelDir(rel_dir) => scan_mockup_images(reports_root, rel_dir),
        MockupReference::HostSlug { host, slug } => {
            let rel_dir = format!("mockups/{host}/{slug}");
            let local = scan_mockup_images(reports_root, &rel_dir);
            if !local.is_empty() {
                return local;
            }
            if config.hosts.iter().any(|h| h == host) {
                let _ = sync_host_mockups(host, &config.remote_dir, reports_root, Some(slug)).await;
                return scan_mockup_images(reports_root, &rel_dir);
            }
            Vec::new()
        }
        MockupReference::Slug(slug) => {
            let local = find_local_slug_images(reports_root, slug);
            if !local.is_empty() {
                return local;
            }
            if config.hosts.is_empty() {
                return Vec::new();
            }
            for host in &config.hosts {
                let outcome =
                    sync_host_mockups(host, &config.remote_dir, reports_root, Some(slug)).await;
                if outcome.ok {
                    let rel_dir = format!("mockups/{host}/{slug}");
                    let synced = scan_mockup_images(reports_root, &rel_dir);
                    if !synced.is_empty() {
                        return synced;
                    }
                }
            }
            find_local_slug_images(reports_root, slug)
        }
    }
}

fn find_local_slug_images(reports_root: &Path, slug: &str) -> Vec<ScannedImage> {
    // Check portable HTTP uploads first so uploaded mockups resolve with zero SSH latency.
    let uploads_rel = format!("mockups/{UPLOADS_HOST_DIR}/{slug}");
    let uploaded = scan_mockup_images(reports_root, &uploads_rel);
    if !uploaded.is_empty() {
        return uploaded;
    }
    let mockups_dir = reports_root.join("mockups");
    let Ok(read) = fs::read_dir(&mockups_dir) else {
        return Vec::new();
    };
    let mut host_dirs: Vec<String> = read
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|ft| ft.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| name != UPLOADS_HOST_DIR && is_valid_host(name))
        .collect();
    host_dirs.sort();
    for host in host_dirs {
        let rel_dir = format!("mockups/{host}/{slug}");
        let found = scan_mockup_images(reports_root, &rel_dir);
        if !found.is_empty() {
            return found;
        }
    }
    Vec::new()
}

/// Scan top-level `.png`/`.jpg`/`.jpeg`/`.webp` images inside `<reports_root>/<rel_dir>`
/// (falling back to immediate child subdirectories only when top-level has no images).
pub fn scan_mockup_images(reports_root: &Path, rel_dir: &str) -> Vec<ScannedImage> {
    if !reports_root.is_absolute() || !is_allowed_report_rel_path(rel_dir) {
        return Vec::new();
    }
    let Ok(canonical_root) = fs::canonicalize(reports_root) else {
        return Vec::new();
    };
    let folder = canonical_root.join(rel_dir);
    if fs::canonicalize(&folder).ok().as_deref() != Some(folder.as_path()) {
        return Vec::new();
    }
    let top_level = scan_dir_level_images(&canonical_root, rel_dir, &folder);
    if !top_level.is_empty() {
        return top_level;
    }
    let Ok(read) = fs::read_dir(&folder) else {
        return Vec::new();
    };
    let mut subdirs: Vec<String> = read
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|ft| ft.is_dir()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.') && !is_skipped_scan_dir(name))
        .collect();
    subdirs.sort();
    let mut out = Vec::new();
    for sub in subdirs {
        let child_rel = format!("{rel_dir}/{sub}");
        let child_path = folder.join(&sub);
        if fs::canonicalize(&child_path).ok().as_deref() == Some(child_path.as_path()) {
            out.extend(scan_dir_level_images(
                &canonical_root,
                &child_rel,
                &child_path,
            ));
        }
    }
    out
}

fn scan_dir_level_images(canonical_root: &Path, rel_dir: &str, folder: &Path) -> Vec<ScannedImage> {
    let Ok(read) = fs::read_dir(folder) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|ft| ft.is_file()))
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| !name.starts_with('.') && is_image_filename(name))
        .collect();
    names.sort();
    let mut images = Vec::with_capacity(names.len());
    for filename in names {
        let rel_path = format!("{rel_dir}/{filename}");
        if let Some(file_id) = compute_report_file_id(canonical_root, &rel_path) {
            images.push(ScannedImage {
                filename,
                rel_path,
                file_id,
            });
        }
    }
    images
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PairRole {
    Today,
    New,
    Before,
    After,
}

fn classify_pair_stem(filename: &str) -> Option<(String, PairRole)> {
    let stem = filename
        .rsplit_once('.')
        .map_or(filename, |(s, _)| s)
        .to_ascii_lowercase();
    for (suffix, role) in [
        ("-today", PairRole::Today),
        ("-new", PairRole::New),
        ("-before", PairRole::Before),
        ("-after", PairRole::After),
    ] {
        if let Some(base) = stem.strip_suffix(suffix)
            && !base.is_empty()
        {
            return Some((base.to_owned(), role));
        }
    }
    None
}

/// Pair scanned images into `ScreenshotCompare` and `FileRef` blocks for `coord.question_explainer.v1`.
///
/// Pairing priority:
/// 1. `<stem>-today.<ext>` ↔ `<stem>-new.<ext>` and `<stem>-before.<ext>` ↔ `<stem>-after.<ext>`
/// 2. Remaining unpaired `dark-*` images paired into a `"Dark Mode"` `ScreenshotCompare`
/// 3. Remaining unpaired images emitted as `FileRef` blocks
pub fn build_mockup_blocks(images: &[ScannedImage]) -> Vec<Value> {
    let mut used = vec![false; images.len()];
    let mut groups: BTreeMap<String, Vec<(usize, PairRole)>> = BTreeMap::new();
    for (idx, img) in images.iter().enumerate() {
        if let Some((base, role)) = classify_pair_stem(&img.filename) {
            groups.entry(base).or_default().push((idx, role));
        }
    }

    let mut blocks = Vec::new();
    for (base, entries) in &groups {
        let today = entries
            .iter()
            .find(|(_, r)| *r == PairRole::Today)
            .map(|(i, _)| *i);
        let new_img = entries
            .iter()
            .find(|(_, r)| *r == PairRole::New)
            .map(|(i, _)| *i);
        let before = entries
            .iter()
            .find(|(_, r)| *r == PairRole::Before)
            .map(|(i, _)| *i);
        let after = entries
            .iter()
            .find(|(_, r)| *r == PairRole::After)
            .map(|(i, _)| *i);

        if let (Some(b_idx), Some(a_idx)) = (today, new_img) {
            used[b_idx] = true;
            used[a_idx] = true;
            blocks.push(make_compare_block(
                &friendly_compare_title(base),
                &images[b_idx],
                &format!("Today ({})", images[b_idx].filename),
                &images[a_idx],
                &format!("Proposed ({})", images[a_idx].filename),
            ));
        } else if let (Some(b_idx), Some(a_idx)) = (before, after) {
            used[b_idx] = true;
            used[a_idx] = true;
            blocks.push(make_compare_block(
                &friendly_compare_title(base),
                &images[b_idx],
                &format!("Before ({})", images[b_idx].filename),
                &images[a_idx],
                &format!("After ({})", images[a_idx].filename),
            ));
        }
    }

    // Pair remaining unpaired `dark-*` images into a Dark Mode ScreenshotCompare.
    let dark_unpaired: Vec<usize> = images
        .iter()
        .enumerate()
        .filter(|(idx, img)| !used[*idx] && img.filename.to_ascii_lowercase().starts_with("dark-"))
        .map(|(idx, _)| idx)
        .collect();
    if dark_unpaired.len() >= 2 {
        for &[left, right] in dark_unpaired.as_chunks::<2>().0 {
            used[left] = true;
            used[right] = true;
            let title = if dark_unpaired.len() <= 3 {
                "Dark Mode".to_owned()
            } else {
                format!(
                    "Dark Mode · {} vs {}",
                    friendly_stem_words(&images[left].filename),
                    friendly_stem_words(&images[right].filename)
                )
            };
            blocks.push(make_compare_block(
                &title,
                &images[left],
                &friendly_stem_words(&images[left].filename),
                &images[right],
                &friendly_stem_words(&images[right].filename),
            ));
        }
    }

    // Emit clean FileRef blocks for every remaining unpaired image.
    for (idx, img) in images.iter().enumerate() {
        if !used[idx] {
            blocks.push(json!({
                "type": "FileRef",
                "fileId": img.file_id,
                "label": clamp_text(&friendly_stem_words(&img.filename), MAX_FILE_REF_LABEL_CHARS),
                "caption": clamp_text(&img.filename, MAX_FILE_REF_CAPTION_CHARS),
                "kind": "image"
            }));
        }
    }

    blocks
}

fn make_compare_block(
    title: &str,
    before: &ScannedImage,
    before_label: &str,
    after: &ScannedImage,
    after_label: &str,
) -> Value {
    json!({
        "type": "ScreenshotCompare",
        "title": clamp_text(title, MAX_TITLE_CHARS),
        "before": {
            "fileId": before.file_id,
            "label": clamp_text(before_label, MAX_COMPARE_SIDE_LABEL_CHARS)
        },
        "after": {
            "fileId": after.file_id,
            "label": clamp_text(after_label, MAX_COMPARE_SIDE_LABEL_CHARS)
        }
    })
}

fn friendly_compare_title(base: &str) -> String {
    if base.len() == 1 && base.as_bytes()[0].is_ascii_alphabetic() {
        format!("Case {} · Before vs New", base.to_ascii_uppercase())
    } else {
        format!("{} · Before vs New", title_case_tokens(base))
    }
}

fn friendly_stem_words(filename: &str) -> String {
    let stem = filename.rsplit_once('.').map_or(filename, |(s, _)| s);
    let titled = title_case_tokens(stem);
    if titled.is_empty() {
        filename.to_owned()
    } else {
        titled
    }
}

fn title_case_tokens(raw: &str) -> String {
    raw.split(['-', '_'])
        .filter(|part| !part.is_empty())
        .map(|part| {
            let mut chars = part.chars();
            match chars.next() {
                Some(first) => {
                    let mut word = first.to_uppercase().to_string();
                    word.push_str(&chars.as_str().to_ascii_lowercase());
                    word
                }
                None => String::new(),
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn clamp_text(raw: &str, max_chars: usize) -> String {
    let trimmed = raw.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_owned();
    }
    if max_chars <= 1 {
        return trimmed.chars().take(max_chars).collect();
    }
    let mut out: String = trimmed.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

/// Build a fresh `coord.question_explainer.v1` JSON string or append mockup blocks onto an
/// existing explainer that does not already contain a `ScreenshotCompare` or `FileRef` block.
///
/// Enforces all hard schema bounds (`<= 8` blocks, `<= 40` logical nodes, `<= 24 KiB`).
/// Returns `None` when no modification is needed (empty blocks, existing visual blocks, or
/// unparseable existing explainer that should be reported by `validate_explainer`).
pub fn build_explainer_with_mockups(
    existing_explainer_json: &str,
    title: &str,
    body: &str,
    mockup_blocks: &[Value],
) -> Option<String> {
    if mockup_blocks.is_empty() {
        return None;
    }
    if existing_explainer_json.trim().is_empty() {
        let mut envelope = Map::new();
        envelope.insert(
            "schema".to_owned(),
            Value::String(EXPLAINER_SCHEMA_VERSION.to_owned()),
        );
        if let Some(summary) = derive_summary(title, body) {
            envelope.insert("summary".to_owned(), Value::String(summary));
        }
        let bounded = fit_blocks_within_bounds(&envelope, Vec::new(), mockup_blocks);
        if bounded.is_empty() {
            return None;
        }
        envelope.insert("blocks".to_owned(), Value::Array(bounded));
        return serde_json::to_string(&Value::Object(envelope)).ok();
    }

    let mut parsed: Value = serde_json::from_str(existing_explainer_json).ok()?;
    let obj = parsed.as_object_mut()?;
    if obj.get("schema").and_then(Value::as_str) != Some(EXPLAINER_SCHEMA_VERSION) {
        return None;
    }
    let existing_blocks = obj.get("blocks").and_then(Value::as_array)?.clone();
    let already_has_visual = existing_blocks.iter().any(|block| {
        matches!(
            block.get("type").and_then(Value::as_str),
            Some("ScreenshotCompare" | "FileRef")
        )
    });
    if already_has_visual {
        return None;
    }

    let mut base_without_blocks = obj.clone();
    base_without_blocks.remove("blocks");
    let merged = fit_blocks_within_bounds(&base_without_blocks, existing_blocks, mockup_blocks);
    obj.insert("blocks".to_owned(), Value::Array(merged));
    serde_json::to_string(&parsed).ok()
}

fn fit_blocks_within_bounds(
    base_envelope: &Map<String, Value>,
    mut current: Vec<Value>,
    additions: &[Value],
) -> Vec<Value> {
    let mut node_count = count_explainer_nodes(&current);
    for block in additions {
        if current.len() >= EXPLAINER_MAX_BLOCKS {
            break;
        }
        let added_nodes = block_logical_nodes(block);
        if node_count.saturating_add(added_nodes) > EXPLAINER_MAX_NODES {
            continue;
        }
        current.push(block.clone());
        let mut probe = base_envelope.clone();
        probe.insert("blocks".to_owned(), Value::Array(current.clone()));
        let fits_bytes = serde_json::to_string(&Value::Object(probe))
            .is_ok_and(|raw| raw.len() <= EXPLAINER_MAX_BYTES);
        if fits_bytes {
            node_count = node_count.saturating_add(added_nodes);
        } else {
            current.pop();
        }
    }
    current
}

fn count_explainer_nodes(blocks: &[Value]) -> usize {
    blocks.iter().map(block_logical_nodes).sum()
}

fn block_logical_nodes(block: &Value) -> usize {
    let nested: usize = ["items", "nodes", "options", "steps"]
        .iter()
        .filter_map(|key| block.get(*key).and_then(Value::as_array))
        .map(Vec::len)
        .sum();
    let visual_sides = match block.get("type").and_then(Value::as_str) {
        Some("ScreenshotCompare" | "BeforeAfter") => 2,
        _ => 0,
    };
    1 + nested.max(visual_sides)
}

fn derive_summary(title: &str, body: &str) -> Option<String> {
    let candidate = if title.trim().is_empty() {
        body.lines()
            .map(str::trim)
            .find(|line| !line.is_empty())
            .unwrap_or_default()
    } else {
        title.trim()
    };
    if candidate.is_empty() {
        return None;
    }
    Some(clamp_text(candidate, MAX_SUMMARY_CHARS))
}

/// Strictly decode standard RFC 4648 base64 (ignoring `\r`/`\n` line wraps, rejecting invalid
/// characters, unpadded/misaligned input, or non-zero trailing padding bits).
///
/// # Errors
///
/// Returns [`MockupUploadError::InvalidInput`] when the input contains invalid characters,
/// bad padding, or exceeds [`MAX_UPLOAD_BYTES`] when decoded.
pub fn decode_base64_strict(input: &str) -> Result<Vec<u8>, MockupUploadError> {
    let mut clean: Vec<u8> = Vec::with_capacity(input.len());
    for b in input.bytes() {
        if matches!(b, b'\r' | b'\n') {
            continue;
        }
        clean.push(b);
    }
    if clean.is_empty() {
        return Err(MockupUploadError::InvalidInput(
            "content_base64 must not be empty".to_owned(),
        ));
    }
    if !clean.len().is_multiple_of(4) {
        return Err(MockupUploadError::InvalidInput(
            "content_base64 length must be a multiple of 4".to_owned(),
        ));
    }
    let estimated_max = (clean.len() / 4) * 3;
    if estimated_max > MAX_UPLOAD_BYTES + 2 {
        return Err(MockupUploadError::InvalidInput(format!(
            "decoded artifact exceeds maximum size of {MAX_UPLOAD_BYTES} bytes"
        )));
    }

    let mut out = Vec::with_capacity(estimated_max);
    let (chunks, _) = clean.as_chunks::<4>();
    for (chunk_idx, chunk) in chunks.iter().enumerate() {
        let pos = if chunk_idx + 1 == chunks.len() {
            QuadPosition::Final
        } else {
            QuadPosition::Middle
        };
        decode_base64_quad(chunk, pos, &mut out)?;
        if out.len() > MAX_UPLOAD_BYTES {
            return Err(MockupUploadError::InvalidInput(format!(
                "decoded artifact exceeds maximum size of {MAX_UPLOAD_BYTES} bytes"
            )));
        }
    }
    if out.is_empty() {
        return Err(MockupUploadError::InvalidInput(
            "decoded artifact must not be empty".to_owned(),
        ));
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum QuadPosition {
    Middle,
    Final,
}

fn decode_base64_quad(
    chunk: &[u8],
    pos: QuadPosition,
    out: &mut Vec<u8>,
) -> Result<(), MockupUploadError> {
    let invalid = |msg: &str| MockupUploadError::InvalidInput(msg.to_owned());
    let a = b64_val(chunk[0]).ok_or_else(|| invalid("invalid base64 character"))?;
    let b = b64_val(chunk[1]).ok_or_else(|| invalid("invalid base64 character"))?;
    match (chunk[2], chunk[3]) {
        (b'=', b'=') => {
            if pos != QuadPosition::Final {
                return Err(invalid("unexpected base64 padding before end of input"));
            }
            if (b & 0x0f) != 0 {
                return Err(invalid("non-canonical trailing base64 bits"));
            }
            out.push((a << 2) | (b >> 4));
        }
        (c_byte, b'=') => {
            if pos != QuadPosition::Final {
                return Err(invalid("unexpected base64 padding before end of input"));
            }
            let c = b64_val(c_byte).ok_or_else(|| invalid("invalid base64 character"))?;
            if (c & 0x03) != 0 {
                return Err(invalid("non-canonical trailing base64 bits"));
            }
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
        }
        (b'=', _) => return Err(invalid("malformed base64 padding")),
        (c_byte, d_byte) => {
            let c = b64_val(c_byte).ok_or_else(|| invalid("invalid base64 character"))?;
            let d = b64_val(d_byte).ok_or_else(|| invalid("invalid base64 character"))?;
            out.push((a << 2) | (b >> 4));
            out.push((b << 4) | (c >> 2));
            out.push((c << 6) | d);
        }
    }
    Ok(())
}

const fn b64_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn validate_magic_bytes(kind: UploadKind, data: &[u8]) -> Result<(), MockupUploadError> {
    let bad = |msg: &str| MockupUploadError::InvalidInput(msg.to_owned());
    match kind {
        UploadKind::Png => {
            if !data.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Err(bad("file content does not match PNG magic header"));
            }
        }
        UploadKind::Jpeg => {
            if !data.starts_with(&[0xFF, 0xD8, 0xFF]) {
                return Err(bad("file content does not match JPEG magic header"));
            }
        }
        UploadKind::Webp => {
            if data.len() < 12 || &data[0..4] != b"RIFF" || &data[8..12] != b"WEBP" {
                return Err(bad("file content does not match WebP RIFF/WEBP header"));
            }
        }
        UploadKind::TextDoc => {
            if std::str::from_utf8(data).is_err() {
                return Err(bad("HTML/Markdown upload must be valid UTF-8"));
            }
        }
    }
    Ok(())
}

/// Validate and atomically write an uploaded artifact into
/// `<reports_root>/mockups/uploads/<slug>/<filename>`, returning its exact `ArtifactStore` `fileId`.
///
/// # Errors
///
/// Returns [`MockupUploadError::InvalidInput`] when `slug`, `filename`, base64 encoding, or
/// magic bytes are invalid, or [`MockupUploadError::Storage`] when `reports_root` is invalid
/// or filesystem writes fail.
pub fn store_uploaded_artifact(
    reports_root: &Path,
    slug: &str,
    filename: &str,
    content_base64: &str,
) -> Result<UploadedArtifact, MockupUploadError> {
    if !reports_root.is_absolute()
        || !fs::symlink_metadata(reports_root).is_ok_and(|m| m.file_type().is_dir())
    {
        return Err(MockupUploadError::Storage(
            "COORD_REPORTS must point to an existing absolute directory".to_owned(),
        ));
    }
    if !is_valid_slug(slug) {
        return Err(MockupUploadError::InvalidInput(
            "invalid slug: use 1-64 ASCII letters, digits, '.', '_' or '-', starting with alphanumeric"
                .to_owned(),
        ));
    }
    if !is_valid_upload_filename(filename) {
        return Err(MockupUploadError::InvalidInput(
            "invalid filename: use 1-96 safe characters ending in .png, .jpg, .jpeg, .webp, .html, or .md"
                .to_owned(),
        ));
    }
    let kind = upload_extension(&filename.to_ascii_lowercase()).ok_or_else(|| {
        MockupUploadError::InvalidInput("unsupported artifact extension".to_owned())
    })?;
    let bytes = decode_base64_strict(content_base64)?;
    validate_magic_bytes(kind, &bytes)?;

    let canonical_root = fs::canonicalize(reports_root).map_err(|err| {
        MockupUploadError::Storage(format!("failed to canonicalize reports root: {err}"))
    })?;
    let target_dir = canonical_root
        .join("mockups")
        .join(UPLOADS_HOST_DIR)
        .join(slug);
    fs::create_dir_all(&target_dir).map_err(|err| {
        MockupUploadError::Storage(format!("failed to create upload directory: {err}"))
    })?;
    let canonical_dir = fs::canonicalize(&target_dir).map_err(|err| {
        MockupUploadError::Storage(format!("failed to canonicalize upload directory: {err}"))
    })?;
    if !canonical_dir.starts_with(&canonical_root) {
        return Err(MockupUploadError::Storage(
            "upload directory escapes COORD_REPORTS".to_owned(),
        ));
    }

    let target_file = canonical_dir.join(filename);
    write_atomic_artifact_file(&target_file, &bytes).map_err(|err| {
        MockupUploadError::Storage(format!("failed to write artifact atomically: {err}"))
    })?;

    let rel_path = format!("mockups/{UPLOADS_HOST_DIR}/{slug}/{filename}");
    let file_id = compute_report_file_id(&canonical_root, &rel_path).ok_or_else(|| {
        MockupUploadError::Storage(
            "failed to compute ArtifactStore fileId for stored file".to_owned(),
        )
    })?;

    Ok(UploadedArtifact {
        path: format!("reports/{rel_path}"),
        file_id,
        bytes: bytes.len(),
    })
}

fn write_atomic_artifact_file(target: &Path, content: &[u8]) -> std::io::Result<()> {
    let file_name = target
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid artifact target")
        })?;
    let seq = UPLOAD_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0_u128, |d| d.as_nanos());
    let temp_name = format!(".{file_name}.{pid}.{nanos}.{seq}.tmp");
    let temp_path = match target.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir.join(temp_name),
        _ => PathBuf::from(temp_name),
    };

    let write_res = (|| -> std::io::Result<()> {
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        opts.mode(0o644);
        let mut file = opts.open(&temp_path)?;
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        #[cfg(unix)]
        fs::set_permissions(&temp_path, fs::Permissions::from_mode(0o644))?;
        fs::rename(&temp_path, target)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    write_res
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn detects_mockup_references_from_prose_and_explicit_specs() {
        assert_eq!(
            detect_mockup_reference_in_body(
                "Compare screenshots on pat-dev in /home/pat/mockups/field-messages/ before approval.",
                DEFAULT_REMOTE_DIR,
            ),
            Some(MockupReference::HostSlug {
                host: "pat-dev".into(),
                slug: "field-messages".into(),
            })
        );
        assert_eq!(
            detect_mockup_reference_in_body(
                "Mockups saved at pat-dev2:/home/pat/mockups/w1582-sidebar.",
                DEFAULT_REMOTE_DIR,
            ),
            Some(MockupReference::HostSlug {
                host: "pat-dev2".into(),
                slug: "w1582-sidebar".into(),
            })
        );
        assert_eq!(
            detect_mockup_reference_in_body(
                "See `/home/pat/mockups/field-messages/` for light + dark captures.",
                DEFAULT_REMOTE_DIR,
            ),
            Some(MockupReference::Slug("field-messages".into()))
        );
        assert_eq!(
            detect_mockup_reference_in_body(
                "Local preview lives in reports/w1582-mockup/a-new.png.",
                DEFAULT_REMOTE_DIR,
            ),
            Some(MockupReference::ReportsRelDir("w1582-mockup".into()))
        );
        assert_eq!(
            detect_mockup_reference_in_body(
                "No traversal allowed: /home/pat/mockups/../etc/passwd",
                DEFAULT_REMOTE_DIR,
            ),
            None
        );

        assert_eq!(
            parse_mockup_spec("field-messages", DEFAULT_REMOTE_DIR),
            Some(MockupReference::Slug("field-messages".into()))
        );
        assert_eq!(
            parse_mockup_spec("uploads/w1582-field-messages", DEFAULT_REMOTE_DIR),
            Some(MockupReference::ReportsRelDir(
                "mockups/uploads/w1582-field-messages".into()
            ))
        );
        assert_eq!(
            parse_mockup_spec(
                "pat-dev:/home/pat/mockups/field-messages/",
                DEFAULT_REMOTE_DIR
            ),
            Some(MockupReference::HostSlug {
                host: "pat-dev".into(),
                slug: "field-messages".into(),
            })
        );
        assert_eq!(
            parse_mockup_spec("pat-dev/field-messages", DEFAULT_REMOTE_DIR),
            Some(MockupReference::HostSlug {
                host: "pat-dev".into(),
                slug: "field-messages".into(),
            })
        );
        assert_eq!(parse_mockup_spec("../escape", DEFAULT_REMOTE_DIR), None);
        assert_eq!(
            parse_mockup_spec("pat-dev;rm -rf /", DEFAULT_REMOTE_DIR),
            None
        );
        assert_eq!(
            parse_mockup_spec("-oProxyCommand=x", DEFAULT_REMOTE_DIR),
            None
        );
    }

    #[test]
    fn pairs_today_new_before_after_dark_mode_and_unpaired_singles() {
        let images = vec![
            ScannedImage {
                filename: "a-new.png".into(),
                rel_path: "mockups/pat-dev/demo/a-new.png".into(),
                file_id: "1".repeat(64),
            },
            ScannedImage {
                filename: "a-today.png".into(),
                rel_path: "mockups/pat-dev/demo/a-today.png".into(),
                file_id: "2".repeat(64),
            },
            ScannedImage {
                filename: "b-after.png".into(),
                rel_path: "mockups/pat-dev/demo/b-after.png".into(),
                file_id: "3".repeat(64),
            },
            ScannedImage {
                filename: "b-before.png".into(),
                rel_path: "mockups/pat-dev/demo/b-before.png".into(),
                file_id: "4".repeat(64),
            },
            ScannedImage {
                filename: "c-section.png".into(),
                rel_path: "mockups/pat-dev/demo/c-section.png".into(),
                file_id: "5".repeat(64),
            },
            ScannedImage {
                filename: "dark-a-new.png".into(),
                rel_path: "mockups/pat-dev/demo/dark-a-new.png".into(),
                file_id: "6".repeat(64),
            },
            ScannedImage {
                filename: "dark-b-new.png".into(),
                rel_path: "mockups/pat-dev/demo/dark-b-new.png".into(),
                file_id: "7".repeat(64),
            },
        ];

        let blocks = build_mockup_blocks(&images);
        assert_eq!(blocks.len(), 4, "blocks: {blocks:?}");

        assert_eq!(blocks[0]["type"], "ScreenshotCompare");
        assert_eq!(blocks[0]["title"], "Case A · Before vs New");
        assert_eq!(blocks[0]["before"]["fileId"], "2".repeat(64));
        assert_eq!(blocks[0]["before"]["label"], "Today (a-today.png)");
        assert_eq!(blocks[0]["after"]["fileId"], "1".repeat(64));
        assert_eq!(blocks[0]["after"]["label"], "Proposed (a-new.png)");

        assert_eq!(blocks[1]["type"], "ScreenshotCompare");
        assert_eq!(blocks[1]["title"], "Case B · Before vs New");
        assert_eq!(blocks[1]["before"]["fileId"], "4".repeat(64));
        assert_eq!(blocks[1]["after"]["fileId"], "3".repeat(64));

        assert_eq!(blocks[2]["type"], "ScreenshotCompare");
        assert_eq!(blocks[2]["title"], "Dark Mode");
        assert_eq!(blocks[2]["before"]["fileId"], "6".repeat(64));
        assert_eq!(blocks[2]["after"]["fileId"], "7".repeat(64));

        assert_eq!(blocks[3]["type"], "FileRef");
        assert_eq!(blocks[3]["fileId"], "5".repeat(64));
        assert_eq!(blocks[3]["label"], "C Section");
        assert_eq!(blocks[3]["kind"], "image");
    }

    #[test]
    fn enforces_explainer_block_cap_and_merges_without_duplicating_visuals() {
        let many_images: Vec<ScannedImage> = (0..12)
            .map(|i| ScannedImage {
                filename: format!("shot-{i:02}.png"),
                rel_path: format!("mockups/pat-dev/many/shot-{i:02}.png"),
                file_id: format!("{i:064x}"),
            })
            .collect();
        let blocks = build_mockup_blocks(&many_images);
        assert_eq!(blocks.len(), 12);

        let built = build_explainer_with_mockups("", "Check mockups", "Body", &blocks).unwrap();
        let parsed: Value = serde_json::from_str(&built).unwrap();
        assert_eq!(parsed["schema"], EXPLAINER_SCHEMA_VERSION);
        assert_eq!(
            parsed["blocks"].as_array().unwrap().len(),
            EXPLAINER_MAX_BLOCKS
        );

        let existing = json!({
            "schema": EXPLAINER_SCHEMA_VERSION,
            "blocks": [
                { "type": "SummaryCallout", "tone": "info", "title": "T", "text": "X" }
            ]
        })
        .to_string();
        let merged = build_explainer_with_mockups(&existing, "Check", "", &blocks).unwrap();
        let merged_val: Value = serde_json::from_str(&merged).unwrap();
        assert_eq!(
            merged_val["blocks"].as_array().unwrap().len(),
            EXPLAINER_MAX_BLOCKS
        );
        assert_eq!(merged_val["blocks"][0]["type"], "SummaryCallout");
        assert_eq!(merged_val["blocks"][1]["type"], "FileRef");

        let already_visual = json!({
            "schema": EXPLAINER_SCHEMA_VERSION,
            "blocks": [{ "type": "FileRef", "fileId": "a".repeat(64), "label": "Existing" }]
        })
        .to_string();
        assert!(build_explainer_with_mockups(&already_visual, "T", "", &blocks).is_none());
    }

    #[test]
    fn base64_decoder_and_upload_storage_validate_strictly() {
        assert_eq!(decode_base64_strict("SGVsbG8=").unwrap(), b"Hello");
        assert_eq!(decode_base64_strict("SGVs\nbG8=\r\n").unwrap(), b"Hello");
        assert!(decode_base64_strict("").is_err());
        assert!(decode_base64_strict("abc").is_err());
        assert!(decode_base64_strict("SGVs!G8=").is_err());
        assert!(decode_base64_strict("SGVsbG9=").is_err()); // non-zero trailing pad bits

        let dir = tempdir().unwrap();
        let png_b64 = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII=";
        let stored = store_uploaded_artifact(dir.path(), "w1582-field", "a-new.png", png_b64)
            .expect("valid PNG upload");
        assert_eq!(stored.path, "reports/mockups/uploads/w1582-field/a-new.png");
        assert_eq!(stored.file_id.len(), 64);
        assert!(stored.bytes > 8);

        assert!(
            store_uploaded_artifact(dir.path(), "../bad", "a-new.png", png_b64).is_err(),
            "rejects traversal slug"
        );
        assert!(
            store_uploaded_artifact(dir.path(), "ok-slug", "evil.exe", png_b64).is_err(),
            "rejects disallowed extension"
        );
        assert!(
            store_uploaded_artifact(dir.path(), "ok-slug", "fake.png", "SGVsbG8=").is_err(),
            "rejects bad PNG magic header"
        );
    }

    #[test]
    fn scans_top_level_and_falls_back_to_subdir_only_when_empty() {
        let dir = tempdir().unwrap();
        let slug_dir = dir.path().join("mockups/pat-dev/demo");
        fs::create_dir_all(slug_dir.join("extra")).unwrap();
        let png = b"\x89PNG\r\n\x1a\n1234";
        fs::write(slug_dir.join("extra/sub.png"), png).unwrap();

        let fallback = scan_mockup_images(dir.path(), "mockups/pat-dev/demo");
        assert_eq!(fallback.len(), 1);
        assert_eq!(fallback[0].filename, "sub.png");

        fs::write(slug_dir.join("a-new.png"), png).unwrap();
        let top = scan_mockup_images(dir.path(), "mockups/pat-dev/demo");
        assert_eq!(top.len(), 1);
        assert_eq!(top[0].filename, "a-new.png");
    }

    #[test]
    fn config_from_lookup_sanitizes_hosts_and_defaults_disabled() {
        let empty = MockupSyncConfig::from_lookup(|_| None);
        assert_eq!(empty.hosts.len(), 0);
        assert_eq!(empty.remote_dir, DEFAULT_REMOTE_DIR);
        assert!(empty.reports_root.is_none());

        let populated = MockupSyncConfig::from_lookup(|k| match k {
            MOCKUP_SYNC_HOSTS_ENV => Some("pat-dev, ../evil, -oBad, pat-dev2, pat-dev".to_owned()),
            MOCKUP_REMOTE_DIR_ENV => Some("/srv/mockups/".to_owned()),
            REPORTS_DIR_ENV => Some("/var/lib/coord/reports".to_owned()),
            _ => None,
        });
        assert_eq!(populated.hosts, vec!["pat-dev", "pat-dev2"]);
        assert_eq!(populated.remote_dir, "/srv/mockups");
        assert_eq!(
            populated.reports_root,
            Some(PathBuf::from("/var/lib/coord/reports"))
        );
    }

    #[test]
    fn reports_root_falls_back_to_existing_home_coord_reports() {
        let dir = tempdir().unwrap();
        let home_str = dir.path().to_str().unwrap().to_owned();
        let home_reports = dir.path().join("coord/reports");

        // When <HOME>/coord/reports does not exist, reports_root stays None.
        let missing = MockupSyncConfig::from_lookup(|k| match k {
            "HOME" => Some(home_str.clone()),
            _ => None,
        });
        assert!(
            missing.reports_root.is_none(),
            "missing <HOME>/coord/reports must not be selected"
        );

        // Create <HOME>/coord/reports: unset or empty COORD_REPORTS / COORD_REPORTS_DIR falls back to it.
        fs::create_dir_all(&home_reports).unwrap();
        let fallback_unset = MockupSyncConfig::from_lookup(|k| match k {
            "HOME" => Some(home_str.clone()),
            _ => None,
        });
        assert_eq!(fallback_unset.reports_root, Some(home_reports.clone()));

        let fallback_empty = MockupSyncConfig::from_lookup(|k| match k {
            REPORTS_DIR_ENV | REPORTS_DIR_FALLBACK_ENV => Some("   ".to_owned()),
            "HOME" => Some(home_str.clone()),
            _ => None,
        });
        assert_eq!(fallback_empty.reports_root, Some(home_reports));

        // Explicit COORD_REPORTS wins over existing <HOME>/coord/reports.
        let explicit = MockupSyncConfig::from_lookup(|k| match k {
            REPORTS_DIR_ENV => Some("/var/lib/coord/reports".to_owned()),
            "HOME" => Some(home_str.clone()),
            _ => None,
        });
        assert_eq!(
            explicit.reports_root,
            Some(PathBuf::from("/var/lib/coord/reports"))
        );

        // Explicit COORD_REPORTS_DIR wins when COORD_REPORTS is empty.
        let explicit_fallback_env = MockupSyncConfig::from_lookup(|k| match k {
            REPORTS_DIR_ENV => Some(String::new()),
            REPORTS_DIR_FALLBACK_ENV => Some("/srv/coord/reports".to_owned()),
            "HOME" => Some(home_str.clone()),
            _ => None,
        });
        assert_eq!(
            explicit_fallback_env.reports_root,
            Some(PathBuf::from("/srv/coord/reports"))
        );

        // Relative HOME is rejected even if a relative coord/reports existed.
        let relative_home = MockupSyncConfig::from_lookup(|k| match k {
            "HOME" => Some("relative/home".to_owned()),
            _ => None,
        });
        assert!(relative_home.reports_root.is_none());
    }

    #[test]
    fn studies_root_from_lookup_respects_env_and_default_dir_existence() {
        let env_set = studies_root_from_lookup_with(
            &|k| (k == STUDIES_DIR_ENV).then(|| " /srv/custom/studies ".to_owned()),
            |_| false,
        );
        assert_eq!(env_set, Some(PathBuf::from("/srv/custom/studies")));

        let env_relative = studies_root_from_lookup_with(
            &|k| (k == STUDIES_DIR_ENV).then(|| "relative/studies".to_owned()),
            |_| true,
        );
        assert_eq!(env_relative, None);

        let fallback_missing = studies_root_from_lookup_with(&|_| None, |_| false);
        assert_eq!(fallback_missing, None);

        let fallback_exists =
            studies_root_from_lookup_with(&|_| None, |p| p == Path::new(DEFAULT_STUDIES_DIR));
        assert_eq!(fallback_exists, Some(PathBuf::from(DEFAULT_STUDIES_DIR)));

        // Public wrapper honors explicit absolute COORD_STUDIES_DIR.
        let direct = studies_root_from_lookup(&|k| {
            (k == STUDIES_DIR_ENV).then(|| "/var/lib/coord/custom-studies".to_owned())
        });
        assert_eq!(direct, Some(PathBuf::from("/var/lib/coord/custom-studies")));
    }

    #[test]
    fn compute_study_file_id_is_stable_and_rejects_escapes() {
        let dir = tempdir().unwrap();
        let studies = dir.path().join("studies");
        fs::create_dir_all(studies.join("PLN-001")).unwrap();
        fs::write(studies.join("PLN-001/ARCHITECTURE.md"), b"# PLN-001\n").unwrap();

        let id1 = compute_study_file_id(&studies, "PLN-001/ARCHITECTURE.md").expect("file id");
        let id2 = compute_study_file_id(&studies, "PLN-001/ARCHITECTURE.md").expect("file id");
        assert_eq!(id1, id2);
        assert_eq!(id1.len(), 64);
        assert!(compute_study_file_id(&studies, "../escape.md").is_none());
    }
}
