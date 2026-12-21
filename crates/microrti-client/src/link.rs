//! The seam between the RTI ambassador and whatever carries the service messages to an RTI.
//!
//! An [`RtiLink`] moves `CallRequest` / `CallResponse` and `CallbackRequest` / `CallbackResponse`
//! messages (12.13.3.1) and knows nothing about HLA semantics. Two kinds of links are expected: a Federate
//! Protocol session to any HLA 4 RTI, and an in-process RTI (see [`crate::local`]).
//!
//! A [`LinkFactory`] opens a link for the RTI address of an [`RtiConfiguration`]; [`Connectors`] selects the
//! factory by address scheme.
//!
//! Seen from the federate, a link is part of the RTI: what it does itself with the configuration of
//! Connect (reach the RTI at its address, apply settings of the federate side) is reported by
//! [`RtiLink::configuration_usage`], and the RTI ambassador combines it with the [`ConfigurationResult`]
//! the RTI answers (4.2).

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use microrti_proto::{CallRequest, CallResponse, CallbackRequest, CallbackResponse};

use crate::types::{AdditionalSettingsResultCode, ConfigurationResult, RtiConfiguration};

/// Failure of an [`RtiLink`] or of a [`LinkFactory`].
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum LinkError {
    /// The connection to the RTI broke; the text describes the fault. The RTI ambassador reports it to the
    /// federate with the Connection Lost callback (4.4).
    #[error("connection to the RTI lost: {0}")]
    Lost(String),
    /// The link was closed on purpose by [`RtiLink::close`].
    #[error("the link to the RTI is closed")]
    Closed,
    /// No link could be opened: no connector for the address, or the RTI cannot be reached.
    #[error("cannot reach the RTI: {0}")]
    Unreachable(String),
    /// Any other failure, for example a message that could not be encoded.
    #[error("link failure: {0}")]
    Failed(String),
}

/// Condition of an [`RtiLink`].
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum LinkState {
    /// Messages can be exchanged.
    Open,
    /// [`RtiLink::close`] was called.
    Closed,
    /// The connection broke; the text describes the fault.
    Lost(String),
}

/// A callback request pulled from a link, with the token needed to answer it.
#[derive(Clone, Debug, PartialEq)]
pub struct LinkCallback {
    /// Opaque token chosen by the link (for a Federate Protocol session: the sequence number of the
    /// callback request message). Passed back to [`RtiLink::respond`].
    pub id: u64,
    /// The RTI-initiated service invocation.
    pub request: CallbackRequest,
}

/// Transport of service messages between one federate and its RTI.
///
/// All methods take `&self`: the RTI ambassador calls [`RtiLink::call`] from several threads at once
/// (12.8) while another thread waits in [`RtiLink::next_callback`]. The ambassador itself never calls
/// `next_callback` from two threads at the same time.
pub trait RtiLink: Send + Sync {
    /// Sends one federate-initiated service invocation and blocks until its response arrives.
    ///
    /// An exception raised by the RTI is a successful exchange: it comes back as the `ExceptionData`
    /// alternative of the response.
    fn call(&self, request: CallRequest) -> Result<CallResponse, LinkError>;

    /// [`RtiLink::call`] that waits at most `timeout` for the response: `Ok(None)` when it has not arrived
    /// by then, as [`RtiLink::next_callback`] reports a timeout. A timeout too long to be added to the
    /// current instant waits without end.
    ///
    /// The request may have reached the RTI, which may still carry it out: the link drops its response
    /// when it arrives, and never hands it to another call.
    ///
    /// The default waits as [`RtiLink::call`] does, whatever the timeout: right for a link whose calls do
    /// not wait for a peer, such as an RTI in the same process ([`crate::local`]). A link that waits for a
    /// peer implements it; [`RtiAmbassador::with_call_timeout`](crate::RtiAmbassador::with_call_timeout)
    /// relies on it.
    fn call_timeout(
        &self,
        request: CallRequest,
        timeout: Duration,
    ) -> Result<Option<CallResponse>, LinkError> {
        let _ = timeout;
        self.call(request).map(Some)
    }

    /// Removes the oldest undelivered callback request, waiting for one if necessary.
    ///
    /// `None` waits without limit, as does a timeout too long to be added to the current instant;
    /// `Some(Duration::ZERO)` only polls. Returns `Ok(None)` when the timeout expires. Callbacks that arrived before a fault are still handed out; after that the fault is
    /// reported as [`LinkError::Lost`]. A blocked call must return promptly once [`RtiLink::close`] is
    /// called (with [`LinkError::Closed`]).
    fn next_callback(&self, timeout: Option<Duration>) -> Result<Option<LinkCallback>, LinkError>;

    /// Answers the callback request identified by `id` (the federate ambassador returned or failed).
    fn respond(&self, id: u64, response: CallbackResponse) -> Result<(), LinkError>;

