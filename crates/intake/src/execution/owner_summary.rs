//! `SQLite` store and query engine for the Scheduled Owner Summary Page (`06:00`, `12:00`, `21:00`
//! `Asia/Bangkok`, schema `coord.owner_summary.v1`).
//!
//! This module is the single writer of `owner_summaries`. Every public read returns cleanly even
//! before the database exists or before migration `0021_owner_summaries.sql` has run.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::path::Path;

use serde_json::{Map, Value, json};
use sqlx::SqliteConnection;

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
};

use super::legacy_import::DEFAULT_PROJECT;

/// Schema version tag emitted by owner summary payloads and read responses.
pub const OWNER_SUMMARY_SCHEMA_VERSION: &str = "coord.owner_summary.v1";

/// Maximum owner decisions allowed in a single summary edition.
const MAX_SUMMARY_DECISIONS: usize = 3;
/// Default number of matches returned by [`search_briefings`].
const DEFAULT_SEARCH_LIMIT: usize = 20;
/// Upper bound on matches returned by [`search_briefings`].
const MAX_SEARCH_LIMIT: usize = 100;
/// Minimum `PRAGMA user_version` that contains the `owner_summaries` table.
const MIN_OWNER_SUMMARIES_SCHEMA_VERSION: i64 = 21;
/// `Asia/Bangkok` fixed UTC offset (`+07:00`) in seconds.
const BANGKOK_OFFSET_SECS: i64 = 7 * 3600;
/// Seconds in one UTC/Bangkok civil day.
const SECS_PER_DAY: i64 = 86_400;
/// Maximum supported Unix timestamp (`9999-12-31T23:59:59+07:00`) so civil dates stay 4-digit.
const MAX_SUPPORTED_UNIX_SECS: i64 = 253_402_300_799 - BANGKOK_OFFSET_SECS;
/// Maximum byte length of an explicit `edition_id`.
const MAX_EDITION_ID_LEN: usize = 80;

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Desired read-acknowledgement state for an owner summary edition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SummaryReadState {
    /// Mark the edition as read at the current timestamp.
    Read,
    /// Clear the edition's read timestamp (`read_at = NULL`).
    Unread,
}

impl From<bool> for SummaryReadState {
    fn from(read: bool) -> Self {
        if read { Self::Read } else { Self::Unread }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SummarySlot {
    Morning,
    Midday,
    Evening,
}

impl SummarySlot {
    const ALL: [Self; 3] = [Self::Morning, Self::Midday, Self::Evening];

    fn parse(raw: &str) -> Result<Self, AppError> {
        match raw.trim() {
            "06:00" => Ok(Self::Morning),
            "12:00" => Ok(Self::Midday),
            "21:00" => Ok(Self::Evening),
            other => Err(AppError::Invalid(format!(
                "invalid slot '{other}': expected 06:00, 12:00, or 21:00"
            ))),
        }
    }

    const fn as_str(self) -> &'static str {
        match self {
            Self::Morning => "06:00",
            Self::Midday => "12:00",
            Self::Evening => "21:00",
        }
    }

    const fn compact(self) -> &'static str {
        match self {
            Self::Morning => "0600",
            Self::Midday => "1200",
            Self::Evening => "2100",
        }
    }

