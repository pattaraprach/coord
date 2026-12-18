//! Timeline page normalization and continuity validation ported from `adapters/paseo/page.mjs`.

use serde::Serialize;

use super::protocol::{AgentSnapshot, RawTimelineEntry, RawTimelinePage};
use super::sessions::PaseoSessionTarget;

/// Failure modes raised while normalizing a raw Paseo timeline page.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum PageNormalizeError {
    /// Timeline response carried an operational error (maps to `"unavailable"`).
    #[error("timeline unavailable: {0}")]
    Unavailable(String),
    /// History continuity check failed closed (maps to `"gap"`).
    #[error("history gap: {0}")]
    HistoryGap(String),
}

/// Prior persisted checkpoint state for one Paseo feed source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PriorCheckpoint {
    /// Previously committed timeline epoch, if any.
    pub epoch: Option<String>,
    /// Highest sequence number already processed in `epoch`.
    pub through: i64,
    /// Total number of user messages committed as receipts for this source.
    pub position: i64,
    /// Latest observed event activity timestamp in Unix seconds.
    pub activity_at: Option<i64>,
}

/// One normalized user message extracted from a Paseo timeline page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NormalizedMessage {
    /// Starting sequence number of this user message in the current epoch.
    pub seq: i64,
    /// Non-empty message text.
    pub text: String,
}

/// SHA-256 prefix proof accompanying an epoch-reset replay page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ReplayProof {
    /// Prior epoch whose saved receipts are being proven.
    pub epoch: String,
    /// Prior sequence cursor in `epoch`.
    pub through: i64,
    /// Number of prior user messages hashed.
    pub position: i64,
    /// Lowercase hex SHA-256 over `u64_be(text.len()) || text_bytes` for the prefix.
    pub sha256: String,
}

/// JSON payload matching `coord_intake::sync` (`requests/capture/page.rs`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SyncPagePayload {
    /// Canonical source identifier (`paseo/<server>/<agent>`).
    pub source: String,
    /// Observation timestamp in Unix seconds.
    pub observed_at: i64,
    /// Feed state (`idle`, `running`, `permission`, `error`, `stopped`, `unknown`, `gap`, `unavailable`).
    pub state: String,
    /// Current timeline epoch (omitted on `gap` / `unavailable` payloads).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub epoch: Option<String>,
    /// Previous sequence cursor before this page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub after: Option<i64>,
    /// Optional epoch-reset replay proof.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub replay: Option<ReplayProof>,
    /// New inclusive sequence cursor after this page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub through: Option<i64>,
    /// Latest event timestamp observed in Unix seconds.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub activity_at: Option<i64>,
    /// Whether newer entries remain unconsumed on the daemon.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub backlog: Option<bool>,
    /// Ordered user messages to capture in this page.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub messages: Vec<NormalizedMessage>,
}

impl SyncPagePayload {
    /// Build a fail-closed `"gap"` observation payload that does not advance history.
    pub fn gap(source: &str, observed_at: i64) -> Self {
        Self {
            source: source.to_owned(),
            observed_at,
            state: "gap".to_owned(),
            epoch: None,
            after: None,
            replay: None,
            through: None,
            activity_at: None,
            backlog: None,
            messages: Vec::new(),
        }
    }

