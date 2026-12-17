//! Workboard synchronization freshness and expiry evaluation.

/// Default maximum tracker age in milliseconds (30 minutes).
pub const DEFAULT_MAX_AGE_MS: i64 = 1_800_000;

/// Default tolerated future clock skew in milliseconds (60 seconds).
pub const DEFAULT_CLOCK_SKEW_MS: i64 = 60_000;

/// Maximum error summary length retained in freshness reports.
const MAX_ERROR_CHARS: usize = 200;

/// Expiry and clock-skew bounds for tracker freshness checks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FreshnessPolicy {
    /// Maximum tolerated age since the last successful sync in milliseconds.
    pub max_age_ms: i64,
    /// Maximum tolerated future skew in milliseconds.
    pub clock_skew_ms: i64,
}

impl FreshnessPolicy {
    /// Build a policy with the default 30-minute expiry and 60-second clock skew.
    pub const fn new() -> Self {
        Self {
            max_age_ms: DEFAULT_MAX_AGE_MS,
            clock_skew_ms: DEFAULT_CLOCK_SKEW_MS,
        }
    }

    /// Build a policy from a positive maximum age in whole seconds.
    pub fn from_max_age_seconds(seconds: i64) -> Option<Self> {
        if seconds < 1 {
            return None;
        }
        let max_age_ms = seconds.checked_mul(1_000)?;
        Some(Self {
            max_age_ms,
            clock_skew_ms: DEFAULT_CLOCK_SKEW_MS,
        })
    }
}

impl Default for FreshnessPolicy {
    fn default() -> Self {
        Self::new()
    }
}

/// Authoritative source used to evaluate workboard freshness.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FreshnessSource {
    /// Project-scoped `sync_state` row written inside the tracker's commit transaction.
    SyncState,
    /// Legacy file modification time fallback when no `sync_state` table exists.
    FileMtime,
}

impl FreshnessSource {
    /// Wire representation matching the monitor snapshot contract.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SyncState => "sync_state",
            Self::FileMtime => "mtime",
        }
    }
}

/// High-level freshness verdict for a tracker snapshot.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum FreshnessState {
    /// Last sync succeeded within the allowed expiry window.
    Fresh,
    /// Latest sync failed, but the prior successful sync is still within the expiry window.
    Degraded,
    /// No valid successful sync exists within the allowed expiry window.
    Stale,
}

impl FreshnessState {
    /// Wire representation matching the monitor snapshot contract.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Fresh => "fresh",
            Self::Degraded => "degraded",
            Self::Stale => "stale",
        }
    }
}

/// Recorded synchronization status from the writer or fallback check.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum SyncStatus {
    /// Writer recorded a complete, committed GitHub synchronization.
    Ok,
    /// Writer recorded a failed or refused synchronization attempt.
    Failed,
    /// `sync_state` table exists, but no sync row has been written yet.
    Never,
    /// `sync_state` rows exist, but none matches the configured project.
    WrongProject,
    /// Multiple project rows exist and no project filter was supplied.
    Ambiguous,
    /// Legacy file-mtime fallback with no writer sync metadata.
    Mtime,
}

impl SyncStatus {
    /// Parse a stored writer status string into a typed status when recognized.
    pub fn parse_stored(raw: &str) -> Option<Self> {
        match raw {
            "ok" => Some(Self::Ok),
            "failed" => Some(Self::Failed),
            _ => None,
        }
    }

    /// Wire representation matching the monitor snapshot contract.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Never => "never",
            Self::WrongProject => "wrong-project",
            Self::Ambiguous => "ambiguous",
            Self::Mtime => "mtime",
        }
    }
}

/// One project row read from the tracker's `sync_state` table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncRecord {
    /// Repository or project key (`owner/repo`).
    pub project: String,
    /// Unix epoch milliseconds of the last complete committed sync.
    pub last_success_at: Option<i64>,
    /// Unix epoch milliseconds of the most recent sync attempt.
    pub last_attempt_at: Option<i64>,
    /// Writer status recorded for the latest attempt.
    pub status: SyncStatus,
    /// Optional truncated error summary from a failed attempt.
    pub error: Option<String>,
}

