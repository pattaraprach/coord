//! Native online `SQLite` backup using `VACUUM INTO` with same-directory staging,
//! `PRAGMA integrity_check` verification, private `0600` permissions, and atomic rename.

use std::ffi::OsString;
use std::fs;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde_json::json;
use sqlx::sqlite::{SqliteArguments, SqliteConnectOptions, SqliteConnection};
use sqlx::{Arguments as _, Connection as _};

use crate::{
    Reply,
    error::{AppError, CommandReply},
};

const BUSY_TIMEOUT: Duration = Duration::from_secs(15);
static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

struct StagingGuard {
    path: PathBuf,
    armed: bool,
}

impl StagingGuard {
    fn new(path: PathBuf) -> Self {
        Self { path, armed: true }
    }

    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for StagingGuard {
    fn drop(&mut self) {
        if self.armed {
            let _ = fs::remove_file(&self.path);
            remove_sidecar(&self.path, "-wal");
            remove_sidecar(&self.path, "-shm");
        }
    }
}

fn remove_sidecar(base: &Path, suffix: &str) {
    let mut os = OsString::from(base.as_os_str());
    os.push(suffix);
    let _ = fs::remove_file(PathBuf::from(os));
}

/// Create a verified standalone `SQLite` backup of `source_db` at `dest_path` via online `VACUUM INTO`.
///
/// Fails closed if `source_db` does not exist or `dest_path` already exists. Stages the backup in
/// the destination's parent directory, verifies `PRAGMA integrity_check` equals `"ok"`, enforces
/// `0600` permissions on Unix, and atomically renames the staged file into `dest_path`.
pub async fn backup_database(source_db: &str, dest_path: &str) -> Reply {
    backup_database_inner(source_db, dest_path).await.into()
}

async fn backup_database_inner(source_db: &str, dest_path: &str) -> Result<CommandReply, AppError> {
    if source_db.trim().is_empty() {
        return Err(AppError::Invalid("source database path is required".into()));
    }
    if dest_path.trim().is_empty() {
        return Err(AppError::Invalid("destination path is required".into()));
    }
    let source = Path::new(source_db);
    let dest = Path::new(dest_path);

    if !source.try_exists()? {
        return Err(AppError::NotFound(format!(
            "source database not found: {source_db}"
        )));
    }
    if !fs::metadata(source)?.is_file() {
        return Err(AppError::Invalid(format!(
            "source database is not a regular file: {source_db}"
        )));
    }
    if path_exists_or_symlink(dest)? {
        return Err(AppError::Conflict(format!(
            "destination already exists and will not be overwritten: {dest_path}"
        )));
    }
    if let Some(parent) = dest.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }

    let staging = make_staging_path(dest)?;
    let staging_str = staging.to_str().ok_or_else(|| {
        AppError::Invalid(format!(
            "staging path is not valid UTF-8: {}",
            staging.display()
        ))
    })?;
    let mut guard = StagingGuard::new(staging.clone());

    vacuum_into_staging(source, staging_str).await?;
    verify_integrity(&staging).await?;
    enforce_private_permissions(&staging)?;

    if path_exists_or_symlink(dest)? {
        return Err(AppError::Conflict(format!(
            "destination appeared before rename and will not be overwritten: {dest_path}"
        )));
    }
    fs::rename(&staging, dest)?;
    guard.disarm();

    let bytes = fs::metadata(dest)?.len();
    CommandReply::ok(&json!({
        "ok": true,
        "source": source_db,
        "destination": dest_path,
        "bytes": bytes,
        "integrity": "ok"
    }))
}

fn path_exists_or_symlink(path: &Path) -> Result<bool, AppError> {
    if path.try_exists()? {
        return Ok(true);
    }
    match fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(err) => Err(AppError::Io(err)),
    }
}

fn make_staging_path(dest: &Path) -> Result<PathBuf, AppError> {
    let file_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .filter(|n| !n.is_empty())
        .ok_or_else(|| {
            AppError::Invalid(format!(
                "destination path must end with a valid UTF-8 file name: {}",
                dest.display()
            ))
        })?;
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let staging_name = if seq == 0 {
        format!("{file_name}.tmp-{pid}-{nanos}")
    } else {
        format!("{file_name}.tmp-{pid}-{nanos}-{seq}")
    };
    let staging = match dest.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent.join(staging_name),
        _ => PathBuf::from(staging_name),
    };
    if path_exists_or_symlink(&staging)? {
        return Err(AppError::Conflict(format!(
            "staging path already exists: {}",
            staging.display()
        )));
    }
    Ok(staging)
}

async fn vacuum_into_staging(source: &Path, staging_str: &str) -> Result<(), AppError> {
    let opts = SqliteConnectOptions::new()
        .filename(source)
        .read_only(true)
        .busy_timeout(BUSY_TIMEOUT);
    let mut conn = SqliteConnection::connect_with(&opts).await?;
    let mut args = SqliteArguments::default();
    args.add(staging_str)
        .map_err(|err| AppError::Invalid(format!("failed to bind backup destination: {err}")))?;
    // `sqlparser`'s SQLite dialect does not yet parse `VACUUM INTO ?`; `query_with` binds
    // `staging_str` safely as a SQLite parameter without string interpolation.
    let exec_res = sqlx::query_with("VACUUM INTO ?", args)
        .execute(&mut conn)
        .await;
    let close_res = conn.close().await;
    exec_res?;
    close_res?;
    Ok(())
}

async fn verify_integrity(path: &Path) -> Result<(), AppError> {
    let opts = SqliteConnectOptions::new()
        .filename(path)
        .read_only(true)
        .busy_timeout(BUSY_TIMEOUT);
    let mut conn = SqliteConnection::connect_with(&opts).await?;
    let rows_res: Result<Vec<String>, sqlx::Error> = sqlx::query_scalar("PRAGMA integrity_check")
        .fetch_all(&mut conn)
        .await;
    let close_res = conn.close().await;
    let rows = rows_res?;
    close_res?;
    if rows.len() == 1 && rows[0].eq_ignore_ascii_case("ok") {
        Ok(())
    } else {
        Err(AppError::Invalid(format!(
            "backup failed integrity check: {}",
            rows.join("; ")
        )))
    }
}

#[cfg(unix)]
fn enforce_private_permissions(path: &Path) -> Result<(), AppError> {
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
    Ok(())
}

#[cfg(not(unix))]
fn enforce_private_permissions(_path: &Path) -> Result<(), AppError> {
    Ok(())
}
