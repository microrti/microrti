//! The HTTP administration API of the server (docs/ADMIN-API.md): JSON over HTTP/1.1 or HTTPS, on a
//! listener and a runtime of its own, started by [`crate::RtiServer::start`] when the RID has an `[admin]`
//! table with `listen`, stopped with the server.
//!
//! The API is not a federate: it reads what the server and the engine know and never joins a federation.
//! It cannot slow a federation down: a read takes a snapshot under a lock and serializes it after the lock
//! is released, every stream reads a bounded feed that drops (and counts) what a slow reader does not take,
//! and the connections are served by threads of their own.
//!
//! | Module | Role |
//! | --- | --- |
//! | `api` | envelope, coded errors, timestamps, query parameters, cursor pagination |
//! | `access` | tokens and roles, hosts and browser origins, rate limit per address |
//! | `token_file` | the token generated when the settings give none, and its file |
//! | `refusals` | the requests refused, in the event log |
//! | `events` | the event log: ring, live feed, JSON-lines files with rotation |
//! | `stream` | Server-Sent Events and JSON lines, bounded by time or count, with counted losses |
//! | `routes` | the table of every operation, the router, the handlers |
//! | `overview` | the first thing to look at, in one answer |
//! | `openapi` | the OpenAPI document, built from the same table |
//! | `trace`, `trace_rules`, `taps`, `render` | the traces of federates, the traffic of federation executions |
//! | `page`, `sign_in` | the administration page, and signing in to it |
//! | `http` | connections over TCP or TLS |
//! | `settings_view`, `environment`, `hints` | what some resources show |

mod access;
mod actions;
mod api;
mod convert;
mod diagnosis;
mod digest;
mod engine;
mod environment;
mod events;
mod hints;
mod http;
mod openapi;
mod overview;
mod page;
mod performance;
mod refusals;
mod render;
mod routes;
mod sessions;
mod settings_view;
mod sign_in;
mod stream;
mod taps;
mod token_file;
mod trace;
mod trace_rules;

use std::net::SocketAddr;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, RwLock};
use std::time::{Duration, Instant, SystemTime};

use microrti_admin_proto::v1;
use microrti_fedpro::{ServerHandle, ServerTls};
use serde::Serialize;
use serde_json::{Value, json};
use tokio::runtime::Runtime;
use tokio::sync::watch;
use tracing::{info, warn};

pub(crate) use events::{EventDraft, EventKind, EventLog, FederateRef};
pub(crate) use hints::{Hint, for_exception as exception_hint};
pub(crate) use taps::{Joined, Taps};

use crate::service::{EngineService, StatusSnapshot};
use crate::settings::{AdminListen, AdminToken, ServerSettings, SettingsError};
use access::{Access, Caller};
use api::Stamp;
use refusals::Refusals;
use token_file::TokenFile;

/// How long [`AdminServer::stop`] lets the runtime of the API finish.
const STOP_WAIT: Duration = Duration::from_secs(3);

/// Changes the log filter of the process while it runs, for `PUT /v1/server/log`. The `microrti` binary
/// gives one ([`crate::RunningServer::set_log_control`]); an application that embeds the server may give its
/// own. Without one, that operation answers `501 not_implemented`.
pub trait LogControl: Send + Sync {
    /// The filter in force, in the syntax of `RUST_LOG`.
    fn filter(&self) -> String;

    /// Replaces the filter until the process ends; the error says why the text is not a filter.
    fn set_filter(&self, filter: &str) -> Result<(), String>;
}

type StopHandler = Arc<dyn Fn(Duration) + Send + Sync>;

/// What the administration API asks of the program that hosts the server: a log filter to change, a stop to
/// carry out. Shared by [`crate::RunningServer`], which receives them, and the API, which uses them.
#[derive(Default)]
pub(crate) struct Controls {
    log: RwLock<Option<Arc<dyn LogControl>>>,
    stop: RwLock<Option<StopHandler>>,
}

impl Controls {
    pub(crate) fn set_log_control(&self, control: Arc<dyn LogControl>) {
        *self.log.write().unwrap_or_else(PoisonError::into_inner) = Some(control);
    }

