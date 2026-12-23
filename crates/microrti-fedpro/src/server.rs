//! The RTI side of the Federate Protocol (IEEE 1516.1-2025, 12.13.4): listeners, the session registry and
//! one state machine per session (Figures 30 to 33).
//!
//! # How the service is invoked
//!
//! All methods of [`RtiService`] are synchronous. Each session runs them strictly one after the other, in
//! the order the corresponding messages arrived (`session_opened` first, `session_closed` last), on
//! tokio's blocking thread pool (`spawn_blocking`). A service that takes a lock shared by all sessions
//! therefore never stalls the I/O threads of the runtime, and sessions call into the service concurrently
//! with each other. The cost is one hand-over to a pool thread per call; callback responses that are
//! waiting when a hand-over starts go with it instead of taking one each.
//!
//! A call that has to wait for something outside the RTI ([`RtiService::begin_call`] answers
//! [`CallOutcome::Pending`]) gives its pool thread back: the session awaits the response, the events of
//! the session that follow wait with it, and the federate keeps its heartbeats. When its federate asks to
//! terminate the session, the service is told to abandon the call ([`PendingResponse`]) and the session
//! waits for the response, which says whether the call was executed, then confirms the termination. When
//! the session ends (lost, RTI shutdown), the call is abandoned and the session does not wait.
//!
//! # Ordering of what a session sends
//!
//! Callback requests pushed through a [`CallbackSender`] are sent in the order they were pushed. Callback
//! requests pushed while a call of the same session is being executed are sent right after the response
//! to that call, so that the outcome is deterministic.
//!
//! # Session life cycle
//!
//! * A connection that starts with `CTRL_NEW_SESSION` creates a session with a random, non-zero 64-bit
//!   identifier; protocol versions other than 1 are refused.
//! * A broken connection, or silence for `RTI_TIMEOUT_HEART`, leaves the session inactive: it keeps its
//!   state and buffers what it has to send. A new connection that starts with `CTRL_RESUME_REQUEST`
//!   takes the session over (also when the old connection still looks alive to the RTI) and lost
//!   messages are sent again.
//! * A session inactive for `RTI_TIMEOUT_PURGE` is purged; a bad message, a failed resume or the shutdown
//!   of the server end it at once. The service is told with [`RtiService::session_closed`].
//! * An `HLA_CALL_REQUEST` larger than `max_message_size` is read to its end without being kept and
//!   answered, in its turn, with `RTIinternalError`; the service never sees it and the session goes on.
//!   An oversized `HLA_CALLBACK_RESPONSE` is handed to the service as a failure (`RTIinternalError`).
//!   An oversized control message is a bad message.
//!
//! # Inspection
//!
//! [`ServerHandle`] reads the statistics of every session ([`ServerHandle::session_infos`], see
//! [`crate::stats`]), ends a session on behalf of the operator ([`ServerHandle::terminate`]) and delivers
//! the events of the session layer ([`ServerHandle::subscribe_events`]).

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, SystemTime};

use bytes::BytesMut;
use microrti_proto::{CallRequest, CallResponse, CallbackRequest, CallbackResponse, ExceptionData};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::{JoinError, JoinHandle};
use tokio::time::Instant;
use tracing::{debug, info, warn};

use crate::config::{ServerConfig, TransportKind};
use crate::error::FedProError;
use crate::frame::{
    Frame, Message, MessageType, NO_SESSION_ID, NewSessionStatus, PROTOCOL_VERSION, ResumeStatus,
    decode_call_request, decode_callback_response, set_last_received,
};
use crate::handshakes::{Handshakes, Place};
use crate::history::{HistoryBuffer, HistoryError};
use crate::link::{Link, LinkEvent};
use crate::seq::{SequenceCounter, SequenceNumber};
use crate::stats::{
    ConnectConfiguration, InactiveCause, LinkObserver, Refusal, SessionEvent, SessionEventKind, SessionInfo,
    SessionPeaks, SessionPhase, SessionStats,
};
use crate::transport::{HandshakeError, Incoming, Listener, MessageStream};

/// The sequence number of the first message of a session the RTI sends (its `CTRL_NEW_SESSION_STATUS`).
/// 12.13.4.5 gives the range (0 to 2^31 - 1) and the restart at 0 after the largest number, not the first
/// value. It is 1: a third-party client warns about a session that starts at 0. The messages
/// that refuse a session ([`refuse`]) belong to no session and keep 0.
const FIRST_RTI_SEQUENCE_NUMBER: SequenceNumber = SequenceNumber::ZERO.next();

/// Number of received calls a session may hold for the service before it stops reading from the federate.
const MAX_QUEUED_SERVICE_EVENTS: usize = 256;

/// How long `serve` waits for the sessions to end after a shutdown request.
const SHUTDOWN_GRACE: Duration = Duration::from_secs(5);

/// How often a thread is used that must stay: less than the time after which the runtime lets it go.
const SPARE_THREAD: Duration = Duration::from_secs(4);

/// Number of session events kept for a subscriber that is slow to read them.
const EVENT_CAPACITY: usize = 1024;

/// Identifier of a session: unique among the sessions of one server, never zero, not predictable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SessionId(u64);

impl SessionId {
    /// The identifier carried as `value` in the message header; `None` for zero, which means "no
    /// session".
    pub const fn new(value: u64) -> Option<SessionId> {
        if value == NO_SESSION_ID { None } else { Some(SessionId(value)) }
    }

    /// The 64-bit value carried in the message header.
    pub const fn get(self) -> u64 {
        self.0
    }
}

impl fmt::Display for SessionId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:016x}", self.0)
    }
}

/// Why a session was lost.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum LossCause {
    /// The session stayed inactive for `RTI_TIMEOUT_PURGE`.
    Purged,
    /// The federate sent a bad message (12.13.4.7); the text describes it.
    BadMessage(String),
    /// A resume request could not be honoured; the status is the one sent to the federate.
    ResumeFailed(ResumeStatus),
    /// The server was shut down.
    Shutdown,
    /// The RTI ended the session on request of its operator ([`ServerHandle::terminate`]).
    ClosedByRti,
}

impl fmt::Display for LossCause {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LossCause::Purged => f.write_str("session purged after RTI_TIMEOUT_PURGE"),
            LossCause::BadMessage(detail) => write!(f, "bad message: {detail}"),
            LossCause::ResumeFailed(status) => write!(f, "resume failed: {status}"),
            LossCause::Shutdown => f.write_str("RTI shutdown"),
            LossCause::ClosedByRti => f.write_str("session closed by the RTI operator"),
        }
    }
}

/// Why a session is over.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum CloseReason {
    /// The federate terminated the session with `CTRL_TERMINATE_SESSION`.
    Terminated,
    /// The session ended without the federate asking for it.
    Lost(LossCause),
}

impl fmt::Display for CloseReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CloseReason::Terminated => f.write_str("terminated by the federate"),
            CloseReason::Lost(cause) => cause.fmt(f),
        }
    }
}

/// Pushes callback requests to the federate of one session.
///
/// Sending never blocks and can be done from any thread, also while the session has no connection: the
/// callbacks are queued and sent in order as `HLA_CALLBACK_REQUEST` messages.
#[derive(Debug, Clone)]
pub struct CallbackSender {
    session: SessionId,
    peer: Option<SocketAddr>,
    queue: mpsc::UnboundedSender<QueuedCallback>,
    stats: Arc<SessionStats>,
}

/// A callback pushed through a [`CallbackSender`] and the instant it was pushed.
type QueuedCallback = (CallbackRequest, std::time::Instant);

impl CallbackSender {
    /// The session this sender belongs to.
    pub fn session(&self) -> SessionId {
        self.session
    }

    /// Address of the federate side of the connection that created the session, when the operating
    /// system reported it. A connection that resumes the session later may come from another address.
    pub fn peer_addr(&self) -> Option<SocketAddr> {
        self.peer
    }

