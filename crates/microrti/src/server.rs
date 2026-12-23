//! Starting and stopping an RTI server.

use std::net::SocketAddr;
use std::path::Path;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, SystemTime};

use microrti_engine::Rti;
use microrti_fedpro::{FedProError, RtiService, Server, ServerHandle, SessionLabels, TransportKind};
use tokio::runtime::Runtime;
use tracing::{info, warn};

use crate::admin::{
    self, AdminServer, Controls, Endpoint, EventKind, EventLog, LogControl, ServedBy, StartError,
};
use crate::host_names::FederateHostNames;
use crate::report_log::FileServiceReportLog;
use crate::save_store::FileSnapshotStore;
use crate::service::{EngineService, ServerStatus};
use crate::session_ids::SessionIds;
use crate::settings::{AdminListen, ListenerSettings, ServerSettings, SettingsError};

/// How long [`RunningServer::shutdown`] waits for the sessions to end.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(10);

/// Why an RTI server could not be started.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum ServerError {
    /// The settings cannot be used.
    #[error(transparent)]
    Settings(#[from] SettingsError),
    /// A listener could not be opened (address in use, no permission, unusable certificate).
    #[error("cannot open the listeners: {0}")]
    Listen(#[from] FedProError),
    /// The process could not provide a thread or the I/O runtime.
    #[error("cannot start the {what}: {reason}")]
    Resources {
        /// What could not be started.
        what: &'static str,
        /// What the system reported.
        reason: String,
    },
    /// The administration API could not be started (its address in use, for example).
    #[error("cannot start the administration API: {0}")]
    Admin(String),
}

/// The thread that drives the wall-clock work of the engine.
struct Ticker {
    stop: mpsc::Sender<()>,
    thread: JoinHandle<()>,
}

impl Ticker {
    fn start(service: Arc<EngineService>, period: Duration) -> Result<Ticker, ServerError> {
        let (stop, stopped) = mpsc::channel::<()>();
        let thread = thread::Builder::new()
            .name("microrti-tick".to_owned())
            .spawn(move || {
                while let Err(RecvTimeoutError::Timeout) = stopped.recv_timeout(period) {
                    service.tick();
                }
            })
            .map_err(|error| ServerError::Resources { what: "tick thread", reason: error.to_string() })?;
        Ok(Ticker { stop, thread })
    }

    fn stop(self) {
        drop(self.stop);
        let _ = self.thread.join();
    }
}

/// Entry point of the library: starts RTI servers.
#[derive(Debug, Clone, Copy)]
pub struct RtiServer;

impl RtiServer {
    /// Starts an RTI with the given settings: validates them, creates the engine, binds every listener
    /// and serves federates on threads of its own. Returns once the listeners accept connections.
    ///
    /// With a `save_directory`, federation saves are files in it ([`FileSnapshotStore`]); the directory is
    /// created here, and one in which no file can be written is the error
    /// [`SettingsError::Invalid`] for `save_directory`. Without it they are kept in memory, which is
    /// logged once.
    ///
    /// Must not be called from inside an asynchronous task.
    pub fn start(settings: ServerSettings) -> Result<RunningServer, ServerError> {
        let mut rti = Rti::new(settings.engine.clone());
        // MOM service reports that go to a file (11.5.2): one file per federate in this directory.
        let reports = FileServiceReportLog::new(settings.service_report_directory.clone());
        rti.set_service_report_log(Box::new(reports));
        RtiServer::serve(settings, rti, true)
    }

    /// Like [`RtiServer::start`] with an engine the application has built itself, for example with its
    /// own authorization service; the engine settings in `settings` are then only validated and shown,
    /// and the engine keeps the service report log and the snapshot store the application gave it (in
    /// memory by default): `save_directory` is not applied; give the engine a [`FileSnapshotStore`] for
    /// that. The FOM modules and MIMs named by URL are read as by [`RtiServer::start`], under the
    /// settings `fom_urls`, `fom_url_directory`, `fom_url_timeout` and `fom_url_root_certificates`: the
    /// server reads them, the engine never does.
    pub fn start_with_rti(settings: ServerSettings, rti: Rti) -> Result<RunningServer, ServerError> {
        RtiServer::serve(settings, rti, false)
    }

    /// Validates the settings, builds the reader of the FOM modules named by URL and, when
    /// `apply_save_directory`, gives the engine the store of the federation saves the settings name, binds
    /// the listeners and serves.
    fn serve(
        mut settings: ServerSettings,
        mut rti: Rti,
        apply_save_directory: bool,
    ) -> Result<RunningServer, ServerError> {
        let (mut config, tls) = settings.fedpro_config_and_tls()?;
        // The session identifier of the protocol never leaves the session layer: the log names sessions by
        // their public id, as the administration API does.
        let ids = Arc::new(
            SessionIds::new().map_err(|reason| ServerError::Resources { what: "session ids", reason })?,
        );
        let labels = Arc::clone(&ids);
        config.session_labels = SessionLabels::new(move |session| labels.public(session).to_string());
        let started_at = SystemTime::now();
        // The administration listener is bound before anything serves: an address in use stops the start.
        let prepared =
            admin::prepare(&mut settings, tls.as_ref(), started_at).map_err(|error| match error {
                StartError::Settings(error) => ServerError::Settings(error),
                StartError::Other(reason) => ServerError::Admin(reason),
            })?;
        // FOM modules and MIMs named by URL (12.13.3.3 a) 1)): read by the server, outside the engine.
        let fom_urls = settings.fom_url_reader()?;
        let policy = fom_urls.policy();
        let timeout = fom_urls.timeout();
        if policy.is_refused() {
            info!("FOM modules and MIMs named by URL are refused, federates send their content");
        } else if let Some(directory) = policy.directory_path() {
            info!(
                directory = %directory.display(),
                "FOM modules and MIMs named by file: URL are read from this directory only"
            );
        } else if settings.listens_beyond_loopback() {
            // Any federate that reaches a listener open to other hosts has the RTI read its files and
            // request the hosts of its network.
            warn!(
                ?timeout,
                "FOM modules and MIMs named by file:, http: or https: URL are read wherever they are, for \
                 federates of other hosts too: set fom_urls = \"none\" or fom_url_directory unless every \
                 host that reaches the RTI is trusted"
            );
        } else {
            info!(
                ?timeout,
                "FOM modules and MIMs named by file:, http: or https: URL are read wherever they are: set \
                 fom_urls = \"none\" or fom_url_directory to restrict this when federates outside a trusted \
                 network can reach the RTI"
            );
        }
        if apply_save_directory {
            // Federation saves on a persistent medium (4.1.2), when the RID names one.
            match &settings.save_directory {
                Some(directory) => {
                    let store =
                        FileSnapshotStore::open(directory).map_err(|error| SettingsError::Invalid {
                            key: "save_directory".to_owned(),
                            message: error.to_string(),
                        })?;
                    info!(directory = %directory.display(), "federation saves are written to files");
                    rti.set_snapshot_store(Box::new(store));
                }
                None => info!(
                    "federation saves are kept in memory and lost when the RTI stops: set save_directory \
                     to keep them in files"
                ),
            }
        }
        let workers = thread::available_parallelism().map_or(2, |count| count.get().clamp(2, 4));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(workers)
            .thread_name("microrti-io")
            .enable_all()
            .build()
            .map_err(|error| ServerError::Resources { what: "I/O runtime", reason: error.to_string() })?;
        let server = runtime.block_on(Server::bind(config))?;
        let listeners: Vec<ListenerSettings> = settings
            .listeners
            .iter()
            .zip(server.local_addrs())
            .map(|(listener, bound)| ListenerSettings::new(listener.transport, bound))
            .collect();
        let handle = server.handle();
        let events = prepared.as_ref().map(admin::Prepared::events);
        let taps = prepared.as_ref().map(admin::Prepared::taps);
        let service = EngineService::start(rti, fom_urls, events.clone(), ids, Some(handle.clone()), taps);
        // Before the first session opens.
        service.set_federate_host_names(settings.federate_host_names.into());
        let controls = Arc::new(Controls::default());
        let mut endpoints: Vec<Endpoint> = listeners
            .iter()
            .map(|listener| Endpoint {
                transport: listener.transport.scheme().to_owned(),
                endpoint: listener.url(),
            })
            .collect();
        let admin = match prepared {
            Some(prepared) => {
                let listen = prepared.listen();
                endpoints.push(Endpoint { transport: listen.transport().to_owned(), endpoint: listen.url() });
                let bound =
                    listeners.iter().map(|listener| listener.address).chain([listen.address]).collect();
                let admin = AdminServer::start(
                    prepared,
                    ServedBy {
                        settings: settings.clone(),
                        service: Arc::clone(&service),
                        listeners: endpoints.clone(),
                        bound,
                        controls: Arc::clone(&controls),
                        sessions: handle.clone(),
                        started_at,
                    },
                )
                .map_err(ServerError::Admin)?;
                Some(admin)
            }
            None => None,
        };
        let ticker = Ticker::start(Arc::clone(&service), settings.tick_period)?;
        let serving = runtime.spawn(server.serve(Arc::clone(&service) as Arc<dyn RtiService>));
        for listener in &listeners {
            info!(endpoint = %listener, "RTI listening");
        }
        if settings.engine.authorization.enabled {
            info!(authorizer = %settings.engine.authorization.authorizer, "authorization is required");
        }
        if let Some(events) = &events {
            admin::server_event(events, EventKind::ServerStarted, &endpoints);
        }
        Ok(RunningServer {
            listeners,
            engine: service.engine(),
            status: ServerStatus::new(service),
            handle,
            runtime: Some(runtime),
            serving: Some(serving),
            ticker: Some(ticker),
            admin: Box::new(AdminParts { server: admin, events, endpoints, controls }),
        })
    }
}

/// An RTI server that is serving federates. Dropping it shuts the server down.
pub struct RunningServer {
    listeners: Vec<ListenerSettings>,
    engine: Arc<Mutex<Rti>>,
    status: ServerStatus,
    handle: ServerHandle,
    /// `None` once the server is stopped.
    runtime: Option<Runtime>,
    serving: Option<tokio::task::JoinHandle<Result<(), FedProError>>>,
    ticker: Option<Ticker>,
    admin: Box<AdminParts>,
}

/// What the administration API adds to a running server; boxed, so that a server without it stays small.
struct AdminParts {
    /// The API, when it is on.
    server: Option<AdminServer>,
    events: Option<Arc<EventLog>>,
    /// Every listener, the administration one included.
    endpoints: Vec<Endpoint>,
    controls: Arc<Controls>,
}

impl std::fmt::Debug for RunningServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunningServer")
            .field("listeners", &self.listeners)
            .field("status", &self.status)
            .finish_non_exhaustive()
    }
}

