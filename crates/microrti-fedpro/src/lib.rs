//! The HLA 4 Federate Protocol: session and transport layers of IEEE Std 1516.1-2025, clause 12.13, for
//! both roles.
//!
//! The crate carries the protobuf service messages of `microrti-proto` unchanged and knows nothing about
//! HLA semantics.
//!
//! | Module | Content |
//! | --- | --- |
//! | [`frame`] | the 24-byte header, the twelve message types, encoder and incremental decoder (no I/O) |
//! | [`seq`] | 31-bit sequence numbers with wrap-around (no I/O) |
//! | [`history`] | the message history buffer used to resume a session (no I/O) |
//! | [`config`] | endpoints, TLS material, the timeouts of Tables 31 and 32 |
//! | [`transport`] | one message stream over TCP, TLS 1.3, WebSocket and secure WebSocket |
//! | [`client`] | the federate side: [`ClientSession`] with calls, callbacks, heartbeats and resume |
//! | [`blocking`] | the federate side for callers that are not asynchronous |
//! | [`server`] | the RTI side: [`Server`], the session registry and the [`RtiService`] trait |
//! | [`stats`] | what the RTI side tells its operator: statistics and events of the sessions |
//!
//! # Federate side
//!
//! ```no_run
//! # async fn example() -> Result<(), microrti_fedpro::FedProError> {
//! use microrti_fedpro::{ClientConfig, ClientSession};
//!
//! let config = ClientConfig::new("tcp://localhost:15164".parse()?);
//! let (session, mut callbacks) = ClientSession::connect(config).await?;
//! tokio::spawn(async move {
//!     while let Some(callback) = callbacks.next().await {
//!         // dispatch callback.request to the federate, then:
//!         callback.succeed();
//!     }
//! });
//! let response = session.call(microrti_proto::CallRequest::default()).await?;
//! # let _ = response;
//! session.terminate().await?;
//! # Ok(())
//! # }
//! ```
//!
//! # RTI side
//!
//! ```no_run
//! # use std::sync::Arc;
//! # use microrti_fedpro::{FedProError, RtiService};
//! # async fn example(service: Arc<dyn RtiService>) -> Result<(), FedProError> {
//! use microrti_fedpro::{ListenerConfig, Server, ServerConfig};
//!
//! let listeners = vec![ListenerConfig::tcp(([0, 0, 0, 0], 15164).into())];
//! let server = Server::bind(ServerConfig::new(listeners)).await?;
//! let handle = server.handle();
//! let serving = tokio::spawn(server.serve(service));
//! // ... later
//! handle.shutdown();
//! # let _ = serving.await;
//! # Ok(())
//! # }
//! ```
#![warn(missing_docs)]

pub mod blocking;
pub mod client;
pub mod config;
pub mod error;
pub mod frame;
mod handshakes;
pub mod history;
mod link;
pub mod seq;
pub mod server;
pub mod stats;
pub mod transport;
#[cfg(test)]
mod wrap_tests;

pub use client::{
    Callback, CallbackResponder, CallbackStream, ClientSession, PendingCall, SessionState, StateEvents,
};
pub use config::{
    ClientConfig, DEFAULT_TLS_HANDSHAKES_PER_ADDRESS, Endpoint, FED_INT_HEART, FED_TIMEOUT_HEART,
    FED_TIMEOUT_RECONNECT, ListenerConfig, RTI_TIMEOUT_HEART, RTI_TIMEOUT_PURGE, ServerConfig, ServerTls,
    SessionLabels, TlsMode, TransportKind, TrustAnchors,
};
pub use error::FedProError;
pub use frame::{Frame, FrameError, Message, MessageType, NewSessionStatus, ResumeStatus};
pub use history::{HistoryBuffer, HistoryError};
pub use seq::{SequenceCounter, SequenceNumber};
pub use server::{
    CallOutcome, CallbackSender, CloseReason, LossCause, PendingResponse, RtiService, Server, ServerHandle,
    SessionEnded, SessionId,
};
pub use stats::{
    ConnectConfiguration, DurationTotals, InactiveCause, Refusal, SessionCounters, SessionEvent,
    SessionEventKind, SessionInfo, SessionPeaks, SessionPhase, SessionQueue,
};
