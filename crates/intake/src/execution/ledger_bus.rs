//! `SQLite` coordination ledger: the race-free replacement for the git-synced `waiting.tsv`.
//!
//! Every write runs in one `BEGIN IMMEDIATE` transaction on the coordinator database.
//! A `PR-OWNER` row updates `pr_owners`, and `STACK-*` rows update `stack_slots` (through
//! the slot owner, `workflow_store`) in the same transaction as the ledger insert, so the
//! projections cannot drift from the ledger. Legacy readers get `waiting.tsv` from
//! [`export_waiting_tsv_atomic`], which replaces the file with one `rename`.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::fs::{self, File, TryLockError};
use std::io::{self, BufRead as _, BufReader, Read as _, Seek as _, SeekFrom, Write as _};
#[cfg(unix)]
use std::os::unix::fs::MetadataExt as _;
use std::path::{Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime};

use coord_domain::{LedgerRow, StackPriority, parse_iso_utc_millis, parse_waiting_tsv};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::sqlite::SqliteRow;
use sqlx::{Row as _, SqliteConnection};

use super::workflow_store;
use crate::error::{AppError, CommandReply};
use crate::{Reply, db, format_utc_iso, unix_seconds};

/// Schema version that created the ledger bus tables (`0018_ledger_bus.sql`).
const BUS_SCHEMA_VERSION: i64 = 18;
const DEFAULT_TAIL: i64 = 50;
const MAX_TAIL: i64 = 1_000;
const IMPORT_BATCH_SIZE: usize = 1_000;
const TAIL_FINGERPRINT_BYTES: usize = 512;
const DEFAULT_LOCK_TIMEOUT_SECS: u64 = 120;
const LOCK_POLL_INTERVAL: Duration = Duration::from_millis(50);
const MAX_AGENT_CHARS: usize = 64;
const MAX_STATUS_CHARS: usize = 32;
const MAX_TEXT_BYTES: usize = 16 * 1024;
const MAX_REQUEST_ID_CHARS: usize = 128;

#[derive(Debug, Clone)]
struct FileCursor {
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
    #[cfg(unix)]
    db_dev: u64,
    #[cfg(unix)]
    db_ino: u64,
    modified: Option<SystemTime>,
    byte_offset: u64,
    tail_hash: [u8; 32],
    seen: HashMap<[u8; 32], i64>,
}

static IMPORT_CURSORS: LazyLock<Mutex<HashMap<(PathBuf, PathBuf), FileCursor>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// One message to append to the ledger.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerAddInput {
    /// Sending agent, for example `W3024` or `main`.
    pub from: String,
    /// Recipient agent, or a comma-separated list such as `main,pp`.
    pub to: String,
    /// Status token such as `VERDICT`, `PR-OWNER` or `STACK-TAKEN`; stored upper-case.
    pub status: String,
    /// Message text. Tabs and line breaks are folded to spaces.
    pub text: String,
    /// PR number. When omitted, the first `#<n>` in `text` is used.
    pub pr: Option<i64>,
    /// Host for `STACK-*` rows (otherwise the first `pat-dev*` word in `text`), or the
    /// owner's host for `PR-OWNER` rows.
    pub host: Option<String>,
    /// Owner session for `PR-OWNER` rows.
    pub session_id: Option<String>,
    /// Dev-stack priority for `STACK-*` requests: `bug` or `normal` (the default).
    pub priority: Option<String>,
    /// Legacy fifth `waiting.tsv` column, such as an artifact path.
    pub extra: Option<String>,
    /// Writer label stored with the row; `cli` when omitted.
    pub source: Option<String>,
    /// Stable id for this message. A retry with the same id returns the stored row without
    /// applying it again; reusing the id for a different message is refused.
    pub request_id: Option<String>,
}

/// Filters for [`ledger_tail`]. Every field is optional.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LedgerTailQuery {
    /// Maximum rows to return: 50 by default, at most 1000.
    pub limit: Option<i64>,
    /// Return the oldest rows after this id (paging forward) instead of the newest rows.
    pub since_id: Option<i64>,
    /// Exact sender.
    pub from: Option<String>,
    /// One recipient; matches any member of a comma-separated recipient list.
    pub to: Option<String>,
    /// Exact status token.
    pub status: Option<String>,
    /// Exact PR number.
    pub pr: Option<i64>,
    /// Substring of the message text.
    pub contains: Option<String>,
}

/// Summary of importing `pr-owners.tsv` text into `pr_owners`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct PrOwnersImportSummary {
    /// Number of valid rows parsed from the TSV text.
    pub parsed: usize,
    /// Number of rows inserted or updated in `pr_owners`.
    pub upserted: usize,
    /// Number of malformed non-empty, non-comment lines skipped.
    pub skipped: usize,
}

/// Error returned when importing `pr-owners.tsv` text into `pr_owners`.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PrOwnersImportError {
    /// Caller input failed validation.
    #[error("{0}")]
    Invalid(String),
    /// Opening or writing the coordinator database failed.
    #[error("{0}")]
    Storage(String),
}

impl From<AppError> for PrOwnersImportError {
    fn from(err: AppError) -> Self {
        match err {
            AppError::Invalid(msg) => Self::Invalid(msg),
            other => Self::Storage(other.message()),
        }
    }
}

/// An explicit PR ownership claim, recorded as a `PR-OWNER` ledger row.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PrOwnerInput {
    /// PR number.
    pub pr: i64,
    /// Owning agent name or id.
    pub owner: String,
    /// Host the owner runs on.
    pub host: Option<String>,
    /// Owner session id.
    pub session_id: Option<String>,
    /// Free-text note.
    pub note: Option<String>,
}

/// A dev-stack take or free, recorded as a `STACK-TAKEN` or `STACK-FREE` ledger row.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StackInput {
    /// Dev-stack host, for example `pat-dev3`.
    pub host: String,
    /// Worker taking or freeing the slot.
    pub worker: String,
    /// PR the slot is for.
    pub pr: Option<i64>,
    /// `bug` or `normal` (the default); bug requests are granted first.
    pub priority: Option<String>,
    /// Free-text note.
    pub note: Option<String>,
}

/// A merge-train enqueue or drop.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainInput {
    /// PR number.
    pub pr: i64,
    /// Agent making the change.
    pub by: Option<String>,
    /// Free-text note.
    pub note: Option<String>,
}

/// A merge-train state transition (`POST /api/bus/train/state`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrainStateInput {
    /// PR number.
    pub pr: i64,
    /// Target state: `queued`, `waiting`, `running`, `merged`, `failed`, or `dropped`
    /// (aliases `enqueue`, `go`, `wait`, `drop` are also accepted).
    pub state: String,
    /// Agent making the change.
    pub by: Option<String>,
    /// Free-text note.
    pub note: Option<String>,
}

/// An owner merge hold.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OwnerHoldInput {
    /// PR number.
    pub pr: i64,
    /// Why the PR is held.
    pub reason: Option<String>,
    /// Who placed the hold; `owner` when omitted.
    pub held_by: Option<String>,
}

/// One normalized ledger row, before insert.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    ts: String,
    ts_epoch: i64,
    from: String,
    to: String,
    status: String,
    text: String,
    pr: Option<i64>,
    extra: String,
}

impl Entry {
    fn route(&self) -> String {
        format!("{}->{}", self.from, self.to)
    }

    /// The exported `waiting.tsv` columns.
    fn line(&self) -> String {
        format!(
            "{}\t{}\t{}\t{}\t{}",
            self.ts,
            self.route(),
            self.status,
            self.text,
            self.extra
        )
    }

    /// Hash of the exported columns and the row's position among rows with the same content.
    ///
    /// Identical lines stay distinct (positions 0, 1, ...), while importing the same file, an
    /// export of the ledger, or a legacy file written alongside the bus adds nothing twice.
    fn dedup_hash(&self, occurrence: i64) -> String {
        hex::encode(Sha256::digest(
            format!("{occurrence}\t{}", self.line()).as_bytes(),
        ))
    }

    fn from_legacy(row: &LedgerRow) -> Option<Self> {
        let status = row.status.trim();
        if status.is_empty() || row.at_secs <= 0 {
            return None;
        }
        let extra = row.artifact.clone().unwrap_or_default();
        let pr = pr_number(extra.trim_start_matches('#')).or_else(|| pr_in_text(&row.text));
        Some(Self {
            ts: format_utc_iso(row.at_secs),
            ts_epoch: row.at_secs,
            from: row.sender.clone(),
            to: row.recipients.join(","),
            status: status.to_owned(),
            text: row.text.clone(),
            pr,
            extra,
        })
    }

    fn to_json(&self) -> Value {
        json!({
            "ts": self.ts,
            "ts_epoch": self.ts_epoch,
            "from": self.from,
            "to": self.to,
            "route": self.route(),
            "status": self.status,
            "text": self.text,
            "pr": self.pr,
            "extra": self.extra,
        })
    }
}

/// A validated [`LedgerAddInput`] with the context its projections need.
#[derive(Debug, Clone)]
struct Append {
    entry: Entry,
    host: String,
    session_id: String,
    priority: StackPriority,
    source: String,
    request_id: Option<String>,
}

impl Append {
    fn parse(input: &LedgerAddInput, now: i64) -> Result<Self, AppError> {
        let from = agent(&input.from, "from")?;
        let to = input
            .to
            .split(',')
            .map(|part| agent(part, "to"))
            .collect::<Result<Vec<_>, _>>()?
            .join(",");
        let status = status_token(&input.status)?;
        let text = fold(&input.text);
        if text.len() > MAX_TEXT_BYTES {
            return Err(AppError::Invalid(format!(
                "text is longer than {MAX_TEXT_BYTES} bytes"
            )));
        }
        let pr = match input.pr {
            Some(pr) => Some(positive_pr(pr)?),
            None => pr_in_text(&text),
        };
        let extra = fold(input.extra.as_deref().unwrap_or_default());
        let request_id = filter(input.request_id.as_deref()).map(str::to_owned);
        if request_id.as_deref().is_some_and(|id| {
            id.chars().count() > MAX_REQUEST_ID_CHARS || id.contains(char::is_control)
        }) {
            return Err(AppError::Invalid(format!(
                "request_id must be at most {MAX_REQUEST_ID_CHARS} printable characters"
            )));
        }
        let priority = match input.priority.as_deref().map(str::trim) {
            None | Some("") => StackPriority::Normal,
            Some(raw) => StackPriority::parse_wire(raw)
                .ok_or_else(|| AppError::Invalid("priority must be bug or normal".into()))?,
        };
        Ok(Self {
            entry: Entry {
                ts: format_utc_iso(now),
                ts_epoch: now,
                from,
                to,
                status,
                text,
                pr,
                extra: if extra == "-" { String::new() } else { extra },
            },
            host: match filter(input.host.as_deref()) {
                Some(host) => agent(host, "host")?,
                None => String::new(),
            },
            session_id: fold(input.session_id.as_deref().unwrap_or_default()),
            priority,
            source: input
                .source
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("cli")
                .to_owned(),
            request_id,
        })
    }
}

