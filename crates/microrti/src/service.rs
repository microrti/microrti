//! The engine behind the Federate Protocol: [`RtiService`] implemented on a shared [`Rti`].
//!
//! Every session of the protocol server is one connection of the engine. A call locks the engine, runs
//! the service and takes the callbacks it produced for any connection; the lock is released before the
//! callbacks are handed to the sessions (see [`crate::outbox`]).
//!
//! The service also keeps the books the server reports and logs: which sessions are connected, which are
//! joined to which federation execution, which federation executions exist. It learns this from the
//! requests, responses and callbacks that pass through, looking only at the alternatives of the few
//! services concerned. The engine is asked two things only: after a join, the name of the federate, which
//! the RTI chooses when the federate gives none (4.11); after Request Federation Restore, why the restore
//! failed, which no callback tells (4.28, 4.32).
//!
//! The FOM modules and MIMs a Create or Join Federation Execution names by URL are read by the
//! [`FomUrlReader`], never by the engine nor by a thread of the server: the session awaits them without a
//! thread ([`CallOutcome::Pending`]), the engine lock is free meanwhile, and the limits of the reader
//! (calls reading at once, URLs and bytes per call, one time limit per call) bound what federates can
//! make the RTI do. A federate that sends its modules by content never waits for a download.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use microrti_engine::{ConnId, Rti, meta};
use microrti_fedpro::{CallOutcome, CallbackSender, CloseReason, PendingResponse, RtiService, SessionId};
use microrti_fom::{FomUrlContents, FomUrlRead, FomUrlReader, mask_credentials};
use microrti_proto::call_request::CallRequest as Request;
use microrti_proto::call_response::CallResponse as Response;
use microrti_proto::callback_request::CallbackRequest as Callback;
use microrti_proto::callback_response::CallbackResponse as CallbackOutcome;
use microrti_proto::{CallRequest, CallResponse, CallbackRequest, CallbackResponse, ExceptionData};
use tracing::{debug, info, warn};

use crate::outbox::Outbox;

/// What a request means for the books, extracted before the engine consumes the request.
enum Observed {
    Connect,
    Disconnect,
    Create(String),
    Destroy(String),
    /// `federate` is the name in the request, empty when there is none, until the engine tells.
    Join {
        federation: String,
        federate: String,
        federate_type: String,
    },
    Resign,
    /// Request Federation Restore (4.27); `error` is why it failed, once the engine has told.
    Restore {
        label: String,
        error: Option<String>,
    },
    Other,
}

fn observe(request: &Request) -> Observed {
    let join = |federation: &str, federate: &str, federate_type: &str| Observed::Join {
        federation: federation.to_owned(),
        federate: federate.to_owned(),
        federate_type: federate_type.to_owned(),
    };
    match request {
        Request::ConnectRequest(_)
        | Request::ConnectWithCredentialsRequest(_)
        | Request::ConnectWithConfigurationRequest(_)
        | Request::ConnectWithConfigurationAndCredentialsRequest(_) => Observed::Connect,
        Request::DisconnectRequest(_) => Observed::Disconnect,
        Request::CreateFederationExecutionRequest(r) => Observed::Create(r.federation_name.clone()),
        Request::CreateFederationExecutionWithTimeRequest(r) => Observed::Create(r.federation_name.clone()),
        Request::CreateFederationExecutionWithModulesRequest(r) => {
            Observed::Create(r.federation_name.clone())
        }
        Request::CreateFederationExecutionWithModulesAndTimeRequest(r) => {
            Observed::Create(r.federation_name.clone())
        }
        Request::CreateFederationExecutionWithMimRequest(r) => Observed::Create(r.federation_name.clone()),
        Request::CreateFederationExecutionWithMimAndTimeRequest(r) => {
            Observed::Create(r.federation_name.clone())
        }
        Request::DestroyFederationExecutionRequest(r) => Observed::Destroy(r.federation_name.clone()),
        Request::JoinFederationExecutionRequest(r) => join(&r.federation_name, "", &r.federate_type),
        Request::JoinFederationExecutionWithModulesRequest(r) => {
            join(&r.federation_name, "", &r.federate_type)
        }
        Request::JoinFederationExecutionWithNameRequest(r) => {
            join(&r.federation_name, &r.federate_name, &r.federate_type)
        }
        Request::JoinFederationExecutionWithNameAndModulesRequest(r) => {
            join(&r.federation_name, &r.federate_name, &r.federate_type)
        }
        Request::ResignFederationExecutionRequest(_) => Observed::Resign,
        Request::RequestFederationRestoreRequest(r) => {
            Observed::Restore { label: r.label.clone(), error: None }
        }
        _ => Observed::Other,
    }
}

