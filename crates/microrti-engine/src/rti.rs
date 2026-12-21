//! The RTI: configuration, connection table, federation directory and the public API.

use std::collections::{BTreeMap, BTreeSet};
use std::time::Instant;

use microrti_core::{RtiError, RtiResult};
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::{
    CallRequest, CallResponse, CallbackRequest, CallbackResponse, ConnectionLost, Credentials,
};
use serde::{Deserialize, Serialize};

use crate::auth::{self, Authorizer, UnavailableAuthorizer};
use crate::conn::{ConnId, Connection};
use crate::coordination::{MemorySnapshotStore, SnapshotStore};
use crate::federation::{self, Federation};
use crate::{dispatch, mom, services};
use microrti_fom::FomUrlContents;

/// Settings of an [`Rti`]; the part of the RID that concerns the engine.
///
/// Every field has a default, so a RID file only names what it changes. New settings are added as new
/// fields with defaults.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct RtiConfig {
    /// Authorization of Connect, Create / Destroy and Join Federation Execution (4.1.7).
    pub authorization: AuthorizationConfig,
}

impl RtiConfig {
    /// A configuration that requires the global plain text password of the predefined `HLAauthorizer`.
    pub fn with_password(password: impl Into<String>) -> Self {
        Self {
            authorization: AuthorizationConfig {
                enabled: true,
                password: password.into(),
                ..AuthorizationConfig::default()
            },
        }
    }

    /// Checks the settings an RTI cannot work with. [`Rti::new`] accepts an invalid configuration and
    /// then refuses what it cannot authorize; a server should call this at start-up and stop on an error.
    pub fn validate(&self) -> Result<(), ConfigError> {
        let authorization = &self.authorization;
        if !authorization.enabled {
            return Ok(());
        }
        if auth::authorizer_factory(&authorization.authorizer, &authorization.password).is_none() {
            return Err(ConfigError::UnknownAuthorizer(authorization.authorizer.clone()));
        }
        if authorization.authorizer == auth::HLA_AUTHORIZER_NAME {
            if let Some((federation, _)) =
                authorization.federation_passwords.iter().find(|(_, password)| password.is_empty())
            {
                return Err(ConfigError::EmptyFederationPassword(federation.clone()));
            }
            // Without a global password only the federation executions with a password of their own
            // can be reached; without any password nothing can.
            if authorization.password.is_empty() && authorization.federation_passwords.is_empty() {
                return Err(ConfigError::EmptyPassword);
            }
        }
        Ok(())
    }
}

/// Authorization settings (4.1.7, 12.5): whether the RTI requires authorization and which service it uses.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AuthorizationConfig {
    /// Whether the RTI performs authorization. Default: false.
    pub enabled: bool,
    /// Name of the authorization service. Default and only service: `HLAauthorizer` (12.6).
    pub authorizer: String,
    /// Global plain text password of the `HLAauthorizer`. Default: empty, which authorizes nobody.
    pub password: String,
    /// Passwords of their own for some federation executions, by federation execution name (names are
    /// case sensitive). Default: none.
    ///
    /// An extension of the `HLAauthorizer`, which 12.6 gives one global password: Create, Destroy and
    /// Join Federation Execution (4.5, 4.6, 4.11) for a federation execution named here accept its own
    /// password and no other; for every other federation execution the global password applies.
    /// Connect (4.2) names no federation execution: it accepts the global password and every password
    /// of this table, so that a federate that knows only the password of its federation execution can
    /// connect. Without entries the `HLAauthorizer` is exactly the one of 12.6.
    pub federation_passwords: BTreeMap<String, String>,
}

impl AuthorizationConfig {
    /// The federation executions that have a password of their own, in the order of their names. The
    /// passwords themselves are never shown.
    pub fn federations_with_own_password(&self) -> Vec<&str> {
        self.federation_passwords.keys().map(String::as_str).collect()
    }
}

impl Default for AuthorizationConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            authorizer: auth::HLA_AUTHORIZER_NAME.to_owned(),
            password: String::new(),
            federation_passwords: BTreeMap::new(),
        }
    }
}

impl std::fmt::Debug for AuthorizationConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The passwords stay out of logs; the names of the federation executions do not.
        f.debug_struct("AuthorizationConfig")
            .field("enabled", &self.enabled)
            .field("authorizer", &self.authorizer)
            .field("password", &if self.password.is_empty() { "<empty>" } else { "<redacted>" })
            .field("federation_passwords", &self.federations_with_own_password())
            .finish()
    }
}

/// A configuration the RTI cannot work with.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum ConfigError {
    /// Authorization is enabled with a service this RTI does not have.
    #[error("unknown authorization service '{0}' (available: HLAauthorizer)")]
    UnknownAuthorizer(String),
    /// Authorization is enabled with the predefined service but without any password: neither the
    /// global one nor one of a federation execution.
    #[error("authorization is enabled but the global password of the HLAauthorizer is empty")]
    EmptyPassword,
    /// A federation execution has an empty password of its own.
    #[error("the password of the federation execution '{0}' is empty")]
    EmptyFederationPassword(String),
}

/// The RTI: all federation executions and all connections.
///
/// Single threaded behind `&mut self`, no I/O, no clock except the `now` given to [`Rti::tick`]. Given
/// the same sequence of calls it always produces the same responses and callbacks.
pub struct Rti {
    config: RtiConfig,
    /// The configured authorization service; `None` when the RTI does not perform authorization.
    authorizer: Option<Box<dyn Authorizer>>,
    /// The federation executions the configured `HLAauthorizer` has a password of their own for.
    own_password_federations: Vec<String>,
    connections: BTreeMap<ConnId, Connection>,
    last_conn: ConnId,
    /// Connections with callbacks waiting since the last `take_ready`.
    ready: BTreeSet<ConnId>,
    federations: BTreeMap<String, Federation>,
    now: Option<Instant>,
    /// Where federation saves are kept (4.1.2): in memory unless the host provides a store.
    snapshots: Box<dyn SnapshotStore>,
    /// Where service reports are logged (11.5.2): in memory unless the host provides a log.
    report_log: Box<dyn mom::ServiceReportLog>,
    /// What the host read for the FOM modules and MIMs the service being executed names by URL; empty
    /// between two calls.
    fom_url_contents: FomUrlContents,
    /// The full message of the last exception about a module read by URL, which the federate got without
    /// a quote of the module: for the log of the host.
    fom_url_detail: Option<String>,
}