    const fn display(self) -> &'static str {
        match self {
            Self::Morning => "06:00 AM",
            Self::Midday => "12:00 PM",
            Self::Evening => "21:00 PM",
        }
    }

    const fn edition_kind(self) -> &'static str {
        match self {
            Self::Morning => "morning",
            Self::Midday => "midday",
            Self::Evening => "evening",
        }
    }

    const fn default_title(self) -> &'static str {
        match self {
            Self::Morning => "Morning Briefing",
            Self::Midday => "Midday Pulse",
            Self::Evening => "Evening Wrap-Up",
        }
    }

    const fn bkk_minutes(self) -> u16 {
        match self {
            Self::Morning => 6 * 60,
            Self::Midday => 12 * 60,
            Self::Evening => 21 * 60,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct CivilDate {
    year: i32,
    month: u8,
    day: u8,
}

impl CivilDate {
    fn parse(raw: &str) -> Result<Self, AppError> {
        let trimmed = raw.trim();
        let bytes = trimmed.as_bytes();
        if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
            return Err(AppError::Invalid(format!(
                "invalid date '{trimmed}': expected YYYY-MM-DD"
            )));
        }
        let year = parse_ascii_i32(&trimmed[0..4])
            .ok_or_else(|| AppError::Invalid(format!("invalid date year in '{trimmed}'")))?;
        let month = parse_ascii_u8(&trimmed[5..7])
            .ok_or_else(|| AppError::Invalid(format!("invalid date month in '{trimmed}'")))?;
        let day = parse_ascii_u8(&trimmed[8..10])
            .ok_or_else(|| AppError::Invalid(format!("invalid date day in '{trimmed}'")))?;
        if !(1..=12).contains(&month) || day == 0 || day > days_in_month(year, month) {
            return Err(AppError::Invalid(format!(
                "invalid calendar date '{trimmed}'"
            )));
        }
        Ok(Self { year, month, day })
    }

    fn format_iso(self) -> String {
        format!("{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }

    fn format_display(self) -> String {
        let weekday = WEEKDAYS[self.weekday_index()];
        let month = MONTHS[usize::from(self.month - 1)];
        format!("{weekday}, {} {month} {:04}", self.day, self.year)
    }

    fn format_short(self) -> String {
        let weekday = WEEKDAYS[self.weekday_index()];
        let month = MONTHS[usize::from(self.month - 1)];
        format!("{weekday} {} {month}", self.day)
    }

    fn weekday_index(self) -> usize {
        let days = days_from_civil(self.year, self.month, self.day);
        usize::try_from((days + 4).rem_euclid(7)).expect("rem_euclid(7) is in 0..7")
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct BangkokDateTime {
    date: CivilDate,
    hour: u8,
    minute: u8,
    second: u8,
}

impl BangkokDateTime {
    fn from_unix_secs(now_secs: i64) -> Result<Self, AppError> {
        if !(0..=MAX_SUPPORTED_UNIX_SECS).contains(&now_secs) {
            return Err(AppError::Invalid(
                "expected nonnegative Unix seconds within supported calendar range".into(),
            ));
        }
        let bkk_secs = now_secs + BANGKOK_OFFSET_SECS;
        let days = bkk_secs.div_euclid(SECS_PER_DAY);
        let secs_of_day = bkk_secs.rem_euclid(SECS_PER_DAY);
        let hour = u8::try_from(secs_of_day / 3600).expect("hour fits in u8");
        let minute = u8::try_from((secs_of_day % 3600) / 60).expect("minute fits in u8");
        let second = u8::try_from(secs_of_day % 60).expect("second fits in u8");
        Ok(Self {
            date: civil_from_days(days),
            hour,
            minute,
            second,
        })
    }

    fn iso_date(self) -> String {
        self.date.format_iso()
    }

    fn iso_timestamp(self) -> String {
        format!(
            "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}+07:00",
            self.date.year, self.date.month, self.date.day, self.hour, self.minute, self.second
        )
    }

    fn display_hhmm(self) -> String {
        format!("{:02}:{:02} BKK", self.hour, self.minute)
    }

    fn minutes_of_day(self) -> u16 {
        u16::from(self.hour) * 60 + u16::from(self.minute)
    }
}

#[derive(sqlx::FromRow)]
struct DaySummaryRow {
    edition_id: String,
    slot: String,
    status: String,
    shipped: i64,
    takeaway: String,
    body: String,
    read_at: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct CalendarSummaryRow {
    edition_id: String,
    date: String,
    slot: String,
    status: String,
    shipped: i64,
    takeaway: String,
    body: String,
    read_at: Option<i64>,
}

#[derive(sqlx::FromRow)]
struct SearchSummaryRow {
    edition_id: String,
    date: String,
    slot: String,
    takeaway: String,
    search_text: String,
    body: String,
    read_at: Option<i64>,
}

/// Validate and idempotently publish one scheduled owner summary edition (`06:00`, `12:00`,
/// or `21:00` `Asia/Bangkok`).
pub async fn publish_summary(db_path: &str, input_json: &str, now_secs: i64) -> Reply {
    publish_summary_inner(db_path, input_json, now_secs)
        .await
        .into()
}

/// Record a missed owner summary slot (`status = 'missed'`) with a short plain-English reason.
pub async fn record_missed_slot(
    db_path: &str,
    project: Option<&str>,
    date: &str,
    slot: &str,
    reason: &str,
    now_secs: i64,
) -> Reply {
    record_missed_slot_inner(db_path, project, date, slot, reason, now_secs)
        .await
        .into()
}

/// Fetch one day's owner summary slots, full editions, archive navigation dates, and today's
/// unread count (`GET /api/briefings`).
pub async fn get_day_briefings(
    db_path: &str,
    project: Option<&str>,
    date_opt: Option<&str>,
    now_secs: i64,
) -> Reply {
    get_day_briefings_inner(db_path, project, date_opt, now_secs)
        .await
        .into()
}

/// Fetch the month calendar slot status matrix (`GET /api/briefings/calendar`).
pub async fn get_calendar_month(
    db_path: &str,
    project: Option<&str>,
    month_opt: Option<&str>,
    now_secs: i64,
) -> Reply {
    get_calendar_month_inner(db_path, project, month_opt, now_secs)
        .await
        .into()
}

/// Search across published owner summaries by version, PR number, task ID, or keyword, or list
/// the latest published editions when `query` is empty (`GET /api/briefings/search`).
pub async fn search_briefings(
    db_path: &str,
    project: Option<&str>,
    query: &str,
    limit: Option<usize>,
) -> Reply {
    search_briefings_inner(db_path, project, query, limit)
        .await
        .into()
}

/// Update `read_at` for one published or missed summary edition (`POST /api/briefings/read`).
pub async fn set_summary_read(
    db_path: &str,
    edition_id: &str,
    state: SummaryReadState,
    now_secs: i64,
) -> Reply {
    set_summary_read_inner(db_path, edition_id, state, now_secs)
        .await
        .into()
}

async fn publish_summary_inner(
    db_path: &str,
    input_json: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let bkk_now = BangkokDateTime::from_unix_secs(now_secs)?;
    let parsed: Value = serde_json::from_str(input_json)?;
    let Value::Object(mut obj) = parsed else {
        return Err(AppError::Invalid(
            "summary payload must be a JSON object".into(),
        ));
    };

    let prepared = prepare_edition(&mut obj, bkk_now)?;
    let body = serde_json::to_string(&Value::Object(obj.clone()))?;

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = upsert_published_row(&mut conn, &prepared, &body, now_secs).await;
    match res {
        Ok(()) => db::commit(&mut conn).await?,
        Err(err) => {
            let _ = db::rollback(&mut conn).await;
            return Err(err);
        }
    }

    CommandReply::ok(&json!({
        "ok": true,
        "edition_id": prepared.edition_id,
        "project": prepared.project,
        "date": prepared.date,
        "slot": prepared.slot.as_str(),
        "status": "published",
        "shipped": prepared.shipped != 0,
        "published_at": now_secs,
        "edition": Value::Object(obj),
    }))
}

struct PreparedEdition {
    edition_id: String,
    project: String,
    date: String,
    slot: SummarySlot,
    shipped: i64,
    takeaway: String,
    search_text: String,
}

fn prepare_edition(
    obj: &mut Map<String, Value>,
    bkk_now: BangkokDateTime,
) -> Result<PreparedEdition, AppError> {
    let raw_date = obj
        .get("date")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::Invalid("missing required string field 'date'".into()))?;
    let civil_date = CivilDate::parse(raw_date)?;
    let date = civil_date.format_iso();

    let raw_slot = obj
        .get("slot")
        .and_then(Value::as_str)
        .ok_or_else(|| AppError::Invalid("missing required string field 'slot'".into()))?;
    let slot = SummarySlot::parse(raw_slot)?;

    let takeaway = obj
        .get("headline")
        .and_then(|h| h.get("takeaway"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AppError::Invalid("headline.takeaway must be a non-empty string".into()))?
        .to_owned();

    validate_decisions(obj)?;
    validate_schema_version(obj)?;

    let project = normalize_project(obj.get("project").and_then(Value::as_str));
    let edition_id = resolve_edition_id(obj, &date, slot)?;

    apply_edition_defaults(obj, &project, &edition_id, civil_date, slot, bkk_now);

    let shipped = i64::from(has_shipped_to_prod(obj));
    let search_text = build_search_text(obj, &edition_id, &date, slot, &takeaway);

    Ok(PreparedEdition {
        edition_id,
        project,
        date,
        slot,
        shipped,
        takeaway,
        search_text,
    })
}

fn validate_decisions(obj: &mut Map<String, Value>) -> Result<(), AppError> {
    match obj.get("decisions") {
        Some(Value::Array(items)) => {
            if items.len() > MAX_SUMMARY_DECISIONS {
                return Err(AppError::Invalid(format!(
                    "decisions may contain at most {MAX_SUMMARY_DECISIONS} items (got {})",
                    items.len()
                )));
            }
            Ok(())
        }
        Some(_) => Err(AppError::Invalid("decisions must be a JSON array".into())),
        None => {
            obj.insert("decisions".to_owned(), Value::Array(Vec::new()));
            Ok(())
        }
    }
}

fn validate_schema_version(obj: &mut Map<String, Value>) -> Result<(), AppError> {
    match obj.get("schema_version").and_then(Value::as_str) {
        None => {
            obj.insert(
                "schema_version".to_owned(),
                json!(OWNER_SUMMARY_SCHEMA_VERSION),
            );
            Ok(())
        }
        Some(raw) if raw.trim().is_empty() => {
            obj.insert(
                "schema_version".to_owned(),
                json!(OWNER_SUMMARY_SCHEMA_VERSION),
            );
            Ok(())
        }
        Some(raw) if raw.trim() == OWNER_SUMMARY_SCHEMA_VERSION => Ok(()),
        Some(other) => Err(AppError::Invalid(format!(
            "unsupported schema_version '{other}': expected '{OWNER_SUMMARY_SCHEMA_VERSION}'"
        ))),
    }
}

fn resolve_edition_id(
    obj: &Map<String, Value>,
    date: &str,
    slot: SummarySlot,
) -> Result<String, AppError> {
    let default_id = format!("{date}-{}", slot.compact());
    let Some(raw) = obj.get("edition_id").and_then(Value::as_str) else {
        return Ok(default_id);
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(default_id);
    }
    if trimmed.len() > MAX_EDITION_ID_LEN
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
    {
        return Err(AppError::Invalid(format!(
            "invalid edition_id '{trimmed}': use up to {MAX_EDITION_ID_LEN} ASCII letters, digits, '-', '_' or '.'"
        )));
    }
    Ok(trimmed.to_owned())
}

fn apply_edition_defaults(
    obj: &mut Map<String, Value>,
    project: &str,
    edition_id: &str,
    civil_date: CivilDate,
    slot: SummarySlot,
    bkk_now: BangkokDateTime,
) {
    obj.insert("project".to_owned(), json!(project));
    obj.insert("edition_id".to_owned(), json!(edition_id));
    obj.insert("date".to_owned(), json!(civil_date.format_iso()));
    obj.insert("slot".to_owned(), json!(slot.as_str()));

    set_default_str(obj, "date_display", &civil_date.format_display());
    set_default_str(obj, "date_short", &civil_date.format_short());
    set_default_str(obj, "slot_display", slot.display());
    set_default_str(obj, "edition_kind", slot.edition_kind());
    set_default_str(obj, "title", slot.default_title());
    set_default_str(obj, "published_at", &bkk_now.iso_timestamp());
    set_default_str(obj, "published_display", &bkk_now.display_hhmm());
    set_default_str(obj, "published_by", "Main Coordinator");

    if !obj.contains_key("risks") {
        obj.insert("risks".to_owned(), Value::Array(Vec::new()));
    }
    if !obj.contains_key("moved") {
        obj.insert(
            "moved".to_owned(),
            json!({
                "shipped_to_prod": [],
                "merged_ready": [],
                "notable_progress": []
            }),
        );
    }
}

fn set_default_str(obj: &mut Map<String, Value>, key: &str, value: &str) {
    let missing = obj
        .get(key)
        .and_then(Value::as_str)
        .is_none_or(|s| s.trim().is_empty());
    if missing {
        obj.insert(key.to_owned(), json!(value));
    }
}

fn has_shipped_to_prod(obj: &Map<String, Value>) -> bool {
    obj.get("moved")
        .and_then(|moved| moved.get("shipped_to_prod"))
        .and_then(Value::as_array)
        .is_some_and(|items| !items.is_empty())
}

async fn upsert_published_row(
    conn: &mut SqliteConnection,
    prepared: &PreparedEdition,
    body: &str,
    now_secs: i64,
) -> Result<(), AppError> {
    sqlx::query(
        "INSERT INTO owner_summaries (
             edition_id, project, date, slot, status, shipped, takeaway, search_text, body, published_at, read_at
         ) VALUES (?, ?, ?, ?, 'published', ?, ?, ?, ?, ?, NULL)
         ON CONFLICT(project, date, slot) DO UPDATE SET
             edition_id = excluded.edition_id,
             status = 'published',
             shipped = excluded.shipped,
             takeaway = excluded.takeaway,
             search_text = excluded.search_text,
             body = excluded.body,
             published_at = excluded.published_at,
             read_at = CASE
                 WHEN owner_summaries.status = 'published' AND owner_summaries.body = excluded.body
                 THEN owner_summaries.read_at
                 ELSE NULL
             END",
    )
    .bind(&prepared.edition_id)
    .bind(&prepared.project)
    .bind(&prepared.date)
    .bind(prepared.slot.as_str())
    .bind(prepared.shipped)
    .bind(&prepared.takeaway)
    .bind(&prepared.search_text)
    .bind(body)
    .bind(now_secs)
    .execute(conn)
    .await?;
    Ok(())
}

async fn record_missed_slot_inner(
    db_path: &str,
    project: Option<&str>,
    date: &str,
    slot: &str,
    reason: &str,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let _ = BangkokDateTime::from_unix_secs(now_secs)?;
    let civil_date = CivilDate::parse(date)?;
    let date_iso = civil_date.format_iso();
    let parsed_slot = SummarySlot::parse(slot)?;
    let trimmed_reason = reason.trim();
    if trimmed_reason.is_empty() {
        return Err(AppError::Invalid(
            "reason must be a non-empty string".into(),
        ));
    }

    let normalized_project = normalize_project(project);
    let edition_id = format!("{date_iso}-{}", parsed_slot.compact());
    let body = json!({ "reason": trimmed_reason }).to_string();
    let search_text = format!(
        "{date_iso} {} {edition_id} missed {trimmed_reason}",
        parsed_slot.as_str()
    )
    .to_ascii_lowercase();

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = sqlx::query(
        "INSERT INTO owner_summaries (
             edition_id, project, date, slot, status, shipped, takeaway, search_text, body, published_at, read_at
         ) VALUES (?, ?, ?, ?, 'missed', 0, ?, ?, ?, ?, NULL)
         ON CONFLICT(project, date, slot) DO UPDATE SET
             edition_id = excluded.edition_id,
             status = 'missed',
             shipped = 0,
             takeaway = excluded.takeaway,
             search_text = excluded.search_text,
             body = excluded.body,
             published_at = excluded.published_at,
             read_at = NULL",
    )
    .bind(&edition_id)
    .bind(&normalized_project)
    .bind(&date_iso)
    .bind(parsed_slot.as_str())
    .bind(trimmed_reason)
    .bind(&search_text)
    .bind(&body)
    .bind(now_secs)
    .execute(&mut conn)
    .await;

    match res {
        Ok(_) => db::commit(&mut conn).await?,
        Err(err) => {
            let _ = db::rollback(&mut conn).await;
            return Err(err.into());
        }
    }

    CommandReply::ok(&json!({
        "ok": true,
        "edition_id": edition_id,
        "project": normalized_project,
        "date": date_iso,
        "slot": parsed_slot.as_str(),
        "status": "missed",
        "reason": trimmed_reason,
        "published_at": now_secs,
    }))
}

async fn get_day_briefings_inner(
    db_path: &str,
    project: Option<&str>,
    date_opt: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let bkk_now = BangkokDateTime::from_unix_secs(now_secs)?;
    let today_date = bkk_now.iso_date();
    let requested_date = match date_opt.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => CivilDate::parse(raw)?.format_iso(),
        None => today_date.clone(),
    };
    let normalized_project = normalize_project(project);

    if !Path::new(db_path).try_exists()? {
        return CommandReply::ok(&build_day_response(&DayResponseInput {
            project: &normalized_project,
            today_date: &today_date,
            requested_date: &requested_date,
            bkk_now,
            latest_date: None,
            prev_date: None,
            next_date: None,
            unread_today: 0,
            rows: &[],
        }));
    }

    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_OWNER_SUMMARIES_SCHEMA_VERSION {
        return CommandReply::ok(&build_day_response(&DayResponseInput {
            project: &normalized_project,
            today_date: &today_date,
            requested_date: &requested_date,
            bkk_now,
            latest_date: None,
            prev_date: None,
            next_date: None,
            unread_today: 0,
            rows: &[],
        }));
    }

    let rows: Vec<DaySummaryRow> = sqlx::query_as(
        "SELECT edition_id, slot, status, shipped, takeaway, body, read_at
         FROM owner_summaries
         WHERE project = ? AND date = ?
         ORDER BY slot ASC",
    )
    .bind(&normalized_project)
    .bind(&requested_date)
    .fetch_all(&mut conn)
    .await?;

    let latest_date: Option<String> = sqlx::query_scalar(
        "SELECT MAX(date) FROM owner_summaries WHERE project = ? AND status = 'published'",
    )
    .bind(&normalized_project)
    .fetch_one(&mut conn)
    .await?;

    let prev_date: Option<String> =
        sqlx::query_scalar("SELECT MAX(date) FROM owner_summaries WHERE project = ? AND date < ?")
            .bind(&normalized_project)
            .bind(&requested_date)
            .fetch_one(&mut conn)
            .await?;

    let next_date: Option<String> =
        sqlx::query_scalar("SELECT MIN(date) FROM owner_summaries WHERE project = ? AND date > ?")
            .bind(&normalized_project)
            .bind(&requested_date)
            .fetch_one(&mut conn)
            .await?;

    let unread_today: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM owner_summaries
         WHERE project = ? AND date = ? AND status = 'published' AND read_at IS NULL",
    )
    .bind(&normalized_project)
    .bind(&today_date)
    .fetch_one(&mut conn)
    .await?;

    CommandReply::ok(&build_day_response(&DayResponseInput {
        project: &normalized_project,
        today_date: &today_date,
        requested_date: &requested_date,
        bkk_now,
        latest_date,
        prev_date,
        next_date,
        unread_today,
        rows: &rows,
    }))
}

struct DayResponseInput<'a> {
    project: &'a str,
    today_date: &'a str,
    requested_date: &'a str,
    bkk_now: BangkokDateTime,
    latest_date: Option<String>,
    prev_date: Option<String>,
    next_date: Option<String>,
    unread_today: i64,
    rows: &'a [DaySummaryRow],
}

fn build_day_response(input: &DayResponseInput<'_>) -> Value {
    let mut by_slot: BTreeMap<&str, &DaySummaryRow> = BTreeMap::new();
    for row in input.rows {
        by_slot.insert(row.slot.as_str(), row);
    }

    let mut slots = Map::new();
    let mut editions = Vec::new();

    for slot in SummarySlot::ALL {
        let key = slot.as_str();
        if let Some(row) = by_slot.get(key) {
            if row.status == "published" {
                slots.insert(
                    key.to_owned(),
                    json!({
                        "status": "published",
                        "edition_id": row.edition_id,
                        "shipped": row.shipped != 0,
                        "read": row.read_at.is_some(),
                    }),
                );
                if let Ok(mut parsed) = serde_json::from_str::<Value>(&row.body) {
                    if let Some(map) = parsed.as_object_mut() {
                        map.insert("read".to_owned(), Value::Bool(row.read_at.is_some()));
                        map.insert("read_at".to_owned(), json!(row.read_at));
                    }
                    editions.push(parsed);
                }
            } else {
                let reason = extract_missed_reason(&row.body, &row.takeaway);
                slots.insert(
                    key.to_owned(),
                    json!({
                        "status": "missed",
                        "reason": reason,
                    }),
                );
            }
        } else {
            let status =
                absent_slot_status(input.requested_date, input.today_date, input.bkk_now, slot);
            slots.insert(key.to_owned(), json!({ "status": status }));
        }
    }

    json!({
        "schema_version": OWNER_SUMMARY_SCHEMA_VERSION,
        "project": input.project,
        "today_date": input.today_date,
        "date": input.requested_date,
        "latest_date": input.latest_date,
        "prev_date": input.prev_date,
        "next_date": input.next_date,
        "slots": Value::Object(slots),
        "editions": editions,
        "unread_today": input.unread_today,
    })
}

fn absent_slot_status(
    requested_date: &str,
    today_date: &str,
    bkk_now: BangkokDateTime,
    slot: SummarySlot,
) -> &'static str {
    if requested_date > today_date
        || (requested_date == today_date && bkk_now.minutes_of_day() < slot.bkk_minutes())
    {
        "pending"
    } else {
        "empty"
    }
}

