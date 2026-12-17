//! `SQLite` coordination ledger: the race-free replacement for the git-synced `waiting.tsv`.
//!
//! Every write runs in one `BEGIN IMMEDIATE` transaction on the coordinator database.
//! A `PR-OWNER` row updates `pr_owners`, and `STACK-*` rows update `stack_slots` (through
//! the slot owner, `workflow_store`) in the same transaction as the ledger insert, so the
//! projections cannot drift from the ledger. Legacy readers get `waiting.tsv` from
//! [`export_waiting_tsv_atomic`], which replaces the file with one `rename`.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use coord_domain::{LedgerRow, StackPriority, parse_waiting_tsv};
use serde::Deserialize;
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
const MAX_AGENT_CHARS: usize = 64;
const MAX_STATUS_CHARS: usize = 32;
const MAX_TEXT_BYTES: usize = 16 * 1024;
const MAX_REQUEST_ID_CHARS: usize = 128;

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

/// Decide a PR's review verdict from `VERDICT` ledger rows: `APPROVE`, `CHANGES` or `NONE`.
///
/// The newest verdict wins. With `head_sha`, only verdicts naming that commit count (either
/// SHA may be a prefix of the other); `latest` still reports the newest verdict for any commit.
pub async fn review_verdict(path: &str, pr: i64, head_sha: Option<&str>) -> Reply {
    async {
        let pr = positive_pr(pr)?;
        let head = head_sha
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|s| {
                let lower = s.to_ascii_lowercase();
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
                    "SELECT id, ts, from_agent, text FROM ledger_entries \
                     WHERE pr = ? AND status = 'VERDICT' ORDER BY ts_epoch DESC, id DESC",
                )
                .bind(pr)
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
    async {
        let source = PathBuf::from(tsv_path);
        let content = tokio::task::spawn_blocking(move || fs::read_to_string(source))
            .await
            .map_err(io::Error::other)??;
        let rows = parse_waiting_tsv(&content);
        let mut seen: HashMap<String, i64> = HashMap::new();
        let entries: Vec<Value> = rows
            .iter()
            .filter_map(Entry::from_legacy)
            .map(|entry| {
                let occurrence = seen.entry(entry.line()).or_insert(0);
                let mut value = entry.to_json();
                value["hash"] = json!(entry.dedup_hash(*occurrence));
                *occurrence += 1;
                value
            })
            .collect();
        let lines = content.lines().filter(|l| !l.trim().is_empty()).count();
        let parsed = entries.len();
        let mut conn = begin_write(path).await?;
        let result = import_entries(&mut conn, &entries).await;
        let (inserted, owners_seeded) = finish(&mut conn, result).await?;
        CommandReply::ok(&json!({
            "lines": lines,
            "parsed": parsed,
            "skipped": lines.saturating_sub(parsed),
            "inserted": inserted,
            "duplicates": u64::try_from(parsed).unwrap_or(u64::MAX).saturating_sub(inserted),
            "owners_seeded": owners_seeded,
        }))
    }
    .await
    .into()
}

/// Write the ledger as `waiting.tsv` (the newest `limit` rows, or all) through a sibling
/// temporary file and one `rename`, so readers see the old file or the new one, never a partial one.
///
/// Refuses to write when the ledger is empty, so a missed import cannot wipe the legacy file.
pub async fn export_waiting_tsv_atomic(path: &str, out_path: &str, limit: Option<i64>) -> Reply {
    async {
        if limit.is_some_and(|n| n < 1) {
            return Err(AppError::Invalid("limit must be positive".into()));
        }
        let Some(mut conn) = open_read(path).await? else {
            return Err(AppError::NotFound("the ledger bus is not initialised".into()));
        };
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
            return Err(AppError::Conflict(
                "the ledger is empty; import waiting.tsv before exporting".into(),
            ));
        }
        let mut body = String::new();
        for row in &rows {
            let extra: String = row.get("extra");
            let line = [
                row.get::<String, _>("ts"),
                row.get::<String, _>("route"),
                row.get::<String, _>("status"),
                row.get::<String, _>("text"),
                if extra.is_empty() { "-".to_owned() } else { extra },
            ]
            .join("\t");
            body.push_str(&line);
            body.push('\n');
        }
        let out = PathBuf::from(out_path);
        tokio::task::spawn_blocking(move || replace_file(&out, body.as_bytes()))
            .await
            .map_err(io::Error::other)??;
        CommandReply::ok(&json!({"path": out_path, "rows": rows.len()}))
    }
    .await
    .into()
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

/// Drop a queued or running PR from the merge train.
pub async fn train_drop(path: &str, input: &TrainInput) -> Reply {
    async {
        let pr = positive_pr(input.pr)?;
        let now = unix_seconds()?;
        let mut conn = begin_write(path).await?;
        let result = sqlx::query(
            "UPDATE train_queue SET state = 'dropped', updated_at = ?, \
               note = CASE WHEN ? != '' THEN ? ELSE note END \
             WHERE pr = ? AND state IN ('queued', 'running')",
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

/// List queued and running train entries in order, each marked `held` when an owner hold exists.
pub async fn train_list(path: &str) -> Reply {
    async {
        let rows = match open_read(path).await? {
            Some(mut conn) => sqlx::query(
                "SELECT t.pr, t.position, t.state, t.added_by, t.added_at, t.updated_at, t.note, \
                            h.reason AS hold_reason \
                     FROM train_queue AS t LEFT JOIN owner_holds AS h ON h.pr = t.pr \
                     WHERE t.state IN ('queued', 'running') ORDER BY t.position, t.pr",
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

async fn import_entries(
    conn: &mut SqliteConnection,
    entries: &[Value],
) -> Result<(u64, u64), AppError> {
    let batch = serde_json::to_string(entries)?;
    let inserted = sqlx::query(
        "INSERT INTO ledger_entries \
         (ts, ts_epoch, from_agent, to_agent, route, status, text, pr, extra, source, dedup_hash) \
         SELECT json_extract(value, '$.ts'), json_extract(value, '$.ts_epoch'), \
                json_extract(value, '$.from'), json_extract(value, '$.to'), \
                json_extract(value, '$.route'), json_extract(value, '$.status'), \
                json_extract(value, '$.text'), json_extract(value, '$.pr'), \
                json_extract(value, '$.extra'), 'waiting.tsv', json_extract(value, '$.hash') \
         FROM json_each(?) WHERE true \
         ON CONFLICT(dedup_hash) DO NOTHING",
    )
    .bind(batch)
    .execute(&mut *conn)
    .await?
    .rows_affected();
    let seeded = sqlx::query(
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
    .rows_affected();
    Ok((inserted, seeded))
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
    if let Some(row) = current
        && matches!(row.get::<String, _>("state").as_str(), "queued" | "running")
    {
        return Ok(json!({
            "pr": pr,
            "position": row.get::<i64, _>("position"),
            "state": row.get::<String, _>("state"),
            "enqueued": false,
        }));
    }
    let position: i64 =
        sqlx::query_scalar("SELECT COALESCE(MAX(position), 0) + 1 FROM train_queue")
            .fetch_one(&mut *conn)
            .await?;
    sqlx::query(
        "INSERT INTO train_queue (pr, position, state, added_by, added_at, updated_at, note) \
         VALUES (?, ?, 'queued', ?, ?, ?, ?) \
         ON CONFLICT(pr) DO UPDATE SET position = excluded.position, state = 'queued', \
           added_by = excluded.added_by, added_at = excluded.added_at, \
           updated_at = excluded.updated_at, note = excluded.note",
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
            let text: String = row.get("text");
            let (decision, sha) = read_verdict(&text)?;
            Some(json!({
                "id": row.get::<i64, _>("id"),
                "ts": row.get::<String, _>("ts"),
                "from": row.get::<String, _>("from_agent"),
                "decision": decision,
                "sha": sha,
                "text": text,
            }))
        })
        .collect();
    let matched = verdicts.iter().find(|v| match head {
        None => true,
        Some(head) => v["sha"]
            .as_str()
            .is_some_and(|sha| head.starts_with(sha) || sha.starts_with(head)),
    });
    json!({
        "pr": pr,
        "head_sha": head,
        "verdict": matched.map_or("NONE", |v| v["decision"].as_str().unwrap_or("NONE")),
        "entry": matched,
        "latest": verdicts.first(),
    })
}

/// Read `APPROVE`/`CHANGES` and an 8-40 character lower-case hex SHA from the part of a
/// verdict before `": "`, as in `APPROVE #3003 a1b2c3d4: release notes match prod`.
fn read_verdict(text: &str) -> Option<(&'static str, Option<String>)> {
    let head = text.split_once(": ").map_or(text, |(head, _)| head);
    let mut decision = None;
    let mut sha = None;
    for token in head.split(|c: char| !c.is_ascii_alphanumeric()) {
        match token {
            "APPROVE" if decision.is_none() => decision = Some("APPROVE"),
            "CHANGES" if decision.is_none() => decision = Some("CHANGES"),
            _ if sha.is_none()
                && (8..=40).contains(&token.len())
                && token.bytes().all(is_lower_hex) =>
            {
                sha = Some(token.to_owned());
            }
            _ => {}
        }
    }
    decision.map(|d| (d, sha))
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
    fn verdict_reads_decision_and_sha_before_the_colon() {
        assert_eq!(
            read_verdict("APPROVE #3003 a1b2c3d4: release notes mention CHANGES"),
            Some(("APPROVE", Some("a1b2c3d4".into())))
        );
        assert_eq!(
            read_verdict("CHANGES #3003 at deadbeef0: fix it"),
            Some(("CHANGES", Some("deadbeef0".into())))
        );
        assert_eq!(read_verdict("looks fine #3003"), None);
        assert_eq!(read_verdict("APPROVE #3003"), Some(("APPROVE", None)));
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
