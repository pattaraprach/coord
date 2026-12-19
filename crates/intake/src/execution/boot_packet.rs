//! Deterministic `<= 2,200`-char read-only coordinator boot packet projection.
//!
//! Serves fresh session startup, post-compaction regrounding (`SessionStart` hook JSON), and
//! cross-session handoff GUPP Turn 1 from a single `SQLite` snapshot without prose handoff files.

use std::collections::BTreeSet;
use std::fmt::Write as _;
use std::path::Path;

use coord_domain::{
    BOOT_PACKET_MAX_CHARS, BRIEFING_SLOTS, BRIEFING_TZ_OFFSET_SECS, format_unix_iso_utc,
    sanitize_inline_text, truncate_to_chars,
};
use serde::Serialize;
use serde_json::{Value, json};
use sqlx::{Row, SqliteConnection};

use crate::{
    Reply, db,
    error::{AppError, CommandReply},
    messaging::{self, OwnerMessagePreview},
};

use super::handoff_store::{self, CheckpointRecord, MIN_HANDOFF_SCHEMA_VERSION};
use super::handoffs;
use super::worker_roster::resolve_project;

const MIN_TERMS_SCHEMA: i64 = 6;
const MIN_TRACKER_SCHEMA: i64 = 10;
const MIN_ANSWERS_SCHEMA: i64 = 11;
const MIN_QUESTIONS_SCHEMA: i64 = 12;
const MIN_LEDGER_SCHEMA: i64 = 18;
const MIN_QUESTIONS_KIND_SCHEMA: i64 = 19;
const MIN_SUMMARIES_SCHEMA: i64 = 21;
const MIN_STUDIES_SCHEMA: i64 = 24;

const MAX_PENDING_ANSWERS: i64 = 6;
const MAX_OPEN_QUESTIONS: i64 = 6;
const MAX_STUDY_REFS: usize = 4;
const MAX_UNSTAFFED_TASKS: i64 = 6;
const MAX_TRAIN_ITEMS: i64 = 3;
const MAX_OWNER_MESSAGES: usize = 5;

/// Coordinator identity and handoff state header inside [`BootPacket`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BootHeader {
    /// Active coordinator generation, if any.
    pub active_generation: Option<i64>,
    /// Short identifier for the active coordinator session, if any.
    pub active_session: Option<String>,
    /// Active failover profile identifier, if known.
    pub active_profile: Option<String>,
    /// Nominated candidate generation when a handoff is booting or awaiting accept.
    pub candidate_generation: Option<i64>,
    /// Current handoff state machine phase, if v25+ is present.
    pub phase: Option<String>,
}

/// One pending owner answer item surfaced in [`BootPacket`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootPendingAnswer {
    /// Answer batch identifier.
    pub batch: String,
    /// Question reference inside the batch.
    pub reference: String,
    /// Owner choice label.
    pub choice: String,
    /// Current delivery/progress stage.
    pub stage: String,
}

/// One open actionable owner question surfaced in [`BootPacket`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootOpenQuestion {
    /// Question reference (for example `Q12`).
    pub reference: String,
    /// Truncated question title.
    pub title: String,
}

/// One active or queued merge-train item surfaced in [`BootPacket`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootTrainItem {
    /// Pull request number.
    pub pr: i64,
    /// Current merge-train state (`running` or `queued`).
    pub state: String,
}

/// One active owner merge hold surfaced in [`BootPacket`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootOwnerHold {
    /// Pull request number held by the owner.
    pub pr: i64,
    /// Short hold reason.
    pub reason: String,
}

/// Bangkok (`UTC+07:00`) owner summary schedule projection.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct BootBriefingSlot {
    /// Latest published edition date (`YYYY-MM-DD`), if any.
    pub latest_date: Option<String>,
    /// Latest published edition slot (`06:00`, `12:00`, `21:00`), if any.
    pub latest_slot: Option<String>,
    /// Today's scheduled slots whose time has passed without a published edition.
    pub missed_today: Vec<String>,
    /// Next upcoming scheduled slot today (or `"06:00"` tomorrow).
    pub next_slot: Option<String>,
}

