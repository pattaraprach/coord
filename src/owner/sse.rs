//! Server-Sent Events stream for `/api/question-events`.
//!
//! No decision text crosses the stream: clients receive a lightweight
//! `event: refresh` / `data: 1` notification and re-read the authenticated
//! `/api/questions` snapshot.

use std::convert::Infallible;
use std::time::Duration;

use axum::response::sse::{Event, KeepAlive, Sse};
use tokio::sync::broadcast;
use tokio_stream::StreamExt as _;
use tokio_stream::wrappers::BroadcastStream;
use tokio_stream::wrappers::errors::BroadcastStreamRecvError;

const CHANNEL_CAPACITY: usize = 64;
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(20);

/// Shared broadcast hub for lightweight question-refresh ticks.
#[derive(Debug, Clone)]
pub(crate) struct QuestionEventBus {
    tx: broadcast::Sender<()>,
}

impl QuestionEventBus {
    pub(crate) fn new() -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        Self { tx }
    }

    /// Broadcast a refresh tick to all connected `/api/question-events` listeners.
    pub(crate) fn notify_refresh(&self) {
        let _ = self.tx.send(());
    }

    /// Build a live Axum [`Sse`] stream starting with `: ready` and emitting
    /// `event: refresh\ndata: 1` whenever [`Self::notify_refresh`] fires.
    pub(crate) fn subscribe_sse(
        &self,
    ) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>> + Send + 'static> {
        let rx = self.tx.subscribe();
        let ready = tokio_stream::once(Ok::<Event, Infallible>(Event::default().comment("ready")));
        let updates = BroadcastStream::new(rx).filter_map(|item| match item {
            Ok(()) | Err(BroadcastStreamRecvError::Lagged(_)) => Some(Ok::<Event, Infallible>(
                Event::default().event("refresh").data("1"),
            )),
        });
        Sse::new(ready.chain(updates)).keep_alive(
            KeepAlive::new()
                .interval(KEEP_ALIVE_INTERVAL)
                .text("keep-alive"),
        )
    }
}
