//! `SQLite` store, importer, and read model for CI Journey budget readings and journal entries.
//!
//! This module is the single writer of `ci_budget_readings` and `ci_journey_entries`.
//! Runtime reads ([`read_ci_journey_view`], [`list_ci_journey`], [`get_ci_journey_entry`])
//! query `SQLite` exclusively and handle pre-v23 databases gracefully.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use coord_domain::{format_unix_iso_utc, parse_iso_utc_millis};
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use sqlx::SqliteConnection;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::legacy_import::resolve_project;

/// Minimum `PRAGMA user_version` containing `ci_budget_readings` and `ci_journey_entries`.
const MIN_CI_JOURNEY_SCHEMA_VERSION: i64 = 23;
/// Minimum `PRAGMA user_version` containing `ledger_entries`.
const MIN_LEDGER_SCHEMA_VERSION: i64 = 18;
/// UTC suffix matching the 07:30 `Asia/Bangkok` daily CI cutoff.
const DAILY_CUTOFF_SUFFIX: &str = "T00:30:00Z";
/// Allowed category values for `ci_journey_entries`.
const ALLOWED_CATEGORIES: [&str; 6] = [
    "record",
    "benchmark",
    "change",
    "decision",
    "incident",
    "note",
];
/// Maximum number of PR numbers extracted from a single imported Markdown section.
const MAX_EXTRACTED_PRS: usize = 20;

/// Whether [`import_from_sources`] scans `ledger_entries` for `CI-BUDGET` rows.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub enum LedgerImportMode {
    /// Do not scan `ledger_entries`.
    #[default]
    Skip,
    /// Parse `CI-BUDGET OK` / `CI-BUDGET RED` rows from `ledger_entries`.
    Include,
}

/// Input payload for recording or updating one CI budget reading.
#[derive(Debug, Clone)]
pub struct BudgetReadingInput {
    /// Optional explicit repository slug (`owner/repo`). Defaults via [`resolve_project`].
    pub project: Option<String>,
    /// Window end timestamp in strict UTC ISO-8601 (`YYYY-MM-DDTHH:MM:SSZ`).
    pub ended_at: String,
    /// Total runner minutes in the 24-hour window.
    pub runner_min: i64,
    /// Merged pull requests in the window.
    pub merged_prs: i64,
    /// Optional explicit minutes per merged PR; forced to `None` when `merged_prs == 0`.
    pub min_per_merged: Option<i64>,
    /// Percentage of runner time spent on cancelled jobs (`0.0..=100.0`).
    pub cancel_pct: f64,
    /// 90th-percentile backend queue wait in minutes (`>= 0.0`).
    pub backend_queue_p90: f64,
    /// Optional status (`OK` or `RED`). Defaults to `OK`.
    pub status: Option<String>,
    /// Optional writer source label (`cli`, `mcp`, `tsv`, `ledger`). Defaults to `cli`.
    pub source: Option<String>,
}

/// Input payload for recording or updating one structured CI journey note.
#[derive(Debug, Clone)]
pub struct JourneyEntryInput {
    /// Optional explicit repository slug (`owner/repo`). Defaults via [`resolve_project`].
    pub project: Option<String>,
    /// Optional calendar date (`YYYY-MM-DD`); empty for undated overview notes.
    pub entry_date: Option<String>,
    /// Non-empty section heading or note title.
    pub title: String,
    /// Non-empty note body (Markdown or plain text).
    pub body: String,
    /// Optional category (`record`, `benchmark`, `change`, `decision`, `incident`, `note`).
    pub category: Option<String>,
    /// Optional comma-separated PR numbers (e.g. `"2957,2960"` or `"#2957"`).
    pub prs: Option<String>,
    /// Optional task reference (e.g. `"WCOH1"` or `"W1591"`).
    pub task_id: Option<String>,
    /// Optional author label. Defaults to `"main"`.
    pub author: Option<String>,
    /// Optional deterministic deduplication key. Generated from `(project, date, title)` if omitted.
    pub dedup_key: Option<String>,
}

/// Source selection for [`import_from_sources`].
#[derive(Debug, Clone, Default)]
pub struct ImportSources<'a> {
    /// Optional explicit repository slug (`owner/repo`). Defaults via [`resolve_project`].
    pub project: Option<&'a str>,
    /// Optional path to a Markdown CI journey prose file to split and upsert.
    pub journal_md_path: Option<&'a Path>,
    /// Optional path to a 6-column tab-separated `ci-budget.tsv` file to upsert.
    pub budget_tsv_path: Option<&'a Path>,
    /// Whether to parse `CI-BUDGET OK` / `CI-BUDGET RED` rows from `ledger_entries`.
    pub ledger: LedgerImportMode,
}