    pub(crate) fn log_control(&self) -> Option<Arc<dyn LogControl>> {
        self.log.read().unwrap_or_else(PoisonError::into_inner).clone()
    }

    pub(crate) fn set_stop_handler(&self, handler: StopHandler) {
        *self.stop.write().unwrap_or_else(PoisonError::into_inner) = Some(handler);
    }

    pub(crate) fn stop_handler(&self) -> Option<StopHandler> {
        self.stop.read().unwrap_or_else(PoisonError::into_inner).clone()
    }
}

/// A listener of the server as the API reports it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(crate) struct Endpoint {
    /// `tcp`, `tls`, `ws`, `wss`, `admin` or `admin-tls`.
    pub(crate) transport: String,
    /// The URL form, for example `tcp://127.0.0.1:15164`.
    pub(crate) endpoint: String,
}

impl Endpoint {
    pub(crate) fn message(&self) -> v1::Listener {
        v1::Listener { transport: self.transport.clone(), endpoint: self.endpoint.clone() }
    }
}

/// What the handlers share.
pub(crate) struct AdminState {
    pub(crate) settings: ServerSettings,
    pub(crate) service: Arc<EngineService>,
    pub(crate) events: Arc<EventLog>,
    pub(crate) started_at: SystemTime,
    pub(crate) started: Instant,
    pub(crate) listeners: Vec<Endpoint>,
    /// The addresses every listener is bound to.
    pub(crate) bound: Vec<SocketAddr>,
    pub(crate) access: Access,
    pub(crate) refusals: Arc<Refusals>,
    pub(crate) controls: Arc<Controls>,
    /// The session layer: statistics, termination, session events.
    pub(crate) sessions: ServerHandle,
    /// The samples of the session statistics, for the performance of the federates.
    pub(crate) performance: Arc<performance::Performance>,
    /// What the service captures for the traces, the traffic and the last values.
    pub(crate) taps: Arc<Taps>,
    pub(crate) traces: Arc<trace::Traces>,
    /// Turns true when the server stops: the streams end.
    pub(crate) shutdown: watch::Receiver<bool>,
    /// The log filter was changed through the API.
    log_changed: AtomicBool,
}

impl AdminState {
    /// The moment and the revision of a response that reads nothing of the engine.
    pub(crate) fn stamp(&self) -> Stamp {
        Stamp { as_of: SystemTime::now(), revision: self.service.revision() }
    }

    /// What ends a stream of `caller` before its time.
    pub(crate) fn stream_end(&self, caller: Caller) -> stream::End {
        let end = stream::End::with(self.shutdown.clone());
        let Some(page) = caller.page else { return end };
        let sign_in = Arc::clone(&self.access.sign_in);
        end.or_when(async move { sign_in.ended(page).await })
    }

    /// The numbers of the server, with the revision they belong to.
    pub(crate) fn status(&self) -> (StatusSnapshot, Stamp) {
        let (status, revision) = self.service.stamped_snapshot();
        (status, Stamp { as_of: SystemTime::now(), revision })
    }

    /// The log filter in force, and whether the API changed it.
    pub(crate) fn log_filter(&self) -> (String, bool) {
        let filter = match self.controls.log_control() {
            Some(control) => control.filter(),
            None => self.settings.log_level.as_str().to_owned(),
        };
        (filter, self.log_changed.load(Ordering::Relaxed))
    }

    /// The last values of the attributes of an object instance, by attribute handle, decoded now with
    /// the FOM within `budget`, the budget of the whole response (several objects share it in a dump).
    pub(crate) fn last_values(
        &self,
        federation: &str,
        object: u64,
        budget: &mut digest::ResponseBudget,
    ) -> std::collections::BTreeMap<u32, v1::LastValue> {
        let values = self.taps.last_values(federation, object);
        if values.is_empty() {
            return std::collections::BTreeMap::new();
        }
        let attributes: Vec<u32> = values.iter().map(|(attribute, _)| *attribute).collect();
        let digest = self.taps.digests.get(&self.service, federation, &attributes, &[]);
        values
            .into_iter()
            .map(|(attribute, last)| {
                let value = match &digest {
                    Some(digest) => digest.attribute_value(attribute, &last.value, budget),
                    None => digest::undecoded(&last.value),
                };
                let timestamp = match (&digest, &last.timestamp) {
                    (Some(digest), Some(bytes)) => digest.time(bytes),
                    _ => None,
                };
                let shown = v1::LastValue {
                    value: Some(value),
                    updated_at: api::rfc3339(last.updated_at),
                    producer: last.producer,
                    timestamp,
                };
                (attribute, shown)
            })
            .collect()
    }

