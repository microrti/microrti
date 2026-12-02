//! The error type of the Federate Protocol crate.

use crate::frame::{FrameError, MessageType, NewSessionStatus, ResumeStatus};
use crate::history::HistoryError;

/// Everything that can go wrong in a Federate Protocol session or transport.
///
/// The type is `Clone` so that the reason a session was lost can be handed to every pending call and to
/// every observer of the session state.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum FedProError {
    /// An endpoint description could not be parsed.
    #[error("invalid endpoint `{input}`: {detail}")]
    InvalidEndpoint {
        /// The text that was parsed.
        input: String,
        /// What is wrong with it.
        detail: String,
    },
    /// A configuration value is unusable (timeouts, TLS certificates, keys, trust anchors, listeners).
    #[error("invalid configuration: {0}")]
    Config(String),
    /// The transport failed: connection refused, broken or closed, TLS or WebSocket handshake failure.
    #[error("transport error: {0}")]
    Transport(String),
    /// The peer violated the protocol: a bad message in the sense of 12.13.4.7 (incorrect format, session
    /// identifier or sequence number, or a message type that is not allowed in the current state).
    #[error("protocol violation: {0}")]
    Protocol(String),
    /// The RTI answered `CTRL_NEW_SESSION` with a failure (Table 36).
    #[error("the RTI refused the session: {0}")]
    SessionRefused(NewSessionStatus),
    /// The session could not be resumed (Table 42). The federate side also reports its own lack of
    /// buffered messages with [`ResumeStatus::NotEnoughBufferedMessages`].
    #[error("the session could not be resumed: {0}")]
    ResumeFailed(ResumeStatus),
    /// A time limit expired; the text names it (for example `FED_TIMEOUT_RECONNECT`).
    #[error("timeout: {0}")]
    Timeout(String),
    /// The session was terminated or its handle was dropped; nothing can be sent any more.
    #[error("the session is closed")]
    Closed,
    /// A message of the peer was larger than this side accepts (`max_message_size`) and was dropped
    /// unread. A call fails with it when its `HLA_CALL_RESPONSE` was dropped: the session goes on. As the
    /// reason a session was lost, it names an `HLA_CALLBACK_REQUEST` the federate could not deliver.
    #[error("the {message_type} of {size} bytes exceeds the maximum message size of {max} bytes")]
    MessageTooLarge {
        /// The type of the dropped message.
        message_type: MessageType,
        /// Its size, header included.
        size: u64,
        /// The maximum message size of the receiving side.
        max: usize,
    },
}

impl FedProError {
    pub(crate) fn transport(context: &str, error: impl std::fmt::Display) -> FedProError {
        FedProError::Transport(format!("{context}: {error}"))
    }
}

impl From<std::io::Error> for FedProError {
    fn from(error: std::io::Error) -> Self {
        FedProError::Transport(error.to_string())
    }
}

impl From<FrameError> for FedProError {
    fn from(error: FrameError) -> Self {
        FedProError::Protocol(error.to_string())
    }
}

impl From<HistoryError> for FedProError {
    fn from(error: HistoryError) -> Self {
        match error {
            HistoryError::NotEnoughBuffered { .. } => {
                FedProError::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages)
            }
            HistoryError::NeverSent(_) => FedProError::Protocol(error.to_string()),
        }
    }
}