#[derive(Debug, Clone)]
struct ValidatedReading {
    project: String,
    ended_at: String,
    runner_min: i64,
    merged_prs: i64,
    min_per_merged: Option<i64>,
    cancel_pct: f64,
    backend_queue_p90: f64,
    status: String,
    source: String,
}

#[derive(Debug, Clone)]
struct ValidatedEntry {
    project: String,
    entry_date: String,
    title: String,
    body: String,
    category: String,
    prs: String,
    task_id: String,
    author: String,
    dedup_key: String,
}

#[derive(Debug, sqlx::FromRow)]
struct ReadingRow {
    id: i64,
    project: String,
    ended_at: String,
    runner_min: i64,
    merged_prs: i64,
    min_per_merged: Option<i64>,
    cancel_pct: f64,
    backend_queue_p90: f64,
    status: String,
    source: String,
    recorded_at: i64,
}

#[derive(Debug, sqlx::FromRow)]
struct EntryRow {
    id: i64,
    project: String,
    entry_date: String,
    title: String,
    body: String,
    category: String,
    prs: String,
    task_id: String,
    author: String,
    dedup_key: String,
    created_at: i64,
    updated_at: i64,
}

#[derive(Debug, sqlx::FromRow)]
struct LedgerBudgetRow {
    status: String,
    text: String,
}

/// Upsert one validated CI budget reading into `ci_budget_readings` keyed by `(project, ended_at)`.
pub async fn record_budget_reading(
    db_path: &str,
    input: &BudgetReadingInput,
    now_secs: i64,
) -> Reply {
    record_budget_reading_inner(db_path, input, now_secs)
        .await
        .into()
}

/// Upsert one validated CI journey entry into `ci_journey_entries` keyed by `dedup_key`.
pub async fn add_journey_entry(db_path: &str, input: &JourneyEntryInput, now_secs: i64) -> Reply {
    add_journey_entry_inner(db_path, input, now_secs)
        .await
        .into()
}

/// Idempotently import CI budget readings and journal sections from TSV, `ledger_entries`,
/// and/or Markdown prose into `SQLite`.
pub async fn import_from_sources(
    db_path: &str,
    sources: &ImportSources<'_>,
    now_secs: i64,
) -> Reply {
    import_from_sources_inner(db_path, sources, now_secs)
        .await
        .into()
}

/// Read the complete CI journey payload (readings + structured notes) from `SQLite` for CLI/MCP.
pub async fn list_ci_journey(db_path: &str, project: Option<&str>) -> Reply {
    list_ci_journey_inner(db_path, project).await.into()
}

/// Read one CI journey note by primary key from `SQLite`.
pub async fn get_ci_journey_entry(db_path: &str, project: Option<&str>, id: i64) -> Reply {
    get_ci_journey_entry_inner(db_path, project, id)
        .await
        .into()
}

/// Read the `ciJourney` snapshot block for `/api/board` strictly from `SQLite`.
///
/// Returns `None` when the database does not exist, predates migration `0023_ci_journey.sql`,
/// or has no stored readings or notes for the resolved project.
pub async fn read_ci_journey_view(db_path: &str, project: Option<&str>) -> Option<Value> {
    let resolved = resolve_project(project);
    let (readings, entries) = load_project_rows(db_path, &resolved).await.ok()??;
    if readings.is_empty() && entries.is_empty() {
        return None;
    }
    Some(build_view_json(&readings, &entries))
}