/// Append one ledger row and apply its `PR-OWNER` or `STACK-*` projection atomically.
///
/// Every call stores a new row, even with the same wording. To make retries safe, send a
/// `request_id`: a repeat returns the stored row with `"inserted": false` and is not applied again.
pub async fn ledger_add(path: &str, input: &LedgerAddInput) -> Reply {
    async {
        let add = Append::parse(input, unix_seconds()?)?;
        let mut conn = begin_write(path).await?;
        let result = append(&mut conn, &add).await;
        CommandReply::ok(&finish(&mut conn, result).await?)
    }
    .await
    .into()
}

/// Read ledger rows, oldest first: the newest `limit` rows, or the next `limit` after `since_id`.
pub async fn ledger_tail(path: &str, query: &LedgerTailQuery) -> Reply {
    async {
        let limit = query.limit.unwrap_or(DEFAULT_TAIL);
        if !(1..=MAX_TAIL).contains(&limit) {
            return Err(AppError::Invalid(format!(
                "limit must be between 1 and {MAX_TAIL}"
            )));
        }
        let Some(mut conn) = open_read(path).await? else {
            return CommandReply::ok(&json!({"entries": [], "next_since_id": query.since_id}));
        };
        let rows = sqlx::query(
            "SELECT id, ts, ts_epoch, from_agent, to_agent, route, status, text, pr, extra, source, \
                    request_id \
             FROM ledger_entries \
             WHERE (?1 IS NULL OR id > ?1) \
               AND (?2 IS NULL OR from_agent = ?2) \
               AND (?3 IS NULL OR instr(',' || to_agent || ',', ',' || ?3 || ',') > 0) \
               AND (?4 IS NULL OR status = ?4) \
               AND (?5 IS NULL OR pr = ?5) \
               AND (?6 IS NULL OR instr(text, ?6) > 0) \
             ORDER BY CASE WHEN ?1 IS NULL THEN -id ELSE id END \
             LIMIT ?7",
        )
        .bind(query.since_id)
        .bind(filter(query.from.as_deref()))
        .bind(filter(query.to.as_deref()))
        .bind(filter(query.status.as_deref()).map(str::to_ascii_uppercase))
        .bind(query.pr)
        .bind(filter(query.contains.as_deref()))
        .bind(limit)
        .fetch_all(&mut conn)
        .await?;
        let mut entries: Vec<Value> = rows.iter().map(entry_json).collect();
        if query.since_id.is_none() {
            entries.reverse();
        }
        let next = entries
            .last()
            .and_then(|e| e["id"].as_i64())
            .or(query.since_id);
        CommandReply::ok(&json!({"entries": entries, "next_since_id": next}))
    }
    .await
    .into()
}

/// Decide a PR's review verdict from `VERDICT` and reviewer `REVIEW` ledger rows:
/// `APPROVE`, `CHANGES`, or `NONE`.
///
/// Matches `review_verdict.py` semantics: accepts `VERDICT` from any sender and `REVIEW` from
/// `R<digit>*` senders, strips leading `VERDICT `/`REVIEW `, rejects bodies explicitly naming a
/// different leading `#<other_pr>` before splitting on `;`, parses `APPROVE`/`CHANGES`/`#<pr> A`,
/// and extracts 8–40 char hex SHAs. Decides fail-closed from the newest matching verdict only:
/// a newer `CHANGES` (any or missing SHA) always returns `CHANGES`; `APPROVE` is returned only
/// when the newest verdict is `APPROVE` and matches `head_sha` (when provided).
pub async fn review_verdict(path: &str, pr: i64, head_sha: Option<&str>) -> Reply {
    async {
        let pr = positive_pr(pr)?;
        let head = head_sha
            .map(|raw| {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(AppError::Invalid("head_sha must not be empty".into()));
                }
                let lower = trimmed.to_ascii_lowercase();
                if (7..=40).contains(&lower.len()) && lower.bytes().all(is_lower_hex) {
                    Ok(lower)
                } else {
                    Err(AppError::Invalid(
                        "head_sha must be 7-40 hex characters".into(),
                    ))
                }
            })
            .transpose()?;
        let rows = match open_read(path).await? {
            Some(mut conn) => {
                sqlx::query(
                    "SELECT id, ts, from_agent, status, text FROM ledger_entries \
                     WHERE status IN ('VERDICT', 'REVIEW') \
                       AND (pr = ?1 OR from_agent LIKE ?2 OR instr(text, ?3) > 0) \
                     ORDER BY ts_epoch DESC, id DESC",
                )
                .bind(pr)
                .bind(format!("R{pr}%"))
                .bind(format!("#{pr}"))
                .fetch_all(&mut conn)
                .await?
            }
            None => Vec::new(),
        };
        CommandReply::ok(&decide_verdict(pr, head.as_deref(), &rows))
    }
    .await
    .into()
}

/// Import a legacy `waiting.tsv` into the ledger, skipping malformed lines and rows already present.
///
/// Running it again inserts nothing. The newest imported `PR-OWNER` row per PR seeds
/// `pr_owners` unless a newer claim is already recorded.
pub async fn import_waiting_tsv(path: &str, tsv_path: &str) -> Reply {
    import_waiting_tsv_with_source(path, tsv_path, "waiting.tsv").await
}

/// Import a legacy `waiting.tsv` into the ledger with an explicit `source` label.
///
/// Streams the file line-by-line in bounded batches and skips rows already present by
/// `dedup_hash`.
pub async fn import_waiting_tsv_with_source(path: &str, tsv_path: &str, source: &str) -> Reply {
    async {
        let source_label = normalize_import_source(source);
        let tsv_buf = PathBuf::from(tsv_path);
        let scan = tokio::task::spawn_blocking(move || {
            read_tsv_slice(
                &tsv_buf,
                0,
                HashMap::new(),
                TrailingLinePolicy::AllowEofLine,
            )
        })
        .await
        .map_err(io::Error::other)??;
        let seed_mode = if scan.has_pr_owner {
            OwnerSeedMode::Seed
        } else {
            OwnerSeedMode::Skip
        };
        let mut conn = begin_write(path).await?;
        let result = import_entries(&mut conn, &scan.entries, &source_label, seed_mode).await;
        let (inserted, owners_seeded) = finish(&mut conn, result).await?;
        let parsed = scan.entries.len();
        CommandReply::ok(&json!({
            "path": tsv_path,
            "source": source_label,
            "lines": scan.lines,
            "parsed": parsed,
            "skipped": scan.lines.saturating_sub(parsed),
            "inserted": inserted,
            "duplicates": u64::try_from(parsed).unwrap_or(u64::MAX).saturating_sub(inserted),
            "owners_seeded": owners_seeded,
        }))
    }
    .await
    .into()
}

/// Incrementally import `tsv_path` into `db_path`, tracking `(dev, ino, byte_offset, tail_hash)`
/// in process.
///
/// On the first call (or whenever the file is replaced, truncated, or rewritten in place), runs a
/// full streaming idempotent import and records the file cursor. On later calls, unchanged files
/// return immediately without touching `SQLite`, and appended files seek directly to the recorded
/// byte offset after verifying the preceding 512-byte SHA-256 fingerprint. Incomplete trailing
/// lines lacking a terminating `\n` are never parsed; the cursor stops before them.
///
/// # Panics
///
/// Panics if the in-process import cursor mutex is poisoned.
pub async fn import_waiting_tsv_incremental(db_path: &str, tsv_path: &str, source: &str) -> Reply {
    import_waiting_tsv_incremental_inner(db_path, tsv_path, source)
        .await
        .and_then(|v| CommandReply::ok(&v))
        .into()
}

/// Write the ledger as `waiting.tsv` (the newest `limit` rows, or all) through a sibling
/// temporary file and one `rename`, so readers see the old file or the new one, never a partial one.
///
/// When `lock_path` is provided, acquires a bounded exclusive OS advisory lock (`COORD_LOCK_TIMEOUT`,
/// default 120s) on `lock_path` FIRST, imports any newly appended rows from `out_path` into
/// `SQLite` while holding the lock so nothing is lost, writes and atomically renames the export,
/// and advances the in-process incremental cursor to the exported file before releasing the lock.
/// Refuses to write when the ledger is empty or uninitialised.
///
/// # Panics
///
/// Panics if the in-process import cursor mutex is poisoned.
pub async fn export_waiting_tsv_atomic(
    path: &str,
    out_path: &str,
    limit: Option<i64>,
    lock_path: Option<&Path>,
) -> Reply {
    export_waiting_tsv_atomic_with_timeout(
        path,
        out_path,
        limit,
        lock_path,
        lock_timeout_from_env(),
    )
    .await
}

/// [`export_waiting_tsv_atomic`] with an explicit lock acquisition timeout.
///
/// # Panics
///
/// Panics if the in-process import cursor mutex is poisoned.
pub async fn export_waiting_tsv_atomic_with_timeout(
    path: &str,
    out_path: &str,
    limit: Option<i64>,
    lock_path: Option<&Path>,
    lock_timeout: Duration,
) -> Reply {
    async {
        if limit.is_some_and(|n| n < 1) {
            return Err(AppError::Invalid("limit must be positive".into()));
        }
        let lock_guard = match lock_path {
            Some(lp) => {
                let lp_buf = lp.to_path_buf();
                let guard = tokio::task::spawn_blocking(move || {
                    acquire_file_lock(&lp_buf, lock_timeout)
                })
                .await
                .map_err(io::Error::other)??;
                Some(guard)
            }
            None => None,
        };

        let Some(mut conn) = open_read(path).await? else {
            drop(lock_guard);
            return Err(AppError::NotFound("the ledger bus is not initialised".into()));
        };
        drop(conn);

        if lock_guard.is_some() && Path::new(out_path).is_file() {
            let _ = import_waiting_tsv_incremental_inner(path, out_path, "waiting.tsv").await?;
        }

        conn = open_read(path)
            .await?
            .ok_or_else(|| AppError::NotFound("the ledger bus is not initialised".into()))?;
        let rows = sqlx::query(
            "SELECT ts, route, status, text, extra FROM \
             (SELECT id, ts, route, status, text, extra FROM ledger_entries ORDER BY id DESC LIMIT ?) \
             ORDER BY id ASC",
        )
        .bind(limit.unwrap_or(-1))
        .fetch_all(&mut conn)
        .await?;
        drop(conn);
        if rows.is_empty() {
            drop(lock_guard);
            return Err(AppError::Conflict(
                "the ledger is empty; import waiting.tsv before exporting".into(),
            ));
        }

        let (body, seen) = format_waiting_tsv_export(&rows);
        let db_buf = PathBuf::from(path);
        let out_buf = PathBuf::from(out_path);
        let written_cursor = tokio::task::spawn_blocking(
            move || -> io::Result<((PathBuf, PathBuf), FileCursor)> {
                replace_file(&out_buf, body.as_bytes())?;
                build_cursor_for_written_file(&db_buf, &out_buf, body.as_bytes(), seen)
            },
        )
        .await
        .map_err(io::Error::other)??;

        let (key, cursor) = written_cursor;
        IMPORT_CURSORS
            .lock()
            .expect("import cursor mutex poisoned")
            .insert(key, cursor);
        drop(lock_guard);
        CommandReply::ok(&json!({"path": out_path, "rows": rows.len()}))
    }
    .await
    .into()
}