/// One recent non-relay owner message preview surfaced in [`BootPacket`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootOwnerMessage {
    /// Durable receipt identifier.
    pub id: i64,
    /// Source name.
    pub source: String,
    /// Sanitized text preview (`<= 90` chars).
    pub text: String,
}

impl From<OwnerMessagePreview> for BootOwnerMessage {
    fn from(msg: OwnerMessagePreview) -> Self {
        Self {
            id: msg.id,
            source: msg.source,
            text: msg.text,
        }
    }
}

/// Canonical deterministic boot packet read from one `SQLite` snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct BootPacket {
    /// Resolved project slug.
    pub project: String,
    /// Unix timestamp in seconds at which the snapshot was projected.
    pub generated_at: i64,
    /// Coordinator term and handoff phase header.
    pub header: BootHeader,
    /// Rolling 4-slot operational intent, if populated.
    pub checkpoint: Option<CheckpointRecord>,
    /// Sample of pending owner answers (up to 6).
    pub pending_answers: Vec<BootPendingAnswer>,
    /// Total count of pending owner answers.
    pub pending_answers_total: usize,
    /// Sample of open actionable owner questions (up to 6).
    pub open_questions: Vec<BootOpenQuestion>,
    /// Total count of open actionable owner questions.
    pub open_questions_total: usize,
    /// Sample of studies in `ready_for_review` (up to 4 IDs).
    pub ready_studies: Vec<String>,
    /// Total count of studies in `ready_for_review`.
    pub ready_studies_total: usize,
    /// Sample of unstaffed accepted P0/P1 findings (up to 4 `study_id/code`).
    pub unstaffed_findings: Vec<String>,
    /// Total count of unstaffed accepted P0/P1 findings.
    pub unstaffed_findings_total: usize,
    /// Sample of unstaffed `building`/`active` tracker tasks (up to 6 IDs).
    pub unstaffed_tasks: Vec<String>,
    /// Total count of unstaffed `building`/`active` tracker tasks.
    pub unstaffed_tasks_total: usize,
    /// Head of the merge train (up to 3 items).
    pub train_queue: Vec<BootTrainItem>,
    /// Total count of `running`/`queued` merge-train entries.
    pub train_queue_total: usize,
    /// All active owner merge holds.
    pub owner_holds: Vec<BootOwnerHold>,
    /// Bangkok owner summary schedule status.
    pub briefing: BootBriefingSlot,
    /// Up to 5 recent non-automated owner messages.
    pub recent_owner_messages: Vec<BootOwnerMessage>,
    /// Compact structured Markdown strictly capped at `<= 2,200` Unicode scalar chars.
    pub compact_markdown: String,
    /// Unicode scalar character count of `compact_markdown`.
    pub char_count: usize,
}

impl BootPacket {
    /// Wrap [`Self::compact_markdown`] in the Claude Code `SessionStart` hook JSON envelope.
    #[must_use]
    pub fn hook_json(&self, hook_event_name: Option<&str>) -> Value {
        let event = hook_event_name
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("SessionStart");
        json!({
            "hookSpecificOutput": {
                "hookEventName": event,
                "additionalContext": self.compact_markdown,
            }
        })
    }
}

/// Build a deterministic `<= 2,200`-char [`BootPacket`] from a read-only `SQLite` snapshot.
///
/// Degrades gracefully if `db_path` does not exist yet or uses a schema older than v25.
///
/// # Errors
///
/// Returns an error string if `now_secs` is negative or reading `db_path` fails.
pub async fn build_boot_packet(
    db_path: &str,
    project: Option<&str>,
    now_secs: i64,
) -> Result<BootPacket, String> {
    build_boot_packet_inner(db_path, project, now_secs)
        .await
        .map_err(|err| err.message())
}

