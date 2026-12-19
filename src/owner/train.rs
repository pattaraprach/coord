//! Merge-train reader for `GET /api/train`.
//!
//! Reads `coord.sqlite` (`train_queue` and `owner_holds`) whenever a database path is configured,
//! returning `queue: []` and `held: []` when both tables are empty so stale `merge-train.txt` or
//! `merge-held.txt` files never resurrect old PRs. Preserves `migration-line.txt` from a local
//! directory (`COORD_TRAIN_DIR`) or over SSH (`COORD_TRAIN_HOST`), and falls back to the legacy
//! text files only when no database path is configured. Uses a 60s in-memory TTL cache that can
//! be busted immediately via [`TrainReader::invalidate`].

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Stdio;
use std::sync::RwLock;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::AsyncReadExt as _;
use tokio::process::Command;
use tokio::sync::Mutex;
use utoipa::ToSchema;

static SERVER_DB_PATH: RwLock<Option<String>> = RwLock::new(None);

/// Record the active HTTP server's `coord.sqlite` path so `TrainReader::from_env` reads live
/// `train_queue` / `owner_holds` rows before falling back to legacy train files.
pub(crate) fn register_db_path(db_path: &str) {
    let trimmed = db_path.trim();
    let value = (!trimmed.is_empty() && trimmed != "_").then(|| trimmed.to_owned());
    if let Ok(mut slot) = SERVER_DB_PATH.write() {
        *slot = value;
    }
}

const CACHE_TTL: Duration = Duration::from_secs(60);
const SSH_TIMEOUT: Duration = Duration::from_millis(6_500);
const MAX_TRAIN_BYTES: usize = 128 * 1024;
const MAX_TRAIN_BYTES_U64: u64 = 128 * 1024;
const TRAIN_FILES: [&str; 3] = ["merge-train.txt", "merge-held.txt", "migration-line.txt"];
const SECTION_SEPARATOR: &str = "\n--coord-section--\n";
const REMOTE_COMMAND: &str = "set -e; cd \"$HOME/coord-run\"; \
    cat merge-train.txt; printf '\\n--coord-section--\\n'; \
    cat merge-held.txt; printf '\\n--coord-section--\\n'; \
    cat migration-line.txt";
const REMOTE_MIGRATIONS_COMMAND: &str = "set -e; cd \"$HOME/coord-run\"; cat migration-line.txt";

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(crate) struct TrainConfig {
    pub(crate) host: Option<String>,
    pub(crate) dir: Option<String>,
    pub(crate) db_path: Option<String>,
}

impl TrainConfig {
    pub(crate) fn from_env() -> Self {
        let registered_db = SERVER_DB_PATH.read().ok().and_then(|slot| slot.clone());
        Self {
            host: non_empty_env("COORD_TRAIN_HOST"),
            dir: non_empty_env("COORD_TRAIN_DIR"),
            db_path: registered_db.or_else(|| non_empty_env("COORD_DB")),
        }
    }