async fn get_calendar_month_inner(
    db_path: &str,
    project: Option<&str>,
    month_opt: Option<&str>,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let bkk_now = BangkokDateTime::from_unix_secs(now_secs)?;
    let (year, month) = match month_opt.map(str::trim).filter(|s| !s.is_empty()) {
        Some(raw) => parse_iso_month(raw)?,
        None => (bkk_now.date.year, bkk_now.date.month),
    };
    let month_str = format!("{year:04}-{month:02}");
    let normalized_project = normalize_project(project);

    if !Path::new(db_path).try_exists()? {
        return CommandReply::ok(&json!({
            "project": normalized_project,
            "month": month_str,
            "days": {},
        }));
    }

    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_OWNER_SUMMARIES_SCHEMA_VERSION {
        return CommandReply::ok(&json!({
            "project": normalized_project,
            "month": month_str,
            "days": {},
        }));
    }

    let start_date = format!("{month_str}-01");
    let end_date = format!("{month_str}-{:02}", days_in_month(year, month));

    let rows: Vec<CalendarSummaryRow> = sqlx::query_as(
        "SELECT edition_id, date, slot, status, shipped, takeaway, body, read_at
         FROM owner_summaries
         WHERE project = ? AND date >= ? AND date <= ?
         ORDER BY date ASC, slot ASC",
    )
    .bind(&normalized_project)
    .bind(&start_date)
    .bind(&end_date)
    .fetch_all(&mut conn)
    .await?;

    let mut days: BTreeMap<String, BTreeMap<&str, Value>> = BTreeMap::new();
    for row in rows {
        let entry = days.entry(row.date).or_insert_with(|| {
            SummarySlot::ALL
                .into_iter()
                .map(|slot| (slot.as_str(), json!({ "status": "none" })))
                .collect()
        });
        let slot_val = if row.status == "published" {
            json!({
                "status": "published",
                "edition_id": row.edition_id,
                "shipped": row.shipped != 0,
                "read": row.read_at.is_some(),
            })
        } else {
            json!({
                "status": "missed",
                "reason": extract_missed_reason(&row.body, &row.takeaway),
            })
        };
        if let Ok(parsed_slot) = SummarySlot::parse(&row.slot) {
            entry.insert(parsed_slot.as_str(), slot_val);
        }
    }

    CommandReply::ok(&json!({
        "project": normalized_project,
        "month": month_str,
        "days": days,
    }))
}