impl std::fmt::Debug for Rti {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Rti")
            .field("config", &self.config)
            .field("authorizer", &self.authorizer.as_ref().map(|a| a.name().to_owned()))
            .field("connections", &self.connections.len())
            .field("federations", &self.federations.keys().collect::<Vec<_>>())
            .finish_non_exhaustive()
    }
}

impl Rti {
    /// Creates an RTI without federation executions and without connections.
    ///
    /// When authorization is enabled with an unknown authorization service, the RTI refuses every
    /// operation that needs authorization (see [`RtiConfig::validate`]).
    pub fn new(config: RtiConfig) -> Self {
        let authorization = &config.authorization;
        let mut own_password_federations = Vec::new();
        let authorizer: Option<Box<dyn Authorizer>> = if !authorization.enabled {
            None
        } else if authorization.authorizer == auth::HLA_AUTHORIZER_NAME {
            let passwords = authorization.federation_passwords.clone();
            own_password_federations = passwords.keys().cloned().collect();
            Some(Box::new(auth::HlaAuthorizer::with_federation_passwords(&authorization.password, passwords)))
        } else {
            Some(match auth::authorizer_factory(&authorization.authorizer, &authorization.password) {
                Some(factory) => factory.authorizer(),
                None => Box::new(UnavailableAuthorizer::new(authorization.authorizer.clone())),
            })
        };
        let mut rti = Self::build(config, authorizer);
        rti.own_password_federations = own_password_federations;
        rti
    }

    /// Creates an RTI that performs authorization with the given authorization service, whatever the
    /// authorization settings of `config` say (for services that are not built into this crate).
    pub fn with_authorizer(config: RtiConfig, authorizer: Box<dyn Authorizer>) -> Self {
        Self::build(config, Some(authorizer))
    }

    fn build(config: RtiConfig, authorizer: Option<Box<dyn Authorizer>>) -> Self {
        Self {
            config,
            authorizer,
            own_password_federations: Vec::new(),
            connections: BTreeMap::new(),
            last_conn: 0,
            ready: BTreeSet::new(),
            federations: BTreeMap::new(),
            now: None,
            snapshots: Box::new(MemorySnapshotStore::new()),
            report_log: Box::new(mom::MemoryServiceReportLog::new()),
            fom_url_contents: FomUrlContents::new(),
            fom_url_detail: None,
        }
    }

    /// The configuration the RTI was created with.
    pub fn config(&self) -> &RtiConfig {
        &self.config
    }

    /// The authorization settings in effect, without any password: whether the RTI performs
    /// authorization, with which service, and which federation executions have a password of their own
    /// ([`AuthorizationConfig::federation_passwords`]; always none for an RTI created with
    /// [`Rti::with_authorizer`]).
    pub fn inspect_authorization(&self) -> crate::inspect::AuthorizationView {
        let authorizer = match &self.authorizer {
            Some(authorizer) => authorizer.name().to_owned(),
            None => self.config.authorization.authorizer.clone(),
        };
        crate::inspect::AuthorizationView {
            enabled: self.authorizer.is_some(),
            authorizer,
            federations_with_own_password: self.own_password_federations.clone(),
        }
    }

    /// A federate session appeared (before the HLA Connect service is called). Nothing is known about
    /// where the federate executes: the MOM attribute `HLAfederateHost` of a federate that joins on this
    /// connection is empty. A host that knows the computer, even its own, says so with
    /// [`Rti::open_connection_from`].
    pub fn open_connection(&mut self) -> ConnId {
        self.open_connection_from(String::new())
    }

    /// [`Rti::open_connection`] for a session whose peer the host of the engine knows: `host` names the
    /// computer the federate executes on and becomes the MOM attribute `HLAfederateHost` (Table 19) of
    /// a federate that joins on this connection. The engine does not interpret it.
    pub fn open_connection_from(&mut self, host: impl Into<String>) -> ConnId {
        self.last_conn += 1;
        self.connections.insert(self.last_conn, Connection::new(host.into()));
        self.last_conn
    }

    /// Declares that the host will tell the outcome of every callback of this connection with
    /// [`Rti::callback_response`], as a Federate Protocol session does (12.13.4.6 b) 5).
    ///
    /// It changes when the MOM service report about a callback is made (11.5, Table 18): once its
    /// outcome is known, with that outcome, instead of when the callback is queued, as a success.
    /// Call it before the federate joins.
    pub fn expect_callback_responses(&mut self, conn: ConnId) {
        if let Some(connection) = self.connections.get_mut(&conn) {
            connection.expect_answers();
        }
    }

    /// The federate answered a callback: `callback` is the position of the callback among all those
    /// [`Rti::take_callbacks`] has returned for this connection, from zero, and `response` its outcome.
    ///
    /// Only MOM service reporting is concerned (11.5): when the Service Reporting Switch of the federate
    /// was enabled as the callback was queued, the invocation is reported now, as failed when the
    /// federate answered with an exception. An older callback that was never answered is reported as a
    /// success first. Has no effect for a connection without [`Rti::expect_callback_responses`], for a
    /// callback that awaits no report, and for a federate that is not joined any more.
    pub fn callback_response(&mut self, conn: ConnId, callback: u64, response: CallbackResponse) {
        let Some(connection) = self.connections.get_mut(&conn) else { return };
        let settled = connection.settle_callback(callback);
        if settled.is_empty() {
            return;
        }
        let Some(membership) = connection.membership().cloned() else { return };
        let Some(federation) = self.federations.get_mut(&membership.federation) else { return };
        mom::callbacks_answered(federation, membership.federate, settled, response);
        self.commit_deliveries(&membership.federation);
    }