    fn is_file_unconfigured(&self) -> bool {
        self.host.is_none() && self.dir.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct QueueEntry {
    pub(crate) n: u64,
    pub(crate) head: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct MigrationEntry {
    pub(crate) n: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) after: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct TrainSnapshot {
    pub(crate) at: u64,
    pub(crate) queue: Vec<QueueEntry>,
    pub(crate) held: Vec<QueueEntry>,
    pub(crate) migrations: Vec<MigrationEntry>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
pub(crate) struct TrainUnavailable {
    pub(crate) unavailable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, ToSchema)]
#[serde(untagged)]
pub(crate) enum TrainResponse {
    Snapshot(TrainSnapshot),
    Unavailable(TrainUnavailable),
}

#[derive(Debug, Clone)]
struct CacheEntry {
    generation: u64,
    fetched_at: Instant,
    payload: TrainResponse,
}

#[derive(Debug, Clone)]
struct MigrationsCacheEntry {
    generation: u64,
    fetched_at: Instant,
    rows: Vec<MigrationEntry>,
}

#[derive(Debug)]
pub(crate) struct TrainReader {
    config: TrainConfig,
    ttl: Duration,
    generation: AtomicU64,
    cache: Mutex<Option<CacheEntry>>,
    migrations_cache: Mutex<Option<MigrationsCacheEntry>>,
}

impl TrainReader {
    pub(crate) fn from_env() -> Self {
        Self::new(TrainConfig::from_env(), CACHE_TTL)
    }

    pub(crate) fn new(config: TrainConfig, ttl: Duration) -> Self {
        Self {
            config,
            ttl,
            generation: AtomicU64::new(0),
            cache: Mutex::new(None),
            migrations_cache: Mutex::new(None),
        }
    }

    /// Clear cached train and migrations snapshots immediately so `/api/bus/train/*` and
    /// `/api/bus/holds*` mutations are reflected without waiting for the 60s TTL.
    pub(crate) fn invalidate(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut guard) = self.cache.try_lock() {
            *guard = None;
        }
        if let Ok(mut guard) = self.migrations_cache.try_lock() {
            *guard = None;
        }
    }

    pub(crate) async fn read_typed(&self) -> Option<TrainResponse> {
        if self.config.db_path.is_none() && self.config.is_file_unconfigured() {
            return None;
        }
        let mut guard = self.cache.lock().await;
        let generation = self.generation.load(Ordering::Acquire);
        if let Some(cached) = guard.as_ref()
            && cached.generation == generation
            && cached.fetched_at.elapsed() < self.ttl
        {
            return Some(cached.payload.clone());
        }
        let payload = if let Some(db_path) = self.config.db_path.as_deref() {
            match self.read_sqlite_snapshot(db_path).await {
                Some(snapshot) => TrainResponse::Snapshot(snapshot),
                None => unavailable(),
            }
        } else {
            match fetch_snapshot(&self.config).await {
                Ok(snapshot) => TrainResponse::Snapshot(snapshot),
                Err(()) => unavailable(),
            }
        };
        *guard = Some(CacheEntry {
            generation,
            fetched_at: Instant::now(),
            payload: payload.clone(),
        });
        Some(payload)
    }

    #[cfg(test)]
    pub(crate) async fn read(&self) -> Value {
        match self.read_typed().await {
            Some(response) => serde_json::to_value(response).unwrap_or(Value::Null),
            None => Value::Null,
        }
    }

    async fn read_sqlite_snapshot(&self, db_path: &str) -> Option<TrainSnapshot> {
        let reply = coord_intake::ledger_bus::train_bus_snapshot(db_path).await;
        if !reply.succeeded() {
            return None;
        }
        let parsed: Value = serde_json::from_str(reply.json()).ok()?;
        let queue_rows = parsed["queue"].as_array()?;
        let hold_rows = parsed["holds"].as_array()?;

        let mut queue = Vec::new();
        let mut held = Vec::new();
        let mut held_prs = BTreeSet::new();

        for row in queue_rows {
            let Some(n) = row["pr"].as_u64() else {
                continue;
            };
            let head_sha = row["head_sha"].as_str().unwrap_or_default().to_owned();
            let state = row["state"].as_str().unwrap_or("queued");
            let is_held = row["held"].as_bool().unwrap_or(false) || state == "waiting";
            if is_held {
                if held_prs.insert(n) {
                    held.push(QueueEntry { n, head: head_sha });
                }
            } else {
                queue.push(QueueEntry { n, head: head_sha });
            }
        }

        for row in hold_rows {
            let Some(n) = row["pr"].as_u64() else {
                continue;
            };
            if held_prs.insert(n) {
                let head_sha = row["head_sha"].as_str().unwrap_or_default().to_owned();
                held.push(QueueEntry { n, head: head_sha });
            }
        }

        let migrations = self.read_migrations().await;
        Some(TrainSnapshot {
            at: now_unix_millis(),
            queue,
            held,
            migrations,
        })
    }

    async fn read_migrations(&self) -> Vec<MigrationEntry> {
        if let Some(dir) = self.config.dir.as_deref() {
            return read_local_file(&Path::new(dir).join("migration-line.txt"))
                .await
                .and_then(|text| parse_migration_rows(&text))
                .unwrap_or_default();
        }
        let Some(host) = self.config.host.as_deref() else {
            return Vec::new();
        };
        let mut guard = self.migrations_cache.lock().await;
        let generation = self.generation.load(Ordering::Acquire);
        if let Some(cached) = guard.as_ref()
            && cached.generation == generation
            && cached.fetched_at.elapsed() < self.ttl
        {
            return cached.rows.clone();
        }
        let rows = read_remote_command(host, REMOTE_MIGRATIONS_COMMAND)
            .await
            .and_then(|text| parse_migration_rows(&text))
            .unwrap_or_default();
        *guard = Some(MigrationsCacheEntry {
            generation,
            fetched_at: Instant::now(),
            rows: rows.clone(),
        });
        rows
    }
}

fn unavailable() -> TrainResponse {
    TrainResponse::Unavailable(TrainUnavailable { unavailable: true })
}

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|v| v.trim().to_owned())
        .filter(|v| !v.is_empty())
}