    /// Build an `"unavailable"` observation payload that does not advance history.
    pub fn unavailable(source: &str, observed_at: i64) -> Self {
        Self {
            source: source.to_owned(),
            observed_at,
            state: "unavailable".to_owned(),
            epoch: None,
            after: None,
            replay: None,
            through: None,
            activity_at: None,
            backlog: None,
            messages: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PageBacklog {
    Complete,
    HasNewer,
}

impl PageBacklog {
    const fn has_newer(self) -> bool {
        matches!(self, Self::HasNewer)
    }
}

/// Validate continuity and normalize one raw Paseo timeline page into a [`SyncPagePayload`].
///
/// # Errors
/// Returns [`PageNormalizeError::Unavailable`] when the daemon reported a timeline error, or
/// [`PageNormalizeError::HistoryGap`] when any continuity, boundary, or entry invariant fails.
pub fn normalize_page(
    page: &RawTimelinePage,
    target: &PaseoSessionTarget,
    prior: Option<&PriorCheckpoint>,
    observed_at: i64,
    agent: &AgentSnapshot,
) -> Result<SyncPagePayload, PageNormalizeError> {
    if let Some(error) = page.error.as_deref().filter(|err| !err.is_empty()) {
        return Err(PageNormalizeError::Unavailable(error.to_owned()));
    }
    let after = prior.map_or(0, |checkpoint| checkpoint.through);
    let (entries, backlog) = validate_page_header(page, target, prior)?;
    let through = validate_page_boundaries(page, entries, backlog, after)?;
    let (messages, activity_at) = extract_messages(
        entries,
        after,
        through,
        observed_at,
        prior.and_then(|checkpoint| checkpoint.activity_at),
    )?;
    Ok(SyncPagePayload {
        source: target.source.clone(),
        observed_at,
        state: map_agent_state(agent),
        epoch: Some(page.epoch.clone()),
        after: Some(after),
        replay: None,
        through: Some(through),
        activity_at,
        backlog: Some(backlog.has_newer()),
        messages,
    })
}

fn validate_page_header<'a>(
    page: &'a RawTimelinePage,
    target: &PaseoSessionTarget,
    prior: Option<&PriorCheckpoint>,
) -> Result<(&'a [RawTimelineEntry], PageBacklog), PageNormalizeError> {
    let epoch_changed = prior
        .and_then(|checkpoint| checkpoint.epoch.as_deref())
        .filter(|epoch| !epoch.is_empty())
        .is_some_and(|prior_epoch| prior_epoch != page.epoch);
    let has_retirements = page
        .retirements
        .as_ref()
        .is_some_and(|items| !items.is_empty());
    let discontinuity = page.agent_id != target.agent
        || page.epoch.is_empty()
        || page.flags.reset
        || page.flags.gap
        || page.flags.stale_cursor
        || epoch_changed
        || has_retirements;
    if discontinuity {
        return Err(PageNormalizeError::HistoryGap(
            "history discontinuity".to_owned(),
        ));
    }
    let entries = page
        .entries
        .as_deref()
        .ok_or_else(|| PageNormalizeError::HistoryGap("missing entries".to_owned()))?;
    let backlog = match page.has_newer {
        Some(true) => PageBacklog::HasNewer,
        Some(false) => PageBacklog::Complete,
        None => {
            return Err(PageNormalizeError::HistoryGap(
                "missing hasNewer flag".to_owned(),
            ));
        }
    };
    Ok((entries, backlog))
}

fn validate_page_boundaries(
    page: &RawTimelinePage,
    entries: &[RawTimelineEntry],
    backlog: PageBacklog,
    after: i64,
) -> Result<i64, PageNormalizeError> {
    if entries.is_empty() {
        let advanced =
            backlog.has_newer() || page.end_cursor.as_ref().is_some_and(|c| c.seq != after);
        if advanced {
            return Err(PageNormalizeError::HistoryGap(
                "empty page advanced".to_owned(),
            ));
        }
        return Ok(after);
    }
    let expected_start = after
        .checked_add(1)
        .ok_or_else(|| PageNormalizeError::HistoryGap("cursor overflow".to_owned()))?;
    let Some(start) = page.start_cursor.as_ref() else {
        return Err(PageNormalizeError::HistoryGap(
            "unverified history boundary".to_owned(),
        ));
    };
    let Some(end) = page.end_cursor.as_ref() else {
        return Err(PageNormalizeError::HistoryGap(
            "unverified history boundary".to_owned(),
        ));
    };
    if start.epoch != page.epoch
        || start.seq != expected_start
        || end.epoch != page.epoch
        || end.seq < 0
    {
        return Err(PageNormalizeError::HistoryGap(
            "unverified history boundary".to_owned(),
        ));
    }
    Ok(end.seq)
}

fn extract_messages(
    entries: &[RawTimelineEntry],
    after: i64,
    through: i64,
    observed_at: i64,
    prior_activity_at: Option<i64>,
) -> Result<(Vec<NormalizedMessage>, Option<i64>), PageNormalizeError> {
    let mut messages = Vec::new();
    let mut latest = prior_activity_at;
    for entry in entries {
        let seq_start = entry
            .seq_start
            .ok_or_else(|| PageNormalizeError::HistoryGap("invalid event".to_owned()))?;
        let seq_end = entry.seq_end.unwrap_or(seq_start);
        let item = entry
            .item
            .as_ref()
            .ok_or_else(|| PageNormalizeError::HistoryGap("invalid event".to_owned()))?;
        let item_type = item
            .item_type
            .as_deref()
            .filter(|kind| !kind.is_empty())
            .ok_or_else(|| PageNormalizeError::HistoryGap("invalid event".to_owned()))?;
        if seq_start < 1
            || seq_end < seq_start
            || seq_end <= after
            || seq_start > through
            || matches!(item_type, "rewind" | "replacement")
        {
            return Err(PageNormalizeError::HistoryGap("invalid event".to_owned()));
        }
        if let Some(at) = entry
            .timestamp
            .as_deref()
            .and_then(coord_domain::parse_iso_utc_millis)
            .map(|ms| ms.div_euclid(1_000))
            && at <= observed_at
        {
            latest = Some(latest.unwrap_or(0).max(at));
        }
        if item_type != "user_message" {
            continue;
        }
        if seq_start <= after || seq_end > through {
            return Err(PageNormalizeError::HistoryGap(
                "ambiguous user message".to_owned(),
            ));
        }
        let Some(raw_text) = item.text.as_deref() else {
            return Err(PageNormalizeError::HistoryGap(
                "unreadable message".to_owned(),
            ));
        };
        if raw_text.trim().is_empty() {
            continue;
        }
        messages.push(NormalizedMessage {
            seq: seq_start,
            text: raw_text.to_owned(),
        });
    }
    messages.sort_by_key(|msg| msg.seq);
    Ok((messages, latest))
}

fn map_agent_state(agent: &AgentSnapshot) -> String {
    if !agent.pending_permissions.is_empty() {
        return "permission".to_owned();
    }
    match agent.status.as_str() {
        "idle" | "running" | "error" | "stopped" => agent.status.clone(),
        _ => "unknown".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::paseo::protocol::{RawTimelineItem, TimelineCursor, TimelineDiscontinuityFlags};
    use serde_json::json;

    fn sample_target() -> PaseoSessionTarget {
        PaseoSessionTarget::new("srv_test", "demo").unwrap()
    }

    fn sample_prior() -> PriorCheckpoint {
        PriorCheckpoint {
            epoch: Some("e".to_owned()),
            through: 10,
            position: 1,
            activity_at: None,
        }
    }

    fn sample_agent() -> AgentSnapshot {
        AgentSnapshot {
            id: "demo".to_owned(),
            status: "running".to_owned(),
            pending_permissions: vec![json!(1)],
            provider: None,
            archived_at: None,
        }
    }

    fn entry(seq_start: i64, item_type: &str) -> RawTimelineEntry {
        RawTimelineEntry {
            seq_start: Some(seq_start),
            seq_end: None,
            item: Some(RawTimelineItem {
                item_type: Some(item_type.to_owned()),
                text: Some("hello".to_owned()),
            }),
            timestamp: Some("1970-01-01T00:00:45Z".to_owned()),
        }
    }

    fn sample_page() -> RawTimelinePage {
        RawTimelinePage {
            request_id: "req-1".to_owned(),
            agent_id: "demo".to_owned(),
            agent: None,
            epoch: "e".to_owned(),
            flags: TimelineDiscontinuityFlags::default(),
            start_cursor: Some(TimelineCursor {
                epoch: "e".to_owned(),
                seq: 11,
            }),
            end_cursor: Some(TimelineCursor {
                epoch: "e".to_owned(),
                seq: 13,
            }),
            has_newer: Some(true),
            entries: Some(vec![
                entry(11, "tool_call"),
                entry(12, "user_message"),
                entry(13, "assistant_message"),
            ]),
            retirements: None,
            error: None,
        }
    }

    #[test]
    fn normalizes_user_messages_and_empty_pages() {
        let out = normalize_page(
            &sample_page(),
            &sample_target(),
            Some(&sample_prior()),
            50,
            &sample_agent(),
        )
        .unwrap();
        assert_eq!(out.source, "paseo/srv_test/demo");
        assert_eq!(out.epoch.as_deref(), Some("e"));
        assert_eq!(out.after, Some(10));
        assert_eq!(out.through, Some(13));
        assert_eq!(out.observed_at, 50);
        assert_eq!(out.activity_at, Some(45));
        assert_eq!(out.state, "permission");
        assert_eq!(out.backlog, Some(true));
        assert_eq!(
            out.messages,
            vec![NormalizedMessage {
                seq: 12,
                text: "hello".to_owned()
            }]
        );

        let mut empty = sample_page();
        empty.entries = Some(Vec::new());
        empty.start_cursor = None;
        empty.end_cursor = None;
        empty.has_newer = Some(false);
        let empty_out = normalize_page(
            &empty,
            &sample_target(),
            Some(&sample_prior()),
            50,
            &sample_agent(),
        )
        .unwrap();
        assert_eq!(empty_out.through, Some(10));
    }

    #[test]
    fn allows_spanning_tool_call_but_rejects_spanning_user_message() {
        let mut overlap = entry(9, "tool_call");
        overlap.seq_end = Some(12);
        let mut page = sample_page();
        page.entries = Some(vec![overlap, entry(13, "user_message")]);
        let out = normalize_page(
            &page,
            &sample_target(),
            Some(&sample_prior()),
            50,
            &sample_agent(),
        )
        .unwrap();
        assert_eq!(
            out.messages,
            vec![NormalizedMessage {
                seq: 13,
                text: "hello".to_owned()
            }]
        );

        let mut bad_user = entry(10, "user_message");
        bad_user.seq_end = Some(11);
        page.entries = Some(vec![bad_user]);
        let err = normalize_page(
            &page,
            &sample_target(),
            Some(&sample_prior()),
            50,
            &sample_agent(),
        )
        .unwrap_err();
        assert!(matches!(err, PageNormalizeError::HistoryGap(_)));
    }

    #[test]
    fn skips_empty_or_whitespace_user_messages_without_history_gap() {
        let mut page = sample_page();
        page.end_cursor = Some(TimelineCursor {
            epoch: "e".to_owned(),
            seq: 14,
        });
        page.entries = Some(vec![
            entry(11, "tool_call"),
            RawTimelineEntry {
                seq_start: Some(12),
                seq_end: Some(12),
                item: Some(RawTimelineItem {
                    item_type: Some("user_message".to_owned()),
                    text: Some(String::new()),
                }),
                timestamp: Some("1970-01-01T00:00:46Z".to_owned()),
            },
            RawTimelineEntry {
                seq_start: Some(13),
                seq_end: Some(13),
                item: Some(RawTimelineItem {
                    item_type: Some("user_message".to_owned()),
                    text: Some("   \n\t ".to_owned()),
                }),
                timestamp: Some("1970-01-01T00:00:47Z".to_owned()),
            },
            entry(14, "user_message"),
        ]);
        let out = normalize_page(
            &page,
            &sample_target(),
            Some(&sample_prior()),
            50,
            &sample_agent(),
        )
        .expect("empty-text user_message must not poison the timeline as a gap");
        assert_eq!(out.through, Some(14));
        assert_eq!(out.activity_at, Some(47));
        assert_eq!(
            out.messages,
            vec![NormalizedMessage {
                seq: 14,
                text: "hello".to_owned()
            }]
        );
    }

    #[test]
    fn fails_closed_on_discontinuities_rewinds_and_bad_messages() {
        let mut cases = Vec::new();
        for mutator in [
            |p: &mut RawTimelinePage| p.flags.gap = true,
            |p: &mut RawTimelinePage| p.flags.stale_cursor = true,
            |p: &mut RawTimelinePage| p.flags.reset = true,
            |p: &mut RawTimelinePage| p.agent_id = "other".to_owned(),
            |p: &mut RawTimelinePage| p.epoch = "new".to_owned(),
            |p: &mut RawTimelinePage| p.entries = Some(Vec::new()),
            |p: &mut RawTimelinePage| {
                p.start_cursor = Some(TimelineCursor {
                    epoch: "e".to_owned(),
                    seq: 12,
                });
            },
            |p: &mut RawTimelinePage| p.entries = Some(vec![entry(14, "user_message")]),
            |p: &mut RawTimelinePage| p.entries = Some(vec![entry(12, "rewind")]),
            |p: &mut RawTimelinePage| p.entries = Some(vec![entry(12, "replacement")]),
            |p: &mut RawTimelinePage| p.retirements = Some(vec![json!({"seq": 11})]),
            |p: &mut RawTimelinePage| {
                p.entries = Some(vec![RawTimelineEntry {
                    seq_start: Some(12),
                    seq_end: None,
                    item: Some(RawTimelineItem {
                        item_type: Some("user_message".to_owned()),
                        text: None,
                    }),
                    timestamp: None,
                }]);
            },
        ] {
            let mut p = sample_page();
            mutator(&mut p);
            cases.push(p);
        }
        for case in cases {
            let err = normalize_page(
                &case,
                &sample_target(),
                Some(&sample_prior()),
                50,
                &sample_agent(),
            )
            .unwrap_err();
            assert!(
                matches!(err, PageNormalizeError::HistoryGap(_)),
                "expected HistoryGap, got {err:?}"
            );
        }
    }
}
