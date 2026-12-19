//! Pure domain types, constants, validators, and classifiers for zero-prose coordinator handoff.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use thiserror::Error;
use utoipa::ToSchema;

/// Maximum Unicode scalar characters allowed in `coordinator_checkpoint.focus_now`.
pub const CHECKPOINT_FOCUS_MAX_CHARS: usize = 200;

/// Maximum Unicode scalar characters allowed in `coordinator_checkpoint.watching_for`.
pub const CHECKPOINT_WATCHING_MAX_CHARS: usize = 200;

/// Maximum Unicode scalar characters allowed in `coordinator_checkpoint.standing_orders`.
pub const CHECKPOINT_ORDERS_MAX_CHARS: usize = 300;

/// Maximum Unicode scalar characters allowed in `coordinator_checkpoint.next_action`.
pub const CHECKPOINT_NEXT_MAX_CHARS: usize = 200;

/// Hard ceiling in Unicode scalar characters for the compact deterministic boot packet.
pub const BOOT_PACKET_MAX_CHARS: usize = 2_200;

/// Default interval in seconds between routine age-hygiene coordinator rotations (24 hours).
pub const DEFAULT_HYGIENE_INTERVAL_SECS: i64 = 86_400;

/// Minimum allowed interval in seconds between routine age-hygiene rotations (30 minutes).
pub const MIN_HYGIENE_INTERVAL_SECS: i64 = 1_800;

/// Maximum allowed interval in seconds between routine age-hygiene rotations (24 hours).
pub const MAX_HYGIENE_INTERVAL_SECS: i64 = 86_400;

/// Minimum active coordinator age in seconds before routine age-hygiene may rotate (30 minutes).
pub const MIN_HYGIENE_ACTIVE_AGE_SECS: i64 = 1_800;

/// Maximum wait in seconds for an in-flight turn to finish on routine or owner rotation.
pub const DEFAULT_DRAIN_TIMEOUT_SECS: i64 = 120;

/// Default timeout in seconds waiting for a nominated candidate to call `accept`.
pub const DEFAULT_ACCEPT_TIMEOUT_SECS: i64 = 90;

/// Default supervisor crash-recovery lease duration in seconds.
pub const DEFAULT_LEASE_SECS: i64 = 90;

/// Default cooldown duration in seconds applied to a quota-exhausted profile (60 minutes).
pub const DEFAULT_PROFILE_COOLDOWN_SECS: i64 = 3_600;

/// Maximum failed handoff attempts permitted within [`ATTEMPT_WINDOW_SECS`] before halting.
pub const MAX_HANDOFF_ATTEMPTS_WINDOW: usize = 3;

/// Sliding window duration in seconds for the handoff circuit breaker (30 minutes).
pub const ATTEMPT_WINDOW_SECS: i64 = 1_800;

/// Maximum Unicode scalar characters allowed in a coordinator profile identifier.
pub const PROFILE_ID_MAX_CHARS: usize = 48;

/// Maximum Unicode scalar characters allowed in a coordinator profile display label.
pub const PROFILE_LABEL_MAX_CHARS: usize = 80;

/// Maximum Unicode scalar characters retained in `coordinator_profiles.last_error`.
pub const PROFILE_LAST_ERROR_MAX_CHARS: usize = 240;

/// Cause that initiated a coordinator handoff.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum HandoffTrigger {
    /// Owner-initiated rotation from the board or CLI.
    #[default]
    Owner,
    /// Active session or candidate hit provider quota or rate limits.
    QuotaLimit,
    /// Active session errored or went missing.
    Error,
    /// Routine age-hygiene rotation after the configured interval.
    AgeHygiene,
}

impl HandoffTrigger {
    /// Stable lowercase wire identifier stored in `SQLite` and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Owner => "owner",
            Self::QuotaLimit => "quota_limit",
            Self::Error => "error",
            Self::AgeHygiene => "age_hygiene",
        }
    }

    /// Whether this trigger waits for an active turn to drain before spawning (Invariant I4).
    pub const fn requires_drain(self) -> bool {
        matches!(self, Self::Owner | Self::AgeHygiene)
    }

    /// Whether this trigger represents an error or quota failover rather than routine rotation.
    pub const fn is_failure_failover(self) -> bool {
        matches!(self, Self::QuotaLimit | Self::Error)
    }
}

impl fmt::Display for HandoffTrigger {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HandoffTrigger {
    type Err = HandoffValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "owner" => Ok(Self::Owner),
            "quota_limit" => Ok(Self::QuotaLimit),
            "error" => Ok(Self::Error),
            "age_hygiene" => Ok(Self::AgeHygiene),
            other => Err(HandoffValidationError::InvalidTrigger(other.to_owned())),
        }
    }
}