/// Build a [`BootPacket`] and return it wrapped in a [`Reply`] for CLI/MCP entry points.
pub async fn boot_packet_reply(db_path: &str, project: Option<&str>, now_secs: i64) -> Reply {
    async {
        let packet = build_boot_packet_inner(db_path, project, now_secs).await?;
        CommandReply::ok(&serde_json::to_value(&packet)?)
    }
    .await
    .into()
}

async fn build_boot_packet_inner(
    db_path: &str,
    project: Option<&str>,
    now_secs: i64,
) -> Result<BootPacket, AppError> {
    if now_secs < 0 {
        return Err(AppError::Invalid(
            "expected nonnegative Unix seconds".into(),
        ));
    }
    let project_slug = resolve_project(project);
    if !Path::new(db_path).try_exists()? {
        return Ok(finalize_packet(empty_packet(project_slug, now_secs)));
    }
    let mut conn = db::open_reader(db_path).await?;
    build_boot_packet_on_conn(&mut conn, &project_slug, now_secs).await
}

pub(super) async fn build_boot_packet_on_conn(
    conn: &mut SqliteConnection,
    project: &str,
    now_secs: i64,
) -> Result<BootPacket, AppError> {
    let version = db::version(conn).await?;
    let mut packet = empty_packet(project.to_owned(), now_secs);

    packet.header = query_header(conn, version, project).await?;
    if version >= MIN_HANDOFF_SCHEMA_VERSION {
        packet.checkpoint = handoff_store::read_checkpoint_on_conn(conn, project).await?;
    }
    if version >= MIN_ANSWERS_SCHEMA {
        let (items, total) = query_pending_answers(conn).await?;
        packet.pending_answers = items;
        packet.pending_answers_total = total;
    }
    if version >= MIN_QUESTIONS_SCHEMA {
        let (items, total) = query_open_questions(conn, version).await?;
        packet.open_questions = items;
        packet.open_questions_total = total;
    }
    if version >= MIN_STUDIES_SCHEMA {
        let (studies, studies_total) = query_ready_studies(conn).await?;
        packet.ready_studies = studies;
        packet.ready_studies_total = studies_total;
        let (findings, findings_total) = query_unstaffed_findings(conn).await?;
        packet.unstaffed_findings = findings;
        packet.unstaffed_findings_total = findings_total;
    }
    if version >= MIN_TRACKER_SCHEMA {
        let (tasks, total) = query_unstaffed_tasks(conn).await?;
        packet.unstaffed_tasks = tasks;
        packet.unstaffed_tasks_total = total;
    }
    if version >= MIN_LEDGER_SCHEMA {
        let (train, total) = query_train_queue(conn).await?;
        packet.train_queue = train;
        packet.train_queue_total = total;
        packet.owner_holds = query_owner_holds(conn).await?;
    }
    if version >= MIN_SUMMARIES_SCHEMA {
        packet.briefing = query_briefing_slot(conn, now_secs).await?;
    }
    if version >= 1 {
        packet.recent_owner_messages = messaging::recent_owner_messages(conn, MAX_OWNER_MESSAGES)
            .await?
            .into_iter()
            .map(BootOwnerMessage::from)
            .collect();
    }

    Ok(finalize_packet(packet))
}

fn empty_packet(project: String, generated_at: i64) -> BootPacket {
    BootPacket {
        project,
        generated_at,
        header: BootHeader::default(),
        checkpoint: None,
        pending_answers: Vec::new(),
        pending_answers_total: 0,
        open_questions: Vec::new(),
        open_questions_total: 0,
        ready_studies: Vec::new(),
        ready_studies_total: 0,
        unstaffed_findings: Vec::new(),
        unstaffed_findings_total: 0,
        unstaffed_tasks: Vec::new(),
        unstaffed_tasks_total: 0,
        train_queue: Vec::new(),
        train_queue_total: 0,
        owner_holds: Vec::new(),
        briefing: BootBriefingSlot::default(),
        recent_owner_messages: Vec::new(),
        compact_markdown: String::new(),
        char_count: 0,
    }
}

fn finalize_packet(mut packet: BootPacket) -> BootPacket {
    let md = render_compact_markdown(&packet);
    packet.char_count = md.chars().count();
    packet.compact_markdown = md;
    packet
}