async fn fetch_snapshot(config: &TrainConfig) -> Result<TrainSnapshot, ()> {
    let parts = if let Some(dir) = config.dir.as_deref() {
        read_local_parts(dir).await?
    } else if let Some(host) = config.host.as_deref() {
        read_remote_parts(host).await?
    } else {
        return Err(());
    };
    parse_train_parts(&parts, now_unix_millis())
}

async fn read_local_file(path: &Path) -> Result<String, ()> {
    let meta = tokio::fs::metadata(path).await.map_err(|_| ())?;
    if !meta.is_file() || meta.len() > MAX_TRAIN_BYTES_U64 {
        return Err(());
    }
    let file = tokio::fs::File::open(path).await.map_err(|_| ())?;
    let mut buf = Vec::new();
    file.take(MAX_TRAIN_BYTES_U64 + 1)
        .read_to_end(&mut buf)
        .await
        .map_err(|_| ())?;
    if buf.len() > MAX_TRAIN_BYTES {
        return Err(());
    }
    String::from_utf8(buf).map_err(|_| ())
}

async fn read_local_parts(dir: &str) -> Result<[String; 3], ()> {
    let base = Path::new(dir);
    let mut parts = Vec::with_capacity(TRAIN_FILES.len());
    for name in TRAIN_FILES {
        parts.push(read_local_file(&base.join(name)).await?);
    }
    parts.try_into().map_err(|_| ())
}

async fn read_remote_command(host: &str, remote_cmd: &str) -> Result<String, ()> {
    if !is_valid_ssh_host(host) {
        return Err(());
    }
    let mut child = Command::new("ssh")
        .args([
            "-T",
            "-oBatchMode=yes",
            "-oStrictHostKeyChecking=yes",
            "-oConnectTimeout=4",
            "-oClearAllForwardings=yes",
            host,
            remote_cmd,
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .map_err(|_| ())?;

    let stdout = child.stdout.take().ok_or(())?;
    let read_fut = async {
        let mut buf = Vec::new();
        stdout
            .take(MAX_TRAIN_BYTES_U64 + 1)
            .read_to_end(&mut buf)
            .await
            .map_err(|_| ())?;
        let status = child.wait().await.map_err(|_| ())?;
        if !status.success() || buf.len() > MAX_TRAIN_BYTES {
            return Err(());
        }
        String::from_utf8(buf).map_err(|_| ())
    };
    tokio::time::timeout(SSH_TIMEOUT, read_fut)
        .await
        .map_err(|_| ())?
}

async fn read_remote_parts(host: &str) -> Result<[String; 3], ()> {
    let output = read_remote_command(host, REMOTE_COMMAND).await?;
    let parts: Vec<String> = output.split(SECTION_SEPARATOR).map(str::to_owned).collect();
    if parts.len() != 3 || parts.iter().any(|p| p.len() > MAX_TRAIN_BYTES) {
        return Err(());
    }
    parts.try_into().map_err(|_| ())
}

fn is_valid_ssh_host(host: &str) -> bool {
    let bytes = host.as_bytes();
    if bytes.is_empty() || bytes.len() > 127 {
        return false;
    }
    bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|&b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn parse_train_parts(parts: &[String; 3], now_ms: u64) -> Result<TrainSnapshot, ()> {
    let queue = parse_queue_rows(&parts[0])?;
    let held = parse_queue_rows(&parts[1])?;
    let migrations = parse_migration_rows(&parts[2])?;
    Ok(TrainSnapshot {
        at: now_ms,
        queue,
        held,
        migrations,
    })
}

fn parse_queue_rows(text: &str) -> Result<Vec<QueueEntry>, ()> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (raw_n, head) = trimmed.split_once(':').ok_or(())?;
        let n = parse_positive_int(raw_n).ok_or(())?;
        if !is_lower_hex_40(head) {
            return Err(());
        }
        rows.push(QueueEntry {
            n,
            head: head.to_owned(),
        });
    }
    Ok(rows)
}

fn parse_migration_rows(text: &str) -> Result<Vec<MigrationEntry>, ()> {
    let mut rows = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let mut tokens = trimmed.split_whitespace();
        let raw_n = tokens.next().ok_or(())?;
        let n = parse_positive_int(raw_n).ok_or(())?;
        let after = match tokens.next() {
            Some(dep) => {
                let raw_after = dep.strip_prefix("dep=").ok_or(())?;
                Some(parse_positive_int(raw_after).ok_or(())?)
            }
            None => None,
        };
        if tokens.next().is_some() {
            return Err(());
        }
        rows.push(MigrationEntry { n, after });
    }
    Ok(rows)
}