    pub(crate) fn mark_log_changed(&self) {
        self.log_changed.store(true, Ordering::Relaxed);
    }

    /// Records a successful administration action; `caller` fills the `host` of the event and `subject`
    /// its `federation`, `federate` and `session`, so that the filters of `GET /v1/events` find it.
    pub(crate) fn record_action(
        &self,
        action: &str,
        target: &str,
        caller: Caller,
        subject: ActionSubject,
        extra: Option<Value>,
    ) {
        let mut draft =
            EventDraft::new(EventKind::AdminAction, format!("administration action {action} on {target}"))
                .detail("action", action)
                .detail("target", target)
                .detail("role", caller.role.as_str());
        draft.host = Some(caller.address.to_string());
        draft.federation = subject.federation;
        draft.federate = subject.federate;
        draft.session = subject.session;
        if let Some(Value::Object(extra)) = extra {
            draft.details.extend(extra);
        }
        self.events.record(draft);
    }
}

/// What an administration action acted on: the federation execution, the federate, the session. The
/// server itself (log filter, shutdown) is none of them.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct ActionSubject {
    pub(crate) federation: Option<String>,
    pub(crate) federate: Option<events::FederateRef>,
    pub(crate) session: Option<String>,
}

impl ActionSubject {
    /// A federation execution as a whole.
    pub(crate) fn federation(name: &str) -> ActionSubject {
        ActionSubject { federation: Some(name.to_owned()), ..ActionSubject::default() }
    }

    /// A session, with the federate joined on it if there is one.
    pub(crate) fn session(book: &crate::service::SessionBook) -> ActionSubject {
        let (federation, federate) = match &book.federate {
            Some((federation, handle, name)) => {
                (Some(federation.clone()), Some(events::FederateRef { handle: *handle, name: name.clone() }))
            }
            None => (None, None),
        };
        ActionSubject { federation, federate, session: Some(book.public.to_string()) }
    }
}

/// What [`prepare`] made ready before the Federate Protocol listeners are bound: the administration
/// listener is bound first so that an address in use stops the start before anything serves.
pub(crate) struct Prepared {
    /// The token generated for want of one in the settings; when the start fails its file goes, before the
    /// address it is named after is free again.
    token_file: Option<TokenFile>,
    listener: std::net::TcpListener,
    listen: AdminListen,
    tls: Option<microrti_fedpro::transport::TlsAcceptor>,
    access: Access,
    events: Arc<EventLog>,
    taps: Arc<Taps>,
    captures: std::sync::mpsc::Receiver<taps::TraceCapture>,
}

impl Prepared {
    /// The event log, which the engine service feeds.
    pub(crate) fn events(&self) -> Arc<EventLog> {
        Arc::clone(&self.events)
    }

    /// What the service captures for the API.
    pub(crate) fn taps(&self) -> Arc<Taps> {
        Arc::clone(&self.taps)
    }

    /// The listener with the port the system chose.
    pub(crate) fn listen(&self) -> AdminListen {
        self.listen
    }
}

/// Why the administration API could not start.
#[derive(Debug)]
pub(crate) enum StartError {
    Settings(SettingsError),
    Other(String),
}