/// Something worth a line in the log; emitted once the locks are released.
#[derive(Debug, PartialEq, Eq)]
enum Event {
    Connected,
    Disconnected,
    ConnectionLost,
    FederationCreated(String),
    FederationDestroyed(String),
    Joined(Membership),
    Resigned {
        member: Membership,
        by_rti: bool,
    },
    FederateLost(Membership),
    /// The restore a federate requested was refused or could not be carried out.
    RestoreFailed {
        member: Membership,
        label: String,
        reason: String,
    },
}

impl Event {
    fn log(&self, session: SessionId) {
        match self {
            Event::Connected => info!(%session, "federate connected"),
            Event::Disconnected => info!(%session, "federate disconnected"),
            Event::ConnectionLost => info!(%session, "the RTI ended the connection of the federate"),
            Event::FederationCreated(federation) => {
                info!(%session, %federation, "federation execution created");
            }
            Event::FederationDestroyed(federation) => {
                info!(%session, %federation, "federation execution destroyed");
            }
            Event::Joined(Membership { federation, federate, federate_type }) => {
                info!(%session, %federation, %federate, %federate_type, "federate joined");
            }
            Event::Resigned { member: Membership { federation, federate, federate_type }, by_rti: false } => {
                info!(%session, %federation, %federate, %federate_type, "federate resigned");
            }
            Event::Resigned { member: Membership { federation, federate, federate_type }, by_rti: true } => {
                info!(%session, %federation, %federate, %federate_type, "federate resigned by the RTI");
            }
            Event::FederateLost(Membership { federation, federate, federate_type }) => {
                warn!(%session, %federation, %federate, %federate_type, "federate lost");
            }
            Event::RestoreFailed { member: Membership { federation, federate, .. }, label, reason } => {
                warn!(%session, %federation, %federate, %label, %reason, "federation restore failed");
            }
        }
    }
}

/// A joined federate, as the log names it.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Membership {
    federation: String,
    /// The federate name, the one the RTI chose when the federate gave none.
    federate: String,
    federate_type: String,
}

struct SessionEntry {
    conn: ConnId,
    callbacks: CallbackSender,
    /// The Connect service has succeeded and Disconnect has not.
    connected: bool,
    membership: Option<Membership>,
}

#[derive(Default)]
struct Registry {
    sessions: BTreeMap<SessionId, SessionEntry>,
    by_conn: BTreeMap<ConnId, SessionId>,
    federations: BTreeSet<String>,
    /// Connections for which the engine waits for the outcome of a callback (MOM service reports).
    awaited: BTreeSet<ConnId>,
    sessions_opened: u64,
    sessions_lost: u64,
    calls: u64,
    callbacks: u64,
}

impl Registry {
    /// Books the effect of a service that succeeded.
    fn apply(&mut self, session: SessionId, observed: Observed, events: &mut Vec<(SessionId, Event)>) {
        let mut note = |event| events.push((session, event));
        match observed {
            Observed::Other => {}
            Observed::Create(federation) => {
                self.federations.insert(federation.clone());
                note(Event::FederationCreated(federation));
            }
            Observed::Destroy(federation) => {
                self.federations.remove(&federation);
                note(Event::FederationDestroyed(federation));
            }
            Observed::Restore { error: None, .. } => {}
            Observed::Connect
            | Observed::Disconnect
            | Observed::Join { .. }
            | Observed::Resign
            | Observed::Restore { .. } => {
                let Some(entry) = self.sessions.get_mut(&session) else { return };
                match observed {
                    Observed::Connect => {
                        entry.connected = true;
                        note(Event::Connected);
                    }
                    Observed::Disconnect => {
                        if let Some(member) = entry.membership.take() {
                            note(Event::Resigned { member, by_rti: true });
                        }
                        if std::mem::take(&mut entry.connected) {
                            note(Event::Disconnected);
                        }
                    }
                    Observed::Join { federation, federate, federate_type } => {
                        let member = Membership { federation, federate, federate_type };
                        entry.membership = Some(member.clone());
                        note(Event::Joined(member));
                    }
                    Observed::Resign => {
                        if let Some(member) = entry.membership.take() {
                            note(Event::Resigned { member, by_rti: false });
                        }
                    }
                    Observed::Restore { label, error: Some(reason) } => {
                        if let Some(member) = entry.membership.clone() {
                            note(Event::RestoreFailed { member, label, reason });
                        }
                    }
                    Observed::Restore { error: None, .. }
                    | Observed::Create(_)
                    | Observed::Destroy(_)
                    | Observed::Other => {}
                }
            }
        }
    }