    /// Queues a callback request. Fails with [`FedProError::Closed`] when the session is over.
    pub fn send(&self, callback: CallbackRequest) -> Result<(), FedProError> {
        // Counted before it is queued, so that the session never takes a callback not counted yet.
        self.stats.callback_pushed();
        let queued = self.queue.send((callback, std::time::Instant::now()));
        if queued.is_err() {
            self.stats.callback_push_failed();
        }
        queued.map_err(|_| FedProError::Closed)
    }

    /// `true` when the session is over and callbacks can no longer be sent.
    pub fn is_closed(&self) -> bool {
        self.queue.is_closed()
    }
}

/// The response to a call, now or later: see [`RtiService::begin_call`].
#[derive(Debug)]
pub enum CallOutcome {
    /// The response.
    Ready(CallResponse),
    /// The response comes later; the session awaits it without holding a thread.
    Pending(PendingResponse),
}

/// A response that comes later ([`CallOutcome::Pending`]) and how to abandon the call.
pub struct PendingResponse {
    response: Pin<Box<dyn Future<Output = CallResponse> + Send>>,
    abandon: Option<Box<dyn FnOnce() + Send>>,
}

impl fmt::Debug for PendingResponse {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PendingResponse")
    }
}

impl PendingResponse {
    /// `response` gives the response to the call. `abandon` is called once when the session no longer
    /// needs the call: when its federate asks to terminate the session, the session goes on waiting for
    /// `response`, which should then end soon, with an exception that says the call was abandoned when it
    /// has not been executed, and with its true response when its execution has begun; when the session
    /// ends (lost, RTI shutdown), the session drops `response` at once, after the call.
    pub fn new(
        response: impl Future<Output = CallResponse> + Send + 'static,
        abandon: impl FnOnce() + Send + 'static,
    ) -> PendingResponse {
        PendingResponse { response: Box::pin(response), abandon: Some(Box::new(abandon)) }
    }
}

/// What the RTI does with the sessions and their calls. Implemented by the server on top of the engine.
pub trait RtiService: Send + Sync + 'static {
    /// A session was established; `callbacks` pushes callback requests to this federate at any time.
    fn session_opened(&self, session: SessionId, callbacks: CallbackSender);
    /// One HLA call. Calls of one session arrive in order, one at a time; different sessions concurrently.
    fn call(&self, session: SessionId, request: CallRequest) -> CallResponse;
    /// One HLA call that may have to wait for something outside the RTI before it can be executed (the
    /// server reads the FOM modules a call names by URL). It runs on the blocking pool like
    /// [`RtiService::call`] and must not wait itself: it gives [`CallOutcome::Pending`] instead, which
    /// the session awaits without a thread. The default executes [`RtiService::call`].
    fn begin_call(&self, session: SessionId, request: CallRequest) -> CallOutcome {
        CallOutcome::Ready(self.call(session, request))
    }
    /// The federate answered a callback request. `callback` tells which one: the position of the request
    /// among all those pushed through the [`CallbackSender`] of the session, from zero, in the order
    /// they were pushed (a request that could not be sent keeps its position).
    fn callback_response(&self, session: SessionId, callback: u64, response: CallbackResponse) {
        let _ = (session, callback, response);
    }
    /// The session is over: terminated by the federate, or lost (purged after the timeouts / fatal error).
    fn session_closed(&self, session: SessionId, reason: CloseReason);
}

// Commands are rare: the size of the resume command does not matter.
#[allow(clippy::large_enum_variant)]
enum SessionCommand {
    /// A new connection asks to resume the session.
    Resume {
        stream: MessageStream,
        last_received_rti: Option<SequenceNumber>,
        oldest_available_federate: Option<SequenceNumber>,
        acknowledged: Option<SequenceNumber>,
        /// The size of the `CTRL_RESUME_REQUEST`, for the statistics.
        request_size: usize,
    },
    /// The operator ends the session ([`ServerHandle::terminate`]); `ended` is dropped once the session
    /// is gone.
    Close { ended: oneshot::Sender<()> },
}

/// A session whose task runs.
struct Entry {
    commands: mpsc::UnboundedSender<SessionCommand>,
    stats: Arc<SessionStats>,
    /// The session has ended: it takes no command any more and its task only tells the service.
    ended: bool,
}

struct Shared {
    sessions: Mutex<BTreeMap<u64, Entry>>,
    shutdown: watch::Sender<bool>,
    random: &'static dyn rustls::crypto::SecureRandom,
    handshakes: Arc<Handshakes>,
    handshake_failures: Mutex<HandshakeFailures>,
    events: broadcast::Sender<SessionEvent>,
}

/// How long the same failed TLS handshake from the same address is not reported again at `info`.
const HANDSHAKE_FAILURE_QUIET: Duration = Duration::from_secs(60);

/// How many failed TLS handshakes [`HandshakeFailures`] remembers.
const HANDSHAKE_FAILURES_KEPT: usize = 64;

/// The failed TLS handshakes reported at `info` in the last [`HANDSHAKE_FAILURE_QUIET`], by address of the
/// peer and error. A client repeats its connection attempts at session start-up (Figure 27, INIT-1): the
/// operator is told once, the repetitions are `debug` lines. Bounded, the oldest first forgotten.
#[derive(Default)]
struct HandshakeFailures {
    reported: BTreeMap<(IpAddr, String), Instant>,
}

impl HandshakeFailures {
    /// Is this failure the first of its kind from this address in the quiet period? It is then remembered.
    fn first(&mut self, peer: IpAddr, error: String, now: Instant) -> bool {
        self.reported
            .retain(|_, reported| now.saturating_duration_since(*reported) < HANDSHAKE_FAILURE_QUIET);
        if self.reported.contains_key(&(peer, error.clone())) {
            return false;
        }
        if self.reported.len() >= HANDSHAKE_FAILURES_KEPT
            && let Some(oldest) =
                self.reported.iter().min_by_key(|(_, reported)| **reported).map(|(key, _)| key.clone())
        {
            self.reported.remove(&oldest);
        }
        self.reported.insert((peer, error), now);
        true
    }
}

impl Shared {
    fn sessions(&self) -> MutexGuard<'_, BTreeMap<u64, Entry>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The session has ended: it no longer counts, takes no resume and cannot be terminated.
    fn mark_ended(&self, session: SessionId) {
        if let Some(entry) = self.sessions().get_mut(&session.0) {
            entry.ended = true;
        }
    }

    /// The task of the session is over.
    fn remove(&self, session: SessionId) {
        self.sessions().remove(&session.0);
    }

    /// The command channel and the statistics of a session that has not ended.
    fn live(&self, session: u64) -> Option<(mpsc::UnboundedSender<SessionCommand>, Arc<SessionStats>)> {
        let sessions = self.sessions();
        let entry = sessions.get(&session).filter(|entry| !entry.ended)?;
        Some((entry.commands.clone(), Arc::clone(&entry.stats)))
    }

    /// The statistics of every session whose task runs, in ascending order of identifier.
    fn all_stats(&self) -> Vec<Arc<SessionStats>> {
        self.sessions().values().map(|entry| Arc::clone(&entry.stats)).collect()
    }

    /// Registers a new session under a fresh identifier; fails when the limit is reached, the server is
    /// shutting down or no identifier could be generated.
    fn create(
        &self,
        max_sessions: usize,
        commands: mpsc::UnboundedSender<SessionCommand>,
        stream: &MessageStream,
    ) -> Result<Arc<SessionStats>, NewSessionStatus> {
        if *self.shutdown.borrow() {
            return Err(NewSessionStatus::OtherError);
        }
        let mut sessions = self.sessions();
        if sessions.values().filter(|entry| !entry.ended).count() >= max_sessions {
            return Err(NewSessionStatus::OutOfResources);
        }
        for _ in 0..16 {
            let mut bytes = [0u8; 8];
            if self.random.fill(&mut bytes).is_err() {
                return Err(NewSessionStatus::OtherError);
            }
            let id = u64::from_be_bytes(bytes);
            if id != NO_SESSION_ID && !sessions.contains_key(&id) {
                let stats = Arc::new(SessionStats::new(
                    SessionId(id),
                    stream.kind(),
                    stream.peer_addr(),
                    stream.local_addr(),
                ));
                sessions.insert(id, Entry { commands, stats: Arc::clone(&stats), ended: false });
                return Ok(stats);
            }
        }
        Err(NewSessionStatus::OtherError)
    }