async fn search_briefings_inner(
    db_path: &str,
    project: Option<&str>,
    query: &str,
    limit: Option<usize>,
) -> Result<CommandReply, AppError> {
    let normalized_project = normalize_project(project);
    let trimmed_query = query.trim();
    let effective_limit = limit
        .unwrap_or(DEFAULT_SEARCH_LIMIT)
        .clamp(1, MAX_SEARCH_LIMIT);

    if !Path::new(db_path).try_exists()? {
        return CommandReply::ok(&json!({
            "query": trimmed_query,
            "total": 0,
            "matches": [],
        }));
    }

    let mut conn = db::open_reader(db_path).await?;
    if db::version(&mut conn).await? < MIN_OWNER_SUMMARIES_SCHEMA_VERSION {
        return CommandReply::ok(&json!({
            "query": trimmed_query,
            "total": 0,
            "matches": [],
        }));
    }

    let lowered = trimmed_query.to_ascii_lowercase();
    let tokens: Vec<&str> = lowered.split_whitespace().collect();
    let (total, rows) =
        fetch_search_rows(&mut conn, &normalized_project, &tokens, effective_limit).await?;
    let matches: Vec<Value> = rows.iter().map(format_search_match).collect();

    CommandReply::ok(&json!({
        "query": trimmed_query,
        "total": total,
        "matches": matches,
    }))
}

