//! The embedded link: an RTI that lives inside the federate's process (cargo feature `embedded`).
//!
//! [`EmbeddedRti`] hosts one `microrti-engine` RTI and gives every [`RtiAmbassador`] that connects to it
//! a link of its own; a background thread drives the wall-clock work of the RTI. No network is involved:
//! a service invocation is a function call. The federates of one process share federation executions
//! through it exactly as they would through a server.
//!
//! ```
//! use microrti_client::embedded::{EmbeddedRti, RtiConfig};
//! use microrti_client::{CallbackModel, NullFederateAmbassador};
//!
//! let embedded = EmbeddedRti::new(RtiConfig::default());
//! let rti = embedded.ambassador();
//! rti.connect(NullFederateAmbassador, CallbackModel::Evoked)?;
//! assert!(rti.is_connected());
//! rti.disconnect()?;
//! # Ok::<(), microrti_client::RtiError>(())
//! ```
//!
//! An [`EmbeddedRti`] is also a connector: register it for an address scheme and
//! [`RtiAmbassador::new`] reaches it through the RTI address (see [`EmbeddedRti::register`]).
//!
//! The FOM modules and MIMs that federates name by URL ([`FomModule::url`](crate::FomModule::url),
//! 12.13.3.3 a) 1)) are read by a [`FomUrlReader`], as the `microrti` server reads them: by default every
//! `file:`, `http:` and `https:` URL ([`FomUrlPolicy::unrestricted`]); [`EmbeddedRti::set_fom_url_policy`]
//! restricts it to none or to the files of one directory. A module is read by a thread of the reader,
//! with its limits (calls read for at once, URLs, bytes and one time limit per call), while the federate
//! that names it waits without the lock of the RTI: the other federates go on.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

pub use microrti_engine::{AuthorizationConfig, Rti, RtiConfig};
pub use microrti_fom::{FomUrlPolicy, FomUrlReader};
use microrti_proto::{CallRequest, CallResponse, CallbackRequest, CallbackResponse};

use crate::ambassador::RtiAmbassador;
use crate::link::{LinkError, LinkFactory, RtiLink};
use crate::local::{LocalRti, LocalRtiHub, OutsideWork};
use crate::types::RtiConfiguration;
use crate::waiting::ThreadMark;

/// Default period of the background thread that calls [`Rti::tick`].
pub const DEFAULT_TICK_PERIOD: Duration = Duration::from_millis(100);

/// The host name of this computer, where every federate of an embedded RTI executes (MOM
/// `HLAfederateHost`, Table 19); empty when the system gives none that can be shown.
fn this_computer() -> &'static str {
    static NAME: OnceLock<String> = OnceLock::new();
    NAME.get_or_init(|| {
        let name = dns_lookup::get_hostname().unwrap_or_default();
        let name = name.trim();
        let shown = name.len() <= 255 && !name.chars().any(char::is_control);
        if shown { name.to_owned() } else { String::new() }
    })
}

impl LocalRti for Rti {
    fn open_connection(&mut self) -> u64 {
        // The federate executes in this process, on this computer.
        let connection = Rti::open_connection_from(self, this_computer());
        // The link tells the outcome of every callback (MOM service reports, 11.5).
        Rti::expect_callback_responses(self, connection);
        connection
    }

    fn callback_response(&mut self, connection: u64, callback: u64, response: CallbackResponse) {
        Rti::callback_response(self, connection, callback, response);
    }

    fn call(&mut self, connection: u64, request: CallRequest) -> CallResponse {
        Rti::call(self, connection, request)
    }

    fn take_callbacks(&mut self, connection: u64) -> Vec<CallbackRequest> {
        Rti::take_callbacks(self, connection)
    }

    fn close_connection(&mut self, connection: u64) {
        Rti::close_connection(self, connection);
    }
}

/// The RTI of an [`EmbeddedRti`] with the reader of the FOM modules its federates name by URL.
struct Engine {
    rti: Rti,
    fom_urls: Arc<FomUrlReader>,
}

impl LocalRti for Engine {
    fn open_connection(&mut self) -> u64 {
        LocalRti::open_connection(&mut self.rti)
    }

    fn callback_response(&mut self, connection: u64, callback: u64, response: CallbackResponse) {
        self.rti.callback_response(connection, callback, response);
    }

    fn call(&mut self, connection: u64, request: CallRequest) -> CallResponse {
        self.rti.call(connection, request)
    }

    fn take_callbacks(&mut self, connection: u64) -> Vec<CallbackRequest> {
        self.rti.take_callbacks(connection)
    }