    /// Is there a callback, among those [`Rti::take_callbacks`] has returned for this connection, whose
    /// outcome [`Rti::callback_response`] would use? While there is none a host may keep the answers of
    /// the federate to itself.
    pub fn awaits_callback_response(&self, conn: ConnId) -> bool {
        self.connections.get(&conn).is_some_and(Connection::awaits_answer)
    }

    /// The federate name of the federate joined on this connection: the one it gave, or the one the RTI
    /// chose when it gave none (4.11). `None` for a connection that is unknown or not joined. For hosts
    /// that report on their federates; the engine itself does not need it.
    pub fn federate_name(&self, conn: ConnId) -> Option<&str> {
        let membership = self.connections.get(&conn)?.membership()?;
        let federation = self.federations.get(&membership.federation)?;
        federation.federate(membership.federate).map(|federate| federate.name())
    }

    /// Executes one federate-initiated service. Never panics on bad input: errors become `ExceptionData`
    /// (`RTIinternalError` for a request without service alternative or an unknown connection).
    ///
    /// The engine reads no FOM module or MIM named by URL: such a module is answered as one that cannot
    /// be opened, unless the host reads it and calls [`Rti::call_with_fom_urls`] instead.
    pub fn call(&mut self, conn: ConnId, request: CallRequest) -> CallResponse {
        self.call_with_fom_urls(conn, request, FomUrlContents::new())
    }

    /// Callbacks queued for this connection, in delivery order. Draining is the only way they leave.
    pub fn take_callbacks(&mut self, conn: ConnId) -> Vec<CallbackRequest> {
        self.ready.remove(&conn);
        self.connections.get_mut(&conn).map(Connection::take_outbox).unwrap_or_default()
    }

    /// Connections that have callbacks waiting (and clears that set), in ascending order.
    pub fn take_ready(&mut self) -> Vec<ConnId> {
        std::mem::take(&mut self.ready).into_iter().collect()
    }

    /// The session is gone without Disconnect: the federate is lost (4.1.6), resign it automatically.
    ///
    /// A connection in the Connected state, joined or not, enters the Not Connected state (4.1.1): its
    /// pending callbacks are dropped and a Connection Lost callback (4.4) with `reason` as fault
    /// description is queued, to be delivered on a best-effort basis. The connection stays in the table
    /// until [`Rti::close_connection`]; the federate may connect again. Nothing happens for a connection
    /// that is unknown or not connected.
    pub fn connection_lost(&mut self, conn: ConnId, reason: &str) {
        let Some(connection) = self.connections.get_mut(&conn) else { return };
        if !connection.is_connected() {
            return;
        }
        let membership = connection.leave();
        connection.disconnect();
        connection.push(Callback::ConnectionLost(ConnectionLost { fault_description: reason.to_owned() }));
        self.ready.insert(conn);
        if let Some(membership) = membership {
            federation::federate_lost(self, &membership.federation, membership.federate, reason);
        }
    }

    /// Releases the connection after Disconnect / session termination. A federate that is still joined
    /// is lost (4.1.6) and resigned automatically. Callbacks not yet taken are dropped.
    pub fn close_connection(&mut self, conn: ConnId) {
        let Some(mut connection) = self.connections.remove(&conn) else { return };
        self.ready.remove(&conn);
        if let Some(membership) = connection.leave() {
            federation::federate_lost(self, &membership.federation, membership.federate, "connection closed");
        }
    }

    /// Wall-clock driven work (MOM periodic reports, update-rate throttling). Call a few times per second.
    pub fn tick(&mut self, now: Instant) {
        // Update rate reduction (6.1.13) measures wall-clock time as the sum of the tick intervals.
        let elapsed = self.now.map_or(std::time::Duration::ZERO, |last| now.saturating_duration_since(last));
        for federation in self.federations.values_mut() {
            federation.advance_wall_clock(elapsed);
        }
        self.now = Some(now);
        mom::tick(self);
    }
}

// Engine-internal API for `dispatch` and the handlers. The federation directory is the frame for the
// federation management services, which are not implemented yet.
#[allow(dead_code)]
impl Rti {
    pub(crate) fn connection(&self, conn: ConnId) -> Option<&Connection> {
        self.connections.get(&conn)
    }

    pub(crate) fn connection_mut(&mut self, conn: ConnId) -> Option<&mut Connection> {
        self.connections.get_mut(&conn)
    }

    /// Identifiers of all connections, ascending.
    pub(crate) fn connection_ids(&self) -> Vec<ConnId> {
        self.connections.keys().copied().collect()
    }

    /// Enters the Connected state after the Connect service. Returns false for an unknown connection.
    pub(crate) fn connect(&mut self, conn: ConnId, credentials: Credentials) -> bool {
        self.ready.remove(&conn);
        match self.connections.get_mut(&conn) {
            Some(connection) => {
                connection.connect(credentials);
                true
            }
            None => false,
        }
    }

    /// Leaves the Connected state after the Disconnect service: callbacks not yet taken are dropped.
    pub(crate) fn disconnect(&mut self, conn: ConnId) {
        if let Some(connection) = self.connections.get_mut(&conn) {
            connection.disconnect();
        }
        self.ready.remove(&conn);
    }

    /// Queues a callback and marks the connection ready. Returns false, and drops the callback, when the
    /// connection is unknown or not connected.
    pub(crate) fn push_callback(&mut self, conn: ConnId, callback: Callback) -> bool {
        match self.connections.get_mut(&conn) {
            Some(connection) if connection.is_connected() => {
                connection.push(callback);
                self.ready.insert(conn);
                true
            }
            _ => false,
        }
    }

    /// [`Rti::push_callback`] for a callback whose MOM service report waits for its outcome.
    fn push_reported_callback(&mut self, conn: ConnId, callback: Callback, report: mom::CallbackReport) {
        if let Some(connection) = self.connections.get_mut(&conn)
            && connection.is_connected()
        {
            connection.push_reported(callback, report);
            self.ready.insert(conn);
        }
    }

    /// The time given to the last `tick`.
    pub(crate) fn now(&self) -> Option<Instant> {
        self.now
    }

    pub(crate) fn federation(&self, name: &str) -> Option<&Federation> {
        self.federations.get(name)
    }