/// Write `pr-owners.tsv` (`<pr>\t<session_or_owner>\t<note>\t<iso_ts>`) atomically through a
/// sibling temporary file and one `rename`, optionally guarded by an exclusive `flock` on
/// `lock_path`.
pub async fn export_pr_owners_tsv_atomic(
    db_path: &str,
    out_path: &str,
    lock_path: Option<&Path>,
) -> Reply {
    async {
        let Some(mut conn) = open_read(db_path).await? else {
            return Err(AppError::NotFound(
                "the ledger bus is not initialised".into(),
            ));
        };
        let rows = sqlx::query(
            "SELECT pr, owner, session_id, updated_at, note FROM pr_owners ORDER BY pr",
        )
        .fetch_all(&mut conn)
        .await?;
        drop(conn);
        let mut body = String::new();
        for row in &rows {
            let pr = row.get::<i64, _>("pr");
            let owner = row.get::<String, _>("owner");
            let session_id = row.get::<String, _>("session_id");
            let who = if session_id.trim().is_empty() {
                owner
            } else {
                session_id
            };
            let note = fold(&row.get::<String, _>("note"));
            let ts = format_utc_iso(row.get::<i64, _>("updated_at"));
            let _ = writeln!(body, "{pr}\t{who}\t{note}\t{ts}");
        }
        let out = PathBuf::from(out_path);
        let lock = lock_path.map(Path::to_path_buf);
        let timeout = lock_timeout_from_env();
        tokio::task::spawn_blocking(move || {
            replace_file_locked(&out, body.as_bytes(), lock.as_deref(), timeout)
        })
        .await
        .map_err(io::Error::other)??;
        CommandReply::ok(&json!({"path": out_path, "rows": rows.len()}))
    }
    .await
    .into()
}

/// Import `pr-owners.tsv` text (`<pr>\t<session_or_tag>\t<note>[\t<iso_ts>]`) into `pr_owners`.
///
/// Runs inside a single `BEGIN IMMEDIATE` transaction and only overwrites an existing row when
/// `excluded.updated_at > pr_owners.updated_at`, so newer VPS claims are never downgraded.
///
/// # Errors
///
/// Returns [`PrOwnersImportError`] if opening or writing `db_path` fails.
pub async fn import_pr_owners_tsv_text(
    db_path: &str,
    default_host: &str,
    tsv_text: &str,
) -> Result<PrOwnersImportSummary, PrOwnersImportError> {
    import_pr_owners_tsv_text_inner(db_path, default_host, tsv_text)
        .await
        .map_err(PrOwnersImportError::from)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedPrOwnerRow {
    pr: i64,
    owner: String,
    session_id: String,
    updated_at: i64,
    note: String,
}

async fn import_pr_owners_tsv_text_inner(
    db_path: &str,
    default_host: &str,
    tsv_text: &str,
) -> Result<PrOwnersImportSummary, AppError> {
    let (rows, skipped) = parse_pr_owners_tsv_lines(tsv_text);
    let parsed = rows.len();
    if rows.is_empty() {
        return Ok(PrOwnersImportSummary {
            parsed: 0,
            upserted: 0,
            skipped,
        });
    }
    let host = fold(default_host);
    let mut conn = begin_write(db_path).await?;
    let write_res = upsert_parsed_pr_owners(&mut conn, &host, &rows).await;
    let upserted = finish(&mut conn, write_res).await?;
    Ok(PrOwnersImportSummary {
        parsed,
        upserted,
        skipped,
    })
}

async fn upsert_parsed_pr_owners(
    conn: &mut SqliteConnection,
    host: &str,
    rows: &[ParsedPrOwnerRow],
) -> Result<usize, AppError> {
    let mut upserted = 0_usize;
    for row in rows {
        let result = sqlx::query(
            "INSERT INTO pr_owners (pr, owner, host, session_id, updated_at, note) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6) \
             ON CONFLICT(pr) DO UPDATE SET \
               owner = excluded.owner, \
               host = CASE WHEN excluded.host != '' THEN excluded.host ELSE pr_owners.host END, \
               session_id = excluded.session_id, \
               updated_at = excluded.updated_at, \
               note = excluded.note \
             WHERE excluded.updated_at > pr_owners.updated_at",
        )
        .bind(row.pr)
        .bind(&row.owner)
        .bind(host)
        .bind(&row.session_id)
        .bind(row.updated_at)
        .bind(&row.note)
        .execute(&mut *conn)
        .await?;
        if result.rows_affected() > 0 {
            upserted = upserted.saturating_add(1);
        }
    }
    Ok(upserted)
}

fn parse_pr_owners_tsv_lines(tsv_text: &str) -> (Vec<ParsedPrOwnerRow>, usize) {
    let mut rows = Vec::new();
    let mut skipped = 0_usize;
    for raw_line in tsv_text.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        match parse_pr_owners_tsv_line(line) {
            Some(row) => rows.push(row),
            None => skipped = skipped.saturating_add(1),
        }
    }
    (rows, skipped)
}

fn parse_pr_owners_tsv_line(line: &str) -> Option<ParsedPrOwnerRow> {
    let mut cols = line.split('\t');
    let raw_pr = cols.next()?.trim().trim_start_matches('#');
    let pr = pr_number(raw_pr)?;
    let session_or_tag = cols.next()?.trim();
    if session_or_tag.is_empty()
        || session_or_tag.chars().count() > MAX_AGENT_CHARS
        || session_or_tag
            .chars()
            .any(|c| c.is_control() || c.is_whitespace())
    {
        return None;
    }
    let note = fold(cols.next().unwrap_or_default());
    let updated_at = match cols.next().map(str::trim).filter(|ts| !ts.is_empty()) {
        None => 0_i64,
        Some(raw_ts) => parse_iso_utc_millis(raw_ts)
            .map(|ms| ms / 1_000)
            .filter(|&secs| secs >= 0)?,
    };
    let (owner, session_id) = if is_hex_session_id(session_or_tag) {
        let sid = session_or_tag.to_ascii_lowercase();
        let owner = extract_note_owner_token(&note).unwrap_or_else(|| sid.clone());
        (owner, sid)
    } else {
        (session_or_tag.to_owned(), String::new())
    };
    Some(ParsedPrOwnerRow {
        pr,
        owner,
        session_id,
        updated_at,
        note,
    })
}

fn is_hex_session_id(raw: &str) -> bool {
    (7..=8).contains(&raw.len()) && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn extract_note_owner_token(note: &str) -> Option<String> {
    let first = note
        .split_whitespace()
        .next()?
        .trim_end_matches([':', ',', ';']);
    if !(2..=32).contains(&first.len()) || is_hex_session_id(first) {
        return None;
    }
    let bytes = first.as_bytes();
    if !bytes[0].is_ascii_alphabetic()
        || !bytes
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
    {
        return None;
    }
    let is_actor = bytes.iter().any(u8::is_ascii_digit)
        || matches!(first.to_ascii_lowercase().as_str(), "main" | "pp" | "coord");
    is_actor.then(|| first.to_owned())
}

/// Record a PR owner as a `PR-OWNER` ledger row from `owner` to `main`.
pub async fn pr_owner_set(path: &str, input: &PrOwnerInput) -> Reply {
    let pr = input.pr;
    let note = input.note.as_deref().unwrap_or_default().trim();
    let tag = format!("#{pr}");
    let text = if pr_in_text(note) == Some(pr) {
        note.to_owned()
    } else {
        format!("{tag} {note}").trim_end().to_owned()
    };
    ledger_add(
        path,
        &LedgerAddInput {
            from: input.owner.clone(),
            to: "main".into(),
            status: "PR-OWNER".into(),
            text,
            pr: Some(pr),
            host: input.host.clone(),
            session_id: input.session_id.clone(),
            ..LedgerAddInput::default()
        },
    )
    .await
}

/// Read the recorded owner for a single PR, or return `not_found` when unclaimed.
pub async fn pr_owner_get(path: &str, pr: i64) -> Reply {
    async {
        let pr = positive_pr(pr)?;
        let row = match open_read(path).await? {
            Some(mut conn) => sqlx::query(
                "SELECT pr, owner, host, session_id, updated_at, note FROM pr_owners WHERE pr = ?",
            )
            .bind(pr)
            .fetch_optional(&mut conn)
            .await?,
            None => None,
        };
        let Some(r) = row else {
            return Err(AppError::NotFound(format!(
                "PR #{pr} has no recorded owner"
            )));
        };
        CommandReply::ok(&json!({
            "pr": r.get::<i64, _>("pr"),
            "owner": r.get::<String, _>("owner"),
            "host": r.get::<String, _>("host"),
            "session_id": r.get::<String, _>("session_id"),
            "updated_at": r.get::<i64, _>("updated_at"),
            "note": r.get::<String, _>("note"),
        }))
    }
    .await
    .into()
}

/// List the current owner of every claimed PR.
pub async fn pr_owner_list(path: &str) -> Reply {
    async {
        let rows = match open_read(path).await? {
            Some(mut conn) => sqlx::query(
                "SELECT pr, owner, host, session_id, updated_at, note FROM pr_owners ORDER BY pr",
            )
            .fetch_all(&mut conn)
            .await?,
            None => Vec::new(),
        };
        let owners: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "pr": r.get::<i64, _>("pr"),
                    "owner": r.get::<String, _>("owner"),
                    "host": r.get::<String, _>("host"),
                    "session_id": r.get::<String, _>("session_id"),
                    "updated_at": r.get::<i64, _>("updated_at"),
                    "note": r.get::<String, _>("note"),
                })
            })
            .collect();
        CommandReply::ok(&json!({"owners": owners}))
    }
    .await
    .into()
}

/// Forget a PR's owner.
pub async fn pr_owner_remove(path: &str, pr: i64) -> Reply {
    async {
        let pr = positive_pr(pr)?;
        let mut conn = begin_write(path).await?;
        let result = sqlx::query("DELETE FROM pr_owners WHERE pr = ?")
            .bind(pr)
            .execute(&mut conn)
            .await
            .map_err(AppError::from)
            .map(|done| done.rows_affected() > 0);
        let removed = finish(&mut conn, result).await?;
        CommandReply::ok(&json!({"pr": pr, "removed": removed}))
    }
    .await
    .into()
}

/// Take a dev-stack slot: a `STACK-TAKEN` row that grants the slot, or queues the worker when
/// the host is full.
pub async fn stack_take(path: &str, input: &StackInput) -> Reply {
    stack_change(path, input, "STACK-TAKEN").await
}

/// Free a dev-stack slot: a `STACK-FREE` row that releases it and grants the next waiter.
pub async fn stack_free(path: &str, input: &StackInput) -> Reply {
    stack_change(path, input, "STACK-FREE").await
}

async fn stack_change(path: &str, input: &StackInput, status: &str) -> Reply {
    if input.host.trim().is_empty() {
        return Err(AppError::Invalid("host must not be empty".into())).into();
    }
    ledger_add(path, &stack_row(input, status)).await
}

/// List held and queued dev-stack slots, for one host or all hosts.
pub async fn stack_list(path: &str, host: Option<&str>) -> Reply {
    async {
        let slots = match open_read(path).await? {
            Some(mut conn) => {
                let host = filter(host);
                serde_json::to_value(
                    workflow_store::list_stack_slots_for_host(&mut conn, host).await?,
                )?
            }
            None => json!({}),
        };
        CommandReply::ok(&json!({"slots": slots}))
    }
    .await
    .into()
}