/// Binds the listener, builds the TLS configuration, the token checks and the event log. Without a token in
/// the settings, generates one, which joins them, and leaves it in its file. `None` when the API is off.
pub(crate) fn prepare(
    settings: &mut ServerSettings,
    tls: Option<&ServerTls>,
    started_at: SystemTime,
) -> Result<Option<Prepared>, StartError> {
    // Settings made in code come here without having been checked.
    settings
        .admin
        .validate(settings.tls.is_configured(), &settings.listeners)
        .map_err(StartError::Settings)?;
    let admin = &mut settings.admin;
    let Some(listen) = admin.listen else { return Ok(None) };
    let tls = match (listen.https, tls) {
        (false, _) => None,
        (true, Some(tls)) => Some(http::tls_acceptor(tls).map_err(|error| {
            StartError::Settings(SettingsError::Invalid {
                key: "admin.listen".to_owned(),
                message: format!("the certificate cannot serve HTTPS: {error}"),
            })
        })?),
        (true, None) => {
            return Err(StartError::Settings(SettingsError::Invalid {
                key: "admin.listen".to_owned(),
                message: format!("{listen} needs the certificate of the tls and wss listeners"),
            }));
        }
    };
    if listen.sends_tokens_in_clear() {
        warn!(
            endpoint = %listen,
            "the administration API is open to other hosts over plain HTTP: the tokens travel in clear, \
             use https://"
        );
    }
    // A second server is refused a port that another one serves on an overlapping address: it would take
    // part of the requests, the tokens they carry included.
    let listener = microrti_fedpro::transport::listen_alone(listen.address)
        .map_err(|error| StartError::Other(format!("cannot listen on {listen}: {error}")))?;
    let bound = listener.local_addr().map_err(|error| StartError::Other(error.to_string()))?;
    // The file is named after the port the system chose, and is there before the server says it listens.
    let token_file = if admin.generates_token() {
        let token = AdminToken::generate().map_err(StartError::Settings)?;
        let file = TokenFile::write(bound, &token).map_err(StartError::Other)?;
        info!(
            file = %file.path().display(),
            "no token is configured for the administration API: one was generated, in a file that only \
             this user can read"
        );
        admin.admin_token = Some(token);
        Some(file)
    } else {
        None
    };
    let access = Access::new(admin).map_err(StartError::Other)?;
    let files = match &admin.event_log_directory {
        Some(directory) => Some(
            events::FileSink::start(
                directory,
                started_at,
                admin.event_log_max_file_size_mb.saturating_mul(1024 * 1024),
                admin.event_log_files_to_keep,
            )
            .map_err(|message| {
                StartError::Settings(SettingsError::Invalid {
                    key: "admin.event_log_directory".to_owned(),
                    message,
                })
            })?,
        ),
        None => None,
    };
    let events = Arc::new(EventLog::new(admin.event_log_capacity, files));
    let (trace, captures) = std::sync::mpsc::sync_channel(taps::TRACE_QUEUE);
    let taps = Arc::new(Taps::new(admin.last_values, Some(trace)));
    let listen = AdminListen { address: bound, https: listen.https };
    Ok(Some(Prepared { listener, listen, tls, access, token_file, events, taps, captures }))
}

/// What the server gives the administration API to serve.
pub(crate) struct ServedBy {
    pub(crate) settings: ServerSettings,
    pub(crate) service: Arc<EngineService>,
    /// Every listener of the server, the administration one included.
    pub(crate) listeners: Vec<Endpoint>,
    /// The addresses every listener is bound to.
    pub(crate) bound: Vec<SocketAddr>,
    pub(crate) controls: Arc<Controls>,
    pub(crate) sessions: ServerHandle,
    pub(crate) started_at: SystemTime,
}

/// The running administration API.
pub(crate) struct AdminServer {
    listen: AdminListen,
    /// The token the server generated, when its settings gave none.
    token_file: Option<TokenFile>,
    events: Arc<EventLog>,
    refusals: Arc<Refusals>,
    shutdown: watch::Sender<bool>,
    runtime: Option<Runtime>,
    /// The accept loop, which lets the open connections finish their response when it stops.
    serving: Option<tokio::task::JoinHandle<()>>,
    taps: Arc<Taps>,
    traces: Arc<trace::Traces>,
    trace_writer: Option<std::thread::JoinHandle<()>>,
}