    /// Books the callbacks that end a membership or a connection on the initiative of the RTI.
    fn note_callbacks(
        &mut self,
        session: SessionId,
        callbacks: &[CallbackRequest],
        events: &mut Vec<(SessionId, Event)>,
    ) {
        self.callbacks += callbacks.len() as u64;
        let Some(entry) = self.sessions.get_mut(&session) else { return };
        for callback in callbacks {
            match &callback.callback_request {
                Some(Callback::FederateResigned(_)) => {
                    if let Some(member) = entry.membership.take() {
                        events.push((session, Event::Resigned { member, by_rti: true }));
                    }
                }
                Some(Callback::ConnectionLost(_)) => {
                    if let Some(member) = entry.membership.take() {
                        events.push((session, Event::FederateLost(member)));
                    }
                    if std::mem::take(&mut entry.connected) {
                        events.push((session, Event::ConnectionLost));
                    }
                }
                _ => {}
            }
        }
    }
}

/// The exceptions of a service refused by the authorization service (4.1.7; 4.2.5 a and b).
fn is_authorization_refusal(exception_name: &str) -> bool {
    matches!(exception_name, "Unauthorized" | "InvalidCredentials")
}

fn internal_error(details: &str) -> CallResponse {
    let exception =
        ExceptionData { exception_name: "RTIinternalError".to_owned(), details: details.to_owned() };
    CallResponse { call_response: Some(Response::ExceptionData(exception)) }
}

/// The [`RtiService`] of the server: one engine shared by all sessions.
pub(crate) struct EngineService {
    rti: Arc<Mutex<Rti>>,
    /// Lock order: `rti` first, then `registry`.
    registry: Mutex<Registry>,
    outbox: Outbox<CallbackSender>,
    /// `Registry::awaited` is not empty. Callback responses outnumber the calls by far and the engine
    /// wants very few of them: this spares the others both locks.
    outcomes_awaited: AtomicBool,
    /// Reads the FOM modules and MIMs that federates name by URL, on threads of its own.
    fom_urls: FomUrlReader,
    /// The service itself, for the calls that finish after their thread was given back.
    me: Weak<EngineService>,
}

impl EngineService {
    pub(crate) fn start(rti: Rti, fom_urls: FomUrlReader) -> Arc<Self> {
        Arc::new_cyclic(|me| EngineService {
            rti: Arc::new(Mutex::new(rti)),
            registry: Mutex::new(Registry::default()),
            outbox: Outbox::new(),
            outcomes_awaited: AtomicBool::new(false),
            fom_urls,
            me: me.clone(),
        })
    }

    pub(crate) fn engine(&self) -> Arc<Mutex<Rti>> {
        Arc::clone(&self.rti)
    }

    fn lock_rti(&self) -> MutexGuard<'_, Rti> {
        self.rti.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn lock_registry(&self) -> MutexGuard<'_, Registry> {
        self.registry.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the callbacks the engine has ready and stages them for their sessions. Called with the
    /// engine lock held, which is what keeps the callbacks of each connection in order.
    fn collect(&self, rti: &mut Rti, registry: &mut Registry, events: &mut Vec<(SessionId, Event)>) {
        for conn in rti.take_ready() {
            let callbacks = rti.take_callbacks(conn);
            let Some(session) = registry.by_conn.get(&conn).copied() else { continue };
            // Set before the callbacks leave, so before any of them can be answered.
            if rti.awaits_callback_response(conn) && registry.awaited.insert(conn) {
                self.outcomes_awaited.store(true, Ordering::Release);
            }
            registry.note_callbacks(session, &callbacks, events);
            if let Some(entry) = registry.sessions.get(&session) {
                self.outbox.stage(entry.callbacks.clone(), callbacks);
            }
        }
    }

