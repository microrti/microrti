//! Shared building blocks of the MicroRTI HLA 4 (IEEE 1516.1-2025) implementation.
//!
//! * [`exception`]: the standard RTI exceptions ([`ExceptionKind`], [`RtiError`]).
//! * [`time`]: the two standardized logical time types, `HLAinteger64Time` and `HLAfloat64Time`.
//! * [`settings`]: the additional settings of Connect as MicroRTI writes them, and which of them belong
//!   to the federate side.
//!
//! Both the RTI engine and the federate client library build on this crate.
#![warn(missing_docs)]

pub mod exception;
pub mod settings;
pub mod time;

pub use exception::{ExceptionKind, RtiError, RtiResult};
pub use time::{LogicalTime, LogicalTimeInterval, TimeKind};

/// HLA version string reported by this implementation (`getHLAversion` of the standard APIs).
pub const HLA_VERSION: &str = "IEEE 1516-2025";

/// Default Federate Protocol port for plain TCP (IEEE 1516.1-2025, 12.13.5).
pub const DEFAULT_PORT_TCP: u16 = 15164;
/// Default Federate Protocol port for TLS (IEEE 1516.1-2025, 12.13.5).
pub const DEFAULT_PORT_TLS: u16 = 15165;
/// Default Federate Protocol port for WebSocket (IEEE 1516.1-2025, 12.13.5).
pub const DEFAULT_PORT_WS: u16 = 80;
/// Default Federate Protocol port for secure WebSocket (IEEE 1516.1-2025, 12.13.5).
pub const DEFAULT_PORT_WSS: u16 = 443;