    /// Current condition of the link.
    fn state(&self) -> LinkState;

    /// Releases the link. Idempotent; wakes every blocked [`RtiLink::next_callback`].
    fn close(&self);

    /// What the link did itself with the configuration of the Connect that opened it, before the RTI
    /// received the request. The default: nothing, which leaves the RTI's [`ConfigurationResult`] as it is.
    fn configuration_usage(&self) -> ConfigurationUsage {
        ConfigurationUsage::default()
    }
}

/// What a link did itself with the [`RtiConfiguration`] of Connect (4.2), before the RTI received it.
///
/// The RTI ambassador completes the [`ConfigurationResult`] of the RTI with it:
///
/// * `address_used` is true when the link or the RTI used the RTI address (also when the address chose
///   the connector by its scheme, see [`Connectors`]);
/// * the result code is `SettingsFailedToParse` when the link or the RTI could not parse a setting, else
///   `SettingsApplied` when either applied one, else the code of the RTI;
/// * the message starts with what the link did, followed by the message of the RTI.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConfigurationUsage {
    /// The link reached the RTI at the RTI address of the configuration (not at a default address).
    pub address_used: bool,
    /// Keys of the additional settings the link applied, in the order of the text.
    pub applied_settings: Vec<String>,
    /// Additional settings meant for the link that it could not parse, one description each (line and
    /// reason). The connection is made all the same (4.2).
    pub unparsed_settings: Vec<String>,
    /// Keys of additional settings meant for the federate side that this link has no use for.
    pub ignored_settings: Vec<String>,
}

impl ConfigurationUsage {
    /// Completes the result of the RTI; `address_chose_connector` tells that the scheme of the RTI address
    /// selected the connector of the link.
    pub(crate) fn complete(
        &self,
        rti: ConfigurationResult,
        address_chose_connector: bool,
    ) -> ConfigurationResult {
        use AdditionalSettingsResultCode::{SettingsApplied, SettingsFailedToParse};
        let code = if !self.unparsed_settings.is_empty()
            || rti.additional_settings_result_code == SettingsFailedToParse
        {
            SettingsFailedToParse
        } else if !self.applied_settings.is_empty() || rti.additional_settings_result_code == SettingsApplied
        {
            SettingsApplied
        } else {
            rti.additional_settings_result_code
        };
        let mut notes = Vec::new();
        if !self.applied_settings.is_empty() {
            notes.push(format!("applied on the federate side: {}", self.applied_settings.join(", ")));
        }
        for unparsed in &self.unparsed_settings {
            notes.push(format!("not usable on the federate side: {unparsed}"));
        }
        if !self.ignored_settings.is_empty() {
            notes.push(format!("without effect on the federate side: {}", self.ignored_settings.join(", ")));
        }
        if !rti.message.is_empty() {
            notes.push(rti.message);
        }
        ConfigurationResult {
            configuration_used: rti.configuration_used,
            address_used: rti.address_used || self.address_used || address_chose_connector,
            additional_settings_result_code: code,
            message: notes.join("; "),
        }
    }
}

/// Opens links: the connector abstraction used by the Connect service (4.2).
pub trait LinkFactory: Send + Sync {
    /// Opens a link to the RTI designated by `configuration` (usually by its RTI address).
    fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError>;

    /// [`LinkFactory::open`], and whether the scheme of the RTI address chose the connector that opened
    /// the link. The RTI ambassador calls it at Connect; when the flag is true, the result of Connect
    /// tells that the RTI address was used (4.2, see [`ConfigurationUsage`]).
    ///
    /// The default opens with [`LinkFactory::open`] and answers `false`: right for a connector that
    /// serves every address. A connector that delegates to a set of connectors selected by scheme, such as
    /// the process-wide one, returns the flag of [`Connectors::open_selected`].
    ///
    /// ```
    /// use std::sync::Arc;
    ///
    /// use microrti_client::{LinkError, LinkFactory, RtiConfiguration, RtiLink, global_connectors};
    ///
    /// /// Prepares something of its own, then opens the link the RTI address selects.
    /// struct Delegating;
    ///
    /// impl LinkFactory for Delegating {
    ///     fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
    ///         self.open_selected(configuration).map(|(link, _)| link)
    ///     }
    ///
    ///     fn open_selected(
    ///         &self,
    ///         configuration: &RtiConfiguration,
    ///     ) -> Result<(Arc<dyn RtiLink>, bool), LinkError> {
    ///         global_connectors().open_selected(configuration)
    ///     }
    /// }
    /// ```
    fn open_selected(&self, configuration: &RtiConfiguration) -> Result<(Arc<dyn RtiLink>, bool), LinkError> {
        self.open(configuration).map(|link| (link, false))
    }
}