    /// The address the session was created from.
    fn peer_of(&self, session: SessionId) -> Option<std::net::SocketAddr> {
        self.lock_registry().sessions.get(&session).and_then(|entry| entry.callbacks.peer_addr())
    }

    /// The engine waits for no callback outcome of `conn` any more.
    fn no_outcome_awaited(&self, registry: &mut Registry, conn: ConnId) {
        if registry.awaited.remove(&conn) && registry.awaited.is_empty() {
            self.outcomes_awaited.store(false, Ordering::Release);
        }
    }

    /// The part of every entry point that runs without the engine lock: hand the staged callbacks to
    /// the sessions, write the log.
    fn finish(&self, events: Vec<(SessionId, Event)>) {
        self.outbox.flush();
        for (session, event) in events {
            event.log(session);
        }
    }

    /// The periodic work of the engine (MOM reports, update rates), then the callbacks it produced.
    pub(crate) fn tick(&self) {
        let mut events = Vec::new();
        {
            let mut rti = self.lock_rti();
            rti.tick(Instant::now());
            let mut registry = self.lock_registry();
            self.collect(&mut rti, &mut registry, &mut events);
        }
        self.finish(events);
    }

    pub(crate) fn snapshot(&self) -> StatusSnapshot {
        let registry = self.lock_registry();
        StatusSnapshot {
            sessions: registry.sessions.len(),
            connected: registry.sessions.values().filter(|entry| entry.connected).count(),
            federates: registry.sessions.values().filter(|entry| entry.membership.is_some()).count(),
            federations: registry.federations.iter().cloned().collect(),
            session_ids: registry.sessions.keys().map(|session| session.get()).collect(),
            sessions_opened: registry.sessions_opened,
            sessions_lost: registry.sessions_lost,
            calls: registry.calls,
            callbacks: registry.callbacks,
        }
    }
}

/// How long a session waits beyond the time limit of the reader before it gives the reading up.
const READER_GRACE: Duration = Duration::from_secs(1);

/// A call, as [`EngineService::begin`] leaves it for [`EngineService::complete`].
struct Call {
    session: SessionId,
    conn: ConnId,
    observed: Observed,
    service: &'static str,
    request: CallRequest,
}

/// What [`EngineService::begin`] did with a call.
enum Begun {
    /// Executed.
    Done(CallResponse),
    /// It needs the FOM modules it names by URL, which the reader is reading.
    Reading(Pending),
}

struct Pending {
    call: Call,
    read: FomUrlRead,
}

/// A pending call the session abandoned: the flag `complete` reads under the engine lock, and the wake-up
/// of the future while it waits for the reader.
#[derive(Default)]
struct Abandoned {
    flag: AtomicBool,
    woken: tokio::sync::Notify,
}

/// Marks a call abandoned when dropped, unless disarmed.
struct Abandon(Arc<Abandoned>);

impl Abandon {
    fn disarm(self) {
        std::mem::forget(self);
    }
}

impl Drop for Abandon {
    fn drop(&mut self) {
        self.0.flag.store(true, Ordering::Release);
    }
}

/// The response to a call abandoned before its execution began.
fn abandoned_call() -> CallResponse {
    internal_error("the call was abandoned: the session ends before it could be executed")
}