async fn record_budget_reading_inner(
    db_path: &str,
    input: &BudgetReadingInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let valid = validate_reading(input)?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = async {
        upsert_reading(&mut conn, &valid, now_secs).await?;
        fetch_reading_by_end(&mut conn, &valid.project, &valid.ended_at).await
    }
    .await;
    match outcome {
        Ok(row) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&reading_detail_json(&row))
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn add_journey_entry_inner(
    db_path: &str,
    input: &JourneyEntryInput,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let valid = validate_entry(input)?;
    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = async {
        upsert_entry(&mut conn, &valid, now_secs).await?;
        fetch_entry_by_dedup(&mut conn, &valid.dedup_key).await
    }
    .await;
    match outcome {
        Ok(row) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&entry_detail_json(&row))
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn import_from_sources_inner(
    db_path: &str,
    sources: &ImportSources<'_>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let project = resolve_project(sources.project);
    let tsv_raw = match sources.budget_tsv_path {
        Some(path) => Some(fs::read_to_string(path)?),
        None => None,
    };
    let journal_raw = match sources.journal_md_path {
        Some(path) => Some(fs::read_to_string(path)?),
        None => None,
    };

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let outcome = run_import_tx(
        &mut conn,
        &project,
        tsv_raw.as_deref(),
        journal_raw.as_deref(),
        sources.ledger,
        now_secs,
    )
    .await;
    match outcome {
        Ok(summary) => {
            db::commit(&mut conn).await?;
            CommandReply::ok(&summary)
        }
        Err(err) => {
            db::rollback(&mut conn).await?;
            Err(err)
        }
    }
}

async fn run_import_tx(
    conn: &mut SqliteConnection,
    project: &str,
    tsv_raw: Option<&str>,
    journal_raw: Option<&str>,
    ledger_mode: LedgerImportMode,
    now_secs: i64,
) -> Result<Value, AppError> {
    let mut tsv_readings = 0_usize;
    let mut tsv_invalid = 0_usize;
    if let Some(raw) = tsv_raw {
        let (parsed, invalid) = parse_budget_tsv(raw, project);
        tsv_invalid = invalid;
        for reading in &parsed {
            upsert_reading(conn, reading, now_secs).await?;
            tsv_readings += 1;
        }
    }

    let mut ledger_readings = 0_usize;
    let mut ledger_invalid = 0_usize;
    if ledger_mode == LedgerImportMode::Include
        && db::version(conn).await? >= MIN_LEDGER_SCHEMA_VERSION
    {
        let rows: Vec<LedgerBudgetRow> = sqlx::query_as(
            "SELECT status, text FROM ledger_entries \
             WHERE status IN ('CI-BUDGET OK', 'CI-BUDGET RED', 'CI-BUDGET-OK', 'CI-BUDGET-RED') \
             ORDER BY id ASC",
        )
        .fetch_all(&mut *conn)
        .await?;
        for row in &rows {
            if let Some(reading) = parse_ledger_budget_row(project, &row.status, &row.text) {
                upsert_reading(conn, &reading, now_secs).await?;
                ledger_readings += 1;
            } else {
                ledger_invalid += 1;
            }
        }
    }

    let mut journal_entries = 0_usize;
    let mut journal_skipped = 0_usize;
    if let Some(raw) = journal_raw {
        let (sections, skipped) = parse_journal_markdown(raw, project);
        journal_skipped = skipped;
        for entry in &sections {
            upsert_entry(conn, entry, now_secs).await?;
            journal_entries += 1;
        }
    }

    Ok(json!({
        "project": project,
        "tsvReadings": tsv_readings,
        "tsvInvalid": tsv_invalid,
        "ledgerReadings": ledger_readings,
        "ledgerInvalid": ledger_invalid,
        "journalEntries": journal_entries,
        "journalSkipped": journal_skipped,
    }))
}

async fn list_ci_journey_inner(
    db_path: &str,
    project: Option<&str>,
) -> Result<CommandReply, AppError> {
    let resolved = resolve_project(project);
    let Some((readings, entries)) = load_project_rows(db_path, &resolved).await? else {
        return CommandReply::ok(&json!({
            "project": resolved,
            "budget": { "days": [], "other": [], "invalid": 0 },
            "entries": [],
            "journal": "",
        }));
    };
    let mut view = build_view_json(&readings, &entries);
    if let Some(obj) = view.as_object_mut() {
        obj.insert("project".to_owned(), json!(resolved));
    }
    CommandReply::ok(&view)
}

async fn get_ci_journey_entry_inner(
    db_path: &str,
    project: Option<&str>,
    id: i64,
) -> Result<CommandReply, AppError> {
    if id < 1 {
        return Err(AppError::Invalid("entry id must be positive".into()));
    }
    if !Path::new(db_path).try_exists()? {
        return Err(AppError::NotFound(format!("no ci journey entry {id}")));
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_CI_JOURNEY_SCHEMA_VERSION {
        return Err(AppError::NotFound(format!("no ci journey entry {id}")));
    }
    let resolved = resolve_project(project);
    let row: Option<EntryRow> = sqlx::query_as(
        "SELECT id, project, entry_date, title, body, category, prs, task_id, author, \
                dedup_key, created_at, updated_at \
         FROM ci_journey_entries WHERE project = ?1 AND id = ?2",
    )
    .bind(&resolved)
    .bind(id)
    .fetch_optional(&mut conn)
    .await?;
    let Some(entry) = row else {
        return Err(AppError::NotFound(format!("no ci journey entry {id}")));
    };
    CommandReply::ok(&entry_detail_json(&entry))
}

async fn load_project_rows(
    db_path: &str,
    project: &str,
) -> Result<Option<(Vec<ReadingRow>, Vec<EntryRow>)>, AppError> {
    if !Path::new(db_path).try_exists()? {
        return Ok(None);
    }
    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_CI_JOURNEY_SCHEMA_VERSION {
        return Ok(None);
    }
    let readings: Vec<ReadingRow> = sqlx::query_as(
        "SELECT id, project, ended_at, runner_min, merged_prs, min_per_merged, \
                cancel_pct, backend_queue_p90, status, source, recorded_at \
         FROM ci_budget_readings WHERE project = ?1 ORDER BY ended_at ASC",
    )
    .bind(project)
    .fetch_all(&mut conn)
    .await?;
    let entries: Vec<EntryRow> = sqlx::query_as(
        "SELECT id, project, entry_date, title, body, category, prs, task_id, author, \
                dedup_key, created_at, updated_at \
         FROM ci_journey_entries WHERE project = ?1 ORDER BY id ASC",
    )
    .bind(project)
    .fetch_all(&mut conn)
    .await?;
    Ok(Some((readings, entries)))
}

async fn upsert_reading(
    conn: &mut SqliteConnection,
    reading: &ValidatedReading,
    now_secs: i64,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO ci_budget_readings ( \
             project, ended_at, runner_min, merged_prs, min_per_merged, \
             cancel_pct, backend_queue_p90, status, source, recorded_at \
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
         ON CONFLICT(project, ended_at) DO UPDATE SET \
             runner_min = excluded.runner_min, \
             merged_prs = excluded.merged_prs, \
             min_per_merged = excluded.min_per_merged, \
             cancel_pct = excluded.cancel_pct, \
             backend_queue_p90 = excluded.backend_queue_p90, \
             status = excluded.status, \
             source = excluded.source, \
             recorded_at = excluded.recorded_at",
    )
    .bind(&reading.project)
    .bind(&reading.ended_at)
    .bind(reading.runner_min)
    .bind(reading.merged_prs)
    .bind(reading.min_per_merged)
    .bind(reading.cancel_pct)
    .bind(reading.backend_queue_p90)
    .bind(&reading.status)
    .bind(&reading.source)
    .bind(now_secs)
    .execute(conn)
    .await?;
    Ok(())
}

async fn fetch_reading_by_end(
    conn: &mut SqliteConnection,
    project: &str,
    ended_at: &str,
) -> Result<ReadingRow, AppError> {
    sqlx::query_as(
        "SELECT id, project, ended_at, runner_min, merged_prs, min_per_merged, \
                cancel_pct, backend_queue_p90, status, source, recorded_at \
         FROM ci_budget_readings WHERE project = ?1 AND ended_at = ?2",
    )
    .bind(project)
    .bind(ended_at)
    .fetch_one(conn)
    .await
    .map_err(AppError::from)
}

async fn upsert_entry(
    conn: &mut SqliteConnection,
    entry: &ValidatedEntry,
    now_secs: i64,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO ci_journey_entries ( \
             project, entry_date, title, body, category, prs, task_id, author, \
             dedup_key, created_at, updated_at \
         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11) \
         ON CONFLICT(dedup_key) DO UPDATE SET \
             project = excluded.project, \
             entry_date = excluded.entry_date, \
             title = excluded.title, \
             body = excluded.body, \
             category = excluded.category, \
             prs = excluded.prs, \
             task_id = excluded.task_id, \
             author = excluded.author, \
             updated_at = excluded.updated_at",
    )
    .bind(&entry.project)
    .bind(&entry.entry_date)
    .bind(&entry.title)
    .bind(&entry.body)
    .bind(&entry.category)
    .bind(&entry.prs)
    .bind(&entry.task_id)
    .bind(&entry.author)
    .bind(&entry.dedup_key)
    .bind(now_secs)
    .bind(now_secs)
    .execute(conn)
    .await?;
    Ok(())
}

async fn fetch_entry_by_dedup(
    conn: &mut SqliteConnection,
    dedup_key: &str,
) -> Result<EntryRow, AppError> {
    sqlx::query_as(
        "SELECT id, project, entry_date, title, body, category, prs, task_id, author, \
                dedup_key, created_at, updated_at \
         FROM ci_journey_entries WHERE dedup_key = ?1",
    )
    .bind(dedup_key)
    .fetch_one(conn)
    .await
    .map_err(AppError::from)
}

fn validate_reading(input: &BudgetReadingInput) -> Result<ValidatedReading, AppError> {
    let project = resolve_project(input.project.as_deref());
    let ended_at = validate_utc_iso_secs(&input.ended_at)?;
    if input.runner_min < 0 {
        return Err(AppError::Invalid("runner_min must be non-negative".into()));
    }
    if input.merged_prs < 0 {
        return Err(AppError::Invalid("merged_prs must be non-negative".into()));
    }
    let min_per_merged =
        compute_min_per_merged(input.runner_min, input.merged_prs, input.min_per_merged)?;
    if !input.cancel_pct.is_finite() || !(0.0..=100.0).contains(&input.cancel_pct) {
        return Err(AppError::Invalid(
            "cancel_pct must be finite and within 0..=100".into(),
        ));
    }
    if !input.backend_queue_p90.is_finite() || input.backend_queue_p90 < 0.0 {
        return Err(AppError::Invalid(
            "backend_queue_p90 must be finite and non-negative".into(),
        ));
    }
    let status = normalize_status(input.status.as_deref())?;
    let source = input
        .source
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("cli")
        .to_owned();
    Ok(ValidatedReading {
        project,
        ended_at,
        runner_min: input.runner_min,
        merged_prs: input.merged_prs,
        min_per_merged,
        cancel_pct: input.cancel_pct,
        backend_queue_p90: input.backend_queue_p90,
        status,
        source,
    })
}

fn compute_min_per_merged(
    runner_min: i64,
    merged_prs: i64,
    explicit: Option<i64>,
) -> Result<Option<i64>, AppError> {
    if let Some(val) = explicit
        && val < 0
    {
        return Err(AppError::Invalid(
            "min_per_merged must be non-negative".into(),
        ));
    }
    if merged_prs == 0 {
        return Ok(None);
    }
    if let Some(val) = explicit {
        return Ok(Some(val));
    }
    let num = i128::from(runner_min);
    let den = i128::from(merged_prs);
    let rounded = (num + den / 2) / den;
    let val =
        i64::try_from(rounded).map_err(|_| AppError::Invalid("min_per_merged overflow".into()))?;
    Ok(Some(val))
}

fn normalize_status(raw: Option<&str>) -> Result<String, AppError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok("OK".to_owned());
    };
    let upper = s.to_ascii_uppercase();
    if matches!(upper.as_str(), "OK" | "RED") {
        Ok(upper)
    } else {
        Err(AppError::Invalid(format!(
            "invalid status '{s}': expected OK or RED"
        )))
    }
}

