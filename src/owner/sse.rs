//! Server-Sent Events stream for `/api/question-events`.
//!
//! No decision text crosses the stream: clients receive a lightweight
//! `event: refresh` / `data: 1` notification and re-read the authenticated
//! `/api/questions` snapshot.

use std::convert::Infallible;
use std::time::Duration;

use axum::response::sse::{Event, KeepAlive, Sse};
use tokio::sync::{broadcast, mpsc, watch};
use tokio_stream::wrappers::ReceiverStream;

const CHANNEL_CAPACITY: usize = 64;
const STREAM_BUFFER_CAPACITY: usize = 16;
const KEEP_ALIVE_INTERVAL: Duration = Duration::from_secs(20);

/// Shared broadcast hub for lightweight question-refresh ticks.
#[derive(Debug, Clone)]
pub(crate) struct QuestionEventBus {
    tx: broadcast::Sender<()>,
    shutdown_tx: watch::Sender<bool>,
}

impl QuestionEventBus {
    pub(crate) fn new() -> Self {
        let (tx, _) = broadcast::channel(CHANNEL_CAPACITY);
        let (shutdown_tx, _) = watch::channel(false);
        Self { tx, shutdown_tx }
    }

    /// Broadcast a refresh tick to all connected `/api/question-events` listeners.
    pub(crate) fn notify_refresh(&self) {
        let _ = self.tx.send(());
    }

    /// Signal all open `/api/question-events` SSE streams to close immediately.
    pub(crate) fn shutdown(&self) {
        let _ = self.shutdown_tx.send(true);
    }

    /// Build a live Axum [`Sse`] stream starting with `: ready` and emitting
    /// `event: refresh\ndata: 1` whenever [`Self::notify_refresh`] fires.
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
    mut rx: broadcast::Receiver<()>,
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
                    Ok(()) | Err(broadcast::error::RecvError::Lagged(_)) => {
                        let event = Event::default().event("refresh").data("1");
                        if !send_until_shutdown(&out_tx, &mut shutdown_rx, event).await {
                            break;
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
}