async fn query_header(
    conn: &mut SqliteConnection,
    version: i64,
    project: &str,
) -> Result<BootHeader, AppError> {
    let mut header = BootHeader::default();
    if version >= MIN_TERMS_SCHEMA {
        let (active, candidate) = handoffs::load_active_and_candidate(conn).await?;
        if let Some(term) = active {
            header.active_generation = Some(term.generation);
            header.active_session = Some(short_session(&term.session));
        }
        if let Some(term) = candidate {
            header.candidate_generation = Some(term.generation);
        }
    }
    if version >= MIN_HANDOFF_SCHEMA_VERSION
        && let Some(handoff) = handoff_store::latest_handoff_on_conn(conn, project).await?
    {
        header.phase = Some(handoff.phase.as_str().to_owned());
        if !handoff.from_profile.is_empty() {
            header.active_profile = Some(handoff.from_profile);
        }
    }
    Ok(header)
}

fn short_session(session: &str) -> String {
    let tail = session.rsplit('/').next().unwrap_or(session);
    truncate_to_chars(tail, 16)
}

async fn query_pending_answers(
    conn: &mut SqliteConnection,
) -> Result<(Vec<BootPendingAnswer>, usize), AppError> {
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM answer_items WHERE stage IN ('sent', 'ack', 'progress')",
    )
    .fetch_one(&mut *conn)
    .await?;
    let rows = sqlx::query(
        "SELECT batch, ref, choice, stage FROM answer_items \
         WHERE stage IN ('sent', 'ack', 'progress') \
         ORDER BY at DESC LIMIT ?1",
    )
    .bind(MAX_PENDING_ANSWERS)
    .fetch_all(&mut *conn)
    .await?;
    let items = rows
        .into_iter()
        .map(|row| BootPendingAnswer {
            batch: row.get("batch"),
            reference: row.get("ref"),
            choice: truncate_to_chars(&sanitize_inline_text(&row.get::<String, _>("choice")), 24),
            stage: row.get("stage"),
        })
        .collect();
    Ok((items, usize::try_from(total.max(0)).unwrap_or(0)))
}

async fn query_open_questions(
    conn: &mut SqliteConnection,
    version: i64,
) -> Result<(Vec<BootOpenQuestion>, usize), AppError> {
    let (total, rows): (i64, Vec<sqlx::sqlite::SqliteRow>) = if version >= MIN_QUESTIONS_KIND_SCHEMA
    {
        let total = sqlx::query_scalar(
            "SELECT COUNT(*) FROM owner_questions \
             WHERE status = 'open' AND kind != 'later' AND ref NOT LIKE 'P%'",
        )
        .fetch_one(&mut *conn)
        .await?;
        let rows = sqlx::query(
            "SELECT ref, title FROM owner_questions \
             WHERE status = 'open' AND kind != 'later' AND ref NOT LIKE 'P%' \
             ORDER BY updated_at DESC, ref ASC LIMIT ?1",
        )
        .bind(MAX_OPEN_QUESTIONS)
        .fetch_all(&mut *conn)
        .await?;
        (total, rows)
    } else {
        let total = sqlx::query_scalar(
            "SELECT COUNT(*) FROM owner_questions \
             WHERE status = 'open' AND ref NOT LIKE 'P%'",
        )
        .fetch_one(&mut *conn)
        .await?;
        let rows = sqlx::query(
            "SELECT ref, title FROM owner_questions \
             WHERE status = 'open' AND ref NOT LIKE 'P%' \
             ORDER BY updated_at DESC, ref ASC LIMIT ?1",
        )
        .bind(MAX_OPEN_QUESTIONS)
        .fetch_all(&mut *conn)
        .await?;
        (total, rows)
    };
    let items = rows
        .into_iter()
        .map(|row| BootOpenQuestion {
            reference: row.get("ref"),
            title: truncate_to_chars(&sanitize_inline_text(&row.get::<String, _>("title")), 48),
        })
        .collect();
    Ok((items, usize::try_from(total.max(0)).unwrap_or(0)))
}