/// Evaluated freshness verdict and timestamps for a tracker read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FreshnessReport {
    /// Whether freshness came from `sync_state` or file mtime.
    pub source: FreshnessSource,
    /// Resolved or requested project identifier, if any.
    pub project: Option<String>,
    /// Effective freshness state (`fresh`, `degraded`, or `stale`).
    pub state: FreshnessState,
    /// Underlying status code explaining how `state` was derived.
    pub status: SyncStatus,
    /// Authoritative timestamp of the last successful sync, when known.
    pub last_success_at: Option<i64>,
    /// Timestamp of the last sync attempt, when known.
    pub last_attempt_at: Option<i64>,
    /// Sanitized error text from a failed sync, when present.
    pub error: Option<String>,
    /// Effective freshness timestamp (`0` when stale/missing under `sync_state`).
    pub modified_ms: i64,
}

/// Return whether a timestamp fails the expiry or future clock-skew guard.
pub const fn is_stale(modified_ms: i64, now_ms: i64, policy: FreshnessPolicy) -> bool {
    if policy.max_age_ms < 1_000 || modified_ms <= 0 {
        return true;
    }
    match now_ms.checked_add(policy.clock_skew_ms) {
        Some(limit) if modified_ms > limit => return true,
        None => return true,
        Some(_) => {}
    }
    match now_ms.checked_sub(modified_ms) {
        Some(age) => age > policy.max_age_ms,
        None => true,
    }
}

/// Evaluate freshness strictly from `sync_state` rows without ever falling back to file mtime.
pub fn evaluate_sync_state(
    records: &[SyncRecord],
    project: Option<&str>,
    now_ms: i64,
    policy: FreshnessPolicy,
) -> FreshnessReport {
    let normalized = project.map(str::trim).filter(|value| !value.is_empty());
    let selected = match normalized {
        Some(target) => records.iter().find(|entry| entry.project == target),
        None if records.len() == 1 => records.first(),
        None => None,
    };
    let status = selected.map_or_else(
        || {
            if records.is_empty() {
                SyncStatus::Never
            } else if normalized.is_some() {
                SyncStatus::WrongProject
            } else {
                SyncStatus::Ambiguous
            }
        },
        |row| row.status,
    );
    let last_success_at = selected.and_then(|row| row.last_success_at.filter(|&ts| ts > 0));
    let last_attempt_at = selected.and_then(|row| row.last_attempt_at.filter(|&ts| ts > 0));
    let error = selected.and_then(|row| {
        row.error
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(|text| text.chars().take(MAX_ERROR_CHARS).collect::<String>())
    });
    let modified_ms = last_success_at.unwrap_or(0);
    let state = if is_stale(modified_ms, now_ms, policy) {
        FreshnessState::Stale
    } else if status == SyncStatus::Failed {
        FreshnessState::Degraded
    } else {
        FreshnessState::Fresh
    };
    FreshnessReport {
        source: FreshnessSource::SyncState,
        project: selected
            .map(|row| row.project.clone())
            .or_else(|| normalized.map(str::to_owned)),
        state,
        status,
        last_success_at,
        last_attempt_at,
        error,
        modified_ms,
    }
}

/// Evaluate freshness from legacy file modification time when no `sync_state` table exists.
pub fn evaluate_mtime(
    mtime_ms: i64,
    project: Option<&str>,
    now_ms: i64,
    policy: FreshnessPolicy,
) -> FreshnessReport {
    let normalized = project
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    let state = if is_stale(mtime_ms, now_ms, policy) {
        FreshnessState::Stale
    } else {
        FreshnessState::Fresh
    };
    FreshnessReport {
        source: FreshnessSource::FileMtime,
        project: normalized,
        state,
        status: SyncStatus::Mtime,
        last_success_at: (mtime_ms > 0).then_some(mtime_ms),
        last_attempt_at: None,
        error: None,
        modified_ms: mtime_ms.max(0),
    }
}