/// How many modules the request names by URL (MIM included), counted without keeping anything.
fn url_modules(request: &CallRequest) -> usize {
    use microrti_proto::FomModuleSet;
    use microrti_proto::fom_module::FomModule as Form;
    let set = |modules: &Option<FomModuleSet>| modules.as_ref().map_or(0, |set| count(&set.fom_module));
    fn count(modules: &[microrti_proto::FomModule]) -> usize {
        modules.iter().filter(|module| matches!(module.fom_module, Some(Form::Url(_)))).count()
    }
    match &request.call_request {
        Some(Request::CreateFederationExecutionRequest(r)) => count(r.fom_module.as_slice()),
        Some(Request::CreateFederationExecutionWithTimeRequest(r)) => count(r.fom_module.as_slice()),
        Some(Request::CreateFederationExecutionWithModulesRequest(r)) => set(&r.fom_modules),
        Some(Request::CreateFederationExecutionWithModulesAndTimeRequest(r)) => set(&r.fom_modules),
        Some(Request::CreateFederationExecutionWithMimRequest(r)) => {
            count(r.mim_module.as_slice()) + set(&r.fom_modules)
        }
        Some(Request::CreateFederationExecutionWithMimAndTimeRequest(r)) => {
            count(r.mim_module.as_slice()) + set(&r.fom_modules)
        }
        Some(Request::JoinFederationExecutionWithModulesRequest(r)) => set(&r.additional_fom_modules),
        Some(Request::JoinFederationExecutionWithNameAndModulesRequest(r)) => set(&r.additional_fom_modules),
        _ => 0,
    }
}

/// At most this many characters of a URL in the log.
const LOGGED_URL: usize = 200;

impl EngineService {
    /// Executes a call, or, when it needs FOM modules named by URL and goes as far as them, starts reading
    /// them and leaves it pending. Under one lock of the engine: the URLs the call needs (none when it
    /// fails before its modules: not connected, unauthorized...) and, when there is none, the call itself.
    fn begin(&self, session: SessionId, request: CallRequest) -> Begun {
        let Some(conn) = self.lock_registry().sessions.get(&session).map(|entry| entry.conn) else {
            return Begun::Done(internal_error("the session is not known to the RTI"));
        };
        let (observed, service) = match &request.call_request {
            Some(request) => (observe(request), meta::meta_of(request).name),
            None => (Observed::Other, "(no service)"),
        };
        let call = Call { session, conn, observed, service, request };
        let rti = self.lock_rti();
        let urls = rti.fom_urls_to_read(conn, &call.request);
        if urls.is_empty() {
            return Begun::Done(self.execute(rti, call, None));
        }
        drop(rti);
        // Read by the threads of the reader, never by those of the server; the engine then judges the
        // call on its state at that time.
        // The number of URLs, and those the reader will look at: never the whole list a federate may send.
        let shown: Vec<String> = urls
            .iter()
            .take(FomUrlReader::MAX_URLS)
            .map(|url| {
                let masked = mask_credentials(url);
                match masked.char_indices().nth(LOGGED_URL) {
                    Some((end, _)) => format!("{}...", &masked[..end]),
                    None => masked.into_owned(),
                }
            })
            .collect();
        // Counted here, outside the engine lock, which looked at the first URLs only.
        let count = url_modules(&call.request);
        info!(%session, service, count, urls = %shown.join(" "), "reading the FOM modules named by URL");
        Begun::Reading(Pending { call, read: self.fom_urls.start(urls) })
    }

    /// Executes a call with what was read for it, unless it was abandoned before: the flag is read under
    /// the engine lock, so the call is either executed and answered, or neither.
    fn complete(&self, call: Call, contents: FomUrlContents, abandoned: &AtomicBool) -> CallResponse {
        let rti = self.lock_rti();
        if abandoned.load(Ordering::Acquire) || !self.lock_registry().sessions.contains_key(&call.session) {
            return abandoned_call();
        }
        self.execute(rti, call, Some(contents))
    }