    /// Delivers an event to the subscribers; the event is not even built when there is none.
    fn emit(&self, event: impl FnOnce() -> SessionEvent) {
        if self.events.receiver_count() > 0 {
            let _ = self.events.send(event());
        }
    }

    /// [`Shared::emit`] for an event outside any session.
    fn emit_connection(&self, peer: Option<SocketAddr>, transport: TransportKind, kind: SessionEventKind) {
        self.emit(|| SessionEvent { at: SystemTime::now(), session: None, peer, transport, kind });
    }
}

/// Everything the tasks of a server share.
#[derive(Clone)]
struct ServerContext {
    config: Arc<ServerConfig>,
    shared: Arc<Shared>,
    service: Arc<dyn RtiService>,
    /// The number of the first message of each session.
    first_sequence_number: SequenceNumber,
    /// Dropped by every task when it ends; `serve` waits for that.
    _alive: mpsc::Sender<()>,
}

/// Resolves when the shutdown of the server was requested.
async fn shutdown_requested(shutdown: &mut watch::Receiver<bool>) {
    if shutdown.wait_for(|requested| *requested).await.is_err() {
        // The server itself is gone: equivalent to a shutdown.
    }
}

/// A Federate Protocol server: listeners bound, not yet serving.
pub struct Server {
    config: Arc<ServerConfig>,
    listeners: Vec<Listener>,
    shared: Arc<Shared>,
    first_sequence_number: SequenceNumber,
}

impl fmt::Debug for Server {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Server").field("listeners", &self.listeners).finish()
    }
}

impl Server {
    /// Binds every listener of `config` (Figure 30, PORT-HANDLING-1).
    pub async fn bind(config: ServerConfig) -> Result<Server, FedProError> {
        config.validate()?;
        let mut listeners = Vec::with_capacity(config.listeners.len());
        for listener in &config.listeners {
            listeners.push(Listener::bind(listener).await?);
        }
        let (shutdown, _) = watch::channel(false);
        let shared = Shared {
            sessions: Mutex::new(BTreeMap::new()),
            shutdown,
            random: crate::transport::crypto_provider().secure_random,
            handshakes: Arc::default(),
            handshake_failures: Mutex::default(),
            events: broadcast::Sender::new(EVENT_CAPACITY),
        };
        Ok(Server {
            config: Arc::new(config),
            listeners,
            shared: Arc::new(shared),
            first_sequence_number: FIRST_RTI_SEQUENCE_NUMBER,
        })
    }

    /// The bound addresses, in the order of the configured listeners (with the ports the system chose
    /// where port 0 was requested).
    pub fn local_addrs(&self) -> Vec<SocketAddr> {
        self.listeners.iter().map(Listener::local_addr).collect()
    }

    /// Numbers the messages of every session from `first` instead of 1: the tests of the wrap-around
    /// after `2^31 - 1` start close to it.
    #[cfg(test)]
    pub(crate) fn numbering_from(mut self, first: SequenceNumber) -> Server {
        self.first_sequence_number = first;
        self
    }

    /// A handle to observe and stop the server once it serves.
    pub fn handle(&self) -> ServerHandle {
        ServerHandle { shared: self.shared.clone() }
    }

    /// Accepts connections and runs the sessions until [`ServerHandle::shutdown`] is called.
    ///
    /// On shutdown every session is ended ([`CloseReason::Lost`] with [`LossCause::Shutdown`]) and its
    /// connection closed; the call returns when the sessions are gone and the service was told.
    pub async fn serve(self, service: Arc<dyn RtiService>) -> Result<(), FedProError> {
        let Server { config, listeners, shared, first_sequence_number } = self;
        let (alive, mut all_ended) = mpsc::channel::<()>(1);
        let context =
            ServerContext { config, shared: shared.clone(), service, first_sequence_number, _alive: alive };
        for listener in listeners {
            tokio::spawn(accept_loop(listener, context.clone()));
        }
        drop(context);
        let spare = tokio::spawn(keep_spare_thread());
        let mut shutdown = shared.shutdown.subscribe();
        shutdown_requested(&mut shutdown).await;
        spare.abort();
        if tokio::time::timeout(SHUTDOWN_GRACE, all_ended.recv()).await.is_err() {
            warn!("some sessions did not end within {SHUTDOWN_GRACE:?} of the shutdown request");
        }
        Ok(())
    }
}

/// Keeps a thread for the calls of the sessions. Without it the runtime has none left after a quiet moment
/// (it lets an idle one go after ten seconds); if the system then has none to give, `spawn_blocking` panics,
/// and the session whose call it was for is lost. As long as there is one, the calls wait for it.
async fn keep_spare_thread() {
    while tokio::task::spawn_blocking(|| ()).await.is_ok() {
        tokio::time::sleep(SPARE_THREAD).await;
    }
}

/// Observes and stops a [`Server`].
#[derive(Clone)]
pub struct ServerHandle {
    shared: Arc<Shared>,
}

impl fmt::Debug for ServerHandle {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ServerHandle").field("sessions", &self.session_count()).finish()
    }
}

impl ServerHandle {
    /// Requests the shutdown of the server (Figure 30, PORT-HANDLING-4). Returns at once.
    pub fn shutdown(&self) {
        self.shared.shutdown.send_replace(true);
    }

    /// Number of sessions that currently exist, connected or inactive. A session that has ended is no
    /// longer counted, even while the service is being told.
    pub fn session_count(&self) -> usize {
        self.shared.sessions().values().filter(|entry| !entry.ended).count()
    }

    /// The identifiers of the sessions that currently exist, in ascending order (as
    /// [`ServerHandle::session_count`] counts them).
    pub fn sessions(&self) -> Vec<SessionId> {
        let sessions = self.shared.sessions();
        sessions.iter().filter(|(_, entry)| !entry.ended).map(|(id, _)| SessionId(*id)).collect()
    }

    /// What is known of every session, in ascending order of identifier. It includes the sessions that
    /// have ended while the service is being told ([`SessionPhase::Closing`]); a session is gone once
    /// [`RtiService::session_closed`] has returned. Never blocks a session.
    pub fn session_infos(&self) -> Vec<SessionInfo> {
        self.shared.all_stats().iter().map(|stats| stats.info()).collect()
    }

    /// What is known of one session, as [`ServerHandle::session_infos`] gives it; `None` when it is gone
    /// or never existed.
    pub fn session_info(&self, session: SessionId) -> Option<SessionInfo> {
        let stats = self.shared.sessions().get(&session.0).map(|entry| Arc::clone(&entry.stats))?;
        Some(stats.info())
    }

    /// For every session of [`ServerHandle::session_infos`], the largest callback response time and queue
    /// time recorded since the previous call, which resets them. Meant for one periodic sampler, which
    /// gets maxima per interval where [`SessionInfo`] only has maxima since the opening.
    pub fn take_peaks(&self) -> Vec<SessionPeaks> {
        self.shared.all_stats().iter().map(|stats| stats.take_peaks()).collect()
    }