/// Phase of the single-writer coordinator handoff state machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum HandoffPhase {
    /// Request recorded; awaiting graceful drain or immediate failover dispatch.
    Queued,
    /// Operation ID and lease persisted; spawning or adopting replacement session.
    Spawning,
    /// Replacement session nominated as candidate; delivering deterministic boot packet.
    Booting,
    /// Boot packet delivered; waiting for candidate liveness confirmation via `accept`.
    AwaitingAccept,
    /// Candidate accepted; executing atomic authority and pointer cutover.
    Flipping,
    /// Steady state with one live active coordinator.
    #[default]
    Active,
    /// Halted by circuit breaker or exhausted profile ring; awaits owner action.
    Failed,
}

impl HandoffPhase {
    /// Stable lowercase wire identifier stored in `SQLite` and JSON.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Spawning => "spawning",
            Self::Booting => "booting",
            Self::AwaitingAccept => "awaiting_accept",
            Self::Flipping => "flipping",
            Self::Active => "active",
            Self::Failed => "failed",
        }
    }

    /// Whether a handoff transfer is currently in progress.
    pub const fn is_in_flight(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Spawning | Self::Booting | Self::AwaitingAccept | Self::Flipping
        )
    }
}

impl fmt::Display for HandoffPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for HandoffPhase {
    type Err = HandoffValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "queued" => Ok(Self::Queued),
            "spawning" => Ok(Self::Spawning),
            "booting" => Ok(Self::Booting),
            "awaiting_accept" => Ok(Self::AwaitingAccept),
            "flipping" => Ok(Self::Flipping),
            "active" => Ok(Self::Active),
            "failed" => Ok(Self::Failed),
            other => Err(HandoffValidationError::InvalidPhase(other.to_owned())),
        }
    }
}

/// Availability state of a profile in the coordinator failover ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum ProfileStatus {
    /// Profile currently owns the live coordinator session.
    Active,
    /// Profile is enabled and outside cooldown, ready for failover.
    Ready,
    /// Profile recently hit quota limits and is cooling down.
    Cooldown,
    /// Profile has been administratively disabled.
    Disabled,
}

impl ProfileStatus {
    /// Stable lowercase wire identifier emitted to the Owner Board.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Ready => "ready",
            Self::Cooldown => "cooldown",
            Self::Disabled => "disabled",
        }
    }
}

impl fmt::Display for ProfileStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ProfileStatus {
    type Err = HandoffValidationError;

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Ok(Self::Active),
            "ready" => Ok(Self::Ready),
            "cooldown" => Ok(Self::Cooldown),
            "disabled" => Ok(Self::Disabled),
            other => Err(HandoffValidationError::InvalidProfileStatus(
                other.to_owned(),
            )),
        }
    }
}

/// Runtime-observed health of a coordinator session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", content = "detail", rename_all = "snake_case")]
#[non_exhaustive]
pub enum SessionHealth {
    /// Session is actively executing a turn or waiting on a tool call.
    Running,
    /// Session is alive, unarchived, and idle.
    Idle,
    /// Session hit provider quota, rate limit, or billing cap.
    QuotaExhausted(String),
    /// Session encountered a non-quota error.
    Errored(String),
    /// Session does not exist, was archived, or is no longer tracked by the runtime.
    Missing,
}

impl SessionHealth {
    /// Whether this health state requires immediate failover without waiting for drain.
    pub const fn requires_immediate_failover(&self) -> bool {
        matches!(
            self,
            Self::QuotaExhausted(_) | Self::Errored(_) | Self::Missing
        )
    }
}