/// Add a PR to the end of the merge train. Refused while the PR has an owner hold; a PR
/// already queued or running keeps its place.
pub async fn train_enqueue(path: &str, input: &TrainInput) -> Reply {
    async {
        let pr = positive_pr(input.pr)?;
        let now = unix_seconds()?;
        let mut conn = begin_write(path).await?;
        let result = enqueue(&mut conn, pr, input, now).await;
        CommandReply::ok(&finish(&mut conn, result).await?)
    }
    .await
    .into()
}

/// Transition a PR's merge-train state (`queued`, `waiting`, `running`, `merged`, `failed`, or
/// `dropped`). Also accepts aliases `enqueue`/`go` (`queued`), `wait` (`waiting`), and `drop`
/// (`dropped`). Preserves the owner-hold guard on `queued` and `running`.
pub async fn train_set_state(
    db_path: &str,
    pr: i64,
    state: &str,
    by: Option<&str>,
    note: Option<&str>,
    now_secs: i64,
) -> Reply {
    async {
        let pr = positive_pr(pr)?;
        let target = normalize_train_state(state)?;
        let mut conn = begin_write(db_path).await?;
        let result = set_train_state_tx(&mut conn, pr, target, by, note, now_secs).await;
        CommandReply::ok(&finish(&mut conn, result).await?)
    }
    .await
    .into()
}

/// Drop a queued, waiting, or running PR from the merge train.
pub async fn train_drop(path: &str, input: &TrainInput) -> Reply {
    async {
        let pr = positive_pr(input.pr)?;
        let now = unix_seconds()?;
        let mut conn = begin_write(path).await?;
        let result = sqlx::query(
            "UPDATE train_queue SET state = 'dropped', updated_at = ?, \
               note = CASE WHEN ? != '' THEN ? ELSE note END \
             WHERE pr = ? AND state IN ('queued', 'waiting', 'running')",
        )
        .bind(now)
        .bind(note_of(input.note.as_deref()))
        .bind(note_of(input.note.as_deref()))
        .bind(pr)
        .execute(&mut conn)
        .await
        .map_err(AppError::from)
        .and_then(|done| {
            if done.rows_affected() == 0 {
                Err(AppError::NotFound(format!("PR #{pr} is not in the train")))
            } else {
                Ok(json!({"pr": pr, "state": "dropped"}))
            }
        });
        CommandReply::ok(&finish(&mut conn, result).await?)
    }
    .await
    .into()
}

/// List active (`queued`, `waiting`, `running`) train entries in order, each marked `held` when an
/// owner hold exists.
pub async fn train_list(path: &str) -> Reply {
    async {
        let rows = match open_read(path).await? {
            Some(mut conn) => sqlx::query(
                "SELECT t.pr, t.position, t.state, t.added_by, t.added_at, t.updated_at, t.note, \
                            h.reason AS hold_reason \
                     FROM train_queue AS t LEFT JOIN owner_holds AS h ON h.pr = t.pr \
                     WHERE t.state IN ('queued', 'waiting', 'running') ORDER BY t.position, t.pr",
            )
            .fetch_all(&mut conn)
            .await?,
            None => Vec::new(),
        };
        let queue: Vec<Value> = rows
            .iter()
            .map(|r| {
                let hold: Option<String> = r.get("hold_reason");
                json!({
                    "pr": r.get::<i64, _>("pr"),
                    "position": r.get::<i64, _>("position"),
                    "state": r.get::<String, _>("state"),
                    "added_by": r.get::<String, _>("added_by"),
                    "added_at": r.get::<i64, _>("added_at"),
                    "updated_at": r.get::<i64, _>("updated_at"),
                    "note": r.get::<String, _>("note"),
                    "held": hold.is_some(),
                    "hold_reason": hold,
                })
            })
            .collect();
        CommandReply::ok(&json!({"queue": queue}))
    }
    .await
    .into()
}

/// Read active merge-train rows and owner holds with optional `tracker_prs.head_sha` enrichment
/// for the owner `/api/train` projection, plus `has_any_rows` indicating whether `train_queue` or
/// `owner_holds` has ever been populated (including terminal `merged`/`dropped`/`failed` rows).
pub async fn train_bus_snapshot(path: &str) -> Reply {
    async {
        let Some(mut conn) = open_read(path).await? else {
            return CommandReply::ok(&json!({"has_any_rows": false, "queue": [], "holds": []}));
        };
        let has_any_rows: i64 = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM train_queue) OR EXISTS(SELECT 1 FROM owner_holds)",
        )
        .fetch_one(&mut conn)
        .await?;
        let queue_rows = sqlx::query(
            "SELECT t.pr, t.position, t.state, t.note, h.reason AS hold_reason, \
                    COALESCE((SELECT p.head_sha FROM tracker_prs AS p \
                              WHERE p.n = t.pr AND p.head_sha != '' LIMIT 1), '') AS head_sha \
             FROM train_queue AS t \
             LEFT JOIN owner_holds AS h ON h.pr = t.pr \
             WHERE t.state IN ('queued', 'waiting', 'running') \
             ORDER BY t.position, t.pr",
        )
        .fetch_all(&mut conn)
        .await?;
        let hold_rows = sqlx::query(
            "SELECT h.pr, h.reason, h.held_by, h.created_at, \
                    COALESCE((SELECT p.head_sha FROM tracker_prs AS p \
                              WHERE p.n = h.pr AND p.head_sha != '' LIMIT 1), '') AS head_sha \
             FROM owner_holds AS h \
             ORDER BY h.pr",
        )
        .fetch_all(&mut conn)
        .await?;
        let queue: Vec<Value> = queue_rows
            .iter()
            .map(|r| {
                let hold_reason: Option<String> = r.get("hold_reason");
                json!({
                    "pr": r.get::<i64, _>("pr"),
                    "position": r.get::<i64, _>("position"),
                    "state": r.get::<String, _>("state"),
                    "note": r.get::<String, _>("note"),
                    "held": hold_reason.is_some(),
                    "hold_reason": hold_reason,
                    "head_sha": r.get::<String, _>("head_sha"),
                })
            })
            .collect();
        let holds: Vec<Value> = hold_rows
            .iter()
            .map(|r| {
                json!({
                    "pr": r.get::<i64, _>("pr"),
                    "reason": r.get::<String, _>("reason"),
                    "held_by": r.get::<String, _>("held_by"),
                    "created_at": r.get::<i64, _>("created_at"),
                    "head_sha": r.get::<String, _>("head_sha"),
                })
            })
            .collect();
        CommandReply::ok(&json!({
            "has_any_rows": has_any_rows != 0,
            "queue": queue,
            "holds": holds,
        }))
    }
    .await
    .into()
}

/// Place or update an owner merge hold.
pub async fn owner_hold_set(path: &str, input: &OwnerHoldInput) -> Reply {
    async {
        let pr = positive_pr(input.pr)?;
        let now = unix_seconds()?;
        let reason = note_of(input.reason.as_deref());
        let held_by = match note_of(input.held_by.as_deref()) {
            by if by.is_empty() => "owner".to_owned(),
            by => by,
        };
        let mut conn = begin_write(path).await?;
        let result = sqlx::query(
            "INSERT INTO owner_holds (pr, reason, held_by, created_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT(pr) DO UPDATE SET reason = excluded.reason, held_by = excluded.held_by",
        )
        .bind(pr)
        .bind(&reason)
        .bind(&held_by)
        .bind(now)
        .execute(&mut conn)
        .await
        .map_err(AppError::from)
        .map(|_| json!({"pr": pr, "reason": reason, "held_by": held_by}));
        CommandReply::ok(&finish(&mut conn, result).await?)
    }
    .await
    .into()
}

/// Release an owner merge hold.
pub async fn owner_hold_clear(path: &str, pr: i64) -> Reply {
    async {
        let pr = positive_pr(pr)?;
        let mut conn = begin_write(path).await?;
        let result = sqlx::query("DELETE FROM owner_holds WHERE pr = ?")
            .bind(pr)
            .execute(&mut conn)
            .await
            .map_err(AppError::from)
            .map(|done| done.rows_affected() > 0);
        let cleared = finish(&mut conn, result).await?;
        CommandReply::ok(&json!({"pr": pr, "cleared": cleared}))
    }
    .await
    .into()
}

/// List owner merge holds.
pub async fn owner_hold_list(path: &str) -> Reply {
    async {
        let rows = match open_read(path).await? {
            Some(mut conn) => {
                sqlx::query("SELECT pr, reason, held_by, created_at FROM owner_holds ORDER BY pr")
                    .fetch_all(&mut conn)
                    .await?
            }
            None => Vec::new(),
        };
        let holds: Vec<Value> = rows
            .iter()
            .map(|r| {
                json!({
                    "pr": r.get::<i64, _>("pr"),
                    "reason": r.get::<String, _>("reason"),
                    "held_by": r.get::<String, _>("held_by"),
                    "created_at": r.get::<i64, _>("created_at"),
                })
            })
            .collect();
        CommandReply::ok(&json!({"holds": holds}))
    }
    .await
    .into()
}

async fn begin_write(path: &str) -> Result<SqliteConnection, AppError> {
    let mut conn = db::open_writer(path).await?;
    db::begin_immediate(&mut conn).await?;
    Ok(conn)
}

async fn finish<T>(
    conn: &mut SqliteConnection,
    result: Result<T, AppError>,
) -> Result<T, AppError> {
    match result {
        Ok(value) => {
            db::commit(conn).await?;
            Ok(value)
        }
        Err(e) => {
            db::rollback(conn).await?;
            Err(e)
        }
    }
}

/// Open a read snapshot, or `None` when the database or its ledger tables do not exist yet.
async fn open_read(path: &str) -> Result<Option<SqliteConnection>, AppError> {
    if !Path::new(path).try_exists()? {
        return Ok(None);
    }
    let mut conn = db::open_reader(path).await?;
    if db::version(&mut conn).await? < BUS_SCHEMA_VERSION {
        return Ok(None);
    }
    Ok(Some(conn))
}

async fn append(conn: &mut SqliteConnection, add: &Append) -> Result<Value, AppError> {
    let entry = &add.entry;
    if let Some(request_id) = &add.request_id
        && let Some(stored) = replayed(conn, request_id, entry).await?
    {
        return Ok(stored);
    }
    let occurrence: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM ledger_entries \
         WHERE ts_epoch = ? AND ts = ? AND route = ? AND status = ? AND text = ? AND extra = ?",
    )
    .bind(entry.ts_epoch)
    .bind(&entry.ts)
    .bind(entry.route())
    .bind(&entry.status)
    .bind(&entry.text)
    .bind(&entry.extra)
    .fetch_one(&mut *conn)
    .await?;
    let id: i64 = sqlx::query_scalar(
        "INSERT INTO ledger_entries \
         (ts, ts_epoch, from_agent, to_agent, route, status, text, pr, extra, source, dedup_hash, request_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
    )
    .bind(&entry.ts)
    .bind(entry.ts_epoch)
    .bind(&entry.from)
    .bind(&entry.to)
    .bind(entry.route())
    .bind(&entry.status)
    .bind(&entry.text)
    .bind(entry.pr)
    .bind(&entry.extra)
    .bind(&add.source)
    .bind(entry.dedup_hash(occurrence))
    .bind(&add.request_id)
    .fetch_one(&mut *conn)
    .await?;
    let effect = project(conn, add).await?;
    let mut reply = entry.to_json();
    reply["id"] = json!(id);
    reply["request_id"] = json!(add.request_id);
    reply["inserted"] = json!(true);
    reply["effect"] = effect;
    Ok(reply)
}