impl RunningServer {
    /// The bound addresses, in the order of the configured listeners, with the ports the system chose
    /// where port 0 was requested.
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        self.listeners.iter().map(|listener| listener.address).collect()
    }

    /// The listeners with their bound addresses, in the configured order.
    pub fn listeners(&self) -> &[ListenerSettings] {
        &self.listeners
    }

    /// An RTI address a federate on this host can use for the first listener of the given transport, for
    /// example `tcp://127.0.0.1:15164`; `None` when there is no such listener. A listener bound to every
    /// interface is reported with the loopback address.
    pub fn local_endpoint(&self, transport: TransportKind) -> Option<String> {
        let listener = self.listeners.iter().find(|listener| listener.transport == transport)?;
        let mut address = listener.address;
        if address.ip().is_unspecified() {
            address.set_ip(match address {
                SocketAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
                SocketAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
            });
        }
        Some(ListenerSettings::new(transport, address).url())
    }

    /// A handle to inspect the sessions, federates and federation executions; it outlives the server.
    pub fn status(&self) -> ServerStatus {
        self.status.clone()
    }

    /// The engine itself, shared with the sessions. Whoever locks it stalls every federate for that
    /// long; callbacks produced through this access are sent at the next tick.
    pub fn engine(&self) -> Arc<Mutex<Rti>> {
        Arc::clone(&self.engine)
    }

    /// The administration listener with its bound address (the port the system chose where port 0 was
    /// asked), when the API is on. It is not among [`RunningServer::listeners`], which are the Federate
    /// Protocol listeners.
    pub fn admin_listener(&self) -> Option<AdminListen> {
        self.admin.server.as_ref().map(AdminServer::listen)
    }

    /// The URL a client on this host can use for the administration API, for example
    /// `http://127.0.0.1:15170`; a listener bound to every interface is reported with the loopback address.
    pub fn admin_endpoint(&self) -> Option<String> {
        let mut listen = self.admin_listener()?;
        if listen.address.ip().is_unspecified() {
            listen.address.set_ip(match listen.address {
                SocketAddr::V4(_) => std::net::Ipv4Addr::LOCALHOST.into(),
                SocketAddr::V6(_) => std::net::Ipv6Addr::LOCALHOST.into(),
            });
        }
        Some(listen.url())
    }

    /// The file with the token the server generated for its administration API, when the API is on and the
    /// settings give no token: the token of the role `admin` and a line end, readable by the user of this
    /// process only. It is removed when the server stops. `None` when the settings give a token.
    pub fn admin_token_file(&self) -> Option<&Path> {
        self.admin.server.as_ref().and_then(AdminServer::token_file)
    }

    /// Gives the administration API the means to change the log filter of the process
    /// (`PUT /v1/server/log`). The `microrti` binary gives its own; without one, that operation answers
    /// `501 not_implemented`.
    pub fn set_log_control(&self, control: Arc<dyn LogControl>) {
        self.admin.controls.set_log_control(control);
    }

    /// Changes where `HLAfederateHost` (Table 19), the computer of a federate in the MOM, comes from for the
    /// sessions opened from now on, in place of what the setting
    /// [`federate_host_names`](ServerSettings::federate_host_names) says. By default it is the address of
    /// the peer, the loopback address included ([`FederateHostNames::addresses`]): every federate may read it, and a name tells them what
    /// the operator did not choose to show. [`FederateHostNames::local`] names this computer for a federate
    /// on it, [`FederateHostNames::dns`] also asks the DNS for the names of the other computers, and an
    /// application may give a source of its own. Only the session that starts the look-up of an address
    /// waits for it, at most the time limit of `names`, without holding the engine.
    pub fn set_federate_host_names(&self, names: FederateHostNames) {
        self.status.service().set_federate_host_names(names);
    }

    /// Lets the administration API ask the program to stop the server (`POST /v1/server/shutdown`): the
    /// handler is called with the grace period asked for, on a thread of the API, and must return at once;
    /// the program then stops the server ([`RunningServer::shutdown`]) when it sees fit. Without a handler,
    /// that operation answers `501 not_implemented`.
    pub fn on_stop_request(&self, handler: impl Fn(Duration) + Send + Sync + 'static) {
        self.admin.controls.set_stop_handler(Arc::new(handler));
    }

    /// Stops the server in an orderly way: the listeners close, every session ends (its federate is lost
    /// for the engine, 4.1.6, and sees its session terminated by the RTI), the threads are joined.
    /// Bounded: sessions that do not end within ten seconds are abandoned.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let Some(runtime) = self.runtime.take() else { return };
        if let Some(events) = &self.admin.events {
            admin::server_event(events, EventKind::ServerStopping, &self.admin.endpoints);
        }
        self.handle.shutdown();
        if tokio::runtime::Handle::try_current().is_ok() {
            // Dropped inside an asynchronous task: waiting is not possible here.
            runtime.shutdown_background();
        } else {
            if let Some(serving) = self.serving.take() {
                let ended = runtime.block_on(async { tokio::time::timeout(SHUTDOWN_WAIT, serving).await });
                match ended {
                    Ok(Ok(Ok(()))) => {}
                    Ok(Ok(Err(error))) => warn!(%error, "the protocol server ended with an error"),
                    Ok(Err(error)) => warn!(%error, "the protocol server task failed"),
                    Err(_) => warn!("some sessions did not end within {SHUTDOWN_WAIT:?}"),
                }
            }
            runtime.shutdown_timeout(Duration::from_secs(2));
        }
        if let Some(ticker) = self.ticker.take() {
            ticker.stop();
        }
        // Last, so that the streams of the API report the end of the sessions.
        if let Some(admin) = &mut self.admin.server {
            admin.stop();
        }
        info!("RTI stopped");
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.stop();
    }
}