    /// Ends a session on behalf of the operator of the RTI, as if it had been purged: the connection is
    /// closed, the session is deleted (a federate that tries to resume it is refused) and the service is
    /// told with [`RtiService::session_closed`] and [`CloseReason::Lost`] with
    /// [`LossCause::ClosedByRti`], after the call it may be executing. The federate is not told otherwise:
    /// the Federate Protocol has no message for a session the RTI ends (12.13.4.3).
    ///
    /// Returns at once, with a future that resolves when the session is gone; dropping it does not stop
    /// the termination. `None` when no such session exists or it has already ended.
    pub fn terminate(&self, session: SessionId) -> Option<SessionEnded> {
        let (commands, _) = self.shared.live(session.0)?;
        let (ended, gone) = oneshot::channel();
        commands.send(SessionCommand::Close { ended }).ok()?;
        Some(SessionEnded(gone))
    }

    /// Receives the events of the session layer from now on: sessions that became inactive or were
    /// resumed, failed TLS handshakes, protocol errors, refused requests. The opening and the end of a
    /// session go to the [`RtiService`] instead.
    ///
    /// The channel keeps 1024 events for a subscriber; a subscriber that lags further loses the oldest
    /// and learns how many with [`broadcast::error::RecvError::Lagged`]. Sessions never wait for it.
    pub fn subscribe_events(&self) -> broadcast::Receiver<SessionEvent> {
        self.shared.events.subscribe()
    }
}

/// Resolves when a session ended by [`ServerHandle::terminate`] is gone: [`RtiService::session_closed`]
/// has returned. It also resolves when the server stops.
#[derive(Debug)]
pub struct SessionEnded(oneshot::Receiver<()>);

impl Future for SessionEnded {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        Pin::new(&mut self.0).poll(cx).map(|_| ())
    }
}