    pub(crate) fn federation_mut(&mut self, name: &str) -> Option<&mut Federation> {
        self.federations.get_mut(name)
    }

    /// All federation executions in the order of their names.
    pub(crate) fn federations(&self) -> impl Iterator<Item = &Federation> {
        self.federations.values()
    }

    /// Adds a federation execution; gives it back when the name is already in use.
    pub(crate) fn insert_federation(&mut self, federation: Federation) -> Result<(), Box<Federation>> {
        if self.federations.contains_key(federation.name()) {
            return Err(Box::new(federation));
        }
        self.federations.insert(federation.name().to_owned(), federation);
        Ok(())
    }

    pub(crate) fn remove_federation(&mut self, name: &str) -> Option<Federation> {
        self.federations.remove(name)
    }

    /// Moves the callbacks a federation execution has staged in its delivery seam to the outboxes of
    /// the connections of its federates, in the order they were delivered. `dispatch` calls this when a
    /// service has succeeded; code that runs outside a service invocation calls it itself.
    pub(crate) fn commit_deliveries(&mut self, federation: &str) {
        // Coordination: a federation save that can end does so before its callbacks leave (4.23).
        federation::coordination::settle(self, federation);
        let Some(state) = self.federations.get_mut(federation) else { return };
        mom::open_logs(state, self.report_log.as_mut()); // MOM (11.5.2): a first report to a log
        let mut callbacks = state.take_staged_deliveries();
        // MOM (11.5): the service reports about the callbacks that leave now; those of a connection
        // whose host tells the outcome of its callbacks wait for it with the callback.
        let connections = &self.connections;
        let awaited = |conn: ConnId| connections.get(&conn).is_some_and(Connection::expects_answers);
        let waiting = mom::callbacks_delivered(state, &mut callbacks, self.report_log.as_mut(), &awaited);
        let mut waiting = waiting.into_iter().peekable();
        for (index, (conn, callback)) in callbacks.into_iter().enumerate() {
            match waiting.next_if(|(reported, _)| *reported == index) {
                Some((_, report)) => self.push_reported_callback(conn, callback, report),
                None => {
                    self.push_callback(conn, callback);
                }
            }
        }
    }

    /// Drops the callbacks a federation execution has staged: the service that produced them answered
    /// with an exception and must not have an effect.
    pub(crate) fn discard_deliveries(&mut self, federation: &str) {
        if let Some(state) = self.federations.get_mut(federation) {
            state.discard_staged_deliveries();
        }
    }

    /// Authorization of the Connect service (4.2): `Unauthorized` or `InvalidCredentials`.
    pub(crate) fn authorize_rti_operation(&self, credentials: &Credentials) -> RtiResult<()> {
        match &self.authorizer {
            Some(authorizer) => authorizer.authorize_rti_operation(credentials),
            None => auth::without_authorization(credentials),
        }
        .into_result()
    }

    /// Authorization of Create / Destroy Federation Execution (4.5, 4.6): `Unauthorized`.
    pub(crate) fn authorize_federation_operation(
        &self,
        credentials: &Credentials,
        federation_name: &str,
    ) -> RtiResult<()> {
        match &self.authorizer {
            Some(authorizer) => authorizer.authorize_federation_operation(credentials, federation_name),
            None => auth::without_authorization(credentials),
        }
        .into_unauthorized()
    }

    /// Authorization of Join Federation Execution (4.11): `Unauthorized`.
    pub(crate) fn authorize_federate_operation(
        &self,
        credentials: &Credentials,
        federation_name: &str,
        federate_name: Option<&str>,
        federate_type: &str,
    ) -> RtiResult<()> {
        match &self.authorizer {
            Some(authorizer) => authorizer.authorize_federate_operation(
                credentials,
                federation_name,
                federate_name,
                federate_type,
            ),
            None => auth::without_authorization(credentials),
        }
        .into_unauthorized()
    }
}

// MOM service reporting (11.5.2): the service report log.
impl Rti {
    /// Replaces the log in which the service reports of the federates with the Send Service Reports
    /// To File Switch enabled are recorded. A new RTI keeps them in memory
    /// ([`MemoryServiceReportLog`](crate::MemoryServiceReportLog)); a host that wants files provides a
    /// log that writes them, before federates connect.
    pub fn set_service_report_log(&mut self, log: Box<dyn mom::ServiceReportLog>) {
        self.report_log = log;
    }
}

// FOM modules and MIMs named by URL (12.13.3.3 a) 1)): the engine reads none, its host does.
impl Rti {
    /// The URLs of the MIM and the FOM modules that `request`, a Create or Join Federation Execution
    /// request, names and that its host is to read before it calls [`Rti::call_with_fom_urls`]: the MIM
    /// first, then the modules in their order, each URL once. Reading may take long (a download): the host
    /// does it without holding the engine, so that the other federates are served meanwhile.
    ///
    /// Empty for every other request, for a request that names no module by URL, and when the service
    /// would raise an exception before it uses its modules: not connected, unauthorized, the federation
    /// execution exists already (Create), the federate is joined already or a save or a restore is in
    /// progress in the federation execution to join (Join), in the precedence of 4.5.5 and 4.11.5. Nothing
    /// is then read, and the host calls [`Rti::call`] at once, without letting the engine go in between.
    /// Join reads its modules also when the federation execution does not exist: that exception ranks
    /// below those of the modules (4.11.5). An authorization service is asked here and again when the
    /// service executes; it decides without side effects.
    pub fn fom_urls_to_read(&self, conn: ConnId, request: &CallRequest) -> Vec<String> {
        match &request.call_request {
            Some(request) => services::federation::fom_urls_to_read(self, conn, request),
            None => Vec::new(),
        }
    }