/// Parse an ISO-8601 / RFC 3339 timestamp with `Z` or numeric offset into positive Unix milliseconds.
pub fn parse_iso_utc_millis(input: &str) -> Option<i64> {
    if !input.is_ascii() {
        return None;
    }
    let bytes = input.as_bytes();
    if bytes.len() < 20
        || bytes[4] != b'-'
        || bytes[7] != b'-'
        || bytes[10] != b'T'
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year = parse_digits(&input[0..4])?;
    let month = parse_digits(&input[5..7])?;
    let day = parse_digits(&input[8..10])?;
    let hour = parse_digits(&input[11..13])?;
    let minute = parse_digits(&input[14..16])?;
    let second = parse_digits(&input[17..19])?;
    if !(1..=12).contains(&month)
        || !(1..=days_in_month(year, month)).contains(&day)
        || hour > 23
        || minute > 59
        || second > 59
    {
        return None;
    }
    let rest = &input[19..];
    let (millis, tz) = parse_fraction(rest)?;
    let offset_seconds = parse_offset_seconds(tz)?;
    let days = days_from_civil(year, month, day)?;
    let total_seconds = days
        .checked_mul(86_400)?
        .checked_add(hour * 3_600 + minute * 60 + second)?
        .checked_sub(offset_seconds)?;
    let total_ms = total_seconds.checked_mul(1_000)?.checked_add(millis)?;
    (total_ms > 0).then_some(total_ms)
}

fn parse_digits(slice: &str) -> Option<i64> {
    if slice.is_empty() || !slice.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    slice.parse::<i64>().ok()
}

fn parse_fraction(rest: &str) -> Option<(i64, &str)> {
    let Some(after_dot) = rest.strip_prefix('.') else {
        return Some((0, rest));
    };
    let digit_count = after_dot.bytes().take_while(u8::is_ascii_digit).count();
    if digit_count == 0 || digit_count > 9 {
        return None;
    }
    let frac = &after_dot[..digit_count];
    let millis = match frac.len() {
        1 => parse_digits(frac)? * 100,
        2 => parse_digits(frac)? * 10,
        _ => parse_digits(&frac[..3])?,
    };
    Some((millis, &after_dot[digit_count..]))
}

fn parse_offset_seconds(tz: &str) -> Option<i64> {
    if tz == "Z" {
        return Some(0);
    }
    let sign = match tz.as_bytes().first()? {
        b'+' => 1_i64,
        b'-' => -1_i64,
        _ => return None,
    };
    let rest = &tz[1..];
    let (h_str, m_str) = match rest.len() {
        4 => (&rest[0..2], &rest[2..4]),
        5 if rest.as_bytes()[2] == b':' => (&rest[0..2], &rest[3..5]),
        _ => return None,
    };
    let hours = parse_digits(h_str)?;
    let minutes = parse_digits(m_str)?;
    if hours > 23 || minutes > 59 {
        return None;
    }
    Some(sign * (hours * 3_600 + minutes * 60))
}

const fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

const fn days_in_month(year: i64, month: i64) -> i64 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if is_leap_year(year) => 29,
        2 => 28,
        _ => 0,
    }
}