/// The row already stored under `request_id`, or a conflict if it holds a different message.
async fn replayed(
    conn: &mut SqliteConnection,
    request_id: &str,
    entry: &Entry,
) -> Result<Option<Value>, AppError> {
    let Some(row) = sqlx::query(
        "SELECT id, ts, ts_epoch, from_agent, to_agent, route, status, text, pr, extra, source, request_id \
         FROM ledger_entries WHERE request_id = ?",
    )
    .bind(request_id)
    .fetch_optional(&mut *conn)
    .await?
    else {
        return Ok(None);
    };
    let same = row.get::<String, _>("route") == entry.route()
        && row.get::<String, _>("status") == entry.status
        && row.get::<String, _>("text") == entry.text
        && row.get::<String, _>("extra") == entry.extra
        && row.get::<Option<i64>, _>("pr") == entry.pr;
    if !same {
        return Err(AppError::Conflict(format!(
            "request_id {request_id} was already used for a different message"
        )));
    }
    let mut stored = entry_json(&row);
    stored["inserted"] = json!(false);
    stored["effect"] = Value::Null;
    Ok(Some(stored))
}

/// Apply the table projection of a newly inserted ledger row.
async fn project(conn: &mut SqliteConnection, add: &Append) -> Result<Value, AppError> {
    let entry = &add.entry;
    match entry.status.as_str() {
        "PR-OWNER" => {
            let Some(pr) = entry.pr else {
                return Ok(json!({"skipped": "PR-OWNER needs a PR number"}));
            };
            sqlx::query(
                "INSERT INTO pr_owners (pr, owner, host, session_id, updated_at, note) \
                 VALUES (?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(pr) DO UPDATE SET \
                   host = CASE WHEN excluded.host != '' OR excluded.owner != pr_owners.owner \
                               THEN excluded.host ELSE pr_owners.host END, \
                   session_id = CASE WHEN excluded.session_id != '' OR excluded.owner != pr_owners.owner \
                               THEN excluded.session_id ELSE pr_owners.session_id END, \
                   owner = excluded.owner, \
                   updated_at = excluded.updated_at, \
                   note = excluded.note",
            )
            .bind(pr)
            .bind(&entry.from)
            .bind(&add.host)
            .bind(&add.session_id)
            .bind(entry.ts_epoch)
            .bind(&entry.text)
            .execute(&mut *conn)
            .await?;
            Ok(json!({"pr_owner": {"pr": pr, "owner": entry.from}}))
        }
        "STACK-TAKEN" | "STACK-GRANT" | "STACK-WANTED" | "STACK-FREE" => {
            project_stack(conn, add).await
        }
        _ => Ok(Value::Null),
    }
}

async fn project_stack(conn: &mut SqliteConnection, add: &Append) -> Result<Value, AppError> {
    let entry = &add.entry;
    let host = if add.host.is_empty() {
        host_in_text(&entry.text)
    } else {
        Some(add.host.clone())
    };
    let Some(host) = host else {
        return Ok(json!({"skipped": "no pat-dev host in the row"}));
    };
    let workers: Vec<&str> = if entry.status == "STACK-GRANT" {
        entry
            .to
            .split(',')
            .filter(|w| !matches!(*w, "all" | "main"))
            .collect()
    } else if entry.from == "main" && entry.status != "STACK-FREE" {
        Vec::new()
    } else {
        vec![entry.from.as_str()]
    };
    let task = entry.pr.map(|pr| format!("#{pr}")).unwrap_or_default();
    let mut slots = Vec::with_capacity(workers.len());
    for worker in workers {
        let slot = if entry.status == "STACK-FREE" {
            workflow_store::release_stack_slot(conn, &host, worker, entry.ts_epoch).await?
        } else {
            workflow_store::request_stack_slot(
                conn,
                &host,
                worker,
                &task,
                add.priority,
                entry.ts_epoch,
            )
            .await?
        };
        slots.push(slot);
    }
    Ok(json!({"stack": slots}))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OwnerSeedMode {
    Skip,
    Seed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrailingLinePolicy {
    RequireNewline,
    AllowEofLine,
}

#[derive(Debug)]
struct TsvScan {
    lines: usize,
    entries: Vec<Value>,
    has_pr_owner: bool,
    end_offset: u64,
    tail_hash: [u8; 32],
    seen: HashMap<[u8; 32], i64>,
}

struct IncrementalImport {
    key: (PathBuf, PathBuf),
    mode: &'static str,
    scan: TsvScan,
    next_cursor: FileCursor,
}

enum IncrementalPlan {
    Unchanged { offset: u64 },
    Import(Box<IncrementalImport>),
}

async fn import_waiting_tsv_incremental_inner(
    db_path: &str,
    tsv_path: &str,
    source: &str,
) -> Result<Value, AppError> {
    let source_label = normalize_import_source(source);
    let db_buf = PathBuf::from(db_path);
    let tsv_buf = PathBuf::from(tsv_path);
    let plan = tokio::task::spawn_blocking(move || prepare_incremental_scan(&db_buf, &tsv_buf))
        .await
        .map_err(io::Error::other)??;
    match plan {
        IncrementalPlan::Unchanged { offset } => Ok(json!({
            "path": tsv_path,
            "source": source_label,
            "mode": "unchanged",
            "skipped_unchanged": true,
            "lines": 0,
            "parsed": 0,
            "skipped": 0,
            "inserted": 0,
            "duplicates": 0,
            "owners_seeded": 0,
            "offset": offset,
        })),
        IncrementalPlan::Import(plan) => {
            let IncrementalImport {
                key,
                mode,
                scan,
                mut next_cursor,
            } = *plan;
            let parsed = scan.entries.len();
            let (inserted, owners_seeded) = if scan.entries.is_empty() {
                (0, 0)
            } else {
                let seed_mode = if scan.has_pr_owner {
                    OwnerSeedMode::Seed
                } else {
                    OwnerSeedMode::Skip
                };
                let mut conn = begin_write(db_path).await?;
                let result =
                    import_entries(&mut conn, &scan.entries, &source_label, seed_mode).await;
                finish(&mut conn, result).await?
            };
            #[cfg(unix)]
            if let Ok(db_meta) = fs::metadata(db_path) {
                next_cursor.db_dev = db_meta.dev();
                next_cursor.db_ino = db_meta.ino();
            }
            let offset = next_cursor.byte_offset;
            IMPORT_CURSORS
                .lock()
                .expect("import cursor mutex poisoned")
                .insert(key, next_cursor);
            Ok(json!({
                "path": tsv_path,
                "source": source_label,
                "mode": mode,
                "skipped_unchanged": false,
                "lines": scan.lines,
                "parsed": parsed,
                "skipped": scan.lines.saturating_sub(parsed),
                "inserted": inserted,
                "duplicates": u64::try_from(parsed).unwrap_or(u64::MAX).saturating_sub(inserted),
                "owners_seeded": owners_seeded,
                "offset": offset,
            }))
        }
    }
}

fn format_waiting_tsv_export(rows: &[SqliteRow]) -> (String, HashMap<[u8; 32], i64>) {
    let mut body = String::new();
    let mut seen: HashMap<[u8; 32], i64> = HashMap::new();
    for row in rows {
        let ts: String = row.get("ts");
        let route: String = row.get("route");
        let status: String = row.get("status");
        let text: String = row.get("text");
        let extra: String = row.get("extra");
        let entry_line = format!("{ts}\t{route}\t{status}\t{text}\t{extra}");
        let key: [u8; 32] = Sha256::digest(entry_line.as_bytes()).into();
        *seen.entry(key).or_insert(0) += 1;
        let tsv_extra = if extra.is_empty() { "-" } else { &extra };
        let _ = writeln!(body, "{ts}\t{route}\t{status}\t{text}\t{tsv_extra}");
    }
    (body, seen)
}

fn build_cursor_for_written_file(
    db_path: &Path,
    out_path: &Path,
    body: &[u8],
    seen: HashMap<[u8; 32], i64>,
) -> io::Result<((PathBuf, PathBuf), FileCursor)> {
    let meta = fs::metadata(out_path)?;
    let key = (canonical_or_owned(db_path), canonical_or_owned(out_path));
    #[cfg(unix)]
    let (dev, ino) = (meta.dev(), meta.ino());
    #[cfg(unix)]
    let (db_dev, db_ino) = fs::metadata(db_path).map_or((0, 0), |m| (m.dev(), m.ino()));
    let cursor = FileCursor {
        #[cfg(unix)]
        dev,
        #[cfg(unix)]
        ino,
        #[cfg(unix)]
        db_dev,
        #[cfg(unix)]
        db_ino,
        modified: meta.modified().ok(),
        byte_offset: u64::try_from(body.len()).unwrap_or(meta.len()),
        tail_hash: fingerprint_slice(body),
        seen,
    };
    Ok((key, cursor))
}

fn fingerprint_slice(bytes: &[u8]) -> [u8; 32] {
    let start = bytes.len().saturating_sub(TAIL_FINGERPRINT_BYTES);
    Sha256::digest(&bytes[start..]).into()
}

fn fingerprint_tail(file: &mut File, end_offset: u64) -> io::Result<[u8; 32]> {
    let window = u64::try_from(TAIL_FINGERPRINT_BYTES).unwrap_or(512);
    let start = end_offset.saturating_sub(window);
    let len = usize::try_from(end_offset - start).unwrap_or(TAIL_FINGERPRINT_BYTES);
    file.seek(SeekFrom::Start(start))?;
    let mut buf = vec![0_u8; len];
    file.read_exact(&mut buf)?;
    Ok(Sha256::digest(&buf).into())
}

fn cursor_tail_matches(tsv_path: &Path, cursor: &FileCursor) -> io::Result<bool> {
    let mut file = File::open(tsv_path)?;
    let actual = fingerprint_tail(&mut file, cursor.byte_offset)?;
    Ok(actual == cursor.tail_hash)
}

fn normalize_import_source(source: &str) -> String {
    let trimmed = fold(source);
    if trimmed.is_empty() {
        "waiting.tsv".to_owned()
    } else {
        trimmed
    }
}

fn canonical_or_owned(path: &Path) -> PathBuf {
    if let Ok(canon) = fs::canonicalize(path) {
        return canon;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name())
        && let Ok(canon_parent) = fs::canonicalize(parent)
    {
        return canon_parent.join(name);
    }
    path.to_path_buf()
}

fn prepare_incremental_scan(db_path: &Path, tsv_path: &Path) -> io::Result<IncrementalPlan> {
    let meta = fs::metadata(tsv_path)?;
    let file_len = meta.len();
    let modified = meta.modified().ok();
    #[cfg(unix)]
    let (dev, ino) = (meta.dev(), meta.ino());
    #[cfg(unix)]
    let (db_dev, db_ino) = fs::metadata(db_path).map_or((0, 0), |m| (m.dev(), m.ino()));

    let key = (canonical_or_owned(db_path), canonical_or_owned(tsv_path));
    let prior = IMPORT_CURSORS
        .lock()
        .expect("import cursor mutex poisoned")
        .get(&key)
        .cloned();

    let same_identity = prior.as_ref().is_some_and(|cursor| {
        #[cfg(unix)]
        {
            cursor.dev == dev
                && cursor.ino == ino
                && cursor.db_dev == db_dev
                && cursor.db_ino == db_ino
        }
        #[cfg(not(unix))]
        {
            let _ = cursor;
            true
        }
    });

    let tail_ok = prior.as_ref().is_some_and(|cursor| {
        same_identity
            && file_len >= cursor.byte_offset
            && cursor_tail_matches(tsv_path, cursor).unwrap_or(false)
    });

    if let Some(cursor) = prior.as_ref()
        && tail_ok
        && file_len == cursor.byte_offset
        && modified == cursor.modified
    {
        return Ok(IncrementalPlan::Unchanged {
            offset: cursor.byte_offset,
        });
    }

    let (mode, start_offset, prior_seen) = if let Some(cursor) = prior
        && tail_ok
        && file_len > cursor.byte_offset
    {
        ("incremental", cursor.byte_offset, cursor.seen)
    } else {
        ("full", 0, HashMap::new())
    };

    let mut scan = read_tsv_slice(
        tsv_path,
        start_offset,
        prior_seen,
        TrailingLinePolicy::RequireNewline,
    )?;
    let next_cursor = FileCursor {
        #[cfg(unix)]
        dev,
        #[cfg(unix)]
        ino,
        #[cfg(unix)]
        db_dev,
        #[cfg(unix)]
        db_ino,
        modified,
        byte_offset: scan.end_offset,
        tail_hash: scan.tail_hash,
        seen: std::mem::take(&mut scan.seen),
    };
    Ok(IncrementalPlan::Import(Box::new(IncrementalImport {
        key,
        mode,
        scan,
        next_cursor,
    })))
}

fn read_tsv_slice(
    tsv_path: &Path,
    start_offset: u64,
    mut seen: HashMap<[u8; 32], i64>,
    policy: TrailingLinePolicy,
) -> io::Result<TsvScan> {
    let mut file = File::open(tsv_path)?;
    if start_offset > 0 {
        file.seek(SeekFrom::Start(start_offset))?;
    }
    let mut reader = BufReader::new(file);
    let mut pos = start_offset;
    let mut line_buf = String::new();
    let mut lines = 0_usize;
    let mut entries = Vec::new();
    let mut has_pr_owner = false;

    loop {
        line_buf.clear();
        let bytes_read = reader.read_line(&mut line_buf)?;
        if bytes_read == 0 {
            break;
        }
        let has_newline = line_buf.ends_with('\n');
        if !has_newline && matches!(policy, TrailingLinePolicy::RequireNewline) {
            // Incomplete trailing line without '\n': stop before it so the cursor stays at `pos`
            // and the next cycle reads the completed line once flushed.
            break;
        }
        let bytes_u64 = u64::try_from(bytes_read).unwrap_or(u64::MAX);
        pos = pos.saturating_add(bytes_u64);
        if line_buf.trim().is_empty() {
            continue;
        }
        lines = lines.saturating_add(1);
        let parsed = parse_waiting_tsv(&line_buf)
            .into_iter()
            .next()
            .and_then(|row| Entry::from_legacy(&row));
        if let Some(entry) = parsed {
            if entry.status == "PR-OWNER" {
                has_pr_owner = true;
            }
            let key: [u8; 32] = Sha256::digest(entry.line().as_bytes()).into();
            let occurrence = seen.entry(key).or_insert(0);
            let mut value = entry.to_json();
            value["hash"] = json!(entry.dedup_hash(*occurrence));
            *occurrence += 1;
            entries.push(value);
        }
    }

    let mut file = reader.into_inner();
    let tail_hash = fingerprint_tail(&mut file, pos)?;
    Ok(TsvScan {
        lines,
        entries,
        has_pr_owner,
        end_offset: pos,
        tail_hash,
        seen,
    })
}

async fn import_entries(
    conn: &mut SqliteConnection,
    entries: &[Value],
    source: &str,
    seed_mode: OwnerSeedMode,
) -> Result<(u64, u64), AppError> {
    let mut inserted = 0_u64;
    for chunk in entries.chunks(IMPORT_BATCH_SIZE) {
        let batch = serde_json::to_string(chunk)?;
        let added = sqlx::query(
            "INSERT INTO ledger_entries \
             (ts, ts_epoch, from_agent, to_agent, route, status, text, pr, extra, source, dedup_hash) \
             SELECT json_extract(value, '$.ts'), json_extract(value, '$.ts_epoch'), \
                    json_extract(value, '$.from'), json_extract(value, '$.to'), \
                    json_extract(value, '$.route'), json_extract(value, '$.status'), \
                    json_extract(value, '$.text'), json_extract(value, '$.pr'), \
                    json_extract(value, '$.extra'), ?2, json_extract(value, '$.hash') \
             FROM json_each(?1) WHERE true \
             ON CONFLICT(dedup_hash) DO NOTHING",
        )
        .bind(batch)
        .bind(source)
        .execute(&mut *conn)
        .await?
        .rows_affected();
        inserted = inserted.saturating_add(added);
    }
    let seeded = if matches!(seed_mode, OwnerSeedMode::Seed) && inserted > 0 {
        sqlx::query(
            "INSERT INTO pr_owners (pr, owner, host, session_id, updated_at, note) \
             SELECT e.pr, e.from_agent, '', '', e.ts_epoch, e.text FROM ledger_entries AS e \
             WHERE e.status = 'PR-OWNER' AND e.pr IS NOT NULL \
               AND NOT EXISTS (SELECT 1 FROM ledger_entries AS n \
                               WHERE n.status = 'PR-OWNER' AND n.pr = e.pr \
                                 AND (n.ts_epoch > e.ts_epoch OR (n.ts_epoch = e.ts_epoch AND n.id > e.id))) \
             ON CONFLICT(pr) DO UPDATE SET owner = excluded.owner, host = '', session_id = '', \
               updated_at = excluded.updated_at, note = excluded.note \
             WHERE excluded.updated_at > pr_owners.updated_at",
        )
        .execute(&mut *conn)
        .await?
        .rows_affected()
    } else {
        0
    };
    Ok((inserted, seeded))
}

fn normalize_train_state(raw: &str) -> Result<&'static str, AppError> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "queued" | "enqueue" | "go" => Ok("queued"),
        "waiting" | "wait" => Ok("waiting"),
        "running" => Ok("running"),
        "merged" => Ok("merged"),
        "failed" => Ok("failed"),
        "dropped" | "drop" => Ok("dropped"),
        _ => Err(AppError::Invalid(
            "state must be queued, waiting, running, merged, failed, or dropped".into(),
        )),
    }
}