/// Figure 30, PORT-HANDLING-2 and 3: accept connections and spawn one handler per connection.
async fn accept_loop(listener: Listener, context: ServerContext) {
    let mut shutdown = context.shared.shutdown.subscribe();
    info!(address = %listener.local_addr(), transport = %listener.kind(), "Federate Protocol listener ready");
    loop {
        tokio::select! {
            () = shutdown_requested(&mut shutdown) => break,
            accepted = listener.accept() => match accepted {
                Ok(incoming) => {
                    let limit = context.config.tls_handshakes_per_address;
                    let place = incoming
                        .kind()
                        .is_secure()
                        .then(|| context.shared.handshakes.enter(incoming.peer_addr().ip(), limit));
                    tokio::spawn(handle_connection(incoming, place, context.clone()));
                }
                Err(error) => {
                    warn!(%error, "accept failed");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            },
        }
    }
}

/// Figure 30, CON-HANDLING-1: read the first message and branch to session start-up or resume. `place` is
/// that of a connection over TLS among those of its address, held until the first message.
async fn handle_connection(incoming: Incoming, mut place: Option<Place>, context: ServerContext) {
    let peer = incoming.peer_addr();
    let transport = incoming.kind();
    let mut shutdown = context.shared.shutdown.subscribe();
    let max_message_size = context.config.max_message_size;
    let first_message = async {
        let mut stream = incoming.accept_transport(max_message_size).await?;
        let frame = stream.recv().await?;
        Ok::<_, HandshakeError>((stream, frame))
    };
    let pushed_out = async {
        match &mut place {
            Some(place) => place.lost().await,
            None => std::future::pending().await,
        }
    };
    let outcome = tokio::select! {
        () = shutdown_requested(&mut shutdown) => return,
        () = pushed_out => {
            // Reported to the operator like a failed handshake: once a minute for an address.
            let limit = context.config.tls_handshakes_per_address;
            Ok(Err(HandshakeError::Tls(FedProError::Transport(format!(
                "more than {limit} connections of this address in their handshakes: the oldest is dropped"
            )))))
        }
        outcome = tokio::time::timeout(context.config.handshake_timeout, first_message) => outcome,
    };
    drop(place);
    let (stream, frame) = match outcome {
        Ok(Ok((stream, Some(frame)))) => (stream, frame),
        Ok(Ok((_, None))) => {
            debug!(%peer, "connection closed before the first message");
            return;
        }
        Ok(Err(HandshakeError::Tls(error))) => {
            // A federate that does not trust the certificate, or that does not speak TLS. A peer that
            // only opens and closes the connection (a port scan) is not reported here, and the attempts
            // that repeat a failure are reported once.
            let first = context
                .shared
                .handshake_failures
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .first(peer.ip(), error.to_string(), Instant::now());
            if first {
                info!(%peer, %transport, %error, "TLS handshake failed; connection dropped");
                let kind = SessionEventKind::TlsHandshakeFailed { error: error.to_string() };
                context.shared.emit_connection(Some(peer), transport, kind);
            } else {
                debug!(%peer, %transport, %error, repeated = true, "TLS handshake failed; connection dropped");
            }
            return;
        }
        Ok(Err(HandshakeError::OriginRefused(origin))) => {
            // A web page that tries to reach the RTI through the browser of a user (see
            // `ListenerConfig::allowed_origins`); reported like a failed TLS handshake.
            let first = context
                .shared
                .handshake_failures
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .first(peer.ip(), format!("origin {origin}"), Instant::now());
            if first {
                warn!(%peer, %transport, %origin, "WebSocket handshake refused: origin not allowed");
                let kind = SessionEventKind::OriginRefused { origin };
                context.shared.emit_connection(Some(peer), transport, kind);
            } else {
                debug!(%peer, %transport, %origin, repeated = true, "WebSocket handshake refused: origin not allowed");
            }
            return;
        }
        Ok(Err(HandshakeError::Other(error))) => {
            debug!(%peer, %error, "connection dropped before a session was identified");
            // A first message that is not a protocol message; a broken connection is not reported.
            if let FedProError::Protocol(detail) = error {
                let kind = SessionEventKind::ProtocolError { error: detail };
                context.shared.emit_connection(Some(peer), transport, kind);
            }
            return;
        }
        Err(_) => {
            debug!(%peer, "no first message in time; connection dropped");
            return;
        }
    };
    let first_size = frame.encoded_len();
    match frame.message {
        Message::NewSession { protocol_version } => {
            start_session(stream, protocol_version, first_size, context).await;
        }
        Message::ResumeRequest { last_received_rti, oldest_available_federate } => {
            if frame.sequence_number.is_none() && !context.config.lenient_resume_sequence_number {
                debug!(%peer, "CTRL_RESUME_REQUEST with an invalid sequence number; connection dropped");
                let error = "CTRL_RESUME_REQUEST with an invalid sequence number".to_owned();
                context.shared.emit_connection(
                    Some(peer),
                    transport,
                    SessionEventKind::ProtocolError { error },
                );
                return;
            }
            let session_id = frame.session_id;
            let command = SessionCommand::Resume {
                stream,
                last_received_rti,
                oldest_available_federate,
                acknowledged: frame.last_received,
                request_size: first_size,
            };
            // Figure 32, RESUME-1: look the session up.
            let refused = match context.shared.live(session_id) {
                Some((commands, stats)) => {
                    stats.mark_resuming();
                    commands.send(command).err().map(|error| error.0)
                }
                None => Some(command),
            };
            if let Some(SessionCommand::Resume { stream, .. }) = refused {
                let session = context.config.session_labels.label(SessionId(session_id));
                debug!(%peer, %session, "resume request for an unknown session");
                refuse_resume(stream, session_id, &context).await;
            }
        }
        other => {
            // A bad message before any session is identified: only the connection is affected.
            debug!(%peer, message = %other.message_type(), "unexpected first message; connection dropped");
            let error = format!("{} as the first message of a connection", other.message_type());
            context.shared.emit_connection(Some(peer), transport, SessionEventKind::ProtocolError { error });
        }
    }
}

/// Figure 32, RESUME-1 to RESUME-FAIL for a session that does not exist (any more).
async fn refuse_resume(stream: MessageStream, session_id: u64, context: &ServerContext) {
    let status = ResumeStatus::InvalidSession;
    context.shared.emit(|| SessionEvent {
        at: SystemTime::now(),
        session: SessionId::new(session_id),
        peer: stream.peer_addr(),
        transport: stream.kind(),
        kind: SessionEventKind::Refused(Refusal::Resume { status }),
    });
    let message = Message::ResumeStatus { status, last_received_federate: None };
    refuse(stream, session_id, message, context.config.close_linger).await;
}

/// Figure 31, INIT-1 and INIT-2. `request_size` is the size of the `CTRL_NEW_SESSION` message.
async fn start_session(
    stream: MessageStream,
    protocol_version: u32,
    request_size: usize,
    context: ServerContext,
) {
    let (command_tx, command_rx) = mpsc::unbounded_channel();
    let created = if protocol_version == PROTOCOL_VERSION {
        context.shared.create(context.config.max_sessions, command_tx, &stream)
    } else {
        Err(NewSessionStatus::UnsupportedProtocolVersion)
    };
    match created {
        Ok(stats) => {
            stats.received(request_size, std::time::Instant::now());
            let session = context.config.session_labels.label(stats.id());
            info!(%session, peer = ?stream.peer_addr(), transport = %stream.kind(), "session created");
            Session::new(stats, context, command_rx, stream).run().await;
        }
        Err(status) => {
            debug!(%status, protocol_version, "new session refused");
            let refusal = Refusal::NewSession { status, protocol_version };
            context.shared.emit_connection(
                stream.peer_addr(),
                stream.kind(),
                SessionEventKind::Refused(refusal),
            );
            refuse(stream, NO_SESSION_ID, Message::NewSessionStatus { status }, context.config.close_linger)
                .await;
        }
    }
}

/// Figures 31 and 32, INIT_FAIL and RESUME-FAIL: send the failure status, then close the connection.
async fn refuse(mut stream: MessageStream, session_id: u64, status: Message, linger: Duration) {
    let frame = Frame::new(SequenceNumber::ZERO, session_id, None, status);
    let Ok(encoded) = frame.encode() else { return };
    let farewell = async {
        stream.send(encoded).await?;
        stream.close().await?;
        // Let the federate close its side so that the status is not lost in a connection reset.
        while let Some(_ignored) = stream.recv().await? {}
        Ok::<_, FedProError>(())
    };
    let _ = tokio::time::timeout(linger, farewell).await;
}

/// One unit of work for the service, executed in order.
enum ServiceEvent {
    Opened(CallbackSender),
    Call {
        sequence_number: SequenceNumber,
        request: CallRequest,
    },
    /// A call refused without the service: its response is ready, it is sent in its turn.
    Refused {
        sequence_number: SequenceNumber,
        response: CallResponse,
    },
    /// The position of the callback request among those of the session, and its answer.
    CallbackResponse(u64, CallbackResponse),
    Closed(CloseReason),
}

/// What is running on the blocking pool, or awaited.
#[derive(Clone, Copy)]
enum InFlight {
    Call(SequenceNumber),
    /// A call whose response the session awaits ([`CallOutcome::Pending`]).
    Waiting(SequenceNumber),
    Notification,
    Closed,
}

enum ServiceOutput {
    Done,
    CallResponse(CallResponse),
    Pending(PendingResponse),
}

/// The state machine of one session (Figures 31 to 33).
struct Session {
    id: SessionId,
    /// How the log names the session ([`ServerConfig::session_labels`]).
    label: String,
    stats: Arc<SessionStats>,
    context: ServerContext,
    commands: mpsc::UnboundedReceiver<SessionCommand>,
    callbacks: mpsc::UnboundedReceiver<QueuedCallback>,
    /// Keeps the callback queue open while the session lives, whatever the service does with its senders.
    _callback_queue: mpsc::UnboundedSender<QueuedCallback>,
    shutdown: watch::Receiver<bool>,
    link: Option<Link>,
    /// The transport and the federate's address of the current connection, or of the last one.
    transport: TransportKind,
    peer: Option<SocketAddr>,
    counter: SequenceCounter,
    history: HistoryBuffer,
    /// LRF: last HLA message received from the federate.
    last_received: Option<SequenceNumber>,
    /// Callback requests sent and not yet answered, oldest first, each with its position among the
    /// callback requests of the session and the instant it was handed to the connection.
    unanswered: VecDeque<(SequenceNumber, u64, std::time::Instant)>,
    /// Callback requests taken from the queue so far: the position of the next one.
    callbacks_taken: u64,
    service_queue: VecDeque<ServiceEvent>,
    in_flight: Option<(InFlight, JoinHandle<ServiceOutput>)>,
    /// How to abandon the call whose response the session awaits ([`InFlight::Waiting`]).
    abandon: Option<Box<dyn FnOnce() + Send>>,
    heart_deadline: Instant,
    purge_deadline: Instant,
    /// `CTRL_TERMINATE_SESSION` was received; the confirmation waits for the calls received before it.
    terminating: bool,
    /// The session has ended; only the service notification is left to do.
    ended: bool,
    finished: bool,
    /// Dropped when the session is gone, to tell those who ended it ([`ServerHandle::terminate`]).
    _close_waiters: Vec<oneshot::Sender<()>>,
}

async fn next_link_event(link: &mut Option<Link>) -> Option<LinkEvent> {
    match link {
        Some(link) => link.next_event().await,
        None => std::future::pending().await,
    }
}

async fn service_result(
    in_flight: &mut Option<(InFlight, JoinHandle<ServiceOutput>)>,
) -> (InFlight, Result<ServiceOutput, JoinError>) {
    let Some((kind, handle)) = in_flight else { return std::future::pending().await };
    let result = handle.await;
    let kind = *kind;
    *in_flight = None;
    (kind, result)
}

impl Session {
    fn new(
        stats: Arc<SessionStats>,
        context: ServerContext,
        commands: mpsc::UnboundedReceiver<SessionCommand>,
        stream: MessageStream,
    ) -> Session {
        let (callback_tx, callback_rx) = mpsc::unbounded_channel();
        let now = Instant::now();
        let id = stats.id();
        let peer = stream.peer_addr();
        let transport = stream.kind();
        let counter = SequenceCounter::starting_at(context.first_sequence_number);
        let link = observed_link(&stats, stream);
        let mut session = Session {
            id,
            label: context.config.session_labels.label(id),
            stats: Arc::clone(&stats),
            shutdown: context.shared.shutdown.subscribe(),
            history: HistoryBuffer::new(context.config.history_limit),
            heart_deadline: now + context.config.rti_timeout_heart,
            purge_deadline: now + context.config.rti_timeout_purge,
            context,
            commands,
            callbacks: callback_rx,
            _callback_queue: callback_tx.clone(),
            link: Some(link),
            transport,
            peer,
            counter,
            last_received: None,
            unanswered: VecDeque::new(),
            callbacks_taken: 0,
            service_queue: VecDeque::new(),
            in_flight: None,
            abandon: None,
            terminating: false,
            ended: false,
            finished: false,
            _close_waiters: Vec::new(),
        };
        // Figure 31, INIT-2 to MAIN: confirm the session, then tell the service.
        session.send_control(Message::NewSessionStatus { status: NewSessionStatus::Success });
        session.service_queue.push_back(ServiceEvent::Opened(CallbackSender {
            session: id,
            peer,
            queue: callback_tx,
            stats,
        }));
        session
    }

    /// Delivers an event about this session to the subscribers.
    fn emit(&self, kind: SessionEventKind) {
        self.context.shared.emit(|| SessionEvent {
            at: SystemTime::now(),
            session: Some(self.id),
            peer: self.peer,
            transport: self.transport,
            kind,
        });
    }

    async fn run(mut self) {
        loop {
            self.start_next_service_event();
            if self.terminating && !self.ended && self.in_flight.is_none() && self.service_queue.is_empty() {
                self.complete_termination();
                continue;
            }
            if self.finished {
                break;
            }
            let connected = self.link.is_some();
            let reading = connected
                && !self.terminating
                && !self.ended
                && self.service_queue.len() < MAX_QUEUED_SERVICE_EVENTS;
            let timer = if connected { self.heart_deadline } else { self.purge_deadline };
            let timer_armed = !self.ended && (reading || !connected);
            tokio::select! {
                biased;
                () = shutdown_requested(&mut self.shutdown), if !self.ended => {
                    // Figure 31: RTI shutdown requested, fatal for the session.
                    self.end(CloseReason::Lost(LossCause::Shutdown), None);
                }
                Some(command) = self.commands.recv(), if !self.ended => self.on_command(command),
                (kind, result) = service_result(&mut self.in_flight), if self.in_flight.is_some() => {
                    self.on_service_result(kind, result);
                }
                event = next_link_event(&mut self.link), if reading => self.on_link_event(event),
                Some(callback) = self.callbacks.recv(), if self.in_flight.is_none() && !self.ended => {
                    self.on_callback(callback, std::time::Instant::now());
                }
                () = tokio::time::sleep_until(timer), if timer_armed => self.on_timer(),
            }
        }
        self.context.shared.remove(self.id);
        // Resume requests that raced with the end of the session still get their status (12.13.4.6 c) 3);
        // termination requests that raced with it are answered when the session is dropped below.
        while let Ok(command) = self.commands.try_recv() {
            if let SessionCommand::Resume { stream, .. } = command {
                let context = self.context.clone();
                let id = self.id.0;
                tokio::spawn(async move { refuse_resume(stream, id, &context).await });
            }
        }
        debug!(session = %self.label, "session task ended");
    }

    /// Hands the next queued event to the service on the blocking pool, unless one is still running.
    ///
    /// The callback responses waiting at the front of the queue go in the same hand-over as the event
    /// that follows them: a federate answers every callback request, so they outnumber the calls, and a
    /// hand-over each would make every call wait for as many trips to the pool. The service still sees
    /// the events one at a time and in the order they arrived.
    fn start_next_service_event(&mut self) {
        if self.in_flight.is_some() {
            return;
        }
        let mut answers = Vec::new();
        while let Some(ServiceEvent::CallbackResponse(..)) = self.service_queue.front() {
            if let Some(ServiceEvent::CallbackResponse(callback, response)) = self.service_queue.pop_front() {
                answers.push((callback, response));
            }
        }
        let event = match self.service_queue.front() {
            Some(ServiceEvent::Call { .. } | ServiceEvent::Refused { .. }) => self.service_queue.pop_front(),
            // The first and the last event of a session are never preceded by callback responses.
            Some(_) if answers.is_empty() => self.service_queue.pop_front(),
            _ => None,
        };
        let kind = match &event {
            Some(
                ServiceEvent::Call { sequence_number, .. } | ServiceEvent::Refused { sequence_number, .. },
            ) => InFlight::Call(*sequence_number),
            Some(ServiceEvent::Closed(_)) => InFlight::Closed,
            Some(ServiceEvent::Opened(_) | ServiceEvent::CallbackResponse(..)) => InFlight::Notification,
            None if answers.is_empty() => return,
            None => InFlight::Notification,
        };
        let service = self.context.service.clone();
        let id = self.id;
        let label = self.label.clone();
        let task = tokio::task::spawn_blocking(move || {
            for (callback, response) in answers {
                // A failure here must not take the call that follows with it.
                let notified = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    service.callback_response(id, callback, response);
                }));
                if notified.is_err() {
                    warn!(session = %label, "the RTI service failed on a callback response");
                }
            }
            match event {
                Some(ServiceEvent::Opened(callbacks)) => {
                    service.session_opened(id, callbacks);
                    ServiceOutput::Done
                }
                Some(ServiceEvent::Call { request, .. }) => match service.begin_call(id, request) {
                    CallOutcome::Ready(response) => ServiceOutput::CallResponse(response),
                    CallOutcome::Pending(pending) => ServiceOutput::Pending(pending),
                },
                Some(ServiceEvent::Refused { response, .. }) => ServiceOutput::CallResponse(response),
                Some(ServiceEvent::CallbackResponse(callback, response)) => {
                    service.callback_response(id, callback, response);
                    ServiceOutput::Done
                }
                Some(ServiceEvent::Closed(reason)) => {
                    service.session_closed(id, reason);
                    ServiceOutput::Done
                }
                None => ServiceOutput::Done,
            }
        });
        self.in_flight = Some((kind, task));
    }

    fn on_service_result(&mut self, kind: InFlight, result: Result<ServiceOutput, JoinError>) {
        if let Err(error) = &result {
            warn!(session = %self.label, %error, "the RTI service failed");
        }
        match kind {
            InFlight::Closed => self.finished = true,
            InFlight::Notification => self.drain_callbacks(),
            InFlight::Call(request_number) | InFlight::Waiting(request_number) => {
                self.abandon = None;
                let response = match result {
                    Ok(ServiceOutput::CallResponse(response)) => response,
                    Ok(ServiceOutput::Pending(PendingResponse { response, abandon })) => {
                        if self.ended {
                            if let Some(abandon) = abandon {
                                abandon();
                            }
                            return;
                        }
                        // Awaited without a thread; the next events of the session wait for it.
                        let task = tokio::spawn(async move { ServiceOutput::CallResponse(response.await) });
                        self.in_flight = Some((InFlight::Waiting(request_number), task));
                        self.abandon = abandon;
                        if self.terminating {
                            self.abandon_waiting_call();
                        }
                        return;
                    }
                    Err(error) if error.is_cancelled() => abandoned(),
                    Ok(ServiceOutput::Done) | Err(_) => {
                        internal_error("the RTI failed to execute the service")
                    }
                };
                self.answer(request_number, &response);
                self.drain_callbacks();
            }
        }
    }

    /// Tells the service to abandon the call whose response the session awaits, once.
    fn abandon_waiting_call(&mut self) {
        if matches!(self.in_flight, Some((InFlight::Waiting(_), _)))
            && let Some(abandon) = self.abandon.take()
        {
            abandon();
        }
    }

    /// Sends the response to a call, unless the session has ended.
    fn answer(&mut self, request_number: SequenceNumber, response: &CallResponse) {
        if self.ended {
            return;
        }
        // 12.13.4.6 b) 3: the response names the sequence number of the request.
        if self.send_hla(Message::call_response(request_number, response), None).is_none() {
            let fallback = internal_error("the response is too large to be sent");
            self.send_hla(Message::call_response(request_number, &fallback), None);
        }
    }

    /// Sends the callbacks the service pushed so far (in particular during the call that just returned).
    fn drain_callbacks(&mut self) {
        if self.ended {
            return;
        }
        let now = std::time::Instant::now();
        while let Ok(callback) = self.callbacks.try_recv() {
            self.on_callback(callback, now);
        }
    }

    fn on_callback(&mut self, (callback, pushed_at): QueuedCallback, now: std::time::Instant) {
        self.stats.callback_taken();
        let position = self.callbacks_taken;
        self.callbacks_taken += 1;
        match self.send_hla(Message::callback_request(&callback), Some(pushed_at)) {
            Some(sequence_number) => {
                self.stats.callback_issued();
                self.unanswered.push_back((sequence_number, position, now));
                self.stats.set_awaiting_response(self.unanswered.len());
            }
            None => warn!(session = %self.label, "callback request too large to be sent; dropped"),
        }
    }

    /// Sends a control message: numbered, not kept in the history, lost when there is no connection.
    fn send_control(&mut self, message: Message) {
        let frame = Frame::new(self.counter.allocate(), self.id.0, self.last_received, message);
        if let (Ok(encoded), Some(link)) = (frame.encode(), &self.link) {
            link.send(encoded);
        }
    }

    /// Sends an HLA message: numbered, kept in the history, transmitted now when a connection exists.
    /// `None` when the message cannot be encoded (larger than the packet size field allows). A callback
    /// request comes with the instant its callback was pushed.
    fn send_hla(
        &mut self,
        message: Message,
        pushed_at: Option<std::time::Instant>,
    ) -> Option<SequenceNumber> {
        let sequence_number = self.counter.peek();
        let encoded = Frame::new(sequence_number, self.id.0, self.last_received, message).encode().ok()?;
        self.counter.allocate();
        self.history.push(sequence_number, encoded.clone());
        if let Some(link) = &self.link {
            match pushed_at {
                Some(pushed_at) => link.send_callback(encoded, pushed_at),
                None => link.send(encoded),
            };
        }
        Some(sequence_number)
    }

    fn on_link_event(&mut self, event: Option<LinkEvent>) {
        match event {
            Some(LinkEvent::Frame(frame)) => {
                let now = Instant::now();
                self.heart_deadline = now + self.context.config.rti_timeout_heart;
                self.stats.received(frame.encoded_len(), now.into_std());
                if let Err(detail) = self.on_frame(frame, now.into_std()) {
                    // Figure 33, FATAL-1: best-effort close, delete the session, report.
                    self.end(CloseReason::Lost(LossCause::BadMessage(detail)), None);
                }
            }
            Some(LinkEvent::Bad(detail)) => self.end(CloseReason::Lost(LossCause::BadMessage(detail)), None),
            Some(LinkEvent::Closed(reason)) => self.deactivate(InactiveCause::ConnectionClosed(reason)),
            None => self.deactivate(InactiveCause::ConnectionClosed("connection closed".to_owned())),
        }
    }

    /// A message received in MAIN at `now`. An error is a bad message in the sense of 12.13.4.7.
    fn on_frame(&mut self, frame: Frame, now: std::time::Instant) -> Result<(), String> {
        let message_type = frame.message_type();
        if frame.session_id != self.id.0 {
            return Err(format!("{message_type} with session id {:016x}", frame.session_id));
        }
        let Some(sequence_number) = frame.sequence_number else {
            return Err(format!("{message_type} with an invalid sequence number"));
        };
        if let Some(acknowledged) = frame.last_received {
            self.history.acknowledge(acknowledged);
        }
        match frame.message {
            Message::CallRequest(payload) => {
                let request = decode_call_request(&payload).map_err(|error| error.to_string())?;
                self.accept_hla(sequence_number, message_type.name())?;
                self.stats.call_received();
                if let Some(configuration) = ConnectConfiguration::of(&request) {
                    self.stats.set_configuration(configuration);
                }
                self.service_queue.push_back(ServiceEvent::Call { sequence_number, request });
            }
            Message::CallbackResponse { in_response_to, response } => {
                let response = decode_callback_response(&response).map_err(|error| error.to_string())?;
                self.accept_hla(sequence_number, message_type.name())?;
                self.stats.callback_response_received();
                if let Some(callback) = self.settle_callback(in_response_to, now) {
                    self.service_queue.push_back(ServiceEvent::CallbackResponse(callback, response));
                } else {
                    warn!(
                        session = %self.label,
                        in_response_to, "HLA_CALLBACK_RESPONSE answers no pending callback request; ignored"
                    );
                }
            }
            // The standard sets no size limit (12.13.4.5) and an oversized message is not a bad message
            // (12.13.4.7): the call is refused alone, since every call request gets a response
            // (12.13.4.6 b) 3), and the session goes on.
            Message::Oversized { message_type: MessageType::CallRequest, size, max, .. } => {
                self.accept_hla(sequence_number, message_type.name())?;
                self.stats.call_received();
                warn!(
                    session = %self.label,
                    size, max, "HLA_CALL_REQUEST larger than max_message_size dropped; the call is refused"
                );
                let response = internal_error(&format!(
                    "the HLA_CALL_REQUEST of {size} bytes exceeds the maximum message size of the RTI \
                     ({max} bytes, RID setting max_message_size); the call was not executed"
                ));
                self.service_queue.push_back(ServiceEvent::Refused { sequence_number, response });
            }
            // The answer of the federate is lost: the callback counts as failed.
            Message::Oversized { message_type: MessageType::CallbackResponse, size, max, in_response_to } => {
                self.accept_hla(sequence_number, message_type.name())?;
                self.stats.callback_response_received();
                warn!(
                    session = %self.label,
                    size, max, "HLA_CALLBACK_RESPONSE larger than max_message_size dropped; counted as a failure"
                );
                if let Some(callback) = in_response_to.and_then(|number| self.settle_callback(number, now)) {
                    let details = format!(
                        "the HLA_CALLBACK_RESPONSE of {size} bytes exceeds the maximum message size of the \
                         RTI ({max} bytes, RID setting max_message_size) and was not read"
                    );
                    let response = callback_failure("RTIinternalError", &details);
                    self.service_queue.push_back(ServiceEvent::CallbackResponse(callback, response));
                }
            }
            // 12.13.4.6 a) 5: every heartbeat gets its response.
            Message::Heartbeat => {
                self.send_control(Message::HeartbeatResponse { in_response_to: sequence_number.get() });
                self.stats.heartbeat_answered();
            }
            // Figure 31, TERMINATE: confirmed once the calls received before it are answered; a call that
            // waits for something outside the RTI is abandoned, and its response tells whether it was
            // executed.
            Message::TerminateSession => {
                self.terminating = true;
                self.stats.set_phase(SessionPhase::Closing);
                self.abandon_waiting_call();
            }
            _ => return Err(format!("{message_type} is not allowed in an established session")),
        }
        Ok(())
    }

    /// Records an HLA message of the federate as received; its number must be newer than the previous one.
    fn accept_hla(&mut self, number: SequenceNumber, message_type: &str) -> Result<(), String> {
        if let Some(last) = self.last_received
            && !number.is_newer_than(last)
        {
            return Err(format!(
                "{message_type} with sequence number {number}, not newer than the last received {last}"
            ));
        }
        self.last_received = Some(number);
        Ok(())
    }

    /// Marks the callback request numbered `in_response_to` as answered at `now` and gives its position
    /// among the callback requests of the session; `None` when no such request is pending. Older requests
    /// that were skipped stay unanswered for good and are forgotten.
    fn settle_callback(&mut self, in_response_to: u32, now: std::time::Instant) -> Option<u64> {
        let answered = SequenceNumber::new(in_response_to)?;
        if !self.unanswered.iter().any(|(number, ..)| *number == answered) {
            return None;
        }
        let mut settled = None;
        while let Some((number, position, sent_at)) = self.unanswered.pop_front() {
            if number == answered {
                self.stats.callback_answered_after(now.saturating_duration_since(sent_at));
                settled = Some(position);
                break;
            }
        }
        self.stats.set_awaiting_response(self.unanswered.len());
        settled
    }

    /// Figure 31, TERMINATE, then Figure 33, SHUTDOWN-1: confirm, close the connection, delete the session.
    fn complete_termination(&mut self) {
        self.send_control(Message::SessionTerminated);
        let link = self.link.take();
        self.end(CloseReason::Terminated, link);
    }

    /// Figure 33, ERROR-1 and INACTIVE: the connection is closed, the session stays and may be resumed.
    fn deactivate(&mut self, cause: InactiveCause) {
        debug!(session = %self.label, ?cause, "session inactive");
        if let Some(link) = self.link.take() {
            link.abort();
        }
        self.stats.detach_link();
        self.stats.set_phase(SessionPhase::Inactive);
        let now = Instant::now();
        let silent = self.stats.silent_for(now.into_std());
        self.emit(SessionEventKind::Inactive { silent, cause });
        self.purge_deadline = now + self.context.config.rti_timeout_purge;
    }

    /// Ends the session: the connection is closed (in an orderly way when `closing` is given, at once
    /// otherwise), the session is deleted and the service is notified after the event it is executing.
    fn end(&mut self, reason: CloseReason, closing: Option<Link>) {
        if self.ended {
            return;
        }
        info!(session = %self.label, %reason, "session ended");
        match &reason {
            CloseReason::Lost(LossCause::BadMessage(detail)) => {
                self.emit(SessionEventKind::ProtocolError { error: detail.clone() });
            }
            CloseReason::Lost(LossCause::ResumeFailed(status)) => {
                self.emit(SessionEventKind::Refused(Refusal::Resume { status: *status }));
            }
            _ => {}
        }
        if let Some(link) = closing {
            link.close(self.context.config.close_linger);
        }
        if let Some(link) = self.link.take() {
            link.abort();
        }
        self.stats.detach_link();
        self.stats.set_phase(SessionPhase::Closing);
        self.context.shared.mark_ended(self.id);
        self.ended = true;
        // A call that waits for something outside the RTI is abandoned: the end does not wait for it.
        self.abandon_waiting_call();
        if matches!(self.in_flight, Some((InFlight::Waiting(_), _)))
            && let Some((_, task)) = self.in_flight.take()
        {
            task.abort();
        }
        self.service_queue.clear();
        self.service_queue.push_back(ServiceEvent::Closed(reason));
    }

    fn on_timer(&mut self) {
        if self.link.is_some() {
            // Figure 31: no message for RTI_TIMEOUT_HEART, the federate is inactive (Figure 33, INACTIVE).
            self.deactivate(InactiveCause::HeartbeatTimeout);
        } else {
            // Figure 30, PURGE: the session was inactive for RTI_TIMEOUT_PURGE.
            self.end(CloseReason::Lost(LossCause::Purged), None);
        }
    }

    fn on_command(&mut self, command: SessionCommand) {
        match command {
            SessionCommand::Resume {
                stream,
                last_received_rti,
                oldest_available_federate,
                acknowledged,
                request_size,
            } => {
                self.stats.received(request_size, std::time::Instant::now());
                self.resume(stream, last_received_rti, oldest_available_federate, acknowledged);
            }
            SessionCommand::Close { ended } => {
                // As a purge (Figure 30, PURGE), with an orderly close of a connection that still exists.
                self._close_waiters.push(ended);
                let link = self.link.take();
                self.end(CloseReason::Lost(LossCause::ClosedByRti), link);
            }
        }
    }

    /// Figure 32, RESUME-2 onwards: assess the buffers, answer, send the lost messages again.
    fn resume(
        &mut self,
        stream: MessageStream,
        last_received_rti: Option<SequenceNumber>,
        oldest_available_federate: Option<SequenceNumber>,
        acknowledged: Option<SequenceNumber>,
    ) {
        // The federate has given up the previous connection, whatever it looks like from here: the session
        // was inactive in between, which is reported as it would have been had that connection been seen
        // to close.
        if let Some(previous) = self.link.take() {
            previous.abort();
            self.stats.detach_link();
            let silent = self.stats.silent_for(Instant::now().into_std());
            self.emit(SessionEventKind::Inactive { silent, cause: InactiveCause::Replaced });
        }
        self.transport = stream.kind();
        self.peer = stream.peer_addr();
        self.stats.connected(stream.kind(), stream.peer_addr(), stream.local_addr());
        // 12.13.4.4 d) 1: the federate must still hold everything this side has not received. That is
        // certain when its oldest available message is not newer than the successor of the last one
        // received here, and cannot be told when either number is missing.
        let federate_has_enough = match (self.last_received, oldest_available_federate) {
            (Some(last_received), Some(oldest)) => !oldest.is_newer_than(last_received.next()),
            _ => true,
        };
        // 12.13.4.4 d) 2: this side must still hold everything the federate has not received.
        let missing = self.history.resend_after(last_received_rti);
        let status = match (&missing, federate_has_enough) {
            (Ok(_), true) => ResumeStatus::Ok,
            (Err(HistoryError::NeverSent(_)), _) => ResumeStatus::OtherError,
            (Err(HistoryError::NotEnoughBuffered { .. }), _) | (Ok(_), false) => {
                ResumeStatus::NotEnoughBufferedMessages
            }
        };
        self.link = Some(observed_link(&self.stats, stream));
        self.send_control(Message::ResumeStatus { status, last_received_federate: self.last_received });
        let Ok(missing) = missing else {
            return self.fail_resume(status);
        };
        if status != ResumeStatus::Ok {
            return self.fail_resume(status);
        }
        for number in [acknowledged, last_received_rti].into_iter().flatten() {
            self.history.acknowledge(number);
        }
        // RESEND: original order, original sequence numbers, current acknowledgement.
        info!(session = %self.label, resent = missing.len(), "session resumed");
        let resent = missing.len();
        if let Some(link) = &self.link {
            for (_, encoded) in missing {
                let mut copy = BytesMut::from(&encoded[..]);
                set_last_received(&mut copy, self.last_received);
                link.send(copy.freeze());
            }
        }
        self.heart_deadline = Instant::now() + self.context.config.rti_timeout_heart;
        self.stats.resumed();
        self.stats.set_phase(if self.terminating { SessionPhase::Closing } else { SessionPhase::Active });
        self.emit(SessionEventKind::Resumed { resent });
    }

    /// Figure 32, RESUME-FAIL: the status was sent; close the connection and delete the session.
    fn fail_resume(&mut self, status: ResumeStatus) {
        let link = self.link.take();
        self.end(CloseReason::Lost(LossCause::ResumeFailed(status)), link);
    }
}