    /// Executes a call under the engine lock `rti`, then books, delivers and logs what it did.
    fn execute(
        &self,
        mut rti: MutexGuard<'_, Rti>,
        call: Call,
        contents: Option<FomUrlContents>,
    ) -> CallResponse {
        let Call { session, conn, mut observed, service, request } = call;
        let mut events = Vec::new();
        let (response, detail) = {
            let response = match contents {
                None => rti.call(conn, request),
                Some(contents) => rti.call_with_fom_urls(conn, request, contents),
            };
            // The full message of an exception about a module read by URL, which the federate got
            // without a quote of the module: for the log only.
            let detail = rti.fom_url_detail().map(str::to_owned);
            let succeeded = !matches!(response.call_response, Some(Response::ExceptionData(_)) | None);
            if succeeded {
                match &mut observed {
                    Observed::Join { federate, .. } => {
                        if let Some(name) = rti.federate_name(conn) {
                            name.clone_into(federate);
                        }
                    }
                    // The callbacks of a failed restore carry no reason: the log tells it.
                    Observed::Restore { error, .. } => *error = rti.restore_error(conn).map(str::to_owned),
                    _ => {}
                }
            }
            let mut registry = self.lock_registry();
            registry.calls += 1;
            if succeeded {
                registry.apply(session, observed, &mut events);
            }
            self.collect(&mut rti, &mut registry, &mut events);
            drop(registry);
            drop(rti);
            (response, detail)
        };
        self.finish(events);
        if let Some(Response::ExceptionData(exception)) = &response.call_response {
            if is_authorization_refusal(&exception.exception_name) {
                // 4.1.7: Connect, Create, Join or Destroy refused for the credentials of the federate.
                let peer =
                    self.peer_of(session).map_or_else(|| "unknown".to_owned(), |peer| peer.to_string());
                warn!(
                    %session, %peer, service, exception = %exception.exception_name,
                    details = %exception.details, "authorization refused"
                );
            } else {
                debug!(
                    %session, service, exception = %exception.exception_name, details = %exception.details,
                    "service raised an exception"
                );
            }
            if let Some(detail) = detail {
                debug!(%session, service, %detail, "the module named by URL in full");
            }
        }
        response
    }
}

impl RtiService for EngineService {
    fn session_opened(&self, session: SessionId, callbacks: CallbackSender) {
        let conn = {
            let mut rti = self.lock_rti();
            // MOM (HLAfederateHost, Table 19): the address the session was created from. No name
            // look-up: that would be I/O under the engine lock.
            let host = callbacks.peer_addr().map(|peer| peer.ip().to_string()).unwrap_or_default();
            let conn = rti.open_connection_from(host);
            // 12.13.4.6 b) 5: the federate answers every callback, and `callback_response` tells the
            // engine what it needs of that.
            rti.expect_callback_responses(conn);
            let mut registry = self.lock_registry();
            registry
                .sessions
                .insert(session, SessionEntry { conn, callbacks, connected: false, membership: None });
            registry.by_conn.insert(conn, session);
            registry.sessions_opened += 1;
            conn
        };
        info!(%session, connection = conn, "session opened");
    }

    fn call(&self, session: SessionId, request: CallRequest) -> CallResponse {
        match self.begin(session, request) {
            Begun::Done(response) => response,
            Begun::Reading(reading) => {
                let contents = reading.read.wait();
                self.complete(reading.call, contents, &AtomicBool::new(false))
            }
        }
    }

    fn begin_call(&self, session: SessionId, request: CallRequest) -> CallOutcome {
        let reading = match self.begin(session, request) {
            Begun::Done(response) => return CallOutcome::Ready(response),
            Begun::Reading(reading) => reading,
        };
        let Some(service) = self.me.upgrade() else {
            return CallOutcome::Ready(internal_error("the RTI is stopping"));
        };
        // Abandoned (the federate terminates its session, or the session ends): a call whose execution
        // has not begun is not executed any more and says so; one being executed gives its response.
        let abandoned = Arc::new(Abandoned::default());
        let request = Arc::clone(&abandoned);
        let abandon = move || {
            request.flag.store(true, Ordering::Release);
            request.woken.notify_one();
        };
        CallOutcome::Pending(PendingResponse::new(
            async move {
                // Dropped before the end (the session ended): the same as abandoned.
                let guard = Abandon(Arc::clone(&abandoned));
                let Pending { call, mut read } = reading;
                // The reader gives up at its time limit; a reader stuck where nothing interrupts it is
                // given up a second later.
                let limit = tokio::time::Instant::from_std(read.deadline() + READER_GRACE);
                let read_in_time = tokio::select! {
                    biased;
                    () = abandoned.woken.notified() => return abandoned_call(),
                    read_in_time = tokio::time::timeout_at(limit, &mut read) => read_in_time.ok(),
                };
                let contents = match read_in_time {
                    Some(contents) => contents,
                    None => read.give_up(),
                };
                let state = Arc::clone(&abandoned);
                let finished =
                    tokio::task::spawn_blocking(move || service.complete(call, contents, &state.flag)).await;
                guard.disarm();
                finished.unwrap_or_else(|_| internal_error("the RTI failed to execute the service"))
            },
            abandon,
        ))
    }