async fn query_ready_studies(
    conn: &mut SqliteConnection,
) -> Result<(Vec<String>, usize), AppError> {
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM studies WHERE status = 'ready_for_review' ORDER BY updated_at DESC, id ASC",
    )
    .fetch_all(&mut *conn)
    .await?;
    let total = ids.len();
    Ok((ids.into_iter().take(MAX_STUDY_REFS).collect(), total))
}

async fn query_unstaffed_findings(
    conn: &mut SqliteConnection,
) -> Result<(Vec<String>, usize), AppError> {
    let rows = sqlx::query(
        "SELECT study_id, code FROM study_findings \
         WHERE status = 'accepted' AND severity IN ('critical', 'high') \
           AND trim(linked_task_id) = '' \
         ORDER BY CASE severity WHEN 'critical' THEN 0 ELSE 1 END, study_id ASC, code ASC",
    )
    .fetch_all(&mut *conn)
    .await?;
    let total = rows.len();
    let refs = rows
        .into_iter()
        .take(MAX_STUDY_REFS)
        .map(|row| {
            let sid: String = row.get("study_id");
            let code: String = row.get("code");
            format!("{sid}/{code}")
        })
        .collect();
    Ok((refs, total))
}

async fn query_unstaffed_tasks(
    conn: &mut SqliteConnection,
) -> Result<(Vec<String>, usize), AppError> {
    let total: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM tracker_tasks \
         WHERE state IN ('building', 'active') AND trim(who) = ''",
    )
    .fetch_one(&mut *conn)
    .await?;
    let ids: Vec<String> = sqlx::query_scalar(
        "SELECT id FROM tracker_tasks \
         WHERE state IN ('building', 'active') AND trim(who) = '' \
         ORDER BY id ASC LIMIT ?1",
    )
    .bind(MAX_UNSTAFFED_TASKS)
    .fetch_all(&mut *conn)
    .await?;
    Ok((ids, usize::try_from(total.max(0)).unwrap_or(0)))
}

async fn query_train_queue(
    conn: &mut SqliteConnection,
) -> Result<(Vec<BootTrainItem>, usize), AppError> {
    let total: i64 =
        sqlx::query_scalar("SELECT COUNT(*) FROM train_queue WHERE state IN ('running', 'queued')")
            .fetch_one(&mut *conn)
            .await?;
    let rows = sqlx::query(
        "SELECT pr, state FROM train_queue \
         WHERE state IN ('running', 'queued') \
         ORDER BY position ASC LIMIT ?1",
    )
    .bind(MAX_TRAIN_ITEMS)
    .fetch_all(&mut *conn)
    .await?;
    let items = rows
        .into_iter()
        .map(|row| BootTrainItem {
            pr: row.get("pr"),
            state: row.get("state"),
        })
        .collect();
    Ok((items, usize::try_from(total.max(0)).unwrap_or(0)))
}

async fn query_owner_holds(conn: &mut SqliteConnection) -> Result<Vec<BootOwnerHold>, AppError> {
    let rows = sqlx::query("SELECT pr, reason FROM owner_holds ORDER BY pr ASC LIMIT 12")
        .fetch_all(&mut *conn)
        .await?;
    Ok(rows
        .into_iter()
        .map(|row| BootOwnerHold {
            pr: row.get("pr"),
            reason: truncate_to_chars(&sanitize_inline_text(&row.get::<String, _>("reason")), 40),
        })
        .collect())
}

