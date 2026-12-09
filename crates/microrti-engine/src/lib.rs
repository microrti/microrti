//! The RTI of MicroRTI: an implementation of the federate-initiated and RTI-initiated services of
//! IEEE 1516.1-2025 (HLA 4) as a synchronous, deterministic state machine.
//!
//! The engine performs no I/O. A host (the `microrti` server behind Federate Protocol listeners, or a
//! federate that embeds the engine) feeds it [`microrti_proto::CallRequest`] messages and collects the
//! [`microrti_proto::CallbackRequest`] messages it queues:
//!
//! ```
//! use microrti_engine::{Rti, RtiConfig};
//! use microrti_proto::call_request::CallRequest as Req;
//! use microrti_proto::{CallRequest, ConnectRequest};
//!
//! let mut rti = Rti::new(RtiConfig::default());
//! let conn = rti.open_connection();
//! let response = rti.call(conn, CallRequest { call_request: Some(Req::ConnectRequest(ConnectRequest {})) });
//! assert!(response.call_response.is_some());
//! assert!(rti.take_callbacks(conn).is_empty());
//! ```
//!
//! Layout of the crate:
//!
//! * [`Rti`], [`RtiConfig`]: the public API, the connection table and the federation directory.
//! * [`meta`]: the generated service table, one row per `CallRequest` alternative.
//! * [`handles`], [`convert`]: handle newtypes with their wire codecs, conversions between protobuf
//!   values and engine values.
//! * [`auth`]: the authorization service interface and the predefined `HLAauthorizer` (12.5, 12.6).
//! * `dispatch`, `services`: common pre-checks and one handler function per `CallRequest` alternative.
//! * `federation`, `mom`: the state of a federation execution and the Management Object Model.
//! * [`SnapshotStore`], [`MemorySnapshotStore`]: where federation saves are kept (4.1.2); a host
//!   provides a persistent store with [`Rti::set_snapshot_store`] and learns from
//!   [`Rti::restore_error`] why a federation restore failed.
//! * [`ServiceReportLog`], [`MemoryServiceReportLog`]: where the MOM service reports of a federate are
//!   recorded while its Send Service Reports To File Switch is enabled (11.5.2); a host provides a log
//!   that writes files with [`Rti::set_service_report_log`].
//! * FOM modules and MIMs named by URL (12.13.3.3 a) 1)): the engine reads none. Its host asks
//!   [`Rti::fom_urls_to_read`] which URLs a Create or Join Federation Execution request needs, reads them
//!   without holding the engine (`microrti_fom::FomUrlReader` with the feature `url-reader` of
//!   `microrti-fom`) and hands the result to [`Rti::call_with_fom_urls`] ([`FomUrlContents`]). [`Rti::call`]
//!   answers every URL as a module that cannot be opened.
//! * [`inspect`]: a read-only, deterministic view of the engine for the administration interface of a
//!   host (`Rti::inspect_*`, [`Rti::inspect_all`], the look-ups [`Rti::federate_of`] and the names of
//!   the FDD); [`admin`]: the administration actions [`Rti::admin_resign`] (Resign Federation Execution
//!   on behalf of a federate, 4.12) and [`Rti::admin_destroy`] (Destroy Federation Execution, 4.6, with
//!   an optional forced resignation of the joined federates), with [`AdminError`].
#![warn(missing_docs)]

pub mod admin;
pub mod auth;
mod conn;
pub mod convert;
mod coordination;
mod dispatch;
mod federation;
pub mod handles;
pub mod inspect;
pub mod meta;
mod mom;
mod ownership;
mod regions;
mod rti;
mod services;
mod timemgmt;

pub use admin::AdminError;
pub use conn::ConnId;
pub use coordination::{MemorySnapshotStore, SnapshotError, SnapshotStore};
pub use meta::{ServiceGroup, ServiceMeta, ServiceRequest};
pub use microrti_fom::{FomUrlContents, FomUrlError};
pub use mom::{MemoryServiceReportLog, ServiceReportLog};
pub use rti::{AuthorizationConfig, ConfigError, Rti, RtiConfig};