impl<F> LinkFactory for F
where
    F: Fn(&RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> + Send + Sync,
{
    fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
        self(configuration)
    }
}

/// A set of [`LinkFactory`] connectors selected by the scheme of the RTI address.
///
/// The scheme is the text before the first `:` of the address (`tcp://host:15164` has scheme `tcp`). An
/// address without a registered scheme, such as `host:15164` or the empty address, goes to the default
/// connector. An address of the form `scheme://...` whose scheme is not registered is an error.
#[derive(Clone, Default)]
pub struct Connectors {
    by_scheme: BTreeMap<String, Arc<dyn LinkFactory>>,
    fallback: Option<Arc<dyn LinkFactory>>,
    /// The schemes whose connector an embedded RTI registered, with the number of that RTI (see
    /// [`Connectors::register_owned`]).
    owners: BTreeMap<String, u64>,
}

impl Connectors {
    /// Creates an empty set.
    pub const fn new() -> Self {
        Self { by_scheme: BTreeMap::new(), fallback: None, owners: BTreeMap::new() }
    }

    /// Registers (or replaces) the connector of an address scheme. Schemes are case insensitive.
    pub fn register(&mut self, scheme: &str, factory: impl LinkFactory + 'static) -> &mut Self {
        drop(self.replace(scheme, Arc::new(factory)));
        self
    }

    /// Registers the connector of an address scheme and returns the one it replaces, for the caller to
    /// release where it wants.
    fn replace(&mut self, scheme: &str, factory: Arc<dyn LinkFactory>) -> Option<Arc<dyn LinkFactory>> {
        let scheme = scheme.to_ascii_lowercase();
        self.owners.remove(&scheme);
        self.by_scheme.insert(scheme, factory)
    }

    /// Removes the connector of an address scheme (case insensitive); returns whether one was registered.
    ///
    /// An RTI address of that scheme then goes where an unregistered scheme goes: `scheme://...` has no
    /// connector, any other form goes to the default connector. Links already opened by the connector are
    /// not affected.
    pub fn unregister(&mut self, scheme: &str) -> bool {
        self.take(scheme).is_some()
    }

    /// Removes the connector of an address scheme and returns it.
    fn take(&mut self, scheme: &str) -> Option<Arc<dyn LinkFactory>> {
        let scheme = scheme.to_ascii_lowercase();
        self.owners.remove(&scheme);
        self.by_scheme.remove(&scheme)
    }

    /// [`Connectors::register`] for a connector that belongs to `owner` (the number of an embedded RTI),
    /// which [`Connectors::take_owned`] and [`Connectors::schemes_owned_by`] recognize.
    #[cfg_attr(not(feature = "embedded"), allow(dead_code))]
    pub(crate) fn register_owned(
        &mut self,
        scheme: &str,
        factory: impl LinkFactory + 'static,
        owner: u64,
    ) -> Option<Arc<dyn LinkFactory>> {
        let replaced = self.replace(scheme, Arc::new(factory));
        self.owners.insert(scheme.to_ascii_lowercase(), owner);
        replaced
    }

    /// Removes the connector of an address scheme if `owner` registered it, and returns it.
    #[cfg_attr(not(feature = "embedded"), allow(dead_code))]
    pub(crate) fn take_owned(&mut self, scheme: &str, owner: u64) -> Option<Arc<dyn LinkFactory>> {
        if self.owners.get(&scheme.to_ascii_lowercase()) == Some(&owner) { self.take(scheme) } else { None }
    }

    /// The schemes whose connector `owner` registered, sorted.
    #[cfg_attr(not(feature = "embedded"), allow(dead_code))]
    pub(crate) fn schemes_owned_by(&self, owner: u64) -> Vec<String> {
        self.owners.iter().filter(|(_, by)| **by == owner).map(|(scheme, _)| scheme.clone()).collect()
    }

    /// Registers (or replaces) the connector used for addresses without a registered scheme.
    pub fn register_default(&mut self, factory: impl LinkFactory + 'static) -> &mut Self {
        self.fallback = Some(Arc::new(factory));
        self
    }

    /// Registered schemes, sorted.
    pub fn schemes(&self) -> Vec<String> {
        self.by_scheme.keys().cloned().collect()
    }

    /// Selects the connector for an RTI address.
    pub fn resolve(&self, rti_address: &str) -> Option<Arc<dyn LinkFactory>> {
        self.select(rti_address).map(|(factory, _)| factory)
    }

    /// The connector for an RTI address, and whether its scheme chose it (rather than the default).
    fn select(&self, rti_address: &str) -> Option<(Arc<dyn LinkFactory>, bool)> {
        if let Some((scheme, rest)) = rti_address.split_once(':')
            && is_scheme(scheme)
        {
            if let Some(factory) = self.by_scheme.get(&scheme.to_ascii_lowercase()) {
                return Some((Arc::clone(factory), true));
            }
            if rest.starts_with("//") {
                return None;
            }
        }
        self.fallback.clone().map(|factory| (factory, false))
    }