async fn query_briefing_slot(
    conn: &mut SqliteConnection,
    now_secs: i64,
) -> Result<BootBriefingSlot, AppError> {
    let bkk_iso = format_unix_iso_utc(now_secs.saturating_add(BRIEFING_TZ_OFFSET_SECS));
    let today = bkk_iso.get(0..10).unwrap_or("1970-01-01");
    let hhmm = bkk_iso.get(11..16).unwrap_or("00:00");

    let latest_row = sqlx::query(
        "SELECT date, slot FROM owner_summaries \
         WHERE status = 'published' ORDER BY date DESC, slot DESC LIMIT 1",
    )
    .fetch_optional(&mut *conn)
    .await?;
    let (latest_date, latest_slot) = match latest_row {
        Some(row) => (Some(row.get("date")), Some(row.get("slot"))),
        None => (None, None),
    };

    let published_today: Vec<String> = sqlx::query_scalar(
        "SELECT slot FROM owner_summaries WHERE date = ?1 AND status = 'published'",
    )
    .bind(today)
    .fetch_all(&mut *conn)
    .await?;
    let published_set: BTreeSet<&str> = published_today.iter().map(String::as_str).collect();

    let missed_today: Vec<String> = BRIEFING_SLOTS
        .iter()
        .filter(|slot| slot.label <= hhmm && !published_set.contains(slot.label))
        .map(|slot| slot.label.to_owned())
        .collect();
    let next_slot = BRIEFING_SLOTS
        .iter()
        .find(|slot| slot.label > hhmm)
        .or_else(|| BRIEFING_SLOTS.first())
        .map(|slot| slot.label.to_owned());

    Ok(BootBriefingSlot {
        latest_date,
        latest_slot,
        missed_today,
        next_slot,
    })
}

fn render_compact_markdown(packet: &BootPacket) -> String {
    let mut lines: Vec<String> = Vec::new();
    let mut used_chars = 0_usize;

    // Tier 1: Pinned header, rolling intent, pending answers, and owner holds.
    push_capped_line(
        &mut lines,
        &mut used_chars,
        &format_header_line(packet),
        None,
    );
    if let Some(cp) = packet.checkpoint.as_ref() {
        for (label, value) in [
            ("Focus", cp.focus_now.as_str()),
            ("Watching", cp.watching_for.as_str()),
            ("Orders", cp.standing_orders.as_str()),
            ("Next", cp.next_action.as_str()),
        ] {
            if !value.is_empty() {
                push_capped_line(
                    &mut lines,
                    &mut used_chars,
                    &format!("{label}: {value}"),
                    None,
                );
            }
        }
    }
    if packet.pending_answers_total > 0 {
        let full = format_pending_answers(packet);
        let fallback = format!("Pending answers: {}", packet.pending_answers_total);
        push_capped_line(&mut lines, &mut used_chars, &full, Some(&fallback));
    }
    if !packet.owner_holds.is_empty() {
        let full = format_owner_holds(packet);
        let fallback = format!("Holds: {} PR(s)", packet.owner_holds.len());
        push_capped_line(&mut lines, &mut used_chars, &full, Some(&fallback));
    }

    // Tier 2: Operational cues with count-preserving fallbacks.
    if packet.open_questions_total > 0 {
        let full = format_open_questions(packet);
        let fallback = format!("Open OQs: {}", packet.open_questions_total);
        push_capped_line(&mut lines, &mut used_chars, &full, Some(&fallback));
    }
    if packet.ready_studies_total > 0 || packet.unstaffed_findings_total > 0 {
        let full = format_studies_line(packet);
        let fallback = format!(
            "Studies: {} ready, {} unstaffed P0/P1",
            packet.ready_studies_total, packet.unstaffed_findings_total
        );
        push_capped_line(&mut lines, &mut used_chars, &full, Some(&fallback));
    }
    if packet.unstaffed_tasks_total > 0 {
        let full = format_unstaffed_tasks(packet);
        let fallback = format!("Unstaffed building: {}", packet.unstaffed_tasks_total);
        push_capped_line(&mut lines, &mut used_chars, &full, Some(&fallback));
    }
    if packet.train_queue_total > 0 {
        let full = format_train_line(packet);
        let fallback = format!("Train: {}", packet.train_queue_total);
        push_capped_line(&mut lines, &mut used_chars, &full, Some(&fallback));
    }
    if let Some(brief_line) = format_briefing_line(&packet.briefing) {
        push_capped_line(&mut lines, &mut used_chars, &brief_line, None);
    }

    // Tier 3: Recent owner messages (drops oldest first when budget is tight).
    append_owner_messages(&mut lines, &mut used_chars, &packet.recent_owner_messages);
    push_capped_line(
        &mut lines,
        &mut used_chars,
        "Coord skill: skills/coord/SKILL.md (+ vps.md).",
        None,
    );

    let joined = lines.join("\n");
    if joined.chars().count() > BOOT_PACKET_MAX_CHARS {
        truncate_to_chars(&joined, BOOT_PACKET_MAX_CHARS)
    } else {
        joined
    }
}