    fn close_connection(&mut self, connection: u64) {
        self.rti.close_connection(connection);
    }

    /// The FOM modules named by URL that the request needs, if it goes as far as its modules, are read
    /// without the lock; the engine then judges the request on its state at that time.
    fn prepare_call(&mut self, connection: u64, request: &CallRequest) -> Option<OutsideWork<Self>> {
        let urls = self.rti.fom_urls_to_read(connection, request);
        if urls.is_empty() {
            return None;
        }
        let reader = Arc::clone(&self.fom_urls);
        Some(Box::new(move || {
            let contents = reader.read_all(urls);
            Box::new(move |engine: &mut Engine, connection, request| {
                engine.rti.call_with_fom_urls(connection, request, contents)
            })
        }))
    }
}

/// Tells the tick thread to end.
struct StopSignal {
    stopped: Mutex<bool>,
    wake: Condvar,
}

struct Inner {
    hub: LocalRtiHub<Engine>,
    stop: Arc<StopSignal>,
    ticker: Mutex<Option<JoinHandle<()>>>,
    /// Which thread the tick thread is, once it runs.
    ticker_mark: Arc<OnceLock<ThreadMark>>,
    /// Tells this RTI apart from the others among the process-wide connectors; never reused.
    id: u64,
}

/// The number of the next embedded RTI of the process.
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

impl Drop for Inner {
    fn drop(&mut self) {
        *self.stop.stopped.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.stop.wake.notify_all();
        let ticker = self.ticker.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(ticker) = ticker
            && self.ticker_mark.get() != Some(&ThreadMark::current())
        {
            let _ = ticker.join();
        }
    }
}

/// An RTI in the federate's process, shared by any number of RTI ambassadors.
///
/// Cloning gives another handle of the same RTI. The RTI and its tick thread end when the last handle is
/// dropped; links that are still open then stay usable but nothing drives the wall-clock work any more.
#[derive(Clone)]
pub struct EmbeddedRti {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for EmbeddedRti {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("EmbeddedRti")
    }
}

impl EmbeddedRti {
    /// Creates an RTI with the given settings, ticking every [`DEFAULT_TICK_PERIOD`].
    pub fn new(config: RtiConfig) -> Self {
        Self::from_rti(Rti::new(config), DEFAULT_TICK_PERIOD)
    }

    /// Creates an RTI with the given settings and tick period.
    pub fn with_tick_period(config: RtiConfig, tick_period: Duration) -> Self {
        Self::from_rti(Rti::new(config), tick_period)
    }

    /// Shares an RTI the application has built itself (for example with its own authorization service).
    ///
    /// If the tick thread cannot be started the RTI still works, without its wall-clock driven work; the
    /// failure is logged.
    pub fn from_rti(rti: Rti, tick_period: Duration) -> Self {
        let hub = LocalRtiHub::new(Engine { rti, fom_urls: Arc::new(FomUrlReader::default()) });
        let stop = Arc::new(StopSignal { stopped: Mutex::new(false), wake: Condvar::new() });
        let period = tick_period.max(Duration::from_millis(1));
        let ticker_mark = Arc::new(OnceLock::new());
        let ticker = {
            let hub = hub.clone();
            let stop = Arc::clone(&stop);
            let mark = Arc::clone(&ticker_mark);
            thread::Builder::new().name("microrti-embedded-tick".to_owned()).spawn(move || {
                let _ = mark.set(ThreadMark::current());
                let mut stopped = stop.stopped.lock().unwrap_or_else(PoisonError::into_inner);
                while !*stopped {
                    stopped =
                        stop.wake.wait_timeout(stopped, period).unwrap_or_else(PoisonError::into_inner).0;
                    if !*stopped {
                        hub.with_rti(|engine| engine.rti.tick(Instant::now()));
                    }
                }
            })
        };
        let ticker = match ticker {
            Ok(ticker) => Some(ticker),
            Err(error) => {
                tracing::error!(%error, "cannot start the tick thread of the embedded RTI");
                None
            }
        };
        let id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        EmbeddedRti { inner: Arc::new(Inner { hub, stop, ticker: Mutex::new(ticker), ticker_mark, id }) }
    }

    /// Opens a connection on the RTI and returns its link, for
    /// [`RtiAmbassador::with_link`](crate::RtiAmbassador::with_link).
    pub fn link(&self) -> Arc<dyn RtiLink> {
        self.inner.hub.link()
    }