async fn fetch_search_rows(
    conn: &mut SqliteConnection,
    project: &str,
    tokens: &[&str],
    limit: usize,
) -> Result<(usize, Vec<SearchSummaryRow>), AppError> {
    let limit_i64 = i64::try_from(limit).unwrap_or(100);
    if tokens.is_empty() {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM owner_summaries WHERE project = ? AND status = 'published'",
        )
        .bind(project)
        .fetch_one(&mut *conn)
        .await?;
        let rows: Vec<SearchSummaryRow> = sqlx::query_as(
            "SELECT edition_id, date, slot, takeaway, search_text, body, read_at
             FROM owner_summaries
             WHERE project = ? AND status = 'published'
             ORDER BY date DESC, slot DESC
             LIMIT ?",
        )
        .bind(project)
        .bind(limit_i64)
        .fetch_all(&mut *conn)
        .await?;
        return Ok((usize::try_from(total.max(0)).unwrap_or(0), rows));
    }

    let first = tokens[0];
    if tokens.len() == 1 {
        let total: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM owner_summaries
             WHERE project = ? AND status = 'published' AND instr(search_text, ?) > 0",
        )
        .bind(project)
        .bind(first)
        .fetch_one(&mut *conn)
        .await?;
        let rows: Vec<SearchSummaryRow> = sqlx::query_as(
            "SELECT edition_id, date, slot, takeaway, search_text, body, read_at
             FROM owner_summaries
             WHERE project = ? AND status = 'published' AND instr(search_text, ?) > 0
             ORDER BY date DESC, slot DESC
             LIMIT ?",
        )
        .bind(project)
        .bind(first)
        .bind(limit_i64)
        .fetch_all(&mut *conn)
        .await?;
        return Ok((usize::try_from(total.max(0)).unwrap_or(0), rows));
    }

    let candidates: Vec<SearchSummaryRow> = sqlx::query_as(
        "SELECT edition_id, date, slot, takeaway, search_text, body, read_at
         FROM owner_summaries
         WHERE project = ? AND status = 'published' AND instr(search_text, ?) > 0
         ORDER BY date DESC, slot DESC",
    )
    .bind(project)
    .bind(first)
    .fetch_all(&mut *conn)
    .await?;

    let filtered: Vec<SearchSummaryRow> = candidates
        .into_iter()
        .filter(|row| tokens[1..].iter().all(|tok| row.search_text.contains(tok)))
        .collect();
    let total = filtered.len();
    let limited = filtered.into_iter().take(limit).collect();
    Ok((total, limited))
}