fn parse_positive_int(raw: &str) -> Option<u64> {
    let bytes = raw.as_bytes();
    if bytes.is_empty() || bytes.len() > 10 || !matches!(bytes[0], b'1'..=b'9') {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    raw.parse::<u64>().ok()
}

fn is_lower_hex_40(raw: &str) -> bool {
    raw.len() == 40 && raw.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn now_unix_millis() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::fs;
    use tempfile::tempdir;

    #[tokio::test]
    async fn train_reader_matches_legacy_shapes_and_validation() {
        let unconfigured = TrainReader::new(TrainConfig::default(), CACHE_TTL);
        assert_eq!(unconfigured.read().await, Value::Null);

        let bad_host = TrainReader::new(
            TrainConfig {
                host: Some("-x".to_owned()),
                ..TrainConfig::default()
            },
            CACHE_TTL,
        );
        assert_eq!(bad_host.read().await, json!({ "unavailable": true }));

        let dir = tempdir().expect("tempdir");
        let missing = TrainReader::new(
            TrainConfig {
                dir: Some(dir.path().to_string_lossy().into_owned()),
                ..TrainConfig::default()
            },
            Duration::ZERO,
        );
        assert_eq!(missing.read().await, json!({ "unavailable": true }));

        let head = "a".repeat(40);
        fs::write(
            dir.path().join("merge-train.txt"),
            format!("9:{head}\n3:{head}\n"),
        )
        .expect("write train");
        fs::write(dir.path().join("merge-held.txt"), format!("7:{head}\n")).expect("write held");
        fs::write(dir.path().join("migration-line.txt"), "12\n15 dep=12\n")
            .expect("write migrations");

        let snap = missing.read().await;
        assert!(snap["at"].as_u64().is_some_and(|at| at > 0));
        assert_eq!(
            snap["queue"],
            json!([{ "n": 9, "head": head }, { "n": 3, "head": head }])
        );
        assert_eq!(snap["held"], json!([{ "n": 7, "head": head }]));
        assert_eq!(
            snap["migrations"],
            json!([{ "n": 12 }, { "n": 15, "after": 12 }])
        );

        fs::write(dir.path().join("merge-train.txt"), "9:short").expect("write malformed");
        assert_eq!(missing.read().await, json!({ "unavailable": true }));
    }

    #[tokio::test]
    async fn train_reader_caches_within_ttl_and_refreshes_after() {
        let dir = tempdir().expect("tempdir");
        let head = "b".repeat(40);
        fs::write(dir.path().join("merge-train.txt"), format!("1:{head}\n")).expect("write train");
        fs::write(dir.path().join("merge-held.txt"), "").expect("write held");
        fs::write(dir.path().join("migration-line.txt"), "").expect("write migrations");

        let cached = TrainReader::new(
            TrainConfig {
                dir: Some(dir.path().to_string_lossy().into_owned()),
                ..TrainConfig::default()
            },
            Duration::from_secs(60),
        );
        let first = cached.read().await;
        assert_eq!(first["queue"].as_array().expect("queue").len(), 1);

        fs::write(dir.path().join("merge-train.txt"), "").expect("clear train");
        let second = cached.read().await;
        assert_eq!(second, first, "cached value should be reused within TTL");
    }

    #[tokio::test]
    async fn train_reader_projects_sqlite_and_preserves_migrations() {
        let dir = tempdir().expect("tempdir");
        let db = dir.path().join("coord.sqlite");
        let db_str = db.to_str().expect("utf8 db");
        let train_dir = dir.path().join("train");
        fs::create_dir_all(&train_dir).expect("mkdir");
        let head = "c".repeat(40);
        fs::write(train_dir.join("merge-train.txt"), format!("99:{head}\n")).expect("train");
        fs::write(train_dir.join("merge-held.txt"), "").expect("held");
        fs::write(train_dir.join("migration-line.txt"), "12\n15 dep=12\n").expect("mig");

        let reader = TrainReader::new(
            TrainConfig {
                dir: Some(train_dir.to_string_lossy().into_owned()),
                db_path: Some(db_str.to_owned()),
                ..TrainConfig::default()
            },
            Duration::ZERO,
        );

        // Empty SQLite MUST return queue: [] and NEVER resurrect #99 from stale merge-train.txt.
        let empty_sqlite = reader.read().await;
        assert_eq!(empty_sqlite["queue"], json!([]));
        assert_eq!(empty_sqlite["held"], json!([]));
        assert_eq!(
            empty_sqlite["migrations"],
            json!([{ "n": 12 }, { "n": 15, "after": 12 }])
        );

        assert!(
            coord_intake::ledger_bus::train_set_state(
                db_str,
                3001,
                "queued",
                Some("main"),
                Some("ready"),
                1_800_000_000,
            )
            .await
            .succeeded()
        );
        assert!(
            coord_intake::ledger_bus::train_set_state(
                db_str,
                3002,
                "waiting",
                Some("main"),
                Some("dep"),
                1_800_000_001,
            )
            .await
            .succeeded()
        );
        assert!(
            coord_intake::ledger_bus::owner_hold_set(
                db_str,
                &coord_intake::ledger_bus::OwnerHoldInput {
                    pr: 3003,
                    reason: Some("owner check".into()),
                    held_by: Some("owner".into()),
                },
            )
            .await
            .succeeded()
        );

        let from_sqlite = reader.read().await;
        assert!(from_sqlite["at"].as_u64().is_some_and(|at| at > 0));
        assert_eq!(from_sqlite["queue"], json!([{ "n": 3001, "head": "" }]));
        assert_eq!(
            from_sqlite["held"],
            json!([{ "n": 3002, "head": "" }, { "n": 3003, "head": "" }])
        );
        assert_eq!(
            from_sqlite["migrations"],
            json!([{ "n": 12 }, { "n": 15, "after": 12 }])
        );
    }

    #[tokio::test]
    async fn train_reader_never_falls_back_on_empty_or_drained_sqlite_and_invalidate_busts_cache() {
        let dir = tempdir().expect("tempdir");
        let db = dir.path().join("coord.sqlite");
        let db_str = db.to_str().expect("utf8 db");
        let train_dir = dir.path().join("train");
        fs::create_dir_all(&train_dir).expect("mkdir");
        let head = "d".repeat(40);
        fs::write(train_dir.join("merge-train.txt"), format!("99:{head}\n")).expect("train");
        fs::write(train_dir.join("merge-held.txt"), format!("77:{head}\n")).expect("held");
        fs::write(train_dir.join("migration-line.txt"), "12\n15 dep=12\n").expect("mig");

        // Initialize empty SQLite schema (train_queue and owner_holds exist with 0 rows).
        assert!(coord_intake::tick(db_str, 1_800_000_000).await.succeeded());

        let reader = TrainReader::new(
            TrainConfig {
                dir: Some(train_dir.to_string_lossy().into_owned()),
                db_path: Some(db_str.to_owned()),
                ..TrainConfig::default()
            },
            Duration::from_secs(60),
        );
        let empty = reader.read().await;
        assert_eq!(empty["queue"], json!([]));
        assert_eq!(empty["held"], json!([]));
        assert_eq!(
            empty["migrations"],
            json!([{ "n": 12 }, { "n": 15, "after": 12 }])
        );

        // Mutate SQLite: within the 60s TTL, cached snapshot stays empty until invalidated.
        assert!(
            coord_intake::ledger_bus::train_set_state(
                db_str,
                3001,
                "queued",
                Some("main"),
                None,
                1_800_000_001,
            )
            .await
            .succeeded()
        );
        let still_cached = reader.read().await;
        assert_eq!(still_cached["queue"], json!([]));

        reader.invalidate();
        let fresh = reader.read().await;
        assert_eq!(fresh["queue"], json!([{ "n": 3001, "head": "" }]));

        // After draining to merged, invalidate again: queue returns [] and never resurrects #99.
        assert!(
            coord_intake::ledger_bus::train_set_state(
                db_str,
                3001,
                "merged",
                Some("runner"),
                None,
                1_800_000_010,
            )
            .await
            .succeeded()
        );
        reader.invalidate();
        let drained = reader.read().await;
        assert_eq!(drained["queue"], json!([]));
        assert_eq!(drained["held"], json!([]));
        assert_eq!(
            drained["migrations"],
            json!([{ "n": 12 }, { "n": 15, "after": 12 }])
        );
    }
}
