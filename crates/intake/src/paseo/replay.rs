//! Epoch-reset replay proof construction ported from `adapters/paseo/replay.mjs`.

use std::future::Future;
use std::pin::Pin;

use sha2::{Digest, Sha256};

use super::client::{PaseoClient, PaseoClientError, PaseoRoute};
use super::page::{
    PageNormalizeError, PriorCheckpoint, ReplayProof, SyncPagePayload, normalize_page,
};
use super::protocol::{AgentSnapshot, RawTimelinePage, TimelineCursor};
use super::sessions::PaseoSessionTarget;

/// Maximum number of timeline pages scanned during an epoch-reset prefix replay.
pub const MAX_REPLAY_PAGES: usize = 500;

/// Number of entries requested per timeline page fetch.
pub const TIMELINE_PAGE_LIMIT: u32 = 100;

/// Errors raised while reading and verifying a Paseo timeline page.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ReadPageError {
    /// History continuity or replay contiguity check failed closed (maps to `"gap"`).
    #[error("history gap: {0}")]
    HistoryGap(String),
    /// Timeline read failed for an operational/transient reason (maps to `"unavailable"`).
    #[error("timeline unavailable: {0}")]
    Unavailable(String),
    /// WebSocket transport or RPC failure (maps to `"unavailable"`).
    #[error(transparent)]
    Client(#[from] PaseoClientError),
}

impl From<PageNormalizeError> for ReadPageError {
    fn from(error: PageNormalizeError) -> Self {
        match error {
            PageNormalizeError::HistoryGap(msg) => Self::HistoryGap(msg),
            PageNormalizeError::Unavailable(msg) => Self::Unavailable(msg),
        }
    }
}

/// Abstract timeline page fetcher implemented by [`PaseoClient`] and [`PaseoRoute`].
pub trait TimelineReader {
    /// Fetch one `after` page starting past `after_cursor` (or from the beginning when `None`).
    fn fetch_timeline_page<'a>(
        &'a mut self,
        agent_id: &'a str,
        after_cursor: Option<&'a TimelineCursor>,
        limit: u32,
    ) -> Pin<Box<dyn Future<Output = Result<RawTimelinePage, PaseoClientError>> + Send + 'a>>;
}

impl TimelineReader for PaseoClient {
    fn fetch_timeline_page<'a>(
        &'a mut self,
        agent_id: &'a str,
        after_cursor: Option<&'a TimelineCursor>,
        limit: u32,
    ) -> Pin<Box<dyn Future<Output = Result<RawTimelinePage, PaseoClientError>> + Send + 'a>> {
        Box::pin(async move { self.fetch_timeline(agent_id, after_cursor, limit).await })
    }
}

impl TimelineReader for PaseoRoute<'_> {
    fn fetch_timeline_page<'a>(
        &'a mut self,
        agent_id: &'a str,
        after_cursor: Option<&'a TimelineCursor>,
        limit: u32,
    ) -> Pin<Box<dyn Future<Output = Result<RawTimelinePage, PaseoClientError>> + Send + 'a>> {
        Box::pin(async move { self.fetch_timeline(agent_id, after_cursor, limit).await })
    }
}

/// Read the next timeline page, performing full prefix replay and SHA-256 hashing on epoch reset.
///
/// # Errors
/// Returns [`ReadPageError::HistoryGap`] when continuity or replay invariants fail, or
/// [`ReadPageError::Unavailable`] / [`ReadPageError::Client`] on transient operational errors.
pub async fn read_page<R: TimelineReader + ?Sized>(
    reader: &mut R,
    target: &PaseoSessionTarget,
    prior: Option<&PriorCheckpoint>,
    observed_at: i64,
    agent: &AgentSnapshot,
) -> Result<SyncPagePayload, ReadPageError> {
    read_page_with_optional_agent(reader, target, prior, observed_at, Some(agent)).await
}

pub(crate) async fn read_page_with_optional_agent<R: TimelineReader + ?Sized>(
    reader: &mut R,
    target: &PaseoSessionTarget,
    prior: Option<&PriorCheckpoint>,
    observed_at: i64,
    agent: Option<&AgentSnapshot>,
) -> Result<SyncPagePayload, ReadPageError> {
    let cursor = prior.and_then(|checkpoint| {
        checkpoint
            .epoch
            .as_deref()
            .filter(|epoch| !epoch.is_empty())
            .map(|epoch| TimelineCursor {
                epoch: epoch.to_owned(),
                seq: checkpoint.through,
            })
    });
    let first = reader
        .fetch_timeline_page(&target.agent, cursor.as_ref(), TIMELINE_PAGE_LIMIT)
        .await?;

    let resolved_agent = match agent.or(first.agent.as_ref()) {
        Some(snapshot) if snapshot.id == target.agent => snapshot,
        Some(snapshot) => {
            return Err(ReadPageError::Unavailable(format!(
                "unexpected agent snapshot {} for {}",
                snapshot.id, target.agent
            )));
        }
        None => {
            return Err(ReadPageError::Unavailable(format!(
                "agent {} not found",
                target.agent
            )));
        }
    };

    let Some(prior_cp) = prior else {
        return Ok(normalize_page(
            &first,
            target,
            None,
            observed_at,
            resolved_agent,
        )?);
    };
    let Some(prior_epoch) = prior_cp.epoch.as_deref().filter(|epoch| !epoch.is_empty()) else {
        return Ok(normalize_page(
            &first,
            target,
            Some(prior_cp),
            observed_at,
            resolved_agent,
        )?);
    };

    if !should_replay_epoch(&first, target, prior_epoch) {
        return Ok(normalize_page(
            &first,
            target,
            Some(prior_cp),
            observed_at,
            resolved_agent,
        )?);
    }

    replay_epoch_prefix(
        reader,
        target,
        prior_cp,
        prior_epoch,
        &first.epoch,
        observed_at,
        resolved_agent,
    )
    .await
}