    /// [`Rti::call`] with what the host read for the FOM modules and MIMs the request names by URL
    /// (keyed by the URL as supplied): a URL with content is the module of that designator (4.1.4.2), a
    /// [`FomUrlError`](microrti_fom::FomUrlError) is raised as `CouldNotOpenFOM` / `ErrorReadingFOM` (or
    /// the MIM exceptions) where the module ranks among the exceptions of the service, and a URL that is
    /// not in `contents` cannot be opened. The service is judged on the state of the RTI now, which may
    /// differ from the one [`Rti::fom_urls_to_read`] saw.
    pub fn call_with_fom_urls(
        &mut self,
        conn: ConnId,
        request: CallRequest,
        contents: FomUrlContents,
    ) -> CallResponse {
        self.fom_url_contents = contents;
        self.fom_url_detail = None;
        let response = dispatch::dispatch(self, conn, request);
        self.fom_url_contents = FomUrlContents::new();
        response
    }

    /// What the host read for the URLs of the service being executed.
    pub(crate) fn fom_url_contents(&self) -> &FomUrlContents {
        &self.fom_url_contents
    }

    /// After a call: the full message of the exception about a FOM module or MIM read by URL that the
    /// federate got without a quote of the module (the error said what is wrong and where, not with which
    /// names or values: the module may be a file or an answer the federate cannot read itself). `None`
    /// when the last call raised no such exception. For the log of the host, never for a federate.
    pub fn fom_url_detail(&self) -> Option<&str> {
        self.fom_url_detail.as_deref()
    }

    /// The exception of a module failure; keeps its full message when it was concealed.
    pub(crate) fn module_failure(&mut self, failure: crate::federation::fom::ModuleFailure) -> RtiError {
        if failure.detail.is_some() {
            self.fom_url_detail = failure.detail;
        }
        failure.error.into()
    }
}

// Federation save and restore (4.19 to 4.35): the snapshot store.
impl Rti {
    /// Replaces the store in which federation saves are kept (4.1.2). A new RTI keeps them in memory
    /// ([`MemorySnapshotStore`]); a host that wants saves to outlive the process provides a persistent
    /// store before federates connect. The saves of the previous store are not copied.
    pub fn set_snapshot_store(&mut self, store: Box<dyn SnapshotStore>) {
        self.snapshots = store;
    }

    /// The store in which federation saves are kept.
    pub fn snapshot_store(&self) -> &dyn SnapshotStore {
        self.snapshots.as_ref()
    }

    /// The store in which federation saves are kept, for example to delete the saves nobody needs.
    pub fn snapshot_store_mut(&mut self) -> &mut dyn SnapshotStore {
        self.snapshots.as_mut()
    }

    /// Why the last Request Federation Restore (4.27) in the federation execution this connection is
    /// joined to did not restore it: the request was refused (Confirm Federation Restoration Request with
    /// a failure, 4.28), for instance because the save cannot be read or decoded, or the RTI could not
    /// carry it out (Federation Not Restored with `RTI_UNABLE_TO_RESTORE`, 4.32). `None` after a request
    /// that was carried out, before any request, and for a connection that is unknown or not joined.
    ///
    /// No callback carries this reason; it is for the log of the host.
    pub fn restore_error(&self, conn: ConnId) -> Option<&str> {
        let membership = self.connections.get(&conn)?.membership()?;
        self.federations.get(&membership.federation)?.coordination.restore_error()
    }

    /// Why the RTI could not write the last federation save of the federation execution this connection is
    /// joined to (Federation Not Saved with `RTI_UNABLE_TO_SAVE`, 4.23); `None` when the last save it
    /// wrote was written, before any, and for a connection that is unknown or not joined.
    ///
    /// No callback carries this reason; it is for the log of the host.
    pub fn save_error(&self, conn: ConnId) -> Option<&str> {
        let membership = self.connections.get(&conn)?.membership()?;
        self.federations.get(&membership.federation)?.coordination.save_error()
    }

    /// A federation execution together with the connection table and the snapshot store: what a
    /// federation save captures and what a federation restore replaces and binds anew.
    pub(crate) fn coordination_parts(
        &mut self,
        federation: &str,
    ) -> Option<(&mut Federation, &mut BTreeMap<ConnId, Connection>, &mut dyn SnapshotStore)> {
        let state = self.federations.get_mut(federation)?;
        Some((state, &mut self.connections, self.snapshots.as_mut()))
    }
}

#[cfg(test)]
mod tests {
    use microrti_core::{ExceptionKind, RtiError, TimeKind};
    use microrti_proto::call_response::CallResponse as Resp;
    use microrti_proto::{
        ConnectRequest, DisconnectRequest, NormalizeServiceGroupRequest, ReportFederationExecutions,
    };
    use serde::de::value::{Error as ValueError, MapDeserializer};

    use super::*;
    use crate::auth::{AuthorizationResult, plain_text_password};
    use crate::conn::Membership;
    use crate::dispatch::Ctx;
    use crate::handles::FederateHandle;
    use crate::meta::{self, ServiceGroup, ServiceRequest};

    fn call<R: ServiceRequest>(rti: &mut Rti, conn: ConnId, request: R) -> Result<R::Response, RtiError> {
        let response = rti.call(conn, CallRequest { call_request: Some(request.into_call_request()) });
        match response.call_response.expect("a response alternative") {
            Resp::ExceptionData(e) => Err(e.into()),
            other => Ok(R::response_from(other).unwrap_or_else(|o| panic!("unexpected alternative {o:?}"))),
        }
    }

    fn connected() -> (Rti, ConnId) {
        let mut rti = Rti::new(RtiConfig::default());
        let conn = rti.open_connection();
        call(&mut rti, conn, ConnectRequest {}).expect("connect");
        (rti, conn)
    }

    fn federation(name: &str, time_kind: TimeKind) -> Federation {
        Federation::new(name, time_kind, microrti_fom::Fdd::with_standard_mim())
    }

    /// A connection joined to the federation execution "F" (standard MIM only) as its first federate.
    fn joined() -> (Rti, ConnId) {
        let (mut rti, conn) = connected();
        let mut state = federation("F", TimeKind::Integer64);
        let federate =
            state.add_federate(Some("first".into()), "test".into(), conn, Vec::new()).expect("join");
        assert_eq!(federate, FederateHandle(1));
        rti.insert_federation(state).expect("new name");
        let membership = Membership { federation: "F".into(), federate };
        rti.connection_mut(conn).expect("connection").join(membership);
        (rti, conn)
    }