fn format_search_match(row: &SearchSummaryRow) -> Value {
    let parsed: Value = serde_json::from_str(&row.body).unwrap_or(Value::Null);
    let slot_fallback = SummarySlot::parse(&row.slot).ok();

    let date_short = parsed
        .get("date_short")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map_or_else(
            || {
                CivilDate::parse(&row.date)
                    .map_or_else(|_| row.date.clone(), CivilDate::format_short)
            },
            str::to_owned,
        );

    let edition_kind = parsed
        .get("edition_kind")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| slot_fallback.map(SummarySlot::edition_kind))
        .unwrap_or("morning");

    let title = parsed
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .or_else(|| slot_fallback.map(SummarySlot::default_title))
        .unwrap_or("Summary");

    let live_prod = parsed
        .pointer("/headline/kpis/live_prod/value")
        .and_then(Value::as_str)
        .or_else(|| {
            parsed
                .pointer("/release_pulse/live_version")
                .and_then(Value::as_str)
        })
        .unwrap_or("");

    let merged_ready_len = parsed
        .pointer("/moved/merged_ready")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let merged_count = parsed
        .pointer("/headline/kpis/merged_since_last/value")
        .and_then(value_as_compact_string)
        .unwrap_or_else(|| format!("+{merged_ready_len}"));

    let shipped_version = parsed
        .pointer("/moved/shipped_to_prod/0/version")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .map(str::to_owned);

    let decisions_count = parsed
        .get("decisions")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);

    let risks_count = parsed
        .get("risks")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);

    json!({
        "edition_id": row.edition_id,
        "date": row.date,
        "date_short": date_short,
        "slot": row.slot,
        "edition_kind": edition_kind,
        "title": title,
        "takeaway": row.takeaway,
        "live_prod": live_prod,
        "merged_count": merged_count,
        "shipped_version": shipped_version,
        "decisions_count": decisions_count,
        "risks_count": risks_count,
        "read": row.read_at.is_some(),
    })
}