/// Validation failure returned by pure handoff domain checks.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[non_exhaustive]
pub enum HandoffValidationError {
    /// A rolling-intent checkpoint slot exceeded its character cap.
    #[error("checkpoint field `{field}` exceeds {max_chars} chars (got {actual_chars})")]
    SlotTooLong {
        /// Column name of the offending checkpoint slot.
        field: &'static str,
        /// Hard Unicode scalar character limit.
        max_chars: usize,
        /// Observed Unicode scalar character count after sanitization.
        actual_chars: usize,
    },
    /// Unrecognized handoff trigger name.
    #[error("invalid handoff trigger `{0}`")]
    InvalidTrigger(String),
    /// Unrecognized handoff phase name.
    #[error("invalid handoff phase `{0}`")]
    InvalidPhase(String),
    /// Unrecognized profile status name.
    #[error("invalid profile status `{0}`")]
    InvalidProfileStatus(String),
    /// Age-hygiene interval fell outside the permitted bounds.
    #[error("hygiene interval {secs}s outside allowed range {min}..={max}s")]
    InvalidHygieneInterval {
        /// Caller-supplied interval in seconds.
        secs: i64,
        /// Minimum permitted interval in seconds.
        min: i64,
        /// Maximum permitted interval in seconds.
        max: i64,
    },
    /// Profile identifier is empty, too long, or contains disallowed characters.
    #[error("invalid profile id `{0}`")]
    InvalidProfileId(String),
    /// Profile display label is empty or too long.
    #[error("invalid profile label `{0}`")]
    InvalidProfileLabel(String),
    /// Profile provider name is empty.
    #[error("invalid profile provider `{0}`")]
    InvalidProfileProvider(String),
    /// Profile priority must be at least 1.
    #[error("invalid profile priority {0}: expected >= 1")]
    InvalidProfilePriority(i64),
}

/// Sanitized, char-cap-validated partial update for `coordinator_checkpoint`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ValidatedCheckpointPatch {
    /// Optional replacement value for `focus_now` (`<= 200` chars).
    pub focus_now: Option<String>,
    /// Optional replacement value for `watching_for` (`<= 200` chars).
    pub watching_for: Option<String>,
    /// Optional replacement value for `standing_orders` (`<= 300` chars).
    pub standing_orders: Option<String>,
    /// Optional replacement value for `next_action` (`<= 200` chars).
    pub next_action: Option<String>,
}

/// Sanitize and validate one checkpoint slot against its Unicode scalar character cap.
///
/// Control characters (`\r`, `\n`, `\t`) are collapsed into spaces, other control characters are
/// stripped, leading/trailing whitespace is trimmed, and the resulting scalar count is checked
/// against `max_chars`.
///
/// # Errors
///
/// Returns [`HandoffValidationError::SlotTooLong`] if the sanitized text exceeds `max_chars`.
pub fn validate_checkpoint_slot(
    field: &'static str,
    raw: &str,
    max_chars: usize,
) -> Result<String, HandoffValidationError> {
    let cleaned = sanitize_inline_text(raw);
    let actual_chars = cleaned.chars().count();
    if actual_chars > max_chars {
        return Err(HandoffValidationError::SlotTooLong {
            field,
            max_chars,
            actual_chars,
        });
    }
    Ok(cleaned)
}

/// Validate an optional partial update to the four rolling-intent checkpoint slots.
///
/// # Errors
///
/// Returns [`HandoffValidationError::SlotTooLong`] if any provided field exceeds its hard cap.
pub fn validate_checkpoint_patch(
    focus_now: Option<&str>,
    watching_for: Option<&str>,
    standing_orders: Option<&str>,
    next_action: Option<&str>,
) -> Result<ValidatedCheckpointPatch, HandoffValidationError> {
    Ok(ValidatedCheckpointPatch {
        focus_now: focus_now
            .map(|v| validate_checkpoint_slot("focus_now", v, CHECKPOINT_FOCUS_MAX_CHARS))
            .transpose()?,
        watching_for: watching_for
            .map(|v| validate_checkpoint_slot("watching_for", v, CHECKPOINT_WATCHING_MAX_CHARS))
            .transpose()?,
        standing_orders: standing_orders
            .map(|v| validate_checkpoint_slot("standing_orders", v, CHECKPOINT_ORDERS_MAX_CHARS))
            .transpose()?,
        next_action: next_action
            .map(|v| validate_checkpoint_slot("next_action", v, CHECKPOINT_NEXT_MAX_CHARS))
            .transpose()?,
    })
}

/// Validate a routine age-hygiene rotation interval in seconds.
///
/// # Errors
///
/// Returns [`HandoffValidationError::InvalidHygieneInterval`] when `secs` is outside
/// `[MIN_HYGIENE_INTERVAL_SECS, MAX_HYGIENE_INTERVAL_SECS]`.
pub fn validate_hygiene_interval(secs: i64) -> Result<i64, HandoffValidationError> {
    if !(MIN_HYGIENE_INTERVAL_SECS..=MAX_HYGIENE_INTERVAL_SECS).contains(&secs) {
        return Err(HandoffValidationError::InvalidHygieneInterval {
            secs,
            min: MIN_HYGIENE_INTERVAL_SECS,
            max: MAX_HYGIENE_INTERVAL_SECS,
        });
    }
    Ok(secs)
}