fn is_terminal_train_state(state: &str) -> bool {
    matches!(state, "merged" | "dropped" | "failed")
}

async fn set_train_state_tx(
    conn: &mut SqliteConnection,
    pr: i64,
    target: &'static str,
    by: Option<&str>,
    note: Option<&str>,
    now_secs: i64,
) -> Result<Value, AppError> {
    if matches!(target, "queued" | "running") {
        let hold: Option<String> =
            sqlx::query_scalar("SELECT reason FROM owner_holds WHERE pr = ?")
                .bind(pr)
                .fetch_optional(&mut *conn)
                .await?;
        if let Some(reason) = hold {
            return Err(AppError::Conflict(format!(
                "PR #{pr} is on owner hold: {reason}"
            )));
        }
    }
    let current = sqlx::query("SELECT position, state FROM train_queue WHERE pr = ?")
        .bind(pr)
        .fetch_optional(&mut *conn)
        .await?;
    let note_text = note_of(note);
    let by_text = note_of(by);
    let prev_state = current.as_ref().map(|row| row.get::<String, _>("state"));

    match prev_state.as_deref() {
        None if is_terminal_train_state(target) => {
            return Err(AppError::NotFound(format!("PR #{pr} is not in the train")));
        }
        Some(prev) if is_terminal_train_state(prev) && target != "queued" => {
            return Err(AppError::Conflict(format!(
                "cannot transition PR #{pr} from terminal state '{prev}' to '{target}'; re-enqueue to queued first"
            )));
        }
        _ => {}
    }

    let keep_position = current.as_ref().and_then(|row| {
        let st = row.get::<String, _>("state");
        (!is_terminal_train_state(&st)).then(|| row.get::<i64, _>("position"))
    });

    let position = match keep_position {
        Some(pos) => pos,
        None => {
            sqlx::query_scalar("SELECT COALESCE(MAX(position), 0) + 1 FROM train_queue")
                .fetch_one(&mut *conn)
                .await?
        }
    };

    if current.is_some() {
        sqlx::query(
            "UPDATE train_queue SET position = ?1, state = ?2, updated_at = ?3, \
               added_by = CASE WHEN ?4 != '' THEN ?4 ELSE added_by END, \
               note = CASE WHEN ?5 != '' THEN ?5 ELSE note END \
             WHERE pr = ?6",
        )
        .bind(position)
        .bind(target)
        .bind(now_secs)
        .bind(&by_text)
        .bind(&note_text)
        .bind(pr)
        .execute(&mut *conn)
        .await?;
    } else {
        sqlx::query(
            "INSERT INTO train_queue (pr, position, state, added_by, added_at, updated_at, note) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)",
        )
        .bind(pr)
        .bind(position)
        .bind(target)
        .bind(&by_text)
        .bind(now_secs)
        .bind(&note_text)
        .execute(&mut *conn)
        .await?;
    }

    Ok(json!({
        "pr": pr,
        "position": position,
        "state": target,
        "previous_state": prev_state,
        "changed": prev_state.as_deref() != Some(target),
    }))
}

async fn enqueue(
    conn: &mut SqliteConnection,
    pr: i64,
    input: &TrainInput,
    now: i64,
) -> Result<Value, AppError> {
    let hold: Option<String> = sqlx::query_scalar("SELECT reason FROM owner_holds WHERE pr = ?")
        .bind(pr)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(reason) = hold {
        return Err(AppError::Conflict(format!(
            "PR #{pr} is on owner hold: {reason}"
        )));
    }
    let current = sqlx::query("SELECT position, state FROM train_queue WHERE pr = ?")
        .bind(pr)
        .fetch_optional(&mut *conn)
        .await?;
    if let Some(row) = current.as_ref() {
        let state = row.get::<String, _>("state");
        if matches!(state.as_str(), "queued" | "running") {
            return Ok(json!({
                "pr": pr,
                "position": row.get::<i64, _>("position"),
                "state": state,
                "enqueued": false,
            }));
        }
    }
    let position: i64 = match current.as_ref() {
        Some(row) if row.get::<String, _>("state") == "waiting" => row.get::<i64, _>("position"),
        _ => {
            sqlx::query_scalar("SELECT COALESCE(MAX(position), 0) + 1 FROM train_queue")
                .fetch_one(&mut *conn)
                .await?
        }
    };
    sqlx::query(
        "INSERT INTO train_queue (pr, position, state, added_by, added_at, updated_at, note) \
         VALUES (?, ?, 'queued', ?, ?, ?, ?) \
         ON CONFLICT(pr) DO UPDATE SET position = excluded.position, state = 'queued', \
           added_by = CASE WHEN excluded.added_by != '' THEN excluded.added_by ELSE train_queue.added_by END, \
           added_at = CASE WHEN train_queue.state = 'waiting' THEN train_queue.added_at ELSE excluded.added_at END, \
           updated_at = excluded.updated_at, \
           note = CASE WHEN excluded.note != '' THEN excluded.note ELSE train_queue.note END",
    )
    .bind(pr)
    .bind(position)
    .bind(note_of(input.by.as_deref()))
    .bind(now)
    .bind(now)
    .bind(note_of(input.note.as_deref()))
    .execute(&mut *conn)
    .await?;
    Ok(json!({"pr": pr, "position": position, "state": "queued", "enqueued": true}))
}

