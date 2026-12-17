//! Pure answer-batch lifecycle rules, SLA flags, UUID/key validation, and constant-time comparison.

/// Elapsed threshold (15 min) before an unacknowledged sent answer raises `No acknowledgement`.
pub const NO_ACK_THRESHOLD_MS: i64 = 900_000;

/// Elapsed threshold (30 min) before an acknowledged/in-progress answer raises `No progress`.
pub const NO_PROGRESS_THRESHOLD_MS: i64 = 1_800_000;

/// Elapsed threshold (60 s) for transient delivery/recording stages.
pub const TRANSIENT_STAGE_THRESHOLD_MS: i64 = 60_000;

/// Maximum note length accepted on answer submission.
pub const MAX_ANSWER_NOTE_CHARS: usize = 2_500;

/// Maximum progress/proof update text length.
pub const MAX_REPORT_TEXT_CHARS: usize = 1_500;

/// Maximum number of answers allowed in a single owner batch.
pub const MAX_ANSWERS_PER_BATCH: usize = 40;

/// Lifecycle stage of one owner decision/answer inside a batch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnswerStage {
    /// Saved locally, checking source revision.
    Recording,
    /// Verified against source revision, queued for delivery.
    Recorded,
    /// Currently being delivered to coordinator.
    Sending,
    /// Delivered to coordinator, awaiting acknowledgement.
    Sent,
    /// Acknowledged by coordinator.
    Ack,
    /// Coordinator reported active progress.
    Progress,
    /// Coordinator submitted completion proof/evidence.
    Proof,
    /// Owner verified completion proof.
    Verified,
    /// Source revision changed before recording completed.
    Conflict,
}

impl AnswerStage {
    /// Wire string matching `scripts/answer-store.mjs`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Recording => "recording",
            Self::Recorded => "recorded",
            Self::Sending => "sending",
            Self::Sent => "sent",
            Self::Ack => "ack",
            Self::Progress => "progress",
            Self::Proof => "proof",
            Self::Verified => "verified",
            Self::Conflict => "conflict",
        }
    }

    /// Parse a stored or wire stage name.
    pub fn parse_wire(raw: &str) -> Option<Self> {
        match raw {
            "recording" => Some(Self::Recording),
            "recorded" => Some(Self::Recorded),
            "sending" => Some(Self::Sending),
            "sent" => Some(Self::Sent),
            "ack" => Some(Self::Ack),
            "progress" => Some(Self::Progress),
            "proof" => Some(Self::Proof),
            "verified" => Some(Self::Verified),
            "conflict" => Some(Self::Conflict),
            _ => None,
        }
    }
}

/// Actionable SLA or conflict flag computed for an answer row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnswerFlag {
    /// Answer stayed in `sent` for at least 15 minutes.
    NoAcknowledgement,
    /// Answer stayed in `ack` or `progress` for at least 30 minutes.
    NoProgress,
    /// Answer stayed in `sending` for at least 60 seconds.
    DeliveryUncertain,
    /// Answer entered `conflict` because source changed.
    SourceChanged,
    /// Answer stayed in `recording` for at least 60 seconds.
    SourceSyncPending,
    /// Answer stayed in `recorded` for at least 60 seconds.
    DeliveryPending,
}

impl AnswerFlag {
    /// Wire label matching `scripts/answer-store.mjs::flag`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NoAcknowledgement => "No acknowledgement",
            Self::NoProgress => "No progress",
            Self::DeliveryUncertain => "Delivery uncertain",
            Self::SourceChanged => "Source changed",
            Self::SourceSyncPending => "Source sync pending",
            Self::DeliveryPending => "Delivery pending",
        }
    }
}

/// Whether an answer is receipt-only (already answered via review outcome or look proof).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ReceiptMode {
    /// Standard decision requiring full ack -> progress -> proof -> verified lifecycle.
    FullLifecycle,
    /// Review already answered; further `verified` transition is refused.
    ReceiptOnly,
}

/// Outcome of validating a coordinator/owner stage transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum TransitionAction {
    /// Record the new stage and event.
    Apply,
    /// Transition is an idempotent replay and needs no database write.
    IdempotentNoOp,
}