    fn report() -> Callback {
        Callback::ReportFederationExecutions(ReportFederationExecutions { report: None })
    }

    #[test]
    fn config_defaults_and_serde() {
        let config = RtiConfig::default();
        assert!(!config.authorization.enabled);
        assert_eq!(config.authorization.authorizer, "HLAauthorizer");
        assert_eq!(config.authorization.password, "");
        assert_eq!(config.validate(), Ok(()));

        // A RID that says nothing gives the defaults; one that names a field changes only that field.
        let empty = MapDeserializer::<_, ValueError>::new(std::iter::empty::<(&str, &str)>());
        assert_eq!(RtiConfig::deserialize(empty).unwrap(), config);
        let partial = MapDeserializer::<_, ValueError>::new([("password", "pw")].into_iter());
        let authorization = AuthorizationConfig::deserialize(partial).unwrap();
        assert_eq!(
            authorization,
            AuthorizationConfig { password: "pw".into(), ..AuthorizationConfig::default() }
        );

        let secured = RtiConfig::with_password("pw");
        let bytes = postcard::to_stdvec(&secured).unwrap();
        assert_eq!(postcard::from_bytes::<RtiConfig>(&bytes).unwrap(), secured);
    }

    #[test]
    fn config_validation() {
        assert_eq!(RtiConfig::with_password("pw").validate(), Ok(()));
        assert_eq!(RtiConfig::with_password("").validate(), Err(ConfigError::EmptyPassword));
        let mut config = RtiConfig::with_password("pw");
        config.authorization.authorizer = "Kerberos".into();
        assert_eq!(config.validate(), Err(ConfigError::UnknownAuthorizer("Kerberos".into())));
        assert!(config.validate().unwrap_err().to_string().contains("Kerberos"));
        // Not enabled: the other fields do not matter.
        config.authorization.enabled = false;
        assert_eq!(config.validate(), Ok(()));
    }

    #[test]
    fn debug_output_hides_the_password() {
        let rti = Rti::new(RtiConfig::with_password("hunter2"));
        let text = format!("{rti:?} {:?}", rti.config());
        assert!(!text.contains("hunter2"), "{text}");
        assert!(text.contains("HLAauthorizer"));
    }

    #[test]
    fn ctx_accessors_follow_the_membership() {
        let (mut rti, conn) = connected();
        let mut ctx = Ctx::new(&mut rti, conn);
        assert_eq!(ctx.conn_id(), conn);
        assert!(ctx.connection().unwrap().is_connected());
        for kind in [
            ctx.membership().unwrap_err().kind,
            ctx.federate_handle().unwrap_err().kind,
            ctx.federation().unwrap_err().kind,
            ctx.federation_mut().unwrap_err().kind,
        ] {
            assert_eq!(kind, ExceptionKind::FederateNotExecutionMember);
        }

        let (mut rti, conn) = joined();
        let mut ctx = Ctx::new(&mut rti, conn);
        assert_eq!(ctx.federate_handle(), Ok(FederateHandle(1)));
        assert_eq!(ctx.membership().unwrap().federation, "F");
        assert_eq!(ctx.federation().unwrap().name(), "F");
        assert_eq!(ctx.federation_mut().unwrap().time_kind(), TimeKind::Integer64);

        // A membership that points to no federation execution is an internal error, not a panic.
        ctx.rti.remove_federation("F").expect("was there");
        assert_eq!(ctx.federation().unwrap_err().kind, ExceptionKind::RTIinternalError);
        assert_eq!(ctx.federation_mut().unwrap_err().kind, ExceptionKind::RTIinternalError);

        let mut ctx = Ctx::new(&mut rti, 999);
        assert_eq!(ctx.connection().unwrap_err().kind, ExceptionKind::RTIinternalError);
        assert_eq!(ctx.connection_mut().unwrap_err().kind, ExceptionKind::RTIinternalError);
        assert_eq!(ctx.membership().unwrap_err().kind, ExceptionKind::RTIinternalError);
    }

    #[test]
    fn federation_directory() {
        let mut rti = Rti::new(RtiConfig::default());
        assert!(rti.insert_federation(federation("B", TimeKind::Float64)).is_ok());
        assert!(rti.insert_federation(federation("A", TimeKind::Integer64)).is_ok());
        let duplicate = rti.insert_federation(federation("A", TimeKind::Float64)).unwrap_err();
        assert_eq!(duplicate.time_kind(), TimeKind::Float64);
        assert_eq!(rti.federations().map(Federation::name).collect::<Vec<_>>(), ["A", "B"]);
        assert_eq!(rti.federation("A").unwrap().time_kind(), TimeKind::Integer64);
        assert!(rti.federation("a").is_none(), "names are case-sensitive");
        assert!(rti.federation_mut("B").is_some());
        assert_eq!(rti.remove_federation("B").unwrap().name(), "B");
        assert!(rti.remove_federation("B").is_none());

        // The hooks of the common pre-checks answer "no" until save and restore exist.
        let state = federation("F", TimeKind::Float64);
        assert!(!state.save_in_progress(FederateHandle(1)));
        assert!(!state.restore_in_progress(FederateHandle(1)));
        assert!(!state.save_in_progress_for_join() && !state.restore_in_progress_for_join());
    }

    #[test]
    fn deliveries_reach_the_outbox_only_when_committed() {
        let (mut rti, conn) = joined();
        let discovery = Callback::DiscoverObjectInstance(Default::default());
        let class = crate::federation::delivery::DeliveryClass::Callback;
        let state = rti.federation_mut("F").unwrap();
        state.deliver(FederateHandle(1), discovery.clone(), class);
        assert!(rti.take_callbacks(conn).is_empty(), "staged, not delivered");
        rti.discard_deliveries("F");
        rti.commit_deliveries("F");
        assert!(rti.take_callbacks(conn).is_empty(), "discarded");

        rti.federation_mut("F").unwrap().deliver(FederateHandle(1), discovery.clone(), class);
        rti.commit_deliveries("F");
        assert_eq!(rti.take_ready(), [conn]);
        assert_eq!(rti.take_callbacks(conn), [CallbackRequest { callback_request: Some(discovery) }]);
        rti.commit_deliveries("no such federation");
        rti.discard_deliveries("no such federation");
    }