/// Validate and normalize a coordinator profile identifier.
///
/// # Errors
///
/// Returns [`HandoffValidationError::InvalidProfileId`] when the identifier is empty, longer than
/// [`PROFILE_ID_MAX_CHARS`], or contains characters outside ASCII alphanumerics and `-_.:`.
pub fn validate_profile_id(raw: &str) -> Result<String, HandoffValidationError> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.chars().count() > PROFILE_ID_MAX_CHARS
        || !trimmed
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_.:".contains(&b))
    {
        return Err(HandoffValidationError::InvalidProfileId(trimmed.to_owned()));
    }
    Ok(trimmed.to_owned())
}

/// Validate and sanitize a coordinator profile display label.
///
/// # Errors
///
/// Returns [`HandoffValidationError::InvalidProfileLabel`] if empty or longer than
/// [`PROFILE_LABEL_MAX_CHARS`].
pub fn validate_profile_label(raw: &str) -> Result<String, HandoffValidationError> {
    let cleaned = sanitize_inline_text(raw);
    if cleaned.is_empty() || cleaned.chars().count() > PROFILE_LABEL_MAX_CHARS {
        return Err(HandoffValidationError::InvalidProfileLabel(cleaned));
    }
    Ok(cleaned)
}

/// Validate a coordinator profile provider name.
///
/// # Errors
///
/// Returns [`HandoffValidationError::InvalidProfileProvider`] if empty after trimming.
pub fn validate_profile_provider(raw: &str) -> Result<String, HandoffValidationError> {
    let cleaned = sanitize_inline_text(raw);
    if cleaned.is_empty() {
        return Err(HandoffValidationError::InvalidProfileProvider(cleaned));
    }
    Ok(cleaned)
}

/// Validate a coordinator profile ring priority (`>= 1`).
///
/// # Errors
///
/// Returns [`HandoffValidationError::InvalidProfilePriority`] if `priority < 1`.
pub fn validate_profile_priority(priority: i64) -> Result<i64, HandoffValidationError> {
    if priority < 1 {
        return Err(HandoffValidationError::InvalidProfilePriority(priority));
    }
    Ok(priority)
}

/// Classify whether a provider error message indicates quota, credit, or rate-limit exhaustion.
///
/// Matches HTTP `429` status tokens (avoiding issue/PR numbers such as `#429` or larger numbers)
/// and standard provider quota/rate-limit phrases case-insensitively.
#[must_use]
pub fn is_quota_limit_error(text: &str) -> bool {
    const PHRASES: &[&str] = &[
        "usage limit",
        "rate limit",
        "rate_limit",
        "hit your limit",
        "out of credits",
        "quota exceeded",
        "insufficient_quota",
        "credit balance",
        "spending limit",
        "billing limit",
        "too many requests",
        "overloaded_error",
        "limit reached",
    ];
    let lower = text.to_ascii_lowercase();
    if PHRASES.iter().any(|phrase| lower.contains(phrase)) {
        return true;
    }
    if contains_word(&lower, "quota") {
        return true;
    }
    contains_http_429(&lower)
}