fn validate_entry(input: &JourneyEntryInput) -> Result<ValidatedEntry, AppError> {
    let project = resolve_project(input.project.as_deref());
    let entry_date = match input.entry_date.as_deref().map(str::trim) {
        None | Some("") => String::new(),
        Some(raw) => validate_iso_date(raw)?,
    };
    let title = input.title.trim();
    if title.is_empty() {
        return Err(AppError::Invalid("title must not be empty".into()));
    }
    let body = input.body.trim();
    if body.is_empty() {
        return Err(AppError::Invalid("body must not be empty".into()));
    }
    let category = normalize_category(input.category.as_deref())?;
    let prs = normalize_prs(input.prs.as_deref().unwrap_or_default());
    let task_id = input.task_id.as_deref().map_or("", str::trim).to_owned();
    let author = input
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("main")
        .to_owned();
    let dedup_key = match input
        .dedup_key
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(explicit) => explicit.to_owned(),
        None => entry_dedup_key(&project, &entry_date, title),
    };
    Ok(ValidatedEntry {
        project,
        entry_date,
        title: title.to_owned(),
        body: body.to_owned(),
        category,
        prs,
        task_id,
        author,
        dedup_key,
    })
}

fn normalize_category(raw: Option<&str>) -> Result<String, AppError> {
    let Some(s) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok("note".to_owned());
    };
    let lower = s.to_ascii_lowercase();
    if ALLOWED_CATEGORIES.contains(&lower.as_str()) {
        Ok(lower)
    } else {
        Err(AppError::Invalid(format!(
            "invalid category '{s}': expected {}",
            ALLOWED_CATEGORIES.join(", ")
        )))
    }
}