    /// An RTI ambassador whose Connect reaches this RTI, whatever RTI address it is given. The ambassador
    /// can connect, disconnect and connect again.
    pub fn ambassador(&self) -> RtiAmbassador {
        RtiAmbassador::with_connector(self.clone())
    }

    /// Registers this RTI as the process-wide connector of an address scheme, so that
    /// [`RtiAmbassador::new`](crate::RtiAmbassador::new) reaches it with an RTI address such as
    /// `embedded:` when `scheme` is `embedded`. The registration keeps the RTI alive until
    /// [`EmbeddedRti::unregister`] (or [`unregister_connector`](crate::unregister_connector)) removes it,
    /// or another connector replaces it.
    pub fn register(&self, scheme: &str) {
        crate::link::register_owned_connector(scheme, self.clone(), self.inner.id);
    }

    /// Removes the process-wide connector of an address scheme if [`EmbeddedRti::register`] made it for
    /// this RTI; returns whether it did. An extension of this library, like the registration itself.
    ///
    /// A scheme registered since by another connector stays as it is, and so does this RTI registered by
    /// [`register_connector`](crate::register_connector) (use
    /// [`unregister_connector`](crate::unregister_connector)). The registration no longer keeps the RTI
    /// alive: if it was the last handle, the RTI ends, and the ambassadors still connected through it keep
    /// their links but nothing drives its wall-clock work any more (see [`EmbeddedRti`]).
    pub fn unregister(&self, scheme: &str) -> bool {
        crate::link::unregister_owned_connector(scheme, self.inner.id)
    }

    /// The process-wide address schemes that [`EmbeddedRti::register`] made lead to this RTI and that no
    /// other connector took since, in lower case and sorted. An extension of this library.
    pub fn registered_schemes(&self) -> Vec<String> {
        crate::link::schemes_owned_by(self.inner.id)
    }

    /// Runs `action` on the RTI, then wakes the links since it may have produced callbacks.
    pub fn with_rti<T>(&self, action: impl FnOnce(&mut Rti) -> T) -> T {
        self.inner.hub.with_rti(|engine| action(&mut engine.rti))
    }

    /// Sets which FOM modules and MIMs that federates name by URL the RTI reads, keeping the other
    /// settings of its reader: every `file:`, `http:` and `https:` URL ([`FomUrlPolicy::unrestricted`],
    /// the default), none ([`FomUrlPolicy::refused`]), or the files of one directory
    /// ([`FomUrlPolicy::directory`]). Applies to the calls that begin afterwards.
    pub fn set_fom_url_policy(&self, policy: FomUrlPolicy) {
        self.inner.hub.with_rti(|engine| {
            engine.fom_urls = Arc::new(engine.fom_urls.as_ref().clone().with_policy(policy));
        });
    }

    /// Replaces the reader of the FOM modules and MIMs that federates name by URL: its policy, its time
    /// limit for a download, the certificates `https:` servers are verified against. Applies to the calls
    /// that begin afterwards.
    pub fn set_fom_url_reader(&self, reader: FomUrlReader) {
        self.inner.hub.with_rti(|engine| engine.fom_urls = Arc::new(reader));
    }

    /// The reader of the FOM modules and MIMs that federates name by URL.
    pub fn fom_url_reader(&self) -> FomUrlReader {
        self.inner.hub.with_rti(|engine| engine.fom_urls.as_ref().clone())
    }
}

impl LinkFactory for EmbeddedRti {
    /// Opens a link to this RTI whatever the RTI address; the settings of the federate side have no effect
    /// without a network session (see [`LocalRtiHub`]).
    fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
        self.inner.hub.open(configuration)
    }
}

#[cfg(test)]
mod tests {
    use microrti_core::ExceptionKind;

    use super::*;
    use crate::{CallbackModel, Credentials, LinkState, NullFederateAmbassador, ServiceGroup};

    #[test]
    fn ambassadors_connect_to_the_one_rti() {
        let embedded = EmbeddedRti::with_tick_period(RtiConfig::default(), Duration::from_millis(5));
        let first = embedded.ambassador();
        let second = embedded.ambassador();
        // Before Connect the ambassador answers itself; after it, the engine does.
        let unconnected = first.normalize_service_group(ServiceGroup::ObjectManagement).unwrap_err();
        assert_eq!(unconnected.kind, ExceptionKind::NotConnected);
        first.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
        second.connect(NullFederateAmbassador, CallbackModel::Immediate).unwrap();
        for ambassador in [&first, &second] {
            for group in ServiceGroup::ALL {
                let not_joined = ambassador.normalize_service_group(*group).unwrap_err();
                assert_eq!(not_joined.kind, ExceptionKind::FederateNotExecutionMember, "{not_joined}");
            }
        }
        // Each ambassador has its own connection of the engine.
        first.disconnect().unwrap();
        assert!(!first.is_connected());
        assert!(second.is_connected());
        assert_eq!(first.evoke_callback(Duration::ZERO), Ok(false));
        // The same ambassador connects again: the connector opens a new link.
        first.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
        assert!(first.is_connected());
        // The engine answers within the call: a call timeout, even zero, has nothing to give up.
        let answered =
            first.with_call_timeout(Some(Duration::ZERO)).normalize_service_group(ServiceGroup::ALL[0]);
        assert_eq!(answered.unwrap_err().kind, ExceptionKind::FederateNotExecutionMember);
    }