/// Collapse control characters and whitespace runs into single spaces and trim ends.
#[must_use]
pub fn sanitize_inline_text(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = true;
    for ch in raw.chars() {
        if matches!(ch, '\n' | '\r' | '\t' | ' ') {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else if !ch.is_control() {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

/// Truncate a string to at most `max_chars` Unicode scalar characters, appending `'…'` when
/// truncated and `max_chars >= 1`.
#[must_use]
pub fn truncate_to_chars(raw: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = raw.chars().count();
    if count <= max_chars {
        return raw.to_owned();
    }
    if max_chars == 1 {
        return "…".to_owned();
    }
    let mut out: String = raw.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn contains_word(lower: &str, word: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|token| token == word)
}

fn contains_http_429(lower: &str) -> bool {
    let bytes = lower.as_bytes();
    let needle = b"429";
    let mut start = 0;
    while let Some(offset) = lower[start..].find("429") {
        let idx = start + offset;
        let prev = idx.checked_sub(1).map(|i| bytes[i]);
        let next = bytes.get(idx + needle.len()).copied();
        let prev_ok = prev.is_none_or(|b| !b.is_ascii_digit() && b != b'#');
        let next_ok = next.is_none_or(|b| !b.is_ascii_digit());
        if prev_ok && next_ok {
            return true;
        }
        start = idx + needle.len();
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn quota_limit_classifier_matches_provider_signals_and_ignores_unrelated_text() {
        for signal in [
            "HTTP 429 Too Many Requests",
            "status=429",
            "429",
            "You have hit your limit for Claude Max",
            "API usage limit reached, try again later",
            "rate_limit_error: slow down",
            "Rate limit exceeded for organization",
            "Account is out of credits",
            "Quota exceeded for model",
            "Insufficient credit balance",
            "overloaded_error from upstream",
        ] {
            assert!(
                is_quota_limit_error(signal),
                "expected quota match for: {signal}"
            );
        }

        for benign in [
            "",
            "connection reset by peer",
            "merged PR #429 cleanly",
            "port 14290 timed out",
            "build failed with exit code 2",
            "session archived by user",
        ] {
            assert!(
                !is_quota_limit_error(benign),
                "unexpected quota match for: {benign}"
            );
        }
    }

    #[test]
    fn checkpoint_validation_enforces_unicode_char_caps_and_strips_control_chars() {
        let ok = validate_checkpoint_patch(
            Some("  Landing PR #1842\n\tafter fix\x07 "),
            Some("CI green"),
            Some(&"ส".repeat(CHECKPOINT_ORDERS_MAX_CHARS)),
            Some("Advance train"),
        )
        .expect("valid patch");
        assert_eq!(ok.focus_now.as_deref(), Some("Landing PR #1842 after fix"));
        assert_eq!(
            ok.standing_orders.as_deref().map(|s| s.chars().count()),
            Some(CHECKPOINT_ORDERS_MAX_CHARS)
        );

        let too_long = "a".repeat(CHECKPOINT_FOCUS_MAX_CHARS + 1);
        let err = validate_checkpoint_patch(Some(&too_long), None, None, None)
            .expect_err("over-cap focus_now must fail");
        assert_eq!(
            err,
            HandoffValidationError::SlotTooLong {
                field: "focus_now",
                max_chars: CHECKPOINT_FOCUS_MAX_CHARS,
                actual_chars: CHECKPOINT_FOCUS_MAX_CHARS + 1,
            }
        );
    }

    #[test]
    fn trigger_phase_and_status_round_trip_wire_names() {
        for trigger in [
            HandoffTrigger::Owner,
            HandoffTrigger::QuotaLimit,
            HandoffTrigger::Error,
            HandoffTrigger::AgeHygiene,
        ] {
            assert_eq!(
                HandoffTrigger::from_str(trigger.as_str()).expect("parse trigger"),
                trigger
            );
        }
        for phase in [
            HandoffPhase::Queued,
            HandoffPhase::Spawning,
            HandoffPhase::Booting,
            HandoffPhase::AwaitingAccept,
            HandoffPhase::Flipping,
            HandoffPhase::Active,
            HandoffPhase::Failed,
        ] {
            assert_eq!(
                HandoffPhase::from_str(phase.as_str()).expect("parse phase"),
                phase
            );
        }
        for status in [
            ProfileStatus::Active,
            ProfileStatus::Ready,
            ProfileStatus::Cooldown,
            ProfileStatus::Disabled,
        ] {
            assert_eq!(
                ProfileStatus::from_str(status.as_str()).expect("parse status"),
                status
            );
        }
        assert!(HandoffTrigger::Owner.requires_drain());
        assert!(HandoffTrigger::AgeHygiene.requires_drain());
        assert!(!HandoffTrigger::QuotaLimit.requires_drain());
        assert!(!HandoffTrigger::Error.requires_drain());
    }

    #[test]
    fn hygiene_interval_and_profile_validators_enforce_bounds() {
        assert_eq!(
            validate_hygiene_interval(MIN_HYGIENE_INTERVAL_SECS).expect("min"),
            MIN_HYGIENE_INTERVAL_SECS
        );
        assert_eq!(
            validate_hygiene_interval(DEFAULT_HYGIENE_INTERVAL_SECS).expect("default"),
            DEFAULT_HYGIENE_INTERVAL_SECS
        );
        assert!(validate_hygiene_interval(MIN_HYGIENE_INTERVAL_SECS - 1).is_err());
        assert!(validate_hygiene_interval(MAX_HYGIENE_INTERVAL_SECS + 1).is_err());

        assert_eq!(validate_profile_id("claude-m").expect("id"), "claude-m");
        assert!(validate_profile_id("").is_err());
        assert!(validate_profile_id("bad id/slash").is_err());
        assert!(validate_profile_priority(0).is_err());
        assert_eq!(validate_profile_priority(1).expect("prio"), 1);

        assert_eq!(truncate_to_chars("abcdef", 4), "abc…");
        assert_eq!(truncate_to_chars("abcd", 4), "abcd");
    }
}