impl AdminServer {
    /// Serves the API on the prepared listener, on a runtime of its own.
    pub(crate) fn start(prepared: Prepared, server: ServedBy) -> Result<AdminServer, String> {
        let Prepared { listener, listen, tls, access, token_file, events, taps, captures } = prepared;
        let ServedBy { settings, service, listeners, bound, controls, sessions, started_at } = server;
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .max_blocking_threads(4)
            .thread_name("microrti-admin")
            .enable_all()
            .build()
            .map_err(|error| format!("cannot start the runtime of the administration API: {error}"))?;
        let (shutdown, stopped) = watch::channel(false);
        let directory = settings.admin.trace_directory.clone();
        let traces = Arc::new(trace::Traces::new(directory, started_at, Arc::clone(&events)));
        let trace_writer =
            trace::start_writer(Arc::clone(&traces), Arc::clone(&taps), Arc::clone(&service), captures)?;
        let refusals = Arc::new(Refusals::new(Arc::clone(&events)));
        let state = Arc::new(AdminState {
            settings,
            service,
            events: Arc::clone(&events),
            started_at,
            started: Instant::now(),
            listeners,
            bound,
            access,
            refusals: Arc::clone(&refusals),
            controls,
            sessions,
            performance: Arc::new(performance::Performance::default()),
            taps: Arc::clone(&taps),
            traces: Arc::clone(&traces),
            shutdown: stopped.clone(),
            log_changed: AtomicBool::new(false),
        });
        let relay = sessions::relay(
            Arc::clone(&state.service),
            state.sessions.subscribe_events(),
            Arc::clone(&state.events),
            stopped.clone(),
        );
        let sampler =
            performance::sampler(Arc::clone(&state.performance), state.sessions.clone(), stopped.clone());
        let router = routes::router(state);
        let listener = {
            let _entered = runtime.enter();
            tokio::net::TcpListener::from_std(listener)
                .map_err(|error| format!("cannot serve the administration API: {error}"))?
        };
        runtime.spawn(relay);
        runtime.spawn(sampler);
        runtime.spawn(refusals::sweeper(Arc::clone(&refusals), stopped.clone()));
        let serving = runtime.spawn(http::serve(listener, tls, router, stopped));
        info!(endpoint = %listen, "administration API listening");
        Ok(AdminServer {
            listen,
            token_file,
            events,
            refusals,
            shutdown,
            runtime: Some(runtime),
            serving: Some(serving),
            taps,
            traces,
            trace_writer: Some(trace_writer),
        })
    }

    /// The listener with its bound address.
    pub(crate) fn listen(&self) -> AdminListen {
        self.listen
    }

    /// The file of the token the server generated, when its settings gave none.
    pub(crate) fn token_file(&self) -> Option<&Path> {
        self.token_file.as_ref().map(TokenFile::path)
    }

    /// Ends the streams and the connections (each finishes the response it is writing), then the runtime;
    /// writes what the event files have waiting.
    pub(crate) fn stop(&mut self) {
        let Some(runtime) = self.runtime.take() else { return };
        // While the address is still ours: no other server can have a file of the same name yet.
        drop(self.token_file.take());
        self.shutdown.send_replace(true);
        if tokio::runtime::Handle::try_current().is_ok() {
            // Inside an asynchronous task: waiting is not possible here.
            runtime.shutdown_background();
        } else {
            if let Some(serving) = self.serving.take() {
                // Dropping the runtime would cut the connections in the middle of a response.
                let _ = runtime.block_on(async { tokio::time::timeout(STOP_WAIT, serving).await });
            }
            runtime.shutdown_timeout(Duration::from_millis(500));
        }
        // The trace thread ends once the taps let go of its channel and it has rendered what it had.
        self.taps.close_trace();
        if let Some(writer) = self.trace_writer.take() {
            let _ = writer.join();
        }
        self.traces.close();
        self.refusals.flush();
        self.events.close_file();
    }
}

impl Drop for AdminServer {
    fn drop(&mut self) {
        self.stop();
    }
}

/// The `server_started` and `server_stopping` events.
pub(crate) fn server_event(events: &EventLog, kind: EventKind, listeners: &[Endpoint]) {
    let message = match kind {
        EventKind::ServerStarted => "server started",
        _ => "server stopping",
    };
    events.record(
        EventDraft::new(kind, message)
            .detail("version", env!("CARGO_PKG_VERSION"))
            .detail("listeners", json!(listeners)),
    );
}
