//! Internal plumbing shared by both roles: the two I/O tasks of one transport connection.
//!
//! A [`Link`] owns a reader task and a writer task for one [`MessageStream`], so that a session never
//! blocks on the socket: received messages arrive through a bounded channel (which gives back-pressure to
//! the peer) and messages to send are queued without waiting.

use std::time::Duration;

use bytes::Bytes;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

use crate::error::FedProError;
use crate::frame::Frame;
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
    Close,
}

/// One transport connection driven by a reader task and a writer task.
pub(crate) struct Link {
    outbound: mpsc::UnboundedSender<Outbound>,
    events: mpsc::Receiver<LinkEvent>,
    reader: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl Link {
    /// Starts the I/O tasks of `stream`. Must be called inside a tokio runtime.
    pub(crate) fn spawn(stream: MessageStream) -> Link {
        let (reader, writer) = stream.split();
        let (event_tx, event_rx) = mpsc::channel(INBOUND_CAPACITY);
        let (outbound_tx, outbound_rx) = mpsc::unbounded_channel();
        let reader = tokio::spawn(read_loop(reader, event_tx.clone()));
        let writer = tokio::spawn(write_loop(writer, outbound_rx, event_tx));
        Link { outbound: outbound_tx, events: event_rx, reader: Some(reader), writer: Some(writer) }
    }

    /// Queues an encoded message; never blocks. Returns `false` when the writer has stopped.
    pub(crate) fn send(&self, message: Bytes) -> bool {
        self.outbound.send(Outbound::Message(message)).is_ok()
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
) {
    let mut batch: Vec<Bytes> = Vec::new();
    while let Some(first) = outbound.recv().await {
        let mut close = false;
        match first {
            Outbound::Message(message) => batch.push(message),
            Outbound::Close => close = true,
        }
        while !close && batch.len() < WRITE_BATCH {
            match outbound.try_recv() {
                Ok(Outbound::Message(message)) => batch.push(message),
                Ok(Outbound::Close) => close = true,
                Err(_) => break,
            }
        }
        if !batch.is_empty() {
            if let Err(error) = writer.send_all(&batch).await {
                let _ = events.send(LinkEvent::Closed(error.to_string())).await;
                return;
            }
            batch.clear();
        }
        if close {
            let _ = writer.close().await;
            return;
        }
    }
}
