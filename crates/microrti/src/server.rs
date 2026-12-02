//! Starting and stopping an RTI server.

use std::net::SocketAddr;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use microrti_engine::Rti;
use microrti_fedpro::{FedProError, RtiService, Server, ServerHandle, TransportKind};
use tokio::runtime::Runtime;
use tracing::{info, warn};

use crate::report_log::FileServiceReportLog;
use crate::save_store::FileSnapshotStore;
use crate::service::{EngineService, ServerStatus};
use crate::settings::{ListenerSettings, ServerSettings, SettingsError};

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
    /// that. The policy for FOM modules named by URL is applied as by [`RtiServer::start`]: whatever the
    /// engine had, a server reads no file its federates name unless `fom_url_directory` offers it (to
    /// choose another [`FomUrlPolicy`](microrti_engine::FomUrlPolicy), lock
    /// [`RunningServer::engine`] once started).
    pub fn start_with_rti(settings: ServerSettings, rti: Rti) -> Result<RunningServer, ServerError> {
        RtiServer::serve(settings, rti, false)
    }

    /// Validates the settings, gives the engine the policy for FOM modules named by URL and, when
    /// `apply_save_directory`, the store of the federation saves the settings name, binds the listeners
    /// and serves.
    fn serve(
        settings: ServerSettings,
        mut rti: Rti,
        apply_save_directory: bool,
    ) -> Result<RunningServer, ServerError> {
        let config = settings.fedpro_config()?;
        // Federates of other hosts must not have the RTI read the files of its host (12.13.3.3 a) 1)).
        let fom_urls = settings.fom_url_policy()?;
        match fom_urls.directory_path() {
            Some(directory) => info!(
                directory = %directory.display(),
                "FOM modules and MIMs named by URL are read from this directory only"
            ),
            None => info!(
                "FOM modules and MIMs named by URL are refused, federates send their content: set \
                 fom_url_directory to offer the files of a directory"
            ),
        }
        rti.set_fom_url_policy(fom_urls);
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
        let service = Arc::new(EngineService::new(rti));
        let ticker = Ticker::start(Arc::clone(&service), settings.tick_period)?;
        let serving = runtime.spawn(server.serve(Arc::clone(&service) as Arc<dyn RtiService>));
        for listener in &listeners {
            info!(endpoint = %listener, "RTI listening");
        }
        if settings.engine.authorization.enabled {
            info!(authorizer = %settings.engine.authorization.authorizer, "authorization is required");
        }
        Ok(RunningServer {
            listeners,
            engine: service.engine(),
            status: ServerStatus::new(service),
            handle,
            runtime: Some(runtime),
            serving: Some(serving),
            ticker: Some(ticker),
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

    /// Stops the server in an orderly way: the listeners close, every session ends (its federate is lost
    /// for the engine, 4.1.6, and sees its session terminated by the RTI), the threads are joined.
    /// Bounded: sessions that do not end within ten seconds are abandoned.
    pub fn shutdown(mut self) {
        self.stop();
    }

    fn stop(&mut self) {
        let Some(runtime) = self.runtime.take() else { return };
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
        info!("RTI stopped");
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        self.stop();
    }
}