/// Validation failure returned by [`validate_stage_transition`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum AnswerRuleError {
    /// Update text is empty when required or exceeds length limit.
    InvalidText,
    /// Review was already answered and needs no further verification.
    ReceiptOnlyVerified,
    /// Stage transition violates the allowed lifecycle order.
    UnexpectedStage,
}

impl std::fmt::Display for AnswerRuleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::InvalidText => f.write_str("Supply a short update or evidence"),
            Self::ReceiptOnlyVerified => {
                f.write_str("Review already answered. No further verification required.")
            }
            Self::UnexpectedStage => f.write_str(
                "Unexpected stage. Acknowledge before progress and submit evidence before verification.",
            ),
        }
    }
}

/// Compute the SLA/conflict flag for one answer row at `now_ms`.
pub const fn evaluate_answer_flag(
    stage: AnswerStage,
    at_ms: i64,
    now_ms: i64,
) -> Option<AnswerFlag> {
    let elapsed = now_ms.saturating_sub(at_ms);
    match stage {
        AnswerStage::Sent if elapsed >= NO_ACK_THRESHOLD_MS => Some(AnswerFlag::NoAcknowledgement),
        AnswerStage::Ack | AnswerStage::Progress if elapsed >= NO_PROGRESS_THRESHOLD_MS => {
            Some(AnswerFlag::NoProgress)
        }
        AnswerStage::Sending if elapsed >= TRANSIENT_STAGE_THRESHOLD_MS => {
            Some(AnswerFlag::DeliveryUncertain)
        }
        AnswerStage::Conflict => Some(AnswerFlag::SourceChanged),
        AnswerStage::Recording if elapsed >= TRANSIENT_STAGE_THRESHOLD_MS => {
            Some(AnswerFlag::SourceSyncPending)
        }
        AnswerStage::Recorded if elapsed >= TRANSIENT_STAGE_THRESHOLD_MS => {
            Some(AnswerFlag::DeliveryPending)
        }
        _ => None,
    }
}

/// Validate a reported stage transition against `scripts/answer-store.mjs::report` rules.
///
/// # Errors
///
/// Returns [`AnswerRuleError`] when the text is invalid, a receipt-only review is verified again,
/// or the requested stage skips a prerequisite step.
pub fn validate_stage_transition(
    current: AnswerStage,
    last_detail: Option<&str>,
    next: AnswerStage,
    text: &str,
    receipt_mode: ReceiptMode,
) -> Result<TransitionAction, AnswerRuleError> {
    if text.len() > MAX_REPORT_TEXT_CHARS
        || text.contains('\0')
        || (text.trim().is_empty() && matches!(next, AnswerStage::Proof | AnswerStage::Progress))
    {
        return Err(AnswerRuleError::InvalidText);
    }
    if next == AnswerStage::Verified && receipt_mode == ReceiptMode::ReceiptOnly {
        return Err(AnswerRuleError::ReceiptOnlyVerified);
    }
    if current == next && last_detail == Some(text) {
        return Ok(TransitionAction::IdempotentNoOp);
    }
    if next == AnswerStage::Ack
        && matches!(
            current,
            AnswerStage::Ack | AnswerStage::Progress | AnswerStage::Proof | AnswerStage::Verified
        )
    {
        return Ok(TransitionAction::IdempotentNoOp);
    }
    let allowed = match next {
        AnswerStage::Ack => matches!(current, AnswerStage::Sending | AnswerStage::Sent),
        AnswerStage::Progress | AnswerStage::Proof => {
            matches!(current, AnswerStage::Ack | AnswerStage::Progress)
        }
        AnswerStage::Verified => current == AnswerStage::Proof,
        _ => false,
    };
    if allowed {
        Ok(TransitionAction::Apply)
    } else {
        Err(AnswerRuleError::UnexpectedStage)
    }
}