    /// Opens a link with the connector selected by the RTI address of `configuration`.
    pub fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
        self.open_selected(configuration).map(|(link, _)| link)
    }

    /// [`Connectors::open`], and whether the scheme of the RTI address chose the connector (rather than
    /// the default one). A connector that delegates to a set of connectors returns this from its
    /// [`LinkFactory::open_selected`], so that the result of Connect tells that the RTI address was used
    /// (4.2, see [`ConfigurationUsage`]).
    pub fn open_selected(
        &self,
        configuration: &RtiConfiguration,
    ) -> Result<(Arc<dyn RtiLink>, bool), LinkError> {
        let address = configuration.rti_address();
        match self.select(address) {
            Some((factory, by_scheme)) => factory.open(configuration).map(|link| (link, by_scheme)),
            None => {
                Err(LinkError::Unreachable(format!("no connector registered for RTI address {address:?}")))
            }
        }
    }
}

impl std::fmt::Debug for Connectors {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Connectors")
            .field("schemes", &self.schemes())
            .field("default", &self.fallback.is_some())
            .finish()
    }
}

fn is_scheme(text: &str) -> bool {
    let mut chars = text.chars();
    chars.next().is_some_and(|c| c.is_ascii_alphabetic())
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
}

static GLOBAL: Mutex<Connectors> = Mutex::new(Connectors::new());

/// The process-wide set. With the feature `fedpro` it starts out with the Federate Protocol connectors
/// for `tcp`, `tls`, `ws`, `wss` and for addresses without a scheme (see [`crate::fedpro`]); whatever the
/// application registers afterwards replaces them.
fn global() -> std::sync::MutexGuard<'static, Connectors> {
    #[cfg(feature = "fedpro")]
    {
        static BUILT_IN: std::sync::Once = std::sync::Once::new();
        BUILT_IN.call_once(|| {
            let mut connectors = GLOBAL.lock().unwrap_or_else(PoisonError::into_inner);
            crate::fedpro::FedProConnector::default().register(&mut connectors);
        });
    }
    GLOBAL.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Registers a connector for an address scheme in the process-wide set used by
/// [`RtiAmbassador::new`](crate::RtiAmbassador::new).
pub fn register_connector(scheme: &str, factory: impl LinkFactory + 'static) {
    // The guard goes at the end of the statement: the connector replaced is dropped without the lock.
    let replaced = global().replace(scheme, Arc::new(factory));
    drop(replaced);
}

/// Removes the connector of an address scheme from the process-wide set used by
/// [`RtiAmbassador::new`](crate::RtiAmbassador::new); returns whether one was registered (see
/// [`Connectors::unregister`]). With the feature `fedpro` the built-in schemes can be removed too.
///
/// Links already opened stay. The registration no longer keeps the connector alive: an embedded RTI
/// registered for the scheme ends with its last handle, and the ambassadors still connected to it keep
/// their links but nothing drives its wall-clock work any more. To remove a scheme only while it still
/// leads to a given embedded RTI, see `EmbeddedRti::unregister` (feature `embedded`).
pub fn unregister_connector(scheme: &str) -> bool {
    // The guard goes at the end of the statement: the connector is dropped without the lock.
    let removed = global().take(scheme);
    removed.is_some()
}

/// [`register_connector`] for an embedded RTI: the scheme is recorded as its own.
#[cfg_attr(not(feature = "embedded"), allow(dead_code))]
pub(crate) fn register_owned_connector(scheme: &str, factory: impl LinkFactory + 'static, owner: u64) {
    let replaced = global().register_owned(scheme, factory, owner);
    drop(replaced);
}

/// Removes the process-wide connector of a scheme if `owner` registered it; returns whether it did.
#[cfg_attr(not(feature = "embedded"), allow(dead_code))]
pub(crate) fn unregister_owned_connector(scheme: &str, owner: u64) -> bool {
    let removed = global().take_owned(scheme, owner);
    removed.is_some()
}

/// The process-wide schemes whose connector `owner` registered, sorted.
#[cfg_attr(not(feature = "embedded"), allow(dead_code))]
pub(crate) fn schemes_owned_by(owner: u64) -> Vec<String> {
    global().schemes_owned_by(owner)
}

/// Registers the process-wide connector for addresses without a registered scheme.
pub fn register_default_connector(factory: impl LinkFactory + 'static) {
    let replaced = global().fallback.replace(Arc::new(factory));
    drop(replaced);
}

/// A snapshot of the process-wide connector set.
pub fn global_connectors() -> Connectors {
    global().clone()
}