    fn callback_response(&self, session: SessionId, callback: u64, response: CallbackResponse) {
        if let Some(CallbackOutcome::CallbackFailed(failure)) = &response.callback_response {
            debug!(
                %session, callback, exception = %failure.exception_name, details = %failure.details,
                "the federate reported a failed callback"
            );
        }
        if !self.outcomes_awaited.load(Ordering::Acquire) {
            return;
        }
        // MOM (11.5, Table 18): the service report about a callback tells its outcome.
        let mut events = Vec::new();
        {
            let mut rti = self.lock_rti();
            let mut registry = self.lock_registry();
            let Some(conn) = registry.sessions.get(&session).map(|entry| entry.conn) else { return };
            rti.callback_response(conn, callback, response);
            if !rti.awaits_callback_response(conn) {
                self.no_outcome_awaited(&mut registry, conn);
            }
            self.collect(&mut rti, &mut registry, &mut events);
        }
        self.finish(events);
    }

    fn session_closed(&self, session: SessionId, reason: CloseReason) {
        let mut events = Vec::new();
        {
            let mut rti = self.lock_rti();
            let mut registry = self.lock_registry();
            let Some(entry) = registry.sessions.remove(&session) else { return };
            registry.by_conn.remove(&entry.conn);
            self.no_outcome_awaited(&mut registry, entry.conn);
            if let CloseReason::Lost(cause) = &reason {
                // 4.1.6: the federate is lost; the engine resigns it and tells the others.
                registry.sessions_lost += 1;
                rti.connection_lost(entry.conn, &cause.to_string());
            }
            rti.close_connection(entry.conn);
            if let Some(member) = entry.membership {
                events.push((session, Event::FederateLost(member)));
            }
            // What the departure produced for the other federates.
            self.collect(&mut rti, &mut registry, &mut events);
        }
        match &reason {
            CloseReason::Terminated => info!(%session, "session closed by the federate"),
            CloseReason::Lost(cause) => warn!(%session, %cause, "session lost"),
            // A reason a later version of microrti-fedpro may add: the session is over all the same, and
            // the engine resigns a federate still joined (`close_connection`).
            other => warn!(%session, reason = %other, "session ended"),
        }
        self.finish(events);
    }
}

/// Numbers the server knows about itself, taken at one instant.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct StatusSnapshot {
    /// Sessions that exist, connected at the transport level or waiting to be resumed.
    pub sessions: usize,
    /// Sessions whose federate has completed the Connect service (4.2) and not Disconnect.
    pub connected: usize,
    /// Sessions whose federate is joined to a federation execution.
    pub federates: usize,
    /// Names of the federation executions created through this server and not destroyed, sorted.
    pub federations: Vec<String>,
    /// The identifiers of the sessions, ascending.
    pub session_ids: Vec<u64>,
    /// Sessions opened since the server started.
    pub sessions_opened: u64,
    /// Sessions that ended without the federate asking for it (purged, fatal error, shutdown).
    pub sessions_lost: u64,
    /// Service calls executed since the server started.
    pub calls: u64,
    /// Callbacks handed to sessions since the server started.
    pub callbacks: u64,
}

/// Inspects a running server. Cheap to clone; stays usable (with the last numbers) after the server
/// has stopped.
#[derive(Clone)]
pub struct ServerStatus {
    service: Arc<EngineService>,
}

impl std::fmt::Debug for ServerStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.snapshot().fmt(f)
    }
}

impl ServerStatus {
    pub(crate) fn new(service: Arc<EngineService>) -> Self {
        ServerStatus { service }
    }

    /// All the numbers at one instant.
    pub fn snapshot(&self) -> StatusSnapshot {
        self.service.snapshot()
    }

    /// Number of sessions that exist.
    pub fn session_count(&self) -> usize {
        self.snapshot().sessions
    }

    /// Number of federates in the Connected state (4.2).
    pub fn connected_count(&self) -> usize {
        self.snapshot().connected
    }

    /// Number of joined federates.
    pub fn federate_count(&self) -> usize {
        self.snapshot().federates
    }

    /// Number of federation executions.
    pub fn federation_count(&self) -> usize {
        self.snapshot().federations.len()
    }
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