    #[test]
    fn emit_queues_in_order_and_marks_ready() {
        let (mut rti, a) = connected();
        let b = rti.open_connection(); // never connects
        let c = rti.open_connection();
        call(&mut rti, c, ConnectRequest {}).expect("connect");
        assert_eq!(rti.connection_ids(), [a, b, c]);

        let mut ctx = Ctx::new(&mut rti, a);
        ctx.emit(c, report());
        ctx.emit_to_caller(report());
        ctx.emit(c, Callback::ConnectionLost(ConnectionLost { fault_description: "second".into() }));
        ctx.emit(b, report()); // not connected: dropped
        ctx.emit(12345, report()); // unknown: dropped

        assert_eq!(rti.take_ready(), [a, c]);
        assert_eq!(rti.take_ready(), [] as [ConnId; 0], "the ready set was cleared");
        let for_c = rti.take_callbacks(c);
        assert_eq!(for_c.len(), 2);
        assert_eq!(for_c[0].callback_request, Some(report()));
        assert!(matches!(for_c[1].callback_request, Some(Callback::ConnectionLost(_))));
        assert_eq!(rti.take_callbacks(a).len(), 1);
        assert!(rti.take_callbacks(a).is_empty());
        assert!(rti.take_callbacks(b).is_empty());

        // Taking the callbacks without asking for the ready set also clears the mark.
        assert!(rti.push_callback(a, report()));
        assert_eq!(rti.take_callbacks(a).len(), 1);
        assert!(rti.take_ready().is_empty());
        assert!(!rti.push_callback(b, report()));
    }

    #[test]
    fn disconnect_drops_pending_callbacks() {
        let (mut rti, conn) = connected();
        assert!(rti.push_callback(conn, report()));
        call(&mut rti, conn, DisconnectRequest {}).expect("disconnect");
        assert!(rti.take_ready().is_empty());
        assert!(rti.take_callbacks(conn).is_empty());
    }