fn should_replay_epoch(
    first: &RawTimelinePage,
    target: &PaseoSessionTarget,
    prior_epoch: &str,
) -> bool {
    let has_error = first.error.as_deref().is_some_and(|err| !err.is_empty());
    let has_retirements = first
        .retirements
        .as_ref()
        .is_some_and(|items| !items.is_empty());
    !first.epoch.is_empty()
        && first.epoch != prior_epoch
        && !has_error
        && !first.flags.gap
        && first.agent_id == target.agent
        && !has_retirements
        && (first.flags.reset || first.flags.stale_cursor)
}

async fn replay_epoch_prefix<R: TimelineReader + ?Sized>(
    reader: &mut R,
    target: &PaseoSessionTarget,
    prior: &PriorCheckpoint,
    prior_epoch: &str,
    new_epoch: &str,
    observed_at: i64,
    agent: &AgentSnapshot,
) -> Result<SyncPagePayload, ReadPageError> {
    if prior.position < 1 {
        return Err(ReadPageError::HistoryGap("no saved prefix".to_owned()));
    }
    let mut digest = Sha256::new();
    let mut matched: i64 = 0;
    let mut previous: Option<PriorCheckpoint> = None;

    for _ in 0..MAX_REPLAY_PAGES {
        let next_cursor = previous.as_ref().and_then(|cp| {
            cp.epoch.as_deref().map(|epoch| TimelineCursor {
                epoch: epoch.to_owned(),
                seq: cp.through,
            })
        });
        let raw = reader
            .fetch_timeline_page(&target.agent, next_cursor.as_ref(), TIMELINE_PAGE_LIMIT)
            .await?;
        if raw.epoch != new_epoch {
            return Err(ReadPageError::HistoryGap("replay changed".to_owned()));
        }
        let mut page = normalize_page(&raw, target, previous.as_ref(), observed_at, agent)?;
        let raw_entries = raw.entries.as_deref().unwrap_or(&[]);
        let page_after = page.after.unwrap_or(0);
        let page_through = page.through.unwrap_or(0);
        if raw_entries.is_empty() || page_through <= page_after {
            return Err(ReadPageError::HistoryGap("replay stopped".to_owned()));
        }
        ensure_contiguous(&raw, page_after)?;

        let mut after = page_after;
        for (idx, message) in page.messages.iter().enumerate() {
            if message.seq <= after {
                return Err(ReadPageError::HistoryGap("ambiguous replay".to_owned()));
            }
            after = message.seq;
            update_prefix_digest(&mut digest, &message.text)?;
            matched = matched
                .checked_add(1)
                .ok_or_else(|| ReadPageError::HistoryGap("replay position overflow".to_owned()))?;
            if matched == prior.position {
                let sha256 = hex::encode(digest.finalize());
                page.replay = Some(ReplayProof {
                    epoch: prior_epoch.to_owned(),
                    through: prior.through,
                    position: matched,
                    sha256,
                });
                page.after = Some(after);
                page.messages = page.messages.split_off(idx + 1);
                return Ok(page);
            }
        }
        if !page.backlog.unwrap_or(false) {
            break;
        }
        previous = Some(PriorCheckpoint {
            epoch: page.epoch.clone(),
            through: page_through,
            position: 0,
            activity_at: page.activity_at,
        });
    }
    Err(ReadPageError::HistoryGap("incomplete replay".to_owned()))
}

fn ensure_contiguous(page: &RawTimelinePage, after: i64) -> Result<(), ReadPageError> {
    let entries = page
        .entries
        .as_deref()
        .ok_or_else(|| ReadPageError::HistoryGap("incomplete replay".to_owned()))?;
    let mut ranges: Vec<(i64, i64)> = Vec::with_capacity(entries.len());
    for entry in entries {
        let seq_start = entry
            .seq_start
            .ok_or_else(|| ReadPageError::HistoryGap("incomplete replay".to_owned()))?;
        let seq_end = entry.seq_end.unwrap_or(seq_start);
        ranges.push((seq_start, seq_end));
    }
    ranges.sort_by_key(|&(start, _)| start);
    let mut covered = after;
    for (seq_start, seq_end) in ranges {
        let next_expected = covered
            .checked_add(1)
            .ok_or_else(|| ReadPageError::HistoryGap("incomplete replay".to_owned()))?;
        if seq_start > next_expected {
            return Err(ReadPageError::HistoryGap("incomplete replay".to_owned()));
        }
        covered = covered.max(seq_end);
    }
    let end_seq = page
        .end_cursor
        .as_ref()
        .map(|cursor| cursor.seq)
        .ok_or_else(|| ReadPageError::HistoryGap("incomplete replay".to_owned()))?;
    if covered < end_seq {
        return Err(ReadPageError::HistoryGap("incomplete replay".to_owned()));
    }
    Ok(())
}

fn update_prefix_digest(digest: &mut Sha256, text: &str) -> Result<(), ReadPageError> {
    let len = u64::try_from(text.len())
        .map_err(|_| ReadPageError::HistoryGap("message length overflow".to_owned()))?;
    digest.update(len.to_be_bytes());
    digest.update(text.as_bytes());
    Ok(())
}
