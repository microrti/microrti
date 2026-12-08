//! Internal plumbing shared by both roles: the two I/O tasks of one transport connection.
//!
//! A [`Link`] owns a reader task and a writer task for one [`MessageStream`], so that a session never
//! blocks on the socket: received messages arrive through a bounded channel (which gives back-pressure to
//! the peer) and messages to send are queued without waiting. On the RTI side a [`LinkObserver`] counts
//! what is queued and what is written.

use std::time::{Duration, Instant};

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::FedProError;
use crate::frame::Frame;
use crate::stats::LinkObserver;
use crate::transport::{MessageReader, MessageStream, MessageWriter};

/// Number of received messages that may wait for the session before the reader stops reading.
const INBOUND_CAPACITY: usize = 64;
/// Number of queued messages written with one flush.
const WRITE_BATCH: usize = 256;

/// What a connection reports to its session.
#[derive(Debug)]
pub(crate) enum LinkEvent {
    /// A well-formed message.
    Frame(Frame),
    /// The connection is broken or was closed by the peer; no further event follows from the reader.
    Closed(String),
    /// A bad message was received (incorrect format); no further event follows.
    Bad(String),
}

enum Outbound {
    Message(Bytes),
    /// An `HLA_CALLBACK_REQUEST` sent for the first time, with the instant its callback was pushed.
    Callback(Bytes, Instant),
    Close,
}

/// One transport connection driven by a reader task and a writer task.
pub(crate) struct Link {
    outbound: mpsc::UnboundedSender<Outbound>,
    observer: Option<LinkObserver>,
    events: mpsc::Receiver<LinkEvent>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl Link {
    /// Starts the I/O tasks of `stream`. Must be called inside a tokio runtime.
    pub(crate) fn spawn(stream: MessageStream) -> Link {
        Link::start(stream, None)
    }

    /// [`Link::spawn`], reporting what is queued and written to `observer`.
    pub(crate) fn spawn_observed(stream: MessageStream, observer: LinkObserver) -> Link {
        Link::start(stream, Some(observer))
    }

    fn start(stream: MessageStream, observer: Option<LinkObserver>) -> Link {
        let (reader, writer) = stream.split();
        let (event_tx, event_rx) = mpsc::channel(INBOUND_CAPACITY);
        let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_loop(reader, event_tx.clone()));
        let writer = tokio::spawn(write_loop(writer, outbound_rx, event_tx, observer.clone()));
        Link { outbound: outbound_tx, observer, events: event_rx, reader: Some(reader), writer: Some(writer) }
    }

    /// Queues an encoded message; never blocks. Returns `false` when the writer has stopped.
    pub(crate) fn send(&self, message: Bytes) -> bool {
        self.queue(message.len(), false, Outbound::Message(message))
    }

    /// Queues an encoded `HLA_CALLBACK_REQUEST` sent for the first time, whose callback was pushed at
    /// `pushed_at`; never blocks. Returns `false` when the writer has stopped.
    pub(crate) fn send_callback(&self, message: Bytes, pushed_at: Instant) -> bool {
        self.queue(message.len(), true, Outbound::Callback(message, pushed_at))
    }

    fn queue(&self, bytes: usize, callback: bool, item: Outbound) -> bool {
        // Counted before it is queued, so that the writer never reports more than was handed over.
        if let Some(observer) = &self.observer {
            observer.handing(bytes, callback);
        }
        let queued = self.outbound.send(item).is_ok();
        if !queued && let Some(observer) = &self.observer {
            observer.not_handed(bytes, callback);
        }
        queued
    }

    /// The next event of the connection; `None` when both I/O tasks have ended.
    pub(crate) async fn next_event(&mut self) -> Option<LinkEvent> {
        self.events.recv().await
    }

    /// Orderly close: the queued messages are written, the sending direction is closed, and the
    /// connection is dropped when the peer closes its side or after `linger` at the latest.
    pub(crate) fn close(mut self, linger: Duration) {
        let _ = self.outbound.send(Outbound::Close);
        let reader = self.reader.take();
        let writer = self.writer.take();
        tokio::spawn(async move {
            if let Some(mut writer) = writer
                && tokio::time::timeout(linger, &mut writer).await.is_err()
            {
                writer.abort();
            }
            if let Some(mut reader) = reader
                && tokio::time::timeout(linger, &mut reader).await.is_err()
            {
                reader.abort();
            }
        });
    }

    /// Best-effort close: both tasks are stopped at once and the socket is dropped.
    pub(crate) fn abort(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        if let Some(reader) = self.reader.take() {
            reader.abort();
        }
        if let Some(writer) = self.writer.take() {
            writer.abort();
        }
    }
}

impl Drop for Link {
    fn drop(&mut self) {
        self.stop();
    }
}

async fn read_loop(mut reader: MessageReader, events: mpsc::Sender<LinkEvent>) {
    loop {
        let event = match reader.recv().await {
            Ok(Some(frame)) => LinkEvent::Frame(frame),
            Ok(None) => LinkEvent::Closed("connection closed by the peer".to_owned()),
            Err(FedProError::Protocol(detail)) => LinkEvent::Bad(detail),
            Err(error) => LinkEvent::Closed(error.to_string()),
        };
        let last = !matches!(event, LinkEvent::Frame(_));
        if events.send(event).await.is_err() {
            // The session let go of the connection (orderly close): discard what still arrives until the
            // peer closes its side, so that the socket is not reset under the last messages sent.
            if !last {
                while let Ok(Some(_)) = reader.recv().await {}
            }
            break;
        }
        if last {
            break;
        }
    }
}

async fn write_loop(
    mut writer: MessageWriter,
    mut outbound: mpsc::UnboundedReceiver<Outbound>,
    events: mpsc::Sender<LinkEvent>,
    observer: Option<LinkObserver>,
) {
    let mut batch: Vec<Bytes> = Vec::new();
    // The instants the callbacks of the batch were pushed, and the size of the batch.
    let mut pushed: Vec<Instant> = Vec::new();
    let mut bytes: u64 = 0;
    // Adds an item to the batch; `true` for the close request.
    let take = |item: Outbound, batch: &mut Vec<Bytes>, pushed: &mut Vec<Instant>, bytes: &mut u64| {
        let message = match item {
            Outbound::Message(message) => message,
            Outbound::Callback(message, pushed_at) => {
                pushed.push(pushed_at);
                message
            }
            Outbound::Close => return true,
        };
        *bytes += message.len() as u64;
        batch.push(message);
        false
    };
    while let Some(first) = outbound.recv().await {
        let mut close = take(first, &mut batch, &mut pushed, &mut bytes);
        while !close && batch.len() < WRITE_BATCH {
            match outbound.try_recv() {
                Ok(item) => close = take(item, &mut batch, &mut pushed, &mut bytes),
                Err(_) => break,
            }
        }
        if !batch.is_empty() {
            if let Err(error) = writer.send_all(&batch).await {
                let _ = events.send(LinkEvent::Closed(error.to_string())).await;
                return;
            }
            if let Some(observer) = &observer {
                observer.written(batch.len(), bytes, &pushed, Instant::now());
            }
            batch.clear();
            pushed.clear();
            bytes = 0;
        }
        if close {
            let _ = writer.close().await;
            return;
        }
    }
}
