//! The MicroRTI server: one `microrti-engine` RTI behind Federate Protocol listeners
//! (IEEE 1516.1-2025, 12.13), as a library and as the binary `microrti`.
//!
//! * [`settings`]: the RID. A TOML file ([`Rid`]) plus overrides resolves into [`ServerSettings`]:
//!   listeners (TCP, TLS, WebSocket, secure WebSocket), the TLS certificate, `RTI_TIMEOUT_HEART` and
//!   `RTI_TIMEOUT_PURGE` (Table 31), authorization (4.1.7, 12.5), the tick period, the directory of the
//!   MOM service report logs (11.5.2, [`FileServiceReportLog`]), the directory of the federation saves
//!   (4.1.2, [`FileSnapshotStore`]; without it they stay in memory and are lost when the RTI stops), which
//!   FOM modules and MIMs named by URL are read ([`FomUrls`], [`FomUrlReader`]: by default every `file:`,
//!   `http:` and `https:` URL; none, or the files of one directory, when the operator restricts it).
//! * [`RtiServer::start`] validates the settings, creates the engine, binds the listeners and serves on
//!   its own threads; [`RunningServer`] reports the bound addresses, gives a [`ServerStatus`] and shuts
//!   the server down.
//! * The HTTP administration API, when the RID has an `[admin]` table with `listen` ([`AdminSettings`]):
//!   JSON resources, an event log and live streams for operators and agents, served by the same
//!   [`RunningServer`] on a listener of its own ([`RunningServer::admin_endpoint`]); `GET /v1/openapi.json`
//!   describes every operation. Every request needs a token; without one in the settings the server generates
//!   it ([`RunningServer::admin_token_file`]). Without `listen`, no port is opened.
//!
//! ```
//! use microrti::{RtiServer, ServerSettings, TransportKind};
//!
//! // TCP and WebSocket on the loopback interface, ports chosen by the system.
//! let settings = ServerSettings::loopback(&[TransportKind::Tcp, TransportKind::WebSocket]);
//! let server = RtiServer::start(settings)?;
//! let address = server.local_endpoint(TransportKind::Tcp).unwrap();
//! assert!(address.starts_with("tcp://127.0.0.1:"));
//! assert_eq!(server.status().session_count(), 0);
//! server.shutdown();
//! # Ok::<(), microrti::ServerError>(())
//! ```
//!
//! # How sessions meet the engine
//!
//! Each Federate Protocol session is one connection of the engine. Calls of different sessions arrive on
//! different threads and are serialized by the engine lock. After every call, every tick and every
//! session end, the callbacks the engine has ready are taken under that lock and handed to their sessions
//! after it is released, in the order the engine produced them. The session layer then owns their
//! delivery: it buffers them while a federate is away and sends them again after a resume.
//!
//! | Session event | Engine |
//! | --- | --- |
//! | session opened | `open_connection_from` with the host name of the computer of the federate when a [`HostNames`] source gives one in time (by default [`LocalHostName`]: this computer for a federate on it), otherwise its address; asked before the engine lock is taken |
//! | `HLA_CALL_REQUEST` | `call`; the Disconnect service keeps the session, Connect may follow. For a Create or Join Federation Execution that names modules by URL: `fom_urls_to_read`, then the engine lock is released while the [`FomUrlReader`] reads them, then `call_with_fom_urls` |
//! | terminated by the federate | `close_connection` |
//! | lost (purged after the timeouts, fatal protocol error, RTI shutdown) | `connection_lost`, then `close_connection`: the federate is resigned (4.1.6) and the others are told |
#![warn(missing_docs)]

mod admin;
mod host_names;
mod outbox;
mod report_log;
mod save_store;
mod server;
mod service;
mod session_ids;
pub mod settings;
mod text;

pub use admin::LogControl;
pub use host_names::{DnsHostNames, FederateHostNames, HostNames, LocalHostName, local_host_name};
pub use microrti_engine::{AuthorizationConfig, Rti, RtiConfig, SnapshotError, SnapshotStore};
pub use microrti_fedpro::{ServerTls, TransportKind};
pub use microrti_fom::{FomUrlPolicy, FomUrlReader};
pub use report_log::FileServiceReportLog;
pub use save_store::FileSnapshotStore;
pub use server::{RtiServer, RunningServer, ServerError};
pub use service::{ServerStatus, StatusSnapshot};
pub use settings::{
    AdminListen, AdminSettings, AdminToken, FomUrls, ListenerSettings, LogLevel, Provenance, Rid, RidAdmin,
    RidAuthorization, RidListener, ServerSettings, SettingSource, SettingsError, TlsSettings, TokenOrigin,
};