fn validate_utc_iso_secs(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let valid_shape = bytes.len() == 20
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && bytes[10] == b'T'
        && bytes[13] == b':'
        && bytes[16] == b':'
        && bytes[19] == b'Z'
        && [0, 1, 2, 3, 5, 6, 8, 9, 11, 12, 14, 15, 17, 18]
            .iter()
            .all(|&idx| bytes[idx].is_ascii_digit());
    if !valid_shape {
        return Err(AppError::Invalid(format!(
            "invalid ended_at '{trimmed}': expected YYYY-MM-DDTHH:MM:SSZ"
        )));
    }
    let Some(ms) = parse_iso_utc_millis(trimmed) else {
        return Err(AppError::Invalid(format!(
            "invalid UTC timestamp '{trimmed}'"
        )));
    };
    if format_unix_iso_utc(ms / 1_000) != trimmed {
        return Err(AppError::Invalid(format!(
            "non-canonical UTC timestamp '{trimmed}'"
        )));
    }
    Ok(trimmed.to_owned())
}

fn validate_iso_date(raw: &str) -> Result<String, AppError> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    let valid_shape = bytes.len() == 10
        && bytes[4] == b'-'
        && bytes[7] == b'-'
        && [0, 1, 2, 3, 5, 6, 8, 9]
            .iter()
            .all(|&idx| bytes[idx].is_ascii_digit());
    if !valid_shape {
        return Err(AppError::Invalid(format!(
            "invalid date '{trimmed}': expected YYYY-MM-DD"
        )));
    }
    let probe = format!("{trimmed}T00:00:00Z");
    if validate_utc_iso_secs(&probe).is_err() {
        return Err(AppError::Invalid(format!(
            "invalid calendar date '{trimmed}'"
        )));
    }
    Ok(trimmed.to_owned())
}