fn push_capped_line(
    lines: &mut Vec<String>,
    used_chars: &mut usize,
    full: &str,
    fallback: Option<&str>,
) {
    let sep = usize::from(!lines.is_empty());
    let full_len = full.chars().count();
    if *used_chars + sep + full_len <= BOOT_PACKET_MAX_CHARS {
        lines.push(full.to_owned());
        *used_chars += sep + full_len;
        return;
    }
    if let Some(short) = fallback {
        let short_len = short.chars().count();
        if *used_chars + sep + short_len <= BOOT_PACKET_MAX_CHARS {
            lines.push(short.to_owned());
            *used_chars += sep + short_len;
            return;
        }
    }
    let remaining = BOOT_PACKET_MAX_CHARS.saturating_sub(*used_chars + sep);
    if remaining >= 16 {
        let truncated = truncate_to_chars(full, remaining);
        let trunc_len = truncated.chars().count();
        lines.push(truncated);
        *used_chars += sep + trunc_len;
    }
}

fn format_header_line(packet: &BootPacket) -> String {
    let mut out = format!("# Coord Boot | project={}", packet.project);
    if let Some(generation) = packet.header.active_generation {
        let _ = write!(out, " gen=#{generation}");
    }
    if let Some(ref profile) = packet.header.active_profile {
        let _ = write!(out, " profile={profile}");
    }
    if let Some(ref session) = packet.header.active_session {
        let _ = write!(out, " session={session}");
    }
    if let Some(cand) = packet.header.candidate_generation {
        let _ = write!(out, " candidate=#{cand}");
    }
    if let Some(ref phase) = packet.header.phase {
        let _ = write!(out, " phase={phase}");
    }
    out
}

fn format_pending_answers(packet: &BootPacket) -> String {
    let rendered: Vec<String> = packet
        .pending_answers
        .iter()
        .map(|a| {
            if a.choice.is_empty() {
                format!("{}/{}({})", a.batch, a.reference, a.stage)
            } else {
                format!("{}/{}={}({})", a.batch, a.reference, a.choice, a.stage)
            }
        })
        .collect();
    let suffix = if packet.pending_answers_total > rendered.len() {
        format!(", +{} more", packet.pending_answers_total - rendered.len())
    } else {
        String::new()
    };
    format!(
        "Pending answers ({}): {}{suffix}",
        packet.pending_answers_total,
        rendered.join(", ")
    )
}

fn format_owner_holds(packet: &BootPacket) -> String {
    let rendered: Vec<String> = packet
        .owner_holds
        .iter()
        .map(|h| {
            if h.reason.is_empty() {
                format!("#{}", h.pr)
            } else {
                format!("#{} ({})", h.pr, h.reason)
            }
        })
        .collect();
    format!(
        "Holds ({}): {}",
        packet.owner_holds.len(),
        rendered.join(", ")
    )
}

fn format_open_questions(packet: &BootPacket) -> String {
    let rendered: Vec<String> = packet
        .open_questions
        .iter()
        .map(|q| format!("{} {}", q.reference, q.title))
        .collect();
    let suffix = if packet.open_questions_total > rendered.len() {
        format!("; +{} more", packet.open_questions_total - rendered.len())
    } else {
        String::new()
    };
    format!(
        "Open OQs ({}): {}{suffix}",
        packet.open_questions_total,
        rendered.join("; ")
    )
}