fn decide_verdict(pr: i64, head: Option<&str>, rows: &[SqliteRow]) -> Value {
    let verdicts: Vec<Value> = rows
        .iter()
        .filter_map(|row| {
            let from: String = row.get("from_agent");
            let status: String = row.get("status");
            let text: String = row.get("text");
            let (decision, sha) = parse_verdict_row(pr, &from, &status, &text)?;
            Some(json!({
                "id": row.get::<i64, _>("id"),
                "ts": row.get::<String, _>("ts"),
                "from": from,
                "from_agent": from,
                "status": status,
                "decision": decision,
                "verdict": decision,
                "sha": sha,
                "text": text,
            }))
        })
        .collect();
    let newest = verdicts.first();
    let matched = newest.filter(|v| match v["decision"].as_str() {
        Some("CHANGES") => true,
        Some("APPROVE") => match head {
            None => true,
            Some(head) => v["sha"]
                .as_str()
                .is_some_and(|sha| head.starts_with(sha) || sha.starts_with(head)),
        },
        _ => false,
    });
    json!({
        "pr": pr,
        "head_sha": head,
        "verdict": matched.map_or("NONE", |v| v["decision"].as_str().unwrap_or("NONE")),
        "sha": matched.and_then(|v| v["sha"].as_str()),
        "from_agent": matched.and_then(|v| v["from"].as_str()),
        "ts": matched.and_then(|v| v["ts"].as_str()),
        "text": matched.and_then(|v| v["text"].as_str()),
        "entry": matched,
        "latest": newest,
    })
}

/// Strip a leading `VERDICT ` or `REVIEW ` prefix (with 1+ whitespace) matching `review_verdict.py`.
fn strip_leading_verdict_prefix(raw: &str) -> &str {
    let s = raw.trim_start();
    for prefix in ["VERDICT", "REVIEW"] {
        if let Some(after) = s.strip_prefix(prefix)
            && after
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_whitespace)
        {
            return after.trim_start();
        }
    }
    s
}

/// Parse one ledger row for `pr` using the exact rules of `review_verdict.py`.
fn parse_verdict_row(
    pr: i64,
    sender: &str,
    status: &str,
    text: &str,
) -> Option<(&'static str, Option<String>)> {
    match status {
        "VERDICT" => {}
        "REVIEW" if sender_starts_with_reviewer_prefix(sender) => {}
        _ => return None,
    }
    let segment = select_verdict_segment(pr, sender, text)?;
    let decision = parse_verdict_decision(segment, pr)?;
    let sha = parse_verdict_sha(segment, pr);
    Some((decision, sha))
}

fn sender_starts_with_reviewer_prefix(sender: &str) -> bool {
    let bytes = sender.as_bytes();
    bytes.len() >= 2 && bytes[0] == b'R' && bytes[1].is_ascii_digit()
}

/// Match `^R<pr>(?:[a-z][a-z0-9]*)?$`, avoiding `R30240` matching PR 3024.
fn sender_matches_pr(sender: &str, pr: i64) -> bool {
    let Some(rest) = sender.strip_prefix('R') else {
        return false;
    };
    let digits_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits_len == 0 || pr_number(&rest[..digits_len]) != Some(pr) {
        return false;
    }
    rest[digits_len..]
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
}

/// Select the verdict header (or multi-PR `;`-separated segment) for `pr`, or `None` when the
/// row does not target `pr`.
///
/// Mirrors live `review_verdict.py`: strips leading `VERDICT `/`REVIEW ` first, rejects any body
/// whose leading `#<other_pr>` names a different PR before splitting on `;`, then splits on `;`
/// when the row passes that gate.
fn select_verdict_segment<'a>(pr: i64, sender: &str, text: &'a str) -> Option<&'a str> {
    let body = strip_leading_verdict_prefix(text.trim());
    let lead_pr = leading_pr(body);
    if lead_pr.is_some_and(|other| other != pr) {
        return None;
    }
    if lead_pr != Some(pr) && !sender_matches_pr(sender, pr) {
        return None;
    }
    let head = body.split_once(": ").map_or(body, |(h, _)| h);
    if head.contains(';')
        && let Some(part) = head.split(';').find(|seg| mentions_pr(seg, pr))
    {
        return Some(part.trim());
    }
    Some(head)
}

/// Match a leading `(?:(?:APPROVE|CHANGES)\s+)?#<pr>\b` at the start of `raw`.
fn leading_pr(raw: &str) -> Option<i64> {
    let mut s = raw.trim_start();
    for kw in ["APPROVE", "CHANGES"] {
        if let Some(after) = s.strip_prefix(kw)
            && after
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_whitespace)
        {
            s = after.trim_start();
            break;
        }
    }
    let rest = s.strip_prefix('#')?;
    let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digits == 0 {
        return None;
    }
    let boundary_ok = rest
        .as_bytes()
        .get(digits)
        .is_none_or(|&b| !is_word_byte(b));
    if boundary_ok {
        pr_number(&rest[..digits])
    } else {
        None
    }
}

fn mentions_pr(text: &str, pr: i64) -> bool {
    let needle = format!("#{pr}");
    let bytes = text.as_bytes();
    text.match_indices(&needle).any(|(idx, _)| {
        bytes
            .get(idx + needle.len())
            .is_none_or(|&b| !is_word_byte(b))
    })
}

fn parse_verdict_decision(segment: &str, pr: i64) -> Option<&'static str> {
    let bytes = segment.as_bytes();
    let mut word_match: Option<(usize, &'static str)> = None;
    for kw in ["APPROVE", "CHANGES"] {
        for (idx, _) in segment.match_indices(kw) {
            let before_ok = idx == 0 || !is_word_byte(bytes[idx - 1]);
            let after_ok = bytes.get(idx + kw.len()).is_none_or(|&b| !is_word_byte(b));
            if before_ok && after_ok && word_match.is_none_or(|(best, _)| idx < best) {
                word_match = Some((idx, kw));
            }
        }
    }
    if let Some((_, decision)) = word_match {
        return Some(decision);
    }
    if has_short_approve(segment, pr) {
        return Some("APPROVE");
    }
    None
}

/// Match `#<pr>\s+A\b`, the compact approval shorthand accepted by `review_verdict.py`.
fn has_short_approve(segment: &str, pr: i64) -> bool {
    let needle = format!("#{pr}");
    let bytes = segment.as_bytes();
    segment.match_indices(&needle).any(|(idx, _)| {
        let mut cursor = idx + needle.len();
        let ws = bytes[cursor..]
            .iter()
            .take_while(|b| b.is_ascii_whitespace())
            .count();
        if ws == 0 {
            return false;
        }
        cursor += ws;
        bytes.get(cursor) == Some(&b'A') && bytes.get(cursor + 1).is_none_or(|&b| !is_word_byte(b))
    })
}

/// Parse an 8–40 char lower-case hex SHA using `review_verdict.py`'s three patterns in order:
/// 1. `(?:\bat\s+|@)([0-9a-f]{8,40})\b`
/// 2. `(?:\b(?:APPROVE|CHANGES)|#<pr>\s+A)\s+([0-9a-f]{8,40})\b`
/// 3. `#<pr>\s+([0-9a-f]{8,40})\b`
fn parse_verdict_sha(segment: &str, pr: i64) -> Option<String> {
    find_at_or_sign_sha(segment)
        .or_else(|| find_decision_or_short_sha(segment, pr))
        .or_else(|| find_pr_sha(segment, pr))
}

fn find_at_or_sign_sha(segment: &str) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut best: Option<(usize, String)> = None;
    for (idx, _) in segment.match_indices('@') {
        if let Some(sha) = take_sha_prefix(&segment[idx + 1..])
            && best.as_ref().is_none_or(|(pos, _)| idx < *pos)
        {
            best = Some((idx, sha));
        }
    }
    for (idx, _) in segment.match_indices("at") {
        let before_ok = idx == 0 || !is_word_byte(bytes[idx - 1]);
        if !before_ok {
            continue;
        }
        let after = &segment[idx + 2..];
        let trimmed = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if trimmed.len() == after.len() {
            continue;
        }
        if let Some(sha) = take_sha_prefix(trimmed)
            && best.as_ref().is_none_or(|(pos, _)| idx < *pos)
        {
            best = Some((idx, sha));
        }
    }
    best.map(|(_, sha)| sha)
}

fn find_decision_or_short_sha(segment: &str, pr: i64) -> Option<String> {
    let bytes = segment.as_bytes();
    let mut best: Option<(usize, String)> = None;
    for kw in ["APPROVE", "CHANGES"] {
        for (idx, _) in segment.match_indices(kw) {
            let before_ok = idx == 0 || !is_word_byte(bytes[idx - 1]);
            if !before_ok {
                continue;
            }
            let after = &segment[idx + kw.len()..];
            let trimmed = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
            if trimmed.len() == after.len() {
                continue;
            }
            if let Some(sha) = take_sha_prefix(trimmed)
                && best.as_ref().is_none_or(|(pos, _)| idx < *pos)
            {
                best = Some((idx, sha));
            }
        }
    }
    let needle = format!("#{pr}");
    for (idx, _) in segment.match_indices(&needle) {
        let after_pr = &segment[idx + needle.len()..];
        let after_ws1 = after_pr.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if after_ws1.len() == after_pr.len() {
            continue;
        }
        let Some(after_a) = after_ws1.strip_prefix('A') else {
            continue;
        };
        let after_ws2 = after_a.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if after_ws2.len() == after_a.len() {
            continue;
        }
        if let Some(sha) = take_sha_prefix(after_ws2)
            && best.as_ref().is_none_or(|(pos, _)| idx < *pos)
        {
            best = Some((idx, sha));
        }
    }
    best.map(|(_, sha)| sha)
}

fn find_pr_sha(segment: &str, pr: i64) -> Option<String> {
    let needle = format!("#{pr}");
    for (idx, _) in segment.match_indices(&needle) {
        let after = &segment[idx + needle.len()..];
        let trimmed = after.trim_start_matches(|c: char| c.is_ascii_whitespace());
        if trimmed.len() == after.len() {
            continue;
        }
        if let Some(sha) = take_sha_prefix(trimmed) {
            return Some(sha);
        }
    }
    None
}

fn take_sha_prefix(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let hex_len = bytes.iter().take_while(|&&b| is_lower_hex(b)).count();
    if !(8..=40).contains(&hex_len) {
        return None;
    }
    if bytes.get(hex_len).is_some_and(|&b| is_word_byte(b)) {
        return None;
    }
    Some(s[..hex_len].to_owned())
}