fn normalize_prs(raw: &str) -> String {
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::new();
    for part in raw.split(|c: char| c == ',' || c.is_whitespace()) {
        let digits = part.trim().trim_start_matches('#');
        if !digits.is_empty()
            && digits.len() <= 7
            && digits.bytes().all(|b| b.is_ascii_digit())
            && digits.parse::<u64>().is_ok_and(|n| n > 0)
            && seen.insert(digits.to_owned())
        {
            ordered.push(digits.to_owned());
        }
    }
    ordered.join(",")
}

fn entry_dedup_key(project: &str, entry_date: &str, title: &str) -> String {
    let normalized_title = normalize_key_text(title);
    let mut hasher = Sha256::new();
    hasher.update(b"ci_journey_entry\0");
    hasher.update(project.as_bytes());
    hasher.update(b"\0");
    hasher.update(entry_date.as_bytes());
    hasher.update(b"\0");
    hasher.update(normalized_title.as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("entry:{}", &digest[..32])
}

fn markdown_dedup_key(project: &str, title: &str, occurrence: usize) -> String {
    let normalized_title = normalize_key_text(title);
    let mut hasher = Sha256::new();
    hasher.update(b"ci_journey_md\0");
    hasher.update(project.as_bytes());
    hasher.update(b"\0");
    hasher.update(normalized_title.as_bytes());
    hasher.update(b"\0");
    hasher.update(occurrence.to_string().as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("md:{}", &digest[..32])
}

fn normalize_key_text(raw: &str) -> String {
    raw.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn parse_budget_tsv(raw: &str, project: &str) -> (Vec<ValidatedReading>, usize) {
    let mut by_end: BTreeMap<String, ValidatedReading> = BTreeMap::new();
    let mut invalid = 0_usize;
    for line in raw.lines() {
        let trimmed = line.trim_end_matches('\r');
        if trimmed.is_empty() {
            continue;
        }
        if let Some(reading) = parse_budget_tsv_line(trimmed, project) {
            by_end.insert(reading.ended_at.clone(), reading);
        } else {
            invalid += 1;
        }
    }
    (by_end.into_values().collect(), invalid)
}

fn parse_budget_tsv_line(line: &str, project: &str) -> Option<ValidatedReading> {
    let fields: Vec<&str> = line.split('\t').collect();
    let [end_s, min_s, merged_s, per_s, cancel_s, queue_s] = fields.as_slice() else {
        return None;
    };
    let ended_at = validate_utc_iso_secs(end_s).ok()?;
    let runner_min = parse_strict_uint(min_s)?;
    let merged_prs = parse_strict_uint(merged_s)?;
    let per_raw = parse_strict_uint(per_s)?;
    let cancel_pct = parse_strict_decimal(cancel_s)?;
    let backend_queue_p90 = parse_strict_decimal(queue_s)?;
    if cancel_pct > 100.0 {
        return None;
    }
    Some(ValidatedReading {
        project: project.to_owned(),
        ended_at,
        runner_min,
        merged_prs,
        min_per_merged: (merged_prs > 0).then_some(per_raw),
        cancel_pct,
        backend_queue_p90,
        status: "OK".to_owned(),
        source: "tsv".to_owned(),
    })
}

fn parse_ledger_budget_row(project: &str, status: &str, text: &str) -> Option<ValidatedReading> {
    let normalized_status = if status.trim().to_ascii_uppercase().ends_with("RED") {
        "RED"
    } else {
        "OK"
    };
    let rest = text.trim().strip_prefix("24h to ")?;
    let (end_s, rest) = rest.split_once(": ")?;
    let (min_s, rest) = rest.split_once(" runner-min, ")?;
    let (merged_s, rest) = rest.split_once(" merged, ")?;
    let (per_s, rest) = rest.split_once(" min/merged PR (target ")?;
    let (_target_per, rest) = rest.split_once("), cancelled ")?;
    let (cancel_s, rest) = rest.split_once("% (target ")?;
    let (_target_cancel, rest) = rest.split_once("), backend queue p90 ")?;
    let (queue_s, _tail) = rest.split_once(" min.")?;

    let ended_at = validate_utc_iso_secs(end_s).ok()?;
    let runner_min = parse_strict_uint(min_s)?;
    let merged_prs = parse_strict_uint(merged_s)?;
    let min_per_merged = if merged_prs == 0 {
        if matches!(per_s.trim(), "0" | "n/a" | "N/A" | "-" | "—")
            || parse_strict_uint(per_s).is_some()
        {
            None
        } else {
            return None;
        }
    } else {
        Some(parse_strict_uint(per_s)?)
    };
    let cancel_pct = parse_strict_decimal(cancel_s)?;
    let backend_queue_p90 = parse_strict_decimal(queue_s)?;
    if cancel_pct > 100.0 {
        return None;
    }

    Some(ValidatedReading {
        project: project.to_owned(),
        ended_at,
        runner_min,
        merged_prs,
        min_per_merged,
        cancel_pct,
        backend_queue_p90,
        status: normalized_status.to_owned(),
        source: "ledger".to_owned(),
    })
}

fn parse_strict_uint(raw: &str) -> Option<i64> {
    let s = raw.trim();
    if !(1..=10).contains(&s.len()) || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse::<i64>().ok()
}

fn parse_strict_decimal(raw: &str) -> Option<f64> {
    let s = raw.trim();
    let (whole, frac) = match s.split_once('.') {
        Some((w, f)) => (w, Some(f)),
        None => (s, None),
    };
    if !(1..=10).contains(&whole.len()) || !whole.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    if let Some(f) = frac
        && (!(1..=5).contains(&f.len()) || !f.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    let val = s.parse::<f64>().ok()?;
    (val.is_finite() && val >= 0.0).then_some(val)
}

fn parse_journal_markdown(raw: &str, project: &str) -> (Vec<ValidatedEntry>, usize) {
    let mut raw_sections: Vec<(String, String)> = Vec::new();
    let mut current_title: Option<String> = None;
    let mut current_lines: Vec<&str> = Vec::new();
    let mut in_fence = false;

    for raw_line in raw.lines() {
        let line = raw_line.trim_end_matches('\r');
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            in_fence = !in_fence;
            current_lines.push(line);
            continue;
        }
        if !in_fence && let Some(heading) = line.strip_prefix("## ") {
            flush_md_section(&mut raw_sections, current_title.take(), &mut current_lines);
            current_title = Some(heading.trim().to_owned());
            continue;
        }
        if !in_fence
            && current_title.is_none()
            && current_lines.iter().all(|l| l.trim().is_empty())
            && let Some(h1) = line.strip_prefix("# ")
        {
            current_title = Some(h1.trim().to_owned());
            current_lines.clear();
            continue;
        }
        current_lines.push(line);
    }
    flush_md_section(&mut raw_sections, current_title.take(), &mut current_lines);

    let mut entries = Vec::new();
    let mut skipped = 0_usize;
    let mut seen_counts: BTreeMap<String, usize> = BTreeMap::new();
    for (title, body) in raw_sections {
        if title.is_empty() || body.is_empty() {
            skipped += 1;
            continue;
        }
        let key_norm = normalize_key_text(&title);
        let occ = *seen_counts
            .entry(key_norm)
            .and_modify(|c| *c += 1)
            .or_insert(0);
        entries.push(build_markdown_entry(project, title, body, occ));
    }
    (entries, skipped)
}

fn flush_md_section(out: &mut Vec<(String, String)>, title: Option<String>, lines: &mut Vec<&str>) {
    let body = lines.join("\n").trim().to_owned();
    lines.clear();
    if body.is_empty() {
        return;
    }
    let resolved_title = title
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| "Overview".to_owned());
    out.push((resolved_title, body));
}

fn build_markdown_entry(
    project: &str,
    title: String,
    body: String,
    occurrence: usize,
) -> ValidatedEntry {
    let entry_date = extract_first_iso_date(&title)
        .or_else(|| extract_first_iso_date(body.lines().next().unwrap_or("")))
        .unwrap_or_default();
    let combined = format!("{title}\n{body}");
    let prs = extract_pr_numbers(&combined);
    let task_id = extract_first_task_id(&title)
        .or_else(|| extract_first_task_id(&body))
        .unwrap_or_default();
    let category = infer_category(&title, &body).to_owned();
    let dedup_key = markdown_dedup_key(project, &title, occurrence);
    ValidatedEntry {
        project: project.to_owned(),
        entry_date,
        title,
        body,
        category,
        prs,
        task_id,
        author: "main".to_owned(),
        dedup_key,
    }
}

fn extract_first_iso_date(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    if bytes.len() < 10 {
        return None;
    }
    for start in 0..=bytes.len() - 10 {
        let left_ok = start == 0 || !bytes[start - 1].is_ascii_digit();
        let right_ok = start + 10 == bytes.len() || !bytes[start + 10].is_ascii_digit();
        if left_ok
            && right_ok
            && bytes[start + 4] == b'-'
            && bytes[start + 7] == b'-'
            && let Some(slice) = text.get(start..start + 10)
            && let Ok(valid) = validate_iso_date(slice)
        {
            return Some(valid);
        }
    }
    None
}

fn extract_pr_numbers(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut seen = BTreeSet::new();
    let mut ordered = Vec::new();
    let mut i = 0;
    while i < bytes.len() && ordered.len() < MAX_EXTRACTED_PRS {
        if bytes[i] == b'#' && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let start = i + 1;
            let mut end = start;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let len = end - start;
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if (1..=7).contains(&len) && right_ok {
                let num = &text[start..end];
                if num.parse::<u64>().is_ok_and(|v| v > 0) && seen.insert(num.to_owned()) {
                    ordered.push(num.to_owned());
                }
            }
            i = end;
        } else {
            i += 1;
        }
    }
    ordered.join(",")
}

fn extract_first_task_id(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'W' && (i == 0 || !bytes[i - 1].is_ascii_alphanumeric()) {
            let mut end = i + 1;
            let mut letters = 0_usize;
            while end < bytes.len() && bytes[end].is_ascii_uppercase() && letters < 4 {
                end += 1;
                letters += 1;
            }
            let digit_start = end;
            while end < bytes.len() && bytes[end].is_ascii_digit() {
                end += 1;
            }
            let digits = end - digit_start;
            let right_ok = end == bytes.len() || !bytes[end].is_ascii_alphanumeric();
            if (1..=6).contains(&digits) && right_ok {
                return Some(text[i..end].to_owned());
            }
            i = end;
        } else {
            i += 1;
        }
    }
    None
}