fn format_studies_line(packet: &BootPacket) -> String {
    let mut parts = Vec::new();
    if packet.ready_studies_total > 0 {
        let suffix = if packet.ready_studies_total > packet.ready_studies.len() {
            ", …"
        } else {
            ""
        };
        parts.push(format!(
            "{} ready ({}{suffix})",
            packet.ready_studies_total,
            packet.ready_studies.join(", ")
        ));
    }
    if packet.unstaffed_findings_total > 0 {
        let suffix = if packet.unstaffed_findings_total > packet.unstaffed_findings.len() {
            ", …"
        } else {
            ""
        };
        parts.push(format!(
            "{} unstaffed P0/P1 ({}{suffix})",
            packet.unstaffed_findings_total,
            packet.unstaffed_findings.join(", ")
        ));
    }
    format!("Studies: {}", parts.join("; "))
}

fn format_unstaffed_tasks(packet: &BootPacket) -> String {
    let suffix = if packet.unstaffed_tasks_total > packet.unstaffed_tasks.len() {
        format!(
            ", +{} more",
            packet.unstaffed_tasks_total - packet.unstaffed_tasks.len()
        )
    } else {
        String::new()
    };
    format!(
        "Unstaffed building ({}): {}{suffix}",
        packet.unstaffed_tasks_total,
        packet.unstaffed_tasks.join(", ")
    )
}

fn format_train_line(packet: &BootPacket) -> String {
    let rendered: Vec<String> = packet
        .train_queue
        .iter()
        .map(|item| format!("#{}({})", item.pr, item.state))
        .collect();
    let suffix = if packet.train_queue_total > rendered.len() {
        format!(", +{} more", packet.train_queue_total - rendered.len())
    } else {
        String::new()
    };
    format!(
        "Train ({}): {}{suffix}",
        packet.train_queue_total,
        rendered.join(", ")
    )
}

fn format_briefing_line(briefing: &BootBriefingSlot) -> Option<String> {
    let mut parts = Vec::new();
    if let (Some(date), Some(slot)) = (&briefing.latest_date, &briefing.latest_slot) {
        parts.push(format!("latest {date} {slot}"));
    }
    if !briefing.missed_today.is_empty() {
        parts.push(format!(
            "missing today: {}",
            briefing.missed_today.join(", ")
        ));
    }
    if let Some(ref next) = briefing.next_slot {
        parts.push(format!("next {next}"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("Summary (BKK): {}", parts.join("; ")))
    }
}

fn append_owner_messages(
    lines: &mut Vec<String>,
    used_chars: &mut usize,
    messages: &[BootOwnerMessage],
) {
    if messages.is_empty() {
        return;
    }
    // Keep newest messages first; drop oldest messages when budget is tight.
    let mut kept: Vec<String> = Vec::new();
    let reserve_for_skill = 48_usize;
    let budget_limit = BOOT_PACKET_MAX_CHARS.saturating_sub(reserve_for_skill);
    let mut dropped = 0_usize;

    for msg in messages {
        let entry = format!("- #{}: {}", msg.id, msg.text);
        let sep = usize::from(!lines.is_empty() || !kept.is_empty());
        let header_overhead = if kept.is_empty() {
            "Owner msgs:".chars().count() + 1
        } else {
            0
        };
        let extra = sep + header_overhead + entry.chars().count();
        if *used_chars + extra <= budget_limit {
            if kept.is_empty() {
                let head_sep = usize::from(!lines.is_empty());
                lines.push("Owner msgs:".to_owned());
                *used_chars += head_sep + "Owner msgs:".chars().count();
            }
            kept.push(entry);
            *used_chars += 1 + kept.last().map_or(0, |s| s.chars().count());
        } else {
            dropped += 1;
        }
    }
    lines.extend(kept);
    if dropped > 0 {
        let note = format!("(+{dropped} older owner msg(s))");
        let sep = usize::from(!lines.is_empty());
        let len = note.chars().count();
        if *used_chars + sep + len <= BOOT_PACKET_MAX_CHARS {
            lines.push(note);
            *used_chars += sep + len;
        }
    }
}