fn days_from_civil(year: i64, month: i64, day: i64) -> Option<i64> {
    let adjusted_year = if month <= 2 { year - 1 } else { year };
    let era = adjusted_year.div_euclid(400);
    let yoe = adjusted_year.rem_euclid(400);
    let shifted_month = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * shifted_month + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era.checked_mul(146_097)?
        .checked_add(doe)?
        .checked_sub(719_468)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: i64 = 1_797_474_600_000; // 2026-12-17T02:30:00Z

    #[test]
    fn parses_iso_timestamps_with_utc_offsets_and_rejects_invalid_dates() {
        assert_eq!(parse_iso_utc_millis("2026-12-17T02:30:00Z"), Some(NOW));
        assert_eq!(parse_iso_utc_millis("2026-12-17T09:30:00+07:00"), Some(NOW));
        assert_eq!(
            parse_iso_utc_millis("2026-12-17T02:30:00.25Z"),
            Some(NOW + 250)
        );
        assert_eq!(
            parse_iso_utc_millis("2024-02-29T00:00:00Z"),
            Some(1_709_164_800_000)
        );
        assert_eq!(parse_iso_utc_millis("2026-02-29T00:00:00Z"), None);
        assert_eq!(parse_iso_utc_millis("not-a-date"), None);
        assert_eq!(parse_iso_utc_millis("2026-12-17 02:30:00Z"), None);
        assert_eq!(parse_iso_utc_millis("202🎉-12-17T02:30:00Z"), None);
    }

    #[test]
    fn evaluates_fresh_degraded_and_expired_sync_state() {
        let policy = FreshnessPolicy::default();
        let ok = SyncRecord {
            project: "team/app".into(),
            last_success_at: Some(NOW - 60_000),
            last_attempt_at: Some(NOW - 60_000),
            status: SyncStatus::Ok,
            error: None,
        };
        let fresh = evaluate_sync_state(std::slice::from_ref(&ok), Some("team/app"), NOW, policy);
        assert_eq!(fresh.state, FreshnessState::Fresh);
        assert_eq!(fresh.modified_ms, NOW - 60_000);

        let failed_recent = SyncRecord {
            status: SyncStatus::Failed,
            error: Some("gh pr list: error connecting to api.github.com".into()),
            ..ok.clone()
        };
        let degraded = evaluate_sync_state(&[failed_recent], Some("team/app"), NOW, policy);
        assert_eq!(degraded.state, FreshnessState::Degraded);
        assert_eq!(degraded.status, SyncStatus::Failed);
        assert_eq!(
            degraded.error.as_deref(),
            Some("gh pr list: error connecting to api.github.com")
        );

        let failed_expired = SyncRecord {
            last_success_at: Some(NOW - 31 * 60_000),
            status: SyncStatus::Failed,
            error: Some("offline".into()),
            ..ok
        };
        let stale = evaluate_sync_state(&[failed_expired], Some("team/app"), NOW, policy);
        assert_eq!(stale.state, FreshnessState::Stale);
    }

    #[test]
    fn fails_closed_on_never_wrong_project_ambiguous_and_future_skew() {
        let policy = FreshnessPolicy::default();
        let never = evaluate_sync_state(&[], Some("team/app"), NOW, policy);
        assert_eq!(never.state, FreshnessState::Stale);
        assert_eq!(never.status, SyncStatus::Never);
        assert_eq!(never.modified_ms, 0);

        let other = SyncRecord {
            project: "other/repo".into(),
            last_success_at: Some(NOW),
            last_attempt_at: Some(NOW),
            status: SyncStatus::Ok,
            error: None,
        };
        let wrong =
            evaluate_sync_state(std::slice::from_ref(&other), Some("team/app"), NOW, policy);
        assert_eq!(wrong.state, FreshnessState::Stale);
        assert_eq!(wrong.status, SyncStatus::WrongProject);

        let second = SyncRecord {
            project: "team/app".into(),
            ..other.clone()
        };
        let ambiguous = evaluate_sync_state(&[other, second], None, NOW, policy);
        assert_eq!(ambiguous.state, FreshnessState::Stale);
        assert_eq!(ambiguous.status, SyncStatus::Ambiguous);

        let future = SyncRecord {
            project: "team/app".into(),
            last_success_at: Some(NOW + 120_000),
            last_attempt_at: Some(NOW),
            status: SyncStatus::Ok,
            error: None,
        };
        assert_eq!(
            evaluate_sync_state(&[future], Some("team/app"), NOW, policy).state,
            FreshnessState::Stale
        );
    }
}
