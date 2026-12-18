//! Server-Sent Events stream for `/api/question-events`.
//!
//! No decision or private board text crosses the stream: clients receive lightweight
//! `event: refresh` / `data: 1` ticks for question updates and `event: board` / `data: 1`
//! ticks for live board/presence updates, then re-read the authenticated HTTP snapshots.

use std::convert::Infallible;
use std::time::Duration;

use axum::response::sse::{Event, KeepAlive, Sse};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;

const CHANNEL_CAPACITY: usize = 64;
const STREAM_BUFFER_CAPACITY: usize = 16;
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(20);

/// Lightweight typed SSE notification emitted on `/api/question-events`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuestionEvent {
    /// Questions or answer batches changed (`event: refresh\ndata: 1`).
    Refresh,
    /// Board state or live Paseo presence changed (`event: board\ndata: 1`).
    Board,
}

impl QuestionEvent {
    const fn event_name(self) -> &'static str {
        match self {
            Self::Refresh => "refresh",
            Self::Board => "board",
        }
    }
}

/// Shared broadcast hub for lightweight question-refresh and board-update ticks.
#[derive(Debug, Clone)]
pub(crate) struct QuestionEventBus {
    tx: broadcast::Sender<QuestionEvent>,
    shutdown_tx: watch::Sender<bool>,
}

impl QuestionEventBus {
    pub(crate) fn new() -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (shutdown_tx, _) = watch::channel(false);
        Self { tx, shutdown_tx }
    }

    /// Broadcast a question refresh tick (`event: refresh\ndata: 1`) to all listeners.
    pub(crate) fn notify_refresh(&self) {
        let _ = self.tx.send(QuestionEvent::Refresh);
    }

    /// Broadcast a board update tick (`event: board\ndata: 1`) to all listeners.
    pub(crate) fn notify_board(&self) {
        let _ = self.tx.send(QuestionEvent::Board);
    }

    /// Subscribe to the bus shutdown signal for background notifiers tied to server lifetime.
    pub(crate) fn subscribe_shutdown(&self) -> watch::Receiver<bool> {
        self.shutdown_tx.subscribe()
    }

    /// Signal all open `/api/question-events` SSE streams to close immediately.
    pub(crate) fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Build a live Axum [`Sse`] stream starting with `: ready` and emitting
    /// `event: refresh\ndata: 1` on [`Self::notify_refresh`] and
    /// `event: board\ndata: 1` on [`Self::notify_board`].
    /// The stream closes promptly when [`Self::shutdown`] is invoked.
    pub(crate) fn subscribe_sse(
        &self,
    ) -> Sse<impl tokio_stream::Stream<Item = Result<Event, Infallible>> + Send + 'static> {
        let rx = self.tx.subscribe();
        let shutdown_rx = self.shutdown_tx.subscribe();
        let (out_tx, out_rx) = mpsc::channel(STREAM_BUFFER_CAPACITY);
        tokio::spawn(stream_question_events(rx, shutdown_rx, out_tx));
        Sse::new(ReceiverStream::new(out_rx)).keep_alive(
            KeepAlive::new()
                .interval(KEEP_ALIVE_INTERVAL)
                .text("keep-alive"),
        )
    }
}

async fn stream_question_events(
    mut rx: broadcast::Receiver<QuestionEvent>,
    mut shutdown_rx: watch::Receiver<bool>,
    out_tx: mpsc::Sender<Result<Event, Infallible>>,
) {
    if *shutdown_rx.borrow_and_update() {
        return;
    }
    let ready = Event::default().comment("ready");
    if !send_until_shutdown(&out_tx, &mut shutdown_rx, ready).await {
        return;
    }
    loop {
        tokio::select! {
            biased;
            () = wait_for_shutdown(&mut shutdown_rx) => break,
            () = out_tx.closed() => break,
            item = rx.recv() => {
                match item {
                    Ok(kind) => {
                        let event = Event::default().event(kind.event_name()).data("1");
                        if !send_until_shutdown(&out_tx, &mut shutdown_rx, event).await {
                            break;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        for kind in [QuestionEvent::Refresh, QuestionEvent::Board] {
                            let event = Event::default().event(kind.event_name()).data("1");
                            if !send_until_shutdown(&out_tx, &mut shutdown_rx, event).await {
                                return;
                            }
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        }
    }
}

async fn send_until_shutdown(
    out_tx: &mpsc::Sender<Result<Event, Infallible>>,
    shutdown_rx: &mut watch::Receiver<bool>,
    event: Event,
) -> bool {
    tokio::select! {
        biased;
        () = wait_for_shutdown(shutdown_rx) => false,
        res = out_tx.send(Ok(event)) => res.is_ok(),
    }
}

async fn wait_for_shutdown(shutdown_rx: &mut watch::Receiver<bool>) {
    if *shutdown_rx.borrow_and_update() {
        return;
    }
    while shutdown_rx.changed().await.is_ok() {
        if *shutdown_rx.borrow_and_update() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn stream_closes_immediately_on_bus_shutdown() {
        let bus = QuestionEventBus::new();
        let rx = bus.tx.subscribe();
        let shutdown_rx = bus.shutdown_tx.subscribe();
        let (out_tx, mut out_rx) = mpsc::channel(STREAM_BUFFER_CAPACITY);
        let handle = tokio::spawn(stream_question_events(rx, shutdown_rx, out_tx));

        assert!(out_rx.recv().await.is_some());
        bus.notify_refresh();
        assert!(out_rx.recv().await.is_some());

        bus.shutdown();
        let closed = tokio::time::timeout(Duration::from_secs(1), out_rx.recv())
            .await
            .expect("stream must terminate promptly on shutdown");
        assert!(closed.is_none());
        handle.await.expect("task exit");
    }

    #[tokio::test]
    async fn sse_streams_board_and_refresh_events_and_closes_on_shutdown() {
        use axum::response::IntoResponse as _;

        let bus = QuestionEventBus::new();
        let response = bus.subscribe_sse().into_response();
        tokio::task::yield_now().await;

        bus.notify_refresh();
        bus.notify_board();
        tokio::task::yield_now().await;
        tokio::time::sleep(Duration::from_millis(20)).await;
        bus.shutdown();

        let body = tokio::time::timeout(
            Duration::from_secs(1),
            axum::body::to_bytes(response.into_body(), 64 * 1024),
        )
        .await
        .expect("SSE stream must close promptly on shutdown")
        .expect("read SSE body");
        let wire = String::from_utf8(body.to_vec()).expect("utf8 SSE body");
        assert!(wire.contains(": ready"), "missing ready comment:\n{wire}");
        assert!(
            wire.contains("event: refresh\ndata: 1"),
            "missing refresh event:\n{wire}"
        );
        assert!(
            wire.contains("event: board\ndata: 1"),
            "missing board event:\n{wire}"
        );
    }
}
