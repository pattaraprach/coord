//! Native online `SQLite` backup using `VACUUM INTO` inside a private `0700` staging directory,
//! `PRAGMA integrity_check` verification, `0600` permissions + `fsync`, and atomic `hard_link`
//! publish that refuses to overwrite an existing destination.

use std::fs::{self, DirBuilder, File, OpenOptions};
#[cfg(unix)]
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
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
const STAGED_BACKUP_FILENAME: &str = "backup.sqlite";
static STAGING_SEQ: AtomicU64 = AtomicU64::new(0);

struct StagingDirGuard {
    dir: PathBuf,
}

impl StagingDirGuard {
    const fn new(dir: PathBuf) -> Self {
        Self { dir }
    }
}

impl Drop for StagingDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

/// Create a verified standalone `SQLite` backup of `source_db` at `dest_path` via online `VACUUM INTO`.
///
/// Fails closed if `source_db` does not exist or `dest_path` already exists. Creates a private
/// `0700` staging directory beside `dest_path` before running `VACUUM INTO`, verifies
/// `PRAGMA integrity_check` equals `"ok"`, enforces `0600` permissions + `fsync`, and publishes
/// atomically via `hard_link` + `remove_file` + parent-directory `fsync` so concurrent destinations
/// are never overwritten.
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

    validate_backup_paths(source, dest, source_db, dest_path)?;

    let parent = resolve_parent_dir(dest)?;
    let (stage_dir, guard) = create_private_staging_dir(&parent)?;
    let staging_file = stage_dir.join(STAGED_BACKUP_FILENAME);
    let staging_str = staging_file.to_str().ok_or_else(|| {
        AppError::Invalid(format!(
            "staging path is not valid UTF-8: {}",
            staging_file.display()
        ))
    })?;

    vacuum_into_staging(source, staging_str).await?;
    verify_integrity(&staging_file).await?;
    enforce_private_permissions(&staging_file)?;
    sync_backup_file(&staging_file)?;
    publish_staged_file(&staging_file, dest, &parent, dest_path)?;
    drop(guard);

    let bytes = fs::metadata(dest)?.len();
    CommandReply::ok(&json!({
        "ok": true,
        "source": source_db,
        "destination": dest_path,
        "bytes": bytes,
        "integrity": "ok"
    }))
}

fn validate_backup_paths(
    source: &Path,
    dest: &Path,
    source_db: &str,
    dest_path: &str,
) -> Result<(), AppError> {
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
    let valid_name = dest
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| !n.is_empty());
    if !valid_name {
        return Err(AppError::Invalid(format!(
            "destination path must end with a valid UTF-8 file name: {}",
            dest.display()
        )));
    }
    if path_exists_or_symlink(dest)? {
        return Err(AppError::Conflict(format!(
            "destination already exists and will not be overwritten: {dest_path}"
        )));
    }
    Ok(())
}

fn resolve_parent_dir(dest: &Path) -> Result<PathBuf, AppError> {
    match dest.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            fs::create_dir_all(parent)?;
            Ok(parent.to_path_buf())
        }
        _ => Ok(PathBuf::from(".")),
    }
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

fn create_private_staging_dir(parent: &Path) -> Result<(PathBuf, StagingDirGuard), AppError> {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let seq = STAGING_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir_name = if seq == 0 {
        format!(".coord-backup-{pid}-{nanos}")
    } else {
        format!(".coord-backup-{pid}-{nanos}-{seq}")
    };
    let stage_dir = parent.join(dir_name);
    let mut builder = DirBuilder::new();
    #[cfg(unix)]
    builder.mode(0o700);
    builder.create(&stage_dir).map_err(|err| {
        if err.kind() == std::io::ErrorKind::AlreadyExists {
            AppError::Conflict(format!(
                "staging directory already exists: {}",
                stage_dir.display()
            ))
        } else {
            AppError::Io(err)
        }
    })?;
    let guard = StagingDirGuard::new(stage_dir.clone());
    #[cfg(unix)]
    fs::set_permissions(&stage_dir, fs::Permissions::from_mode(0o700))?;
    Ok((stage_dir, guard))
}

fn publish_staged_file(
    staging_file: &Path,
    dest: &Path,
    parent: &Path,
    dest_path: &str,
) -> Result<(), AppError> {
    match fs::hard_link(staging_file, dest) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
            return Err(AppError::Conflict(format!(
                "destination already exists and will not be overwritten: {dest_path}"
            )));
        }
        Err(err) => return Err(AppError::Io(err)),
    }
    fs::remove_file(staging_file)?;
    sync_parent_dir(parent)?;
    Ok(())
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

fn sync_backup_file(path: &Path) -> Result<(), AppError> {
    let file = OpenOptions::new().read(true).write(true).open(path)?;
    file.sync_all()?;
    Ok(())
}

#[cfg(unix)]
fn sync_parent_dir(parent: &Path) -> Result<(), AppError> {
    let dir = File::open(parent)?;
    dir.sync_all()?;
    Ok(())
}

#[cfg(not(unix))]
fn sync_parent_dir(_parent: &Path) -> Result<(), AppError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn staging_dir_is_private_0700_and_cleaned_up_on_drop() {
        let dir = tempdir().expect("tempdir");
        let (stage_dir, guard) = create_private_staging_dir(dir.path()).expect("create stage dir");
        assert!(stage_dir.is_dir());
        assert!(
            stage_dir
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with(".coord-backup-"))
        );
        #[cfg(unix)]
        {
            let mode = fs::metadata(&stage_dir)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o700, "staging directory must be 0700");
        }
        fs::write(stage_dir.join(STAGED_BACKUP_FILENAME), b"temp").expect("write staged");
        drop(guard);
        assert!(
            !stage_dir.exists(),
            "RAII StagingDirGuard must delete staging directory on drop"
        );
    }

    #[test]
    fn publish_staged_file_refuses_concurrent_destination_without_overwriting() {
        let dir = tempdir().expect("tempdir");
        let (stage_dir, guard) = create_private_staging_dir(dir.path()).expect("create stage dir");
        let staged = stage_dir.join(STAGED_BACKUP_FILENAME);
        fs::write(&staged, b"new-backup-bytes").expect("write staged");

        let dest = dir.path().join("coord-backup.sqlite");
        fs::write(&dest, b"concurrent-existing-file").expect("concurrent writer");

        let err = publish_staged_file(&staged, &dest, dir.path(), dest.to_str().expect("utf8"))
            .expect_err("hard_link must fail with Conflict when destination appeared concurrently");
        assert!(
            matches!(err, AppError::Conflict(_)),
            "expected Conflict, got {err:?}"
        );
        assert_eq!(
            fs::read(&dest).expect("read dest"),
            b"concurrent-existing-file"
        );
        drop(guard);
        assert!(!stage_dir.exists());
    }
}