/// A connection of the session whose writing is counted in `stats`, which makes it the current one.
fn observed_link(stats: &Arc<SessionStats>, stream: MessageStream) -> Link {
    let observer = LinkObserver::new(stats.attach_link(), Arc::clone(stats));
    Link::spawn_observed(stream, observer)
}

fn callback_failure(exception_name: &str, details: &str) -> CallbackResponse {
    use microrti_proto::callback_response::CallbackResponse as Alternative;
    let exception = ExceptionData { exception_name: exception_name.to_owned(), details: details.to_owned() };
    CallbackResponse { callback_response: Some(Alternative::CallbackFailed(exception)) }
}

/// The response to a call abandoned because its session ends.
fn abandoned() -> CallResponse {
    internal_error("the call was abandoned: the session ends before it could be executed")
}

fn internal_error(details: &str) -> CallResponse {
    use microrti_proto::call_response::CallResponse as Alternative;
    let exception =
        ExceptionData { exception_name: "RTIinternalError".to_owned(), details: details.to_owned() };
    CallResponse { call_response: Some(Alternative::ExceptionData(exception)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_tls_handshake_is_reported_once_per_address_and_error_in_the_quiet_period() {
        let mut failures = HandshakeFailures::default();
        let start = Instant::now();
        let at = |seconds: u64| start + Duration::from_secs(seconds);
        let (here, there) = (IpAddr::from([127, 0, 0, 1]), IpAddr::from([10, 0, 0, 2]));
        let plain = || "TLS handshake: received corrupt message".to_owned();

        assert!(failures.first(here, plain(), at(0)));
        // The repeated attempts of the same client.
        assert!(!failures.first(here, plain(), at(0)));
        assert!(!failures.first(here, plain(), at(59)));
        // Another failure, another address.
        assert!(failures.first(here, "TLS handshake: received fatal alert".to_owned(), at(1)));
        assert!(failures.first(there, plain(), at(1)));
        // Once the quiet period is over, the operator is told again.
        assert!(failures.first(here, plain(), at(60)));
        assert!(!failures.first(here, plain(), at(61)));

        // Bounded: the oldest failure is forgotten first.
        let mut failures = HandshakeFailures::default();
        for number in 0..HANDSHAKE_FAILURES_KEPT as u64 + 10 {
            assert!(failures.first(here, format!("error {number}"), at(number / 10)));
            assert!(failures.reported.len() <= HANDSHAKE_FAILURES_KEPT);
        }
        assert!(failures.first(here, "error 0".to_owned(), at(8)), "forgotten");
        let last = format!("error {}", HANDSHAKE_FAILURES_KEPT + 9);
        assert!(!failures.first(here, last, at(8)), "remembered");
    }
}