fn infer_category(title: &str, body: &str) -> &'static str {
    let title_low = title.to_ascii_lowercase();
    if let Some(cat) = classify_keywords(&title_low) {
        return cat;
    }
    let body_prefix: String = body.chars().take(240).collect();
    classify_keywords(&body_prefix.to_ascii_lowercase()).unwrap_or("note")
}

fn classify_keywords(lower: &str) -> Option<&'static str> {
    if [
        "incident",
        "outage",
        "oom",
        "crash",
        "broken",
        "regression",
        "spike",
        "starvation",
        "red alert",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return Some("incident");
    }
    if ["decision", "policy", "target", "budget rule", "adr"]
        .iter()
        .any(|kw| lower.contains(kw))
    {
        return Some("decision");
    }
    if [
        "benchmark",
        "baseline",
        "profile",
        "timing",
        "p90",
        "p50",
        "runner-min",
        "measurement",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return Some("benchmark");
    }
    if [
        "change", "pr #", "merged", "fix", "feat", "split", "cache", "optimi", "shipped",
        "migrate", "remove",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return Some("change");
    }
    if [
        "record",
        "daily",
        "summary",
        "overview",
        "milestone",
        "snapshot",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        return Some("record");
    }
    None
}

fn build_view_json(readings: &[ReadingRow], entries: &[EntryRow]) -> Value {
    let mut days = Vec::new();
    let mut other = Vec::new();
    for row in readings {
        let item = reading_view_json(row);
        if row.ended_at.ends_with(DAILY_CUTOFF_SUFFIX) {
            days.push(item);
        } else {
            other.push(item);
        }
    }
    let entry_values: Vec<Value> = entries.iter().map(entry_view_json).collect();
    let journal = synthesize_journal_markdown(entries);
    json!({
        "budget": {
            "days": days,
            "other": other,
            "invalid": 0,
        },
        "entries": entry_values,
        "journal": journal,
    })
}