/// Check whether `raw` is a canonical 36-character hex UUID (`8-4-4-4-12`).
pub fn is_valid_uuid(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (idx, b) in bytes.iter().enumerate() {
        if matches!(idx, 8 | 13 | 18 | 23) {
            if *b != b'-' {
                return false;
            }
        } else if !b.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Check whether `raw` is a valid 64-character lowercase hex owner key.
pub fn is_valid_owner_key(raw: &str) -> bool {
    raw.len() == 64
        && raw
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

/// Constant-time byte slice equality for bearer token authentication.
pub fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut diff = 0_u8;
    for (a, b) in left.iter().zip(right.iter()) {
        diff |= a ^ b;
    }
    diff == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn evaluates_all_six_answer_flags_at_exact_boundaries() {
        let base = 10_000_000_i64;
        assert_eq!(
            evaluate_answer_flag(AnswerStage::Sent, base, base + NO_ACK_THRESHOLD_MS - 1),
            None
        );
        assert_eq!(
            evaluate_answer_flag(AnswerStage::Sent, base, base + NO_ACK_THRESHOLD_MS),
            Some(AnswerFlag::NoAcknowledgement)
        );
        assert_eq!(
            evaluate_answer_flag(AnswerStage::Ack, base, base + NO_PROGRESS_THRESHOLD_MS),
            Some(AnswerFlag::NoProgress)
        );
        assert_eq!(
            evaluate_answer_flag(
                AnswerStage::Sending,
                base,
                base + TRANSIENT_STAGE_THRESHOLD_MS
            ),
            Some(AnswerFlag::DeliveryUncertain)
        );
        assert_eq!(
            evaluate_answer_flag(AnswerStage::Conflict, base, base),
            Some(AnswerFlag::SourceChanged)
        );
        assert_eq!(
            evaluate_answer_flag(
                AnswerStage::Recording,
                base,
                base + TRANSIENT_STAGE_THRESHOLD_MS
            ),
            Some(AnswerFlag::SourceSyncPending)
        );
        assert_eq!(
            evaluate_answer_flag(
                AnswerStage::Recorded,
                base,
                base + TRANSIENT_STAGE_THRESHOLD_MS
            ),
            Some(AnswerFlag::DeliveryPending)
        );
    }

    #[test]
    fn enforces_stage_transitions_idempotency_and_receipt_only_guard() {
        assert_eq!(
            validate_stage_transition(
                AnswerStage::Sent,
                None,
                AnswerStage::Ack,
                "received",
                ReceiptMode::FullLifecycle,
            ),
            Ok(TransitionAction::Apply)
        );
        assert_eq!(
            validate_stage_transition(
                AnswerStage::Progress,
                Some("working"),
                AnswerStage::Ack,
                "late ack",
                ReceiptMode::FullLifecycle,
            ),
            Ok(TransitionAction::IdempotentNoOp)
        );
        assert_eq!(
            validate_stage_transition(
                AnswerStage::Proof,
                Some("link"),
                AnswerStage::Verified,
                "ok",
                ReceiptMode::ReceiptOnly,
            ),
            Err(AnswerRuleError::ReceiptOnlyVerified)
        );
        assert_eq!(
            validate_stage_transition(
                AnswerStage::Sent,
                None,
                AnswerStage::Proof,
                "skipping ack",
                ReceiptMode::FullLifecycle,
            ),
            Err(AnswerRuleError::UnexpectedStage)
        );
        assert_eq!(
            validate_stage_transition(
                AnswerStage::Ack,
                None,
                AnswerStage::Progress,
                "   ",
                ReceiptMode::FullLifecycle,
            ),
            Err(AnswerRuleError::InvalidText)
        );
    }

    #[test]
    fn validates_uuids_owner_keys_and_constant_time_eq() {
        assert!(is_valid_uuid("ebc9cd5f-0a78-466a-9c07-6e7caf200936"));
        assert!(!is_valid_uuid("not-a-uuid"));
        assert!(is_valid_owner_key(&"a".repeat(64)));
        assert!(!is_valid_owner_key(&"A".repeat(64)));
        assert!(constant_time_eq(b"Bearer abc", b"Bearer abc"));
        assert!(!constant_time_eq(b"Bearer abc", b"Bearer abd"));
        assert!(!constant_time_eq(b"short", b"longer"));
    }
}