async fn set_summary_read_inner(
    db_path: &str,
    edition_id: &str,
    state: SummaryReadState,
    now_secs: i64,
) -> Result<CommandReply, AppError> {
    let _ = BangkokDateTime::from_unix_secs(now_secs)?;
    let trimmed_id = edition_id.trim();
    if trimmed_id.is_empty() {
        return Err(AppError::Invalid(
            "edition_id must be a non-empty string".into(),
        ));
    }
    if !Path::new(db_path).try_exists()? {
        return Err(AppError::NotFound(format!(
            "summary edition '{trimmed_id}' not found"
        )));
    }

    let read_at = match state {
        SummaryReadState::Read => Some(now_secs),
        SummaryReadState::Unread => None,
    };

    let mut conn = db::open_writer(db_path).await?;
    db::begin_immediate(&mut conn).await?;
    let res = sqlx::query("UPDATE owner_summaries SET read_at = ? WHERE edition_id = ?")
        .bind(read_at)
        .bind(trimmed_id)
        .execute(&mut conn)
        .await;

    let affected = match res {
        Ok(done) => done.rows_affected(),
        Err(err) => {
            let _ = db::rollback(&mut conn).await;
            return Err(err.into());
        }
    };
    if affected == 0 {
        let _ = db::rollback(&mut conn).await;
        return Err(AppError::NotFound(format!(
            "summary edition '{trimmed_id}' not found"
        )));
    }
    db::commit(&mut conn).await?;

    CommandReply::ok(&json!({
        "ok": true,
        "edition_id": trimmed_id,
        "read": matches!(state, SummaryReadState::Read),
        "read_at": read_at,
    }))
}

fn normalize_project(raw: Option<&str>) -> String {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return DEFAULT_PROJECT.to_owned();
    };
    if let Some((_, short_default)) = DEFAULT_PROJECT.rsplit_once('/')
        && trimmed.eq_ignore_ascii_case(short_default)
    {
        return DEFAULT_PROJECT.to_owned();
    }
    trimmed.to_owned()
}

fn extract_missed_reason(body: &str, takeaway: &str) -> String {
    serde_json::from_str::<Value>(body)
        .ok()
        .and_then(|v| v.get("reason").and_then(Value::as_str).map(str::to_owned))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| takeaway.to_owned())
}