fn synthesize_journal_markdown(entries: &[EntryRow]) -> String {
    let mut out = String::new();
    for (idx, entry) in entries.iter().enumerate() {
        if idx > 0 {
            out.push_str("\n\n");
        }
        let _ = write!(out, "## {}\n\n{}", entry.title, entry.body);
    }
    out
}

fn reading_view_json(row: &ReadingRow) -> Value {
    json!({
        "end": row.ended_at,
        "minutes": row.runner_min,
        "merged": row.merged_prs,
        "perMerge": row.min_per_merged,
        "cancelled": row.cancel_pct,
        "queue": row.backend_queue_p90,
        "status": row.status,
    })
}

fn reading_detail_json(row: &ReadingRow) -> Value {
    json!({
        "id": row.id,
        "project": row.project,
        "end": row.ended_at,
        "minutes": row.runner_min,
        "merged": row.merged_prs,
        "perMerge": row.min_per_merged,
        "cancelled": row.cancel_pct,
        "queue": row.backend_queue_p90,
        "status": row.status,
        "source": row.source,
        "recordedAt": row.recorded_at,
    })
}

fn entry_view_json(row: &EntryRow) -> Value {
    json!({
        "id": row.id,
        "date": row.entry_date,
        "title": row.title,
        "body": row.body,
        "category": row.category,
        "prs": row.prs,
        "taskId": row.task_id,
        "author": row.author,
        "updatedAt": row.updated_at,
    })
}

fn entry_detail_json(row: &EntryRow) -> Value {
    json!({
        "id": row.id,
        "project": row.project,
        "date": row.entry_date,
        "title": row.title,
        "body": row.body,
        "category": row.category,
        "prs": row.prs,
        "taskId": row.task_id,
        "author": row.author,
        "dedupKey": row.dedup_key,
        "createdAt": row.created_at,
        "updatedAt": row.updated_at,
    })
}