    #[test]
    fn authorization_settings_reach_the_engine() {
        let embedded = EmbeddedRti::new(RtiConfig::with_password("open sesame"));
        let rti = embedded.ambassador();
        let refused = rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap_err();
        assert_eq!(refused.kind, ExceptionKind::Unauthorized);
        assert!(!rti.is_connected());
        let credentials = Credentials::plain_text_password("open sesame");
        rti.connect_with_credentials(NullFederateAmbassador, CallbackModel::Evoked, &credentials).unwrap();
        assert!(rti.is_connected());
    }

    #[test]
    fn the_configuration_result_tells_what_the_embedded_rti_did_with_the_configuration() {
        use crate::{AdditionalSettingsResultCode, ConfigurationResult, RtiAmbassador, RtiConfiguration};

        let embedded = EmbeddedRti::new(RtiConfig::default());
        let configuration = RtiConfiguration::new()
            .with_rti_address("tcp://rti.example")
            .with_additional_settings("FED_INT_HEART=5\ncolor=blue\ntls_server_name=rti\n");
        // No network session: the settings of the federate side have no effect, the RTI address reaches
        // nothing, and the engine ignores the setting meant for it.
        let rti = embedded.ambassador();
        let result =
            rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
        let expected = ConfigurationResult {
            configuration_used: false,
            address_used: false,
            additional_settings_result_code: AdditionalSettingsResultCode::SettingsIgnored,
            message: "without effect on the federate side: FED_INT_HEART, TLS_SERVER_NAME; \
                      additional settings ignored by the RTI: color"
                .to_owned(),
        };
        assert_eq!(result.unwrap(), expected);
        rti.disconnect().unwrap();
        let result = rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
        assert_eq!((result.address_used, result.message.as_str()), (false, ""));
        rti.disconnect().unwrap();

        // Registered for a scheme, the RTI is chosen by the RTI address: the address was used.
        embedded.register("embedded-configuration-test");
        let rti = RtiAmbassador::new();
        let configuration = RtiConfiguration::new().with_rti_address("embedded-configuration-test:");
        let result =
            rti.connect_with_configuration(NullFederateAmbassador, CallbackModel::Evoked, &configuration);
        assert!(result.unwrap().address_used);
        rti.disconnect().unwrap();
    }

    #[test]
    fn a_registration_keeps_the_rti_alive_until_it_is_removed() {
        let embedded = EmbeddedRti::with_tick_period(RtiConfig::default(), Duration::from_millis(1));
        let stop = Arc::clone(&embedded.inner.stop);
        embedded.register("embedded-lifetime-test");
        drop(embedded);
        assert!(!*stop.stopped.lock().unwrap(), "the registration keeps the RTI running");
        assert!(crate::unregister_connector("embedded-lifetime-test"));
        // Another test may hold a snapshot of the process-wide connectors for a moment.
        let deadline = Instant::now() + Duration::from_secs(30);
        while !*stop.stopped.lock().unwrap() {
            assert!(Instant::now() < deadline, "the RTI outlived its registration");
            thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn links_close_their_connection_and_the_tick_thread_ends_with_the_last_handle() {
        let embedded = EmbeddedRti::with_tick_period(RtiConfig::default(), Duration::from_millis(1));
        let link = embedded.link();
        assert_eq!(link.state(), LinkState::Open);
        link.close();
        assert_eq!(link.state(), LinkState::Closed);
        assert_eq!(link.next_callback(Some(Duration::ZERO)), Err(LinkError::Closed));
        let stop = Arc::clone(&embedded.inner.stop);
        let other = embedded.clone();
        drop(embedded);
        assert!(!*stop.stopped.lock().unwrap(), "a clone keeps the RTI running");
        drop(other);
        assert!(*stop.stopped.lock().unwrap());
    }
}