fn value_as_compact_string(val: &Value) -> Option<String> {
    match val {
        Value::String(s) if !s.trim().is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

struct SearchTextBuilder {
    buf: String,
}

impl SearchTextBuilder {
    fn new() -> Self {
        Self {
            buf: String::with_capacity(512),
        }
    }

    fn push_str(&mut self, text: &str) {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return;
        }
        if !self.buf.is_empty() {
            self.buf.push(' ');
        }
        self.buf.push_str(trimmed);
    }

    fn push_opt_str(&mut self, value: Option<&Value>, key: &str) {
        if let Some(s) = value.and_then(|v| v.get(key)).and_then(Value::as_str) {
            self.push_str(s);
        }
    }

    fn push_pr_value(&mut self, value: Option<&Value>) {
        let Some(v) = value else {
            return;
        };
        if let Some(n) = v.as_i64() {
            let _ = write!(self.buf, " {n} #{n}");
        } else if let Some(n) = v.as_u64() {
            let _ = write!(self.buf, " {n} #{n}");
        } else if let Some(s) = v.as_str() {
            self.push_str(s);
        }
    }

    fn finish(self) -> String {
        self.buf.trim().to_ascii_lowercase()
    }
}

fn build_search_text(
    obj: &Map<String, Value>,
    edition_id: &str,
    date: &str,
    slot: SummarySlot,
    takeaway: &str,
) -> String {
    let mut sb = SearchTextBuilder::new();
    sb.push_str(date);
    sb.push_str(slot.as_str());
    sb.push_str(edition_id);
    sb.push_str(takeaway);

    if let Some(s) = obj.get("title").and_then(Value::as_str) {
        sb.push_str(s);
    }
    if let Some(s) = obj.get("subtitle").and_then(Value::as_str) {
        sb.push_str(s);
    }
    if let Some(live_prod) = obj
        .get("headline")
        .and_then(|h| h.get("kpis"))
        .and_then(|k| k.get("live_prod"))
    {
        sb.push_opt_str(Some(live_prod), "value");
        sb.push_opt_str(Some(live_prod), "note");
    }
    if let Some(pulse) = obj.get("release_pulse") {
        for key in ["live_version", "live_commit", "next_version", "summary"] {
            sb.push_opt_str(Some(pulse), key);
        }
    }

    index_decisions(&mut sb, obj.get("decisions"));
    index_moved(&mut sb, obj.get("moved"));
    index_risks(&mut sb, obj.get("risks"));
    index_next_shift(&mut sb, obj.get("next_shift"));

    sb.finish()
}

fn index_decisions(sb: &mut SearchTextBuilder, decisions: Option<&Value>) {
    let Some(items) = decisions.and_then(Value::as_array) else {
        return;
    };
    for item in items {
        for key in [
            "id",
            "task_id",
            "title",
            "question",
            "recommendation",
            "rationale",
            "impact_if_deferred",
        ] {
            sb.push_opt_str(Some(item), key);
        }
        sb.push_pr_value(item.get("pr"));
    }
}

fn index_moved(sb: &mut SearchTextBuilder, moved: Option<&Value>) {
    let Some(moved_obj) = moved else {
        return;
    };
    if let Some(shipped) = moved_obj.get("shipped_to_prod").and_then(Value::as_array) {
        for item in shipped {
            for key in ["version", "commit", "summary"] {
                sb.push_opt_str(Some(item), key);
            }
            if let Some(prs) = item.get("prs").and_then(Value::as_array) {
                for pr in prs {
                    sb.push_pr_value(Some(pr));
                }
            }
        }
    }
    if let Some(merged) = moved_obj.get("merged_ready").and_then(Value::as_array) {
        for item in merged {
            sb.push_pr_value(item.get("pr"));
            for key in ["task_id", "category", "title"] {
                sb.push_opt_str(Some(item), key);
            }
        }
    }
    if let Some(notable) = moved_obj.get("notable_progress").and_then(Value::as_array) {
        for item in notable {
            sb.push_pr_value(item.get("pr"));
            for key in ["id", "badge", "headline", "detail"] {
                sb.push_opt_str(Some(item), key);
            }
        }
    }
}

fn index_risks(sb: &mut SearchTextBuilder, risks: Option<&Value>) {
    let Some(items) = risks.and_then(Value::as_array) else {
        return;
    };
    for item in items {
        for key in [
            "id",
            "status",
            "status_label",
            "title",
            "ref",
            "impact",
            "mitigation",
        ] {
            sb.push_opt_str(Some(item), key);
        }
    }
}

fn index_next_shift(sb: &mut SearchTextBuilder, next_shift: Option<&Value>) {
    let Some(ns) = next_shift else {
        return;
    };
    sb.push_opt_str(Some(ns), "title");
    if let Some(items) = ns.get("items").and_then(Value::as_array) {
        for item in items {
            for key in ["gate_ref", "title", "detail"] {
                sb.push_opt_str(Some(item), key);
            }
        }
    }
}

fn parse_iso_month(raw: &str) -> Result<(i32, u8), AppError> {
    let trimmed = raw.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 7 || bytes[4] != b'-' {
        return Err(AppError::Invalid(format!(
            "invalid month '{trimmed}': expected YYYY-MM"
        )));
    }
    let year = parse_ascii_i32(&trimmed[0..4])
        .ok_or_else(|| AppError::Invalid(format!("invalid month year in '{trimmed}'")))?;
    let month = parse_ascii_u8(&trimmed[5..7])
        .ok_or_else(|| AppError::Invalid(format!("invalid month number in '{trimmed}'")))?;
    if !(1..=12).contains(&month) {
        return Err(AppError::Invalid(format!(
            "invalid calendar month '{trimmed}'"
        )));
    }
    Ok((year, month))
}

fn parse_ascii_i32(raw: &str) -> Option<i32> {
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<i32>().ok()
}

fn parse_ascii_u8(raw: &str) -> Option<u8> {
    if !raw.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    raw.parse::<u8>().ok()
}

const fn is_leap_year(year: i32) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const fn days_in_month(year: i32, month: u8) -> u8 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Howard Hinnant's civil-from-days algorithm (days since `1970-01-01`).
fn civil_from_days(days: i64) -> CivilDate {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };
    CivilDate {
        year: i32::try_from(year).expect("civil year fits in i32"),
        month: u8::try_from(m).expect("civil month in 1..=12"),
        day: u8::try_from(d).expect("civil day in 1..=31"),
    }
}

/// Howard Hinnant's days-from-civil algorithm (days since `1970-01-01`).
fn days_from_civil(year: i32, month: u8, day: u8) -> i64 {
    let y = i64::from(year) - i64::from(month <= 2);
    let m = i64::from(month);
    let d = i64::from(day);
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = if m > 2 { m - 3 } else { m + 9 };
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bangkok_date_crosses_midnight_at_17_00_utc() {
        // 2026-04-16T16:59:59Z -> 2026-04-16 23:59:59 BKK
        let before = BangkokDateTime::from_unix_secs(1_776_358_799).unwrap();
        assert_eq!(before.iso_date(), "2026-04-16");
        assert_eq!(before.display_hhmm(), "23:59 BKK");

        // 2026-04-16T17:00:00Z -> 2026-04-17 00:00:00 BKK
        let after = BangkokDateTime::from_unix_secs(1_776_358_800).unwrap();
        assert_eq!(after.iso_date(), "2026-04-17");
        assert_eq!(after.iso_timestamp(), "2026-04-17T00:00:00+07:00");
        assert_eq!(after.date.format_display(), "Fri, 17 Apr 2026");
        assert_eq!(after.date.format_short(), "Fri 17 Apr");
    }

    #[test]
    fn civil_date_validation_enforces_leap_years() {
        assert!(CivilDate::parse("2024-02-29").is_ok());
        assert!(CivilDate::parse("2026-02-29").is_err());
        assert!(CivilDate::parse("2026-13-01").is_err());
        assert!(CivilDate::parse("2026-04-31").is_err());
        assert!(CivilDate::parse("2026-4-17").is_err());
    }

    #[test]
    fn normalize_project_maps_short_default_to_full_repo() {
        assert_eq!(normalize_project(None), DEFAULT_PROJECT);
        assert_eq!(normalize_project(Some("")), DEFAULT_PROJECT);
        assert_eq!(normalize_project(Some("rsh-erp")), DEFAULT_PROJECT);
        assert_eq!(
            normalize_project(Some("royalsilkholidays/rsh-erp")),
            DEFAULT_PROJECT
        );
        assert_eq!(normalize_project(Some("acme/other")), "acme/other");
    }
}