    #[test]
    fn joined_federate_cannot_disconnect_or_connect() {
        let (mut rti, conn) = joined();
        let error = call(&mut rti, conn, DisconnectRequest {}).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::FederateIsExecutionMember);
        // No partial effect: still connected and joined.
        let connection = rti.connection(conn).unwrap();
        assert!(connection.is_connected() && connection.membership().is_some());
        assert_eq!(
            call(&mut rti, conn, ConnectRequest {}).unwrap_err().kind,
            ExceptionKind::AlreadyConnected
        );
    }

    /// The clauses of the services that are implemented: 4.2 to 4.35, all of declaration management
    /// (5.2 to 5.13), object management (6.2 to 6.33), data distribution management (9.2 to 9.13) and
    /// the support services (10.2 to 10.56). Everything else is a stub until its service group is done.
    fn is_kernel_clause(clause: &str) -> bool {
        let Some((chapter, section)) = clause.split_once('.') else { return false };
        let section: u32 = section.parse().unwrap_or(0);
        match chapter {
            "4" => (2..=35).contains(&section),
            "5" => (2..=13).contains(&section),
            "6" => (2..=33).contains(&section),
            "7" => (2..=19).contains(&section),
            "8" => (2..=26).contains(&section),
            "9" => (2..=13).contains(&section),
            "10" => (2..=56).contains(&section),
            _ => false,
        }
    }

    #[test]
    fn every_service_is_routed_for_a_joined_federate() {
        let (mut rti, conn) = joined();
        let (mut stubs, mut kernel) = (0, 0);
        for request in meta::default_requests() {
            let m = meta::meta_of(&request);
            if m.name == "Resign Federation Execution" {
                continue; // it would succeed and end the membership the other services need
            }
            let response = rti.call(conn, CallRequest { call_request: Some(request) }).call_response;
            let exception = match response.expect("a response alternative") {
                Resp::ExceptionData(e) => Some(RtiError::from(e)),
                _ => None,
            };
            if is_kernel_clause(m.clause) {
                kernel += 1;
                // With default arguments a kernel service succeeds or raises one of its own exceptions.
                if let Some(e) = exception {
                    // Get and Set Range Bounds answer the exception their clauses list and their API
                    // lacks (10.27.5 d, 10.28.5 f).
                    let clause_only = matches!(m.clause, "10.27" | "10.28")
                        && e.kind == ExceptionKind::InvalidDimensionHandle;
                    assert!(
                        m.raises(e.kind) || clause_only,
                        "{}: {e} is not an exception of the service",
                        m.request
                    );
                    assert!(!e.message.starts_with("not implemented"), "{}: {e}", m.request);
                }
            } else if let Some(e) = exception {
                stubs += 1;
                if e.message.starts_with("not implemented") {
                    assert_eq!(e.kind, ExceptionKind::RTIinternalError, "{}: {e}", m.request);
                    assert_eq!(e.message, format!("not implemented: {} ({})", m.name, m.clause));
                } else {
                    // Another service group has been implemented in the meantime.
                    assert!(m.raises(e.kind), "{}: {e} is not an exception of the service", m.request);
                }
            }
        }
        assert!(kernel >= 146 && kernel + stubs < meta::ALL.len(), "{kernel} kernel alternatives");
        // The connection is still joined, and resigning works.
        let resign = microrti_proto::ResignFederationExecutionRequest {
            resign_action: microrti_proto::ResignAction::NoAction as i32,
        };
        call(&mut rti, conn, resign).expect("resign");
        assert!(rti.connection(conn).unwrap().membership().is_none());
        assert_eq!(rti.federation("F").unwrap().federate_count(), 0);
    }

    #[test]
    fn normalize_service_group() {
        let (mut rti, conn) = joined();
        for group in ServiceGroup::ALL {
            let request = NormalizeServiceGroupRequest { service_group: group.to_proto() as i32 };
            assert_eq!(call(&mut rti, conn, request).unwrap().result, group.index());
        }
        for bad in [7, -1, i32::MAX] {
            let error =
                call(&mut rti, conn, NormalizeServiceGroupRequest { service_group: bad }).unwrap_err();
            assert_eq!(error.kind, ExceptionKind::InvalidServiceGroup, "{bad}");
        }
        // Membership is required (10.29) and checked before the argument.
        let (mut rti, conn) = connected();
        let error = call(&mut rti, conn, NormalizeServiceGroupRequest { service_group: 99 }).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::FederateNotExecutionMember);
    }

    #[test]
    fn lost_connection_of_a_joined_federate() {
        let (mut rti, conn) = joined();
        assert!(rti.push_callback(conn, report()));
        rti.connection_lost(conn, "heartbeat timeout");

        let connection = rti.connection(conn).expect("stays until close_connection");
        assert!(!connection.is_connected());
        assert!(connection.membership().is_none());
        assert!(rti.federation("F").is_some(), "the federation execution survives its federates");
        assert_eq!(rti.take_ready(), [conn]);
        let callbacks = rti.take_callbacks(conn);
        let lost = ConnectionLost { fault_description: "heartbeat timeout".into() };
        assert_eq!(callbacks, [CallbackRequest { callback_request: Some(Callback::ConnectionLost(lost)) }]);

        // Not Connected now: services answer NotConnected, a new Connect is possible.
        let error = call(&mut rti, conn, NormalizeServiceGroupRequest { service_group: 0 }).unwrap_err();
        assert_eq!(error.kind, ExceptionKind::NotConnected);
        call(&mut rti, conn, ConnectRequest {}).expect("connect again");
        assert!(rti.connection(conn).unwrap().membership().is_none());
    }

    #[test]
    fn closing_a_joined_connection_releases_it() {
        let (mut rti, conn) = joined();
        assert!(rti.push_callback(conn, report()));
        rti.close_connection(conn);
        assert!(rti.connection(conn).is_none());
        assert!(rti.take_ready().is_empty());
        assert!(rti.take_callbacks(conn).is_empty());
        assert!(rti.federation("F").is_some());
        rti.close_connection(conn); // closing twice is harmless
    }

    /// Authorizes by federation name and federate type, to observe what the RTI passes on.
    struct ByName;

    impl Authorizer for ByName {
        fn name(&self) -> &str {
            "ByName"
        }

        fn authorize_rti_operation(&self, _credentials: &Credentials) -> AuthorizationResult {
            AuthorizationResult::authorized()
        }

        fn authorize_federation_operation(
            &self,
            credentials: &Credentials,
            federation_name: &str,
        ) -> AuthorizationResult {
            match (credentials.r#type.as_str(), federation_name) {
                ("HLAplainTextPassword", "open") => AuthorizationResult::authorized(),
                (_, "broken") => AuthorizationResult::error("backend down"),
                (_, "odd") => AuthorizationResult::invalid_credentials("odd"),
                _ => AuthorizationResult::unauthorized("not for you"),
            }
        }

        fn authorize_federate_operation(
            &self,
            _credentials: &Credentials,
            federation_name: &str,
            federate_name: Option<&str>,
            federate_type: &str,
        ) -> AuthorizationResult {
            if federation_name == "open" && federate_type == "viewer" && federate_name != Some("root") {
                AuthorizationResult::authorized()
            } else {
                AuthorizationResult::unauthorized("not for you")
            }
        }
    }

    #[test]
    fn ctx_authorization_helpers_use_the_credentials_of_connect() {
        let mut rti = Rti::with_authorizer(RtiConfig::default(), Box::new(ByName));
        let with_password = rti.open_connection();
        let request =
            microrti_proto::ConnectWithCredentialsRequest { credentials: Some(plain_text_password("x")) };
        call(&mut rti, with_password, request).expect("connect");
        let anonymous = rti.open_connection();
        call(&mut rti, anonymous, ConnectRequest {}).expect("connect");

        let ctx = Ctx::new(&mut rti, with_password);
        assert_eq!(ctx.authorize_federation_operation("open"), Ok(()));
        let kind = |r: RtiResult<()>| r.unwrap_err().kind;
        assert_eq!(kind(ctx.authorize_federation_operation("closed")), ExceptionKind::Unauthorized);
        assert_eq!(kind(ctx.authorize_federation_operation("odd")), ExceptionKind::Unauthorized);
        assert_eq!(kind(ctx.authorize_federation_operation("broken")), ExceptionKind::RTIinternalError);
        assert_eq!(ctx.authorize_federate_operation("open", None, "viewer"), Ok(()));
        assert_eq!(ctx.authorize_federate_operation("open", Some("alice"), "viewer"), Ok(()));
        assert_eq!(
            kind(ctx.authorize_federate_operation("open", Some("root"), "viewer")),
            ExceptionKind::Unauthorized
        );
        assert_eq!(
            kind(ctx.authorize_federate_operation("open", None, "admin")),
            ExceptionKind::Unauthorized
        );
        assert_eq!(
            kind(ctx.authorize_federate_operation("closed", None, "viewer")),
            ExceptionKind::Unauthorized
        );

        // The connection without credentials was given HLAnoCredentials.
        let ctx = Ctx::new(&mut rti, anonymous);
        assert_eq!(ctx.connection().unwrap().credentials().r#type, "HLAnoCredentials");
        assert_eq!(kind(ctx.authorize_federation_operation("open")), ExceptionKind::Unauthorized);

        // Without authorization every connected federate may create, destroy and join.
        let (mut rti, conn) = connected();
        let ctx = Ctx::new(&mut rti, conn);
        assert_eq!(ctx.authorize_federation_operation("anything"), Ok(()));
        assert_eq!(ctx.authorize_federate_operation("anything", Some("n"), "t"), Ok(()));
    }

    #[test]
    fn the_engine_can_move_to_another_thread() {
        fn assert_send<T: Send>() {}
        assert_send::<Rti>();
    }

    #[test]
    fn tick_records_the_time() {
        let mut rti = Rti::new(RtiConfig::default());
        assert!(rti.now().is_none());
        let now = Instant::now();
        rti.tick(now);
        assert_eq!(rti.now(), Some(now));
    }
}