fn is_word_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn entry_json(row: &SqliteRow) -> Value {
    json!({
        "id": row.get::<i64, _>("id"),
        "ts": row.get::<String, _>("ts"),
        "ts_epoch": row.get::<i64, _>("ts_epoch"),
        "from": row.get::<String, _>("from_agent"),
        "to": row.get::<String, _>("to_agent"),
        "route": row.get::<String, _>("route"),
        "status": row.get::<String, _>("status"),
        "text": row.get::<String, _>("text"),
        "pr": row.get::<Option<i64>, _>("pr"),
        "extra": row.get::<String, _>("extra"),
        "source": row.get::<String, _>("source"),
        "request_id": row.get::<Option<String>, _>("request_id"),
    })
}

fn stack_row(input: &StackInput, status: &str) -> LedgerAddInput {
    let host = input.host.trim();
    let note = input.note.as_deref().unwrap_or_default().trim();
    let pr = input.pr.map(|pr| format!(" #{pr}")).unwrap_or_default();
    LedgerAddInput {
        from: input.worker.clone(),
        to: "main".into(),
        status: status.into(),
        text: format!("{host}{pr} {note}").trim_end().to_owned(),
        pr: input.pr,
        host: Some(host.to_owned()),
        priority: input.priority.clone(),
        ..LedgerAddInput::default()
    }
}

/// Validate one agent name: no whitespace, `->` or commas, at most 64 characters.
fn agent(raw: &str, field: &str) -> Result<String, AppError> {
    let name = raw.trim();
    if name.is_empty()
        || name.chars().count() > MAX_AGENT_CHARS
        || name.contains("->")
        || name.chars().any(|c| c.is_whitespace() || c == ',')
    {
        return Err(AppError::Invalid(format!(
            "{field} must be an agent name without spaces, commas or '->'"
        )));
    }
    Ok(name.to_owned())
}

fn status_token(raw: &str) -> Result<String, AppError> {
    let status = raw.trim().to_ascii_uppercase();
    if status.is_empty()
        || status.len() > MAX_STATUS_CHARS
        || !status
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    {
        return Err(AppError::Invalid(
            "status must be one word of letters, digits, '-' or '_'".into(),
        ));
    }
    Ok(status)
}

fn positive_pr(pr: i64) -> Result<i64, AppError> {
    if pr > 0 {
        Ok(pr)
    } else {
        Err(AppError::Invalid("pr must be a positive number".into()))
    }
}

/// Fold tabs and line breaks to spaces so a value cannot break the TSV export.
fn fold(raw: &str) -> String {
    raw.replace(['\t', '\r', '\n'], " ").trim().to_owned()
}

fn note_of(raw: Option<&str>) -> String {
    fold(raw.unwrap_or_default())
}

fn filter(raw: Option<&str>) -> Option<&str> {
    raw.map(str::trim).filter(|s| !s.is_empty())
}

fn pr_number(raw: &str) -> Option<i64> {
    if raw.is_empty() || !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse().ok().filter(|pr| *pr > 0)
}

/// The first `#<digits>` in `text` that is not followed by a letter or digit.
fn pr_in_text(text: &str) -> Option<i64> {
    text.match_indices('#').find_map(|(at, _)| {
        let rest = &text[at + 1..];
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let ends = rest[digits..]
            .chars()
            .next()
            .is_none_or(|c| !c.is_ascii_alphanumeric());
        if ends {
            pr_number(&rest[..digits])
        } else {
            None
        }
    })
}

/// The first word starting with `pat-dev`, such as `pat-dev3` or `pat-dev3-ts`.
fn host_in_text(text: &str) -> Option<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
        .find(|word| word.starts_with("pat-dev"))
        .map(|word| word.trim_end_matches('-').to_owned())
}

fn is_lower_hex(b: u8) -> bool {
    b.is_ascii_digit() || (b'a'..=b'f').contains(&b)
}

fn lock_timeout_from_env() -> Duration {
    std::env::var("COORD_LOCK_TIMEOUT")
        .ok()
        .and_then(|raw| raw.trim().parse::<f64>().ok())
        .filter(|secs| secs.is_finite() && (0.001..=86_400.0).contains(secs))
        .map_or(
            Duration::from_secs(DEFAULT_LOCK_TIMEOUT_SECS),
            Duration::from_secs_f64,
        )
}

/// Acquire an exclusive OS advisory lock on `lock_path` by polling `File::try_lock()` until
/// `timeout` expires.
fn acquire_file_lock(lock_path: &Path, timeout: Duration) -> io::Result<File> {
    if let Some(parent) = lock_path.parent().filter(|p| !p.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    let file = File::options().create(true).append(true).open(lock_path)?;
    let deadline = Instant::now() + timeout;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(TryLockError::WouldBlock) => {
                let now = Instant::now();
                if now >= deadline {
                    return Err(io::Error::new(
                        io::ErrorKind::TimedOut,
                        format!(
                            "timed out after {}ms waiting for lock {}",
                            timeout.as_millis(),
                            lock_path.display()
                        ),
                    ));
                }
                let remaining = deadline.saturating_duration_since(now);
                std::thread::sleep(LOCK_POLL_INTERVAL.min(remaining));
            }
            Err(TryLockError::Error(err)) => return Err(err),
        }
    }
}

/// Replace `out` with `body` atomically, holding a bounded exclusive advisory `flock` on
/// `lock_path` when supplied.
fn replace_file_locked(
    out: &Path,
    body: &[u8],
    lock_path: Option<&Path>,
    timeout: Duration,
) -> io::Result<()> {
    let _lock_guard = match lock_path {
        Some(lp) => Some(acquire_file_lock(lp, timeout)?),
        None => None,
    };
    replace_file(out, body)
}

/// Replace `out` with `body` through a sibling temporary file and one `rename`.
fn replace_file(out: &Path, body: &[u8]) -> io::Result<()> {
    let dir = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let name = out.file_name().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidInput, "output path has no file name")
    })?;
    let temp = dir.join(format!(
        ".{}.{}.tmp",
        name.to_string_lossy(),
        uuid::Uuid::new_v4().simple()
    ));
    let result = write_then_rename(&temp, out, dir, body);
    if result.is_err() {
        // The rename did not happen, so the temporary file is the only thing to clean up.
        let _ = fs::remove_file(&temp);
    }
    result
}

fn write_then_rename(temp: &Path, out: &Path, dir: &Path, body: &[u8]) -> io::Result<()> {
    let mut file = File::create_new(temp)?;
    file.write_all(body)?;
    file.sync_all()?;
    drop(file);
    fs::rename(temp, out)?;
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn verdict_reads_decision_and_sha_matching_review_verdict_py() {
        assert_eq!(
            parse_verdict_row(
                3003,
                "R3003",
                "VERDICT",
                "APPROVE #3003 a1b2c3d4: release notes mention CHANGES"
            ),
            Some(("APPROVE", Some("a1b2c3d4".into())))
        );
        assert_eq!(
            parse_verdict_row(
                3003,
                "R3003",
                "VERDICT",
                "CHANGES #3003 at deadbeef0: fix it"
            ),
            Some(("CHANGES", Some("deadbeef0".into())))
        );
        assert_eq!(
            parse_verdict_row(3024, "R3024", "REVIEW", "APPROVE #3024 @394ad4c4: clean"),
            Some(("APPROVE", Some("394ad4c4".into())))
        );
        assert_eq!(
            parse_verdict_row(3024, "W3024", "REVIEW", "APPROVE #3024 @394ad4c4: clean"),
            None,
            "REVIEW only counts from R<digit> senders"
        );
        assert_eq!(
            parse_verdict_row(
                3001,
                "R-batch",
                "VERDICT",
                "#3001 A abc12345; #3002 A def67890: both clean"
            ),
            Some(("APPROVE", Some("abc12345".into())))
        );
        assert_eq!(
            parse_verdict_row(
                3002,
                "R-batch",
                "VERDICT",
                "#3001 A abc12345; #3002 A def67890: both clean"
            ),
            None,
            "leading #3001 rejects PR 3002 before splitting on ';', matching review_verdict.py"
        );
        assert_eq!(
            parse_verdict_row(
                3024,
                "W9",
                "VERDICT",
                "VERDICT CHANGES #3024 at abc12345: broken"
            ),
            Some(("CHANGES", Some("abc12345".into()))),
            "strips leading VERDICT prefix before matching #<pr>"
        );
        assert_eq!(
            parse_verdict_row(
                3024,
                "R3024",
                "VERDICT",
                "REVIEW APPROVE #3024 @394ad4c4: clean"
            ),
            Some(("APPROVE", Some("394ad4c4".into()))),
            "strips leading REVIEW prefix before matching #<pr>"
        );
        assert_eq!(
            parse_verdict_row(
                3024,
                "R3024",
                "VERDICT",
                "APPROVE #3099 a1b2c3d4: wrong PR in body"
            ),
            None,
            "skip when body explicitly names a different leading PR"
        );
        assert_eq!(
            parse_verdict_row(3024, "R3024a", "VERDICT", "APPROVE a1b2c3d4: sender match"),
            Some(("APPROVE", Some("a1b2c3d4".into())))
        );
        assert_eq!(
            parse_verdict_row(3024, "R30240", "VERDICT", "APPROVE a1b2c3d4: different PR"),
            None
        );
        assert_eq!(
            parse_verdict_row(3003, "R3003", "VERDICT", "looks fine #3003"),
            None
        );
        assert_eq!(
            parse_verdict_row(3003, "R3003", "VERDICT", "APPROVE #3003"),
            Some(("APPROVE", None))
        );
    }

    #[test]
    fn pr_and_host_come_from_text() {
        assert_eq!(pr_in_text("re #3024: ok"), Some(3024));
        assert_eq!(pr_in_text("#30x then #31"), Some(31));
        assert_eq!(pr_in_text("no pr"), None);
        assert_eq!(
            host_in_text("took pat-dev3-ts for #1"),
            Some("pat-dev3-ts".into())
        );
        assert_eq!(host_in_text("free: pat-dev2."), Some("pat-dev2".into()));
        assert_eq!(host_in_text("nothing here"), None);
    }

    #[test]
    fn append_rejects_bad_names_and_folds_text() {
        let base = LedgerAddInput {
            from: "W1".into(),
            to: "main, pp".into(),
            status: "ack".into(),
            text: "line\tone\nline two".into(),
            ..LedgerAddInput::default()
        };
        let add = Append::parse(&base, 1_800_000_000).expect("valid input");
        assert_eq!(add.entry.to, "main,pp");
        assert_eq!(add.entry.status, "ACK");
        assert_eq!(add.entry.text, "line one line two");
        for bad in [
            LedgerAddInput {
                from: "a->b".into(),
                ..base.clone()
            },
            LedgerAddInput {
                from: "two words".into(),
                ..base.clone()
            },
            LedgerAddInput {
                to: "main,".into(),
                ..base.clone()
            },
            LedgerAddInput {
                status: "TWO WORDS".into(),
                ..base.clone()
            },
            LedgerAddInput {
                pr: Some(0),
                ..base.clone()
            },
            LedgerAddInput {
                priority: Some("urgent".into()),
                ..base
            },
        ] {
            assert!(
                Append::parse(&bad, 1).is_err(),
                "expected rejection for {bad:?}"
            );
        }
    }
}
