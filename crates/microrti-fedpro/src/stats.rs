//! What the RTI side knows about its sessions while it serves them: statistics, the configuration a
//! federate gave at Connect, and events for the operator. Read through [`ServerHandle`].
//!
//! # Times
//!
//! The wall-clock time of the opening of a session is taken once, as a [`SystemTime`]. Later times of the
//! session ([`SessionInfo::last_activity_at`]) are that time plus a monotonic offset ([`Instant`]): they
//! keep their order when the system clock is set, and drift from it by as much as the clock was set. The
//! durations (callback response times, queue times) are monotonic.
//!
//! # Cost
//!
//! The session task, its connection's writer task and the [`CallbackSender`] count with relaxed atomic
//! additions: no lock and no allocation per message. A few rare changes (a resume, a Connect call) take a
//! short lock of the session. Readers never block a session: they load the atomics one by one, so the
//! numbers of one [`SessionInfo`] are not taken at one single instant.
//!
//! [`ServerHandle`]: crate::server::ServerHandle
//! [`CallbackSender`]: crate::server::CallbackSender

use std::fmt;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicU8, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant, SystemTime};

use microrti_proto::{CallRequest, call_request};

use crate::config::TransportKind;
use crate::frame::{NewSessionStatus, ResumeStatus};
use crate::server::SessionId;

/// Where a session is in its life cycle, as the RTI sees it (Figures 31 to 33).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum SessionPhase {
    /// A connection carries the session.
    Active,
    /// The session has no connection (broken, or silent for `RTI_TIMEOUT_HEART`) and may be resumed until
    /// `RTI_TIMEOUT_PURGE`.
    Inactive,
    /// A new connection asked to resume the session and the session has not answered yet.
    Resuming,
    /// The session is ending: its federate asked to terminate it and calls received before are still
    /// being answered, or it has ended and the RTI service is being told.
    Closing,
}

impl SessionPhase {
    /// `active`, `inactive`, `resuming` or `closing`.
    pub const fn name(self) -> &'static str {
        match self {
            SessionPhase::Active => "active",
            SessionPhase::Inactive => "inactive",
            SessionPhase::Resuming => "resuming",
            SessionPhase::Closing => "closing",
        }
    }

    const fn code(self) -> u8 {
        match self {
            SessionPhase::Active => 0,
            SessionPhase::Inactive => 1,
            SessionPhase::Resuming => 2,
            SessionPhase::Closing => 3,
        }
    }

    const fn from_code(code: u8) -> SessionPhase {
        match code {
            0 => SessionPhase::Active,
            1 => SessionPhase::Inactive,
            2 => SessionPhase::Resuming,
            _ => SessionPhase::Closing,
        }
    }
}

impl fmt::Display for SessionPhase {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.name())
    }
}

/// Cumulative counts of a session, from its opening, over all its connections.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionCounters {
    /// Well-formed messages received from the federate, of every type.
    pub messages_received: u64,
    /// Their size in bytes, headers included (an oversized message counts with its announced size).
    pub bytes_received: u64,
    /// Messages written to a connection, of every type. A message sent again after a resume counts again.
    pub messages_sent: u64,
    /// Their size in bytes, headers included.
    pub bytes_sent: u64,
    /// `CTRL_HEARTBEAT` messages received. Only the federate sends heartbeats (12.13.4.5.3).
    pub heartbeats_received: u64,
    /// `CTRL_HEARTBEAT_RESPONSE` messages handed to the connection, one per heartbeat (12.13.4.6).
    pub heartbeat_responses_sent: u64,
    /// Successful resumes of the session on a new connection.
    pub resumes: u64,
    /// `HLA_CALL_REQUEST` messages received (oversized ones included: they are answered too).
    pub calls: u64,
    /// `HLA_CALLBACK_REQUEST` messages issued, each once, whether a connection existed or not.
    pub callbacks: u64,
    /// `HLA_CALLBACK_RESPONSE` messages received.
    pub callback_responses: u64,
}

/// What waits to go out of a session, at the time of reading.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionQueue {
    /// Callback requests pushed through the [`CallbackSender`](crate::server::CallbackSender) and not yet
    /// written to the connection: those the session has not taken yet (they wait while a call of the
    /// session executes) and those in the queue of the connection's writer. A callback taken while the
    /// session has no connection is kept for the resume and no longer counted here.
    pub callbacks_waiting: u64,
    /// Messages of every type handed to the current connection and not yet written to it (the writer
    /// writes them in batches: a batch counts until its last byte is written).
    pub messages_unwritten: u64,
    /// Their size in bytes, headers included. A callback the session has not taken yet is not encoded
    /// and has no size here.
    pub bytes_unwritten: u64,
    /// Callback requests sent whose `HLA_CALLBACK_RESPONSE` has not arrived.
    pub callbacks_awaiting_response: u64,
}

/// Cumulative durations of one kind: how many, their sum and the largest, so that a reader can take
/// averages over any interval from two readings.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct DurationTotals {
    /// Number of durations recorded.
    pub count: u64,
    /// Their sum.
    pub total: Duration,
    /// The largest one since the opening of the session.
    pub max: Duration,
}

impl DurationTotals {
    /// The mean duration; `None` when none was recorded.
    pub fn mean(&self) -> Option<Duration> {
        let nanos = self.total.as_nanos().checked_div(u128::from(self.count))?;
        Some(Duration::from_nanos(u64::try_from(nanos).unwrap_or(u64::MAX)))
    }
}

/// The configuration a federate gave with its last Connect call (4.2), whatever the outcome of the call.
///
/// A Connect without configuration gives empty texts. The data of the credentials is never kept. Each
/// text is kept up to [`ConnectConfiguration::MAX_TEXT`] bytes.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConnectConfiguration {
    /// `configurationName` of the RTI configuration.
    pub configuration_name: String,
    /// `rtiAddress` of the RTI configuration.
    pub rti_address: String,
    /// `additionalSettings` of the RTI configuration.
    pub additional_settings: String,
    /// The type of the credentials, when the call carried credentials.
    pub credentials_type: Option<String>,
}

impl ConnectConfiguration {
    /// The longest text kept, in bytes; a longer one is cut at a character boundary.
    pub const MAX_TEXT: usize = 64 * 1024;

    /// The configuration of a Connect call; `None` for every other call.
    pub fn of(request: &CallRequest) -> Option<ConnectConfiguration> {
        use call_request::CallRequest as Call;
        let (configuration, credentials) = match request.call_request.as_ref()? {
            Call::ConnectRequest(_) => (None, None),
            Call::ConnectWithCredentialsRequest(call) => (None, call.credentials.as_ref()),
            Call::ConnectWithConfigurationRequest(call) => (call.rti_configuration.as_ref(), None),
            Call::ConnectWithConfigurationAndCredentialsRequest(call) => {
                (call.rti_configuration.as_ref(), call.credentials.as_ref())
            }
            _ => return None,
        };
        let text = |select: fn(&microrti_proto::RtiConfiguration) -> &str| {
            configuration.map(|configuration| bounded(select(configuration))).unwrap_or_default()
        };
        Some(ConnectConfiguration {
            configuration_name: text(|configuration| &configuration.configuration_name),
            rti_address: text(|configuration| &configuration.rti_address),
            additional_settings: text(|configuration| &configuration.additional_settings),
            // A Connect with credentials always has a type, possibly empty.
            credentials_type: credentials.map(|credentials| bounded(&credentials.r#type)),
        })
    }
}

/// `text` cut to [`ConnectConfiguration::MAX_TEXT`] bytes at most, at a character boundary.
fn bounded(text: &str) -> String {
    let mut end = text.len().min(ConnectConfiguration::MAX_TEXT);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// One session as the RTI sees it, read by [`ServerHandle::session_infos`].
///
/// [`ServerHandle::session_infos`]: crate::server::ServerHandle::session_infos
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionInfo {
    /// The identifier of the session.
    pub id: SessionId,
    /// The transport of the current connection, or of the last one when there is none.
    pub transport: TransportKind,
    /// The address of the federate side of that connection, when the system reported it.
    pub peer: Option<SocketAddr>,
    /// The address of the RTI side of that connection, when the system reported it.
    pub local: Option<SocketAddr>,
    /// Where the session is in its life cycle.
    pub phase: SessionPhase,
    /// When the session was created (`CTRL_NEW_SESSION_STATUS` sent).
    pub opened_at: SystemTime,
    /// When the last message of the federate arrived; the opening time before the first one.
    pub last_activity_at: SystemTime,
    /// Cumulative counts.
    pub counters: SessionCounters,
    /// What waits to go out.
    pub queue: SessionQueue,
    /// Callback response times: from the moment the session hands an `HLA_CALLBACK_REQUEST` to the
    /// connection (its writer queue included) to the arrival of its `HLA_CALLBACK_RESPONSE`.
    pub callback_response_time: DurationTotals,
    /// Queue times of the callbacks: from the moment the service pushed it through the
    /// [`CallbackSender`](crate::server::CallbackSender) to the moment its `HLA_CALLBACK_REQUEST` was
    /// written to the connection. A callback taken while the session has no connection is not measured.
    pub queue_time: DurationTotals,
    /// The configuration of the last Connect call; `None` before the first one.
    pub configuration: Option<ConnectConfiguration>,
}

/// The largest durations a session recorded since the previous [`ServerHandle::take_peaks`].
///
/// [`ServerHandle::take_peaks`]: crate::server::ServerHandle::take_peaks
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionPeaks {
    /// The session.
    pub session: SessionId,
    /// The largest callback response time, zero when none was recorded.
    pub callback_response_time: Duration,
    /// The largest queue time of a callback, zero when none was recorded.
    pub queue_time: Duration,
}

/// Something about the sessions an operator should know, beyond the opening and the end of a session
/// that the RTI service learns itself. Received through [`ServerHandle::subscribe_events`].
///
/// [`ServerHandle::subscribe_events`]: crate::server::ServerHandle::subscribe_events
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct SessionEvent {
    /// When it happened.
    pub at: SystemTime,
    /// The session concerned; `None` before a session is identified.
    pub session: Option<SessionId>,
    /// The address of the federate side of the connection, when the system reported it.
    pub peer: Option<SocketAddr>,
    /// The transport of the connection.
    pub transport: TransportKind,
    /// What happened.
    pub kind: SessionEventKind,
}

/// What a [`SessionEvent`] reports.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionEventKind {
    /// The session lost its connection and became inactive (Figure 33, INACTIVE); it may be resumed.
    Inactive {
        /// Time since the last message of the federate.
        silent: Duration,
        /// Why.
        cause: InactiveCause,
    },
    /// The session was resumed on a new connection (Figure 32).
    Resumed {
        /// HLA messages sent again because the federate had not received them.
        resent: usize,
    },
    /// The TLS handshake of an incoming connection failed. The same failure from the same address is
    /// reported once a minute at most; a peer that only opens and closes connections is not reported.
    TlsHandshakeFailed {
        /// The error.
        error: String,
    },
    /// A WebSocket handshake came from a browser page whose origin the listener does not allow
    /// ([`ListenerConfig::allowed_origins`](crate::ListenerConfig::allowed_origins)); it was refused with
    /// `403 Forbidden`. The same origin from the same address is reported once a minute at most.
    OriginRefused {
        /// The origin, as the `Origin` header gave it.
        origin: String,
    },
    /// A peer broke the protocol. Inside a session this is a bad message (12.13.4.7) and the session is
    /// lost ([`LossCause::BadMessage`](crate::server::LossCause::BadMessage)); before a session is
    /// identified only the connection is dropped.
    ProtocolError {
        /// What was wrong.
        error: String,
    },
    /// A request for a new session or to resume one was refused (Figures 31 and 32).
    Refused(Refusal),
}

/// Why a session became inactive.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum InactiveCause {
    /// No message from the federate within `RTI_TIMEOUT_HEART`.
    HeartbeatTimeout,
    /// The connection broke or the federate closed it; the text describes it.
    ConnectionClosed(String),
    /// The federate resumed the session on a new connection before this side saw the previous one close:
    /// it had given that one up, so the session was inactive in between.
    Replaced,
}

/// A request refused by the RTI side of the session layer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum Refusal {
    /// `CTRL_NEW_SESSION` refused with this status.
    NewSession {
        /// The status sent to the federate.
        status: NewSessionStatus,
        /// The protocol version the federate asked for.
        protocol_version: u32,
    },
    /// `CTRL_RESUME_REQUEST` refused with this status. When the session existed, it is lost.
    Resume {
        /// The status sent to the federate.
        status: ResumeStatus,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Refusal::NewSession {
                status: NewSessionStatus::UnsupportedProtocolVersion,
                protocol_version,
            } => {
                write!(f, "new session refused: unsupported protocol version {protocol_version}")
            }
            Refusal::NewSession { status, .. } => write!(f, "new session refused: {status}"),
            Refusal::Resume { status } => write!(f, "resume refused: {status}"),
        }
    }
}

impl fmt::Display for SessionEvent {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.session {
            Some(session) => write!(f, "session {session}")?,
            None => f.write_str("connection")?,
        }
        match &self.peer {
            Some(peer) => write!(f, " from {peer} ({})", self.transport)?,
            None => write!(f, " ({})", self.transport)?,
        }
        match &self.kind {
            SessionEventKind::Inactive { silent, cause: InactiveCause::HeartbeatTimeout } => {
                write!(f, ": inactive, no message for {:.1} s", silent.as_secs_f64())
            }
            SessionEventKind::Inactive { silent, cause: InactiveCause::ConnectionClosed(detail) } => {
                write!(f, ": inactive, {detail}; last message {:.1} s ago", silent.as_secs_f64())
            }
            SessionEventKind::Inactive { silent, cause: InactiveCause::Replaced } => write!(
                f,
                ": inactive, its federate came back on a new connection; last message {:.1} s ago",
                silent.as_secs_f64()
            ),
            SessionEventKind::Resumed { resent } => write!(f, ": resumed, {resent} messages sent again"),
            SessionEventKind::TlsHandshakeFailed { error } => write!(f, ": TLS handshake failed: {error}"),
            SessionEventKind::OriginRefused { origin } => write!(f, ": WebSocket origin {origin:?} refused"),
            SessionEventKind::ProtocolError { error } => write!(f, ": protocol error: {error}"),
            SessionEventKind::Refused(refusal) => write!(f, ": {refusal}"),
        }
    }
}

/// Count, sum, maximum and resettable peak of durations, in nanoseconds.
#[derive(Debug, Default)]
struct DurationAccumulator {
    count: AtomicU64,
    total: AtomicU64,
    max: AtomicU64,
    peak: AtomicU64,
}

impl DurationAccumulator {
    fn record(&self, duration: Duration) {
        let nanos = u64::try_from(duration.as_nanos()).unwrap_or(u64::MAX);
        // 2^64 nanoseconds are more than 500 years.
        self.total.fetch_add(nanos, Ordering::Relaxed);
        self.count.fetch_add(1, Ordering::Relaxed);
        self.max.fetch_max(nanos, Ordering::Relaxed);
        self.peak.fetch_max(nanos, Ordering::Relaxed);
    }

    fn totals(&self) -> DurationTotals {
        DurationTotals {
            count: self.count.load(Ordering::Relaxed),
            total: Duration::from_nanos(self.total.load(Ordering::Relaxed)),
            max: Duration::from_nanos(self.max.load(Ordering::Relaxed)),
        }
    }

    fn take_peak(&self) -> Duration {
        Duration::from_nanos(self.peak.swap(0, Ordering::Relaxed))
    }
}

/// The connection that carries a session, or carried it last.
#[derive(Debug, Clone, Copy)]
struct Connection {
    transport: TransportKind,
    peer: Option<SocketAddr>,
    local: Option<SocketAddr>,
}

fn add(counter: &AtomicU64, value: u64) {
    counter.fetch_add(value, Ordering::Relaxed);
}

fn get(counter: &AtomicU64) -> u64 {
    counter.load(Ordering::Relaxed)
}

/// The live statistics of one session, shared by its task, its connection's writer and its callback
/// senders. One writer per counter, except where said.
pub(crate) struct SessionStats {
    id: SessionId,
    opened_at: SystemTime,
    origin: Instant,
    /// Nanoseconds from `origin` to the last message of the federate.
    last_activity: AtomicU64,
    phase: AtomicU8,
    connection: Mutex<Connection>,
    configuration: Mutex<Option<ConnectConfiguration>>,
    messages_received: AtomicU64,
    bytes_received: AtomicU64,
    /// Written by the writer tasks of the session's connections.
    messages_sent: AtomicU64,
    /// Written by the writer tasks of the session's connections.
    bytes_sent: AtomicU64,
    heartbeats_received: AtomicU64,
    heartbeat_responses_sent: AtomicU64,
    resumes: AtomicU64,
    calls: AtomicU64,
    callbacks: AtomicU64,
    callback_responses: AtomicU64,
    /// Callbacks pushed through a sender and not yet taken by the session: increased by the senders,
    /// decreased by the session.
    callbacks_untaken: AtomicU64,
    callbacks_awaiting_response: AtomicU64,
    /// The counters of the current connection; `None` while there is none.
    link: Mutex<Option<Arc<LinkCounters>>>,
    callback_response_time: DurationAccumulator,
    /// Written by the writer tasks of the session's connections.
    queue_time: DurationAccumulator,
}

impl fmt::Debug for SessionStats {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionStats").field("id", &self.id).finish_non_exhaustive()
    }
}

impl SessionStats {
    pub(crate) fn new(
        id: SessionId,
        transport: TransportKind,
        peer: Option<SocketAddr>,
        local: Option<SocketAddr>,
    ) -> SessionStats {
        SessionStats {
            id,
            opened_at: SystemTime::now(),
            origin: Instant::now(),
            last_activity: AtomicU64::new(0),
            phase: AtomicU8::new(SessionPhase::Active.code()),
            connection: Mutex::new(Connection { transport, peer, local }),
            configuration: Mutex::new(None),
            messages_received: AtomicU64::new(0),
            bytes_received: AtomicU64::new(0),
            messages_sent: AtomicU64::new(0),
            bytes_sent: AtomicU64::new(0),
            heartbeats_received: AtomicU64::new(0),
            heartbeat_responses_sent: AtomicU64::new(0),
            resumes: AtomicU64::new(0),
            calls: AtomicU64::new(0),
            callbacks: AtomicU64::new(0),
            callback_responses: AtomicU64::new(0),
            callbacks_untaken: AtomicU64::new(0),
            callbacks_awaiting_response: AtomicU64::new(0),
            link: Mutex::new(None),
            callback_response_time: DurationAccumulator::default(),
            queue_time: DurationAccumulator::default(),
        }
    }

    pub(crate) fn id(&self) -> SessionId {
        self.id
    }

    /// A message of `bytes` bytes arrived from the federate at `at`.
    pub(crate) fn received(&self, bytes: usize, at: Instant) {
        add(&self.messages_received, 1);
        add(&self.bytes_received, bytes as u64);
        let offset = u64::try_from(at.saturating_duration_since(self.origin).as_nanos()).unwrap_or(u64::MAX);
        self.last_activity.store(offset, Ordering::Relaxed);
    }

    /// Time from the last message of the federate (the opening before the first one) to `now`.
    pub(crate) fn silent_for(&self, now: Instant) -> Duration {
        let last = self.origin + Duration::from_nanos(self.last_activity.load(Ordering::Relaxed));
        now.saturating_duration_since(last)
    }

    pub(crate) fn heartbeat_answered(&self) {
        add(&self.heartbeats_received, 1);
        add(&self.heartbeat_responses_sent, 1);
    }

    pub(crate) fn call_received(&self) {
        add(&self.calls, 1);
    }

    pub(crate) fn callback_response_received(&self) {
        add(&self.callback_responses, 1);
    }

    pub(crate) fn callback_issued(&self) {
        add(&self.callbacks, 1);
    }

    pub(crate) fn resumed(&self) {
        add(&self.resumes, 1);
    }

    /// Records the connection that now carries the session, before the outcome of a resume is known.
    pub(crate) fn connected(
        &self,
        transport: TransportKind,
        peer: Option<SocketAddr>,
        local: Option<SocketAddr>,
    ) {
        *self.connection.lock().unwrap_or_else(PoisonError::into_inner) =
            Connection { transport, peer, local };
    }

    pub(crate) fn set_phase(&self, phase: SessionPhase) {
        self.phase.store(phase.code(), Ordering::Relaxed);
    }

    /// Marks the session as resuming unless it is closing.
    pub(crate) fn mark_resuming(&self) {
        let resuming = SessionPhase::Resuming.code();
        let mut phase = self.phase.load(Ordering::Relaxed);
        while phase != SessionPhase::Closing.code() {
            match self.phase.compare_exchange_weak(phase, resuming, Ordering::Relaxed, Ordering::Relaxed) {
                Ok(_) => break,
                Err(actual) => phase = actual,
            }
        }
    }

    pub(crate) fn set_configuration(&self, configuration: ConnectConfiguration) {
        *self.configuration.lock().unwrap_or_else(PoisonError::into_inner) = Some(configuration);
    }

    /// A sender is about to queue a callback.
    pub(crate) fn callback_pushed(&self) {
        add(&self.callbacks_untaken, 1);
    }

    /// A sender could not queue the callback it announced.
    pub(crate) fn callback_push_failed(&self) {
        self.callbacks_untaken.fetch_sub(1, Ordering::Relaxed);
    }

    /// The session took a queued callback.
    pub(crate) fn callback_taken(&self) {
        self.callbacks_untaken.fetch_sub(1, Ordering::Relaxed);
    }

    pub(crate) fn set_awaiting_response(&self, count: usize) {
        self.callbacks_awaiting_response.store(count as u64, Ordering::Relaxed);
    }

    pub(crate) fn callback_answered_after(&self, elapsed: Duration) {
        self.callback_response_time.record(elapsed);
    }

    /// Counters for a new connection of the session, which become the current ones.
    pub(crate) fn attach_link(&self) -> Arc<LinkCounters> {
        let counters = Arc::new(LinkCounters::default());
        *self.link.lock().unwrap_or_else(PoisonError::into_inner) = Some(Arc::clone(&counters));
        counters
    }

    /// The session no longer has a connection.
    pub(crate) fn detach_link(&self) {
        *self.link.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub(crate) fn info(&self) -> SessionInfo {
        let connection = *self.connection.lock().unwrap_or_else(PoisonError::into_inner);
        let configuration = self.configuration.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let link = self.link.lock().unwrap_or_else(PoisonError::into_inner).clone();
        let unwritten = link.map(|link| link.unwritten()).unwrap_or_default();
        let last_activity = Duration::from_nanos(self.last_activity.load(Ordering::Relaxed));
        // Never below zero: the session takes a callback after its sender counted it.
        let untaken = get(&self.callbacks_untaken);
        SessionInfo {
            id: self.id,
            transport: connection.transport,
            peer: connection.peer,
            local: connection.local,
            phase: SessionPhase::from_code(self.phase.load(Ordering::Relaxed)),
            opened_at: self.opened_at,
            last_activity_at: self.opened_at + last_activity,
            counters: SessionCounters {
                messages_received: get(&self.messages_received),
                bytes_received: get(&self.bytes_received),
                messages_sent: get(&self.messages_sent),
                bytes_sent: get(&self.bytes_sent),
                heartbeats_received: get(&self.heartbeats_received),
                heartbeat_responses_sent: get(&self.heartbeat_responses_sent),
                resumes: get(&self.resumes),
                calls: get(&self.calls),
                callbacks: get(&self.callbacks),
                callback_responses: get(&self.callback_responses),
            },
            queue: SessionQueue {
                callbacks_waiting: untaken + unwritten.callbacks,
                messages_unwritten: unwritten.messages,
                bytes_unwritten: unwritten.bytes,
                callbacks_awaiting_response: get(&self.callbacks_awaiting_response),
            },
            callback_response_time: self.callback_response_time.totals(),
            queue_time: self.queue_time.totals(),
            configuration,
        }
    }

    pub(crate) fn take_peaks(&self) -> SessionPeaks {
        SessionPeaks {
            session: self.id,
            callback_response_time: self.callback_response_time.take_peak(),
            queue_time: self.queue_time.take_peak(),
        }
    }
}

/// What one connection was given to write and what it wrote.
#[derive(Debug, Default)]
pub(crate) struct LinkCounters {
    /// Written by the session task.
    handed_messages: AtomicU64,
    handed_bytes: AtomicU64,
    handed_callbacks: AtomicU64,
    /// Written by the writer task.
    written_messages: AtomicU64,
    written_bytes: AtomicU64,
    written_callbacks: AtomicU64,
}

#[derive(Debug, Default, Clone, Copy)]
struct Unwritten {
    messages: u64,
    bytes: u64,
    callbacks: u64,
}

impl LinkCounters {
    fn unwritten(&self) -> Unwritten {
        // What was written is read first: it never exceeds what was handed over before.
        let written = (get(&self.written_messages), get(&self.written_bytes), get(&self.written_callbacks));
        Unwritten {
            messages: get(&self.handed_messages).saturating_sub(written.0),
            bytes: get(&self.handed_bytes).saturating_sub(written.1),
            callbacks: get(&self.handed_callbacks).saturating_sub(written.2),
        }
    }
}

/// How a connection of a session reports what it is given and what it writes.
#[derive(Debug, Clone)]
pub(crate) struct LinkObserver {
    link: Arc<LinkCounters>,
    session: Arc<SessionStats>,
}

impl LinkObserver {
    pub(crate) fn new(link: Arc<LinkCounters>, session: Arc<SessionStats>) -> LinkObserver {
        LinkObserver { link, session }
    }

    /// A message is about to be queued for writing.
    pub(crate) fn handing(&self, bytes: usize, callback: bool) {
        add(&self.link.handed_messages, 1);
        add(&self.link.handed_bytes, bytes as u64);
        if callback {
            add(&self.link.handed_callbacks, 1);
        }
    }

    /// The message announced by [`LinkObserver::handing`] could not be queued.
    pub(crate) fn not_handed(&self, bytes: usize, callback: bool) {
        self.link.handed_messages.fetch_sub(1, Ordering::Relaxed);
        self.link.handed_bytes.fetch_sub(bytes as u64, Ordering::Relaxed);
        if callback {
            self.link.handed_callbacks.fetch_sub(1, Ordering::Relaxed);
        }
    }

    /// A batch was written at `now`: `messages` messages of `bytes` bytes in all, among which callback
    /// requests pushed at the instants `callbacks`.
    pub(crate) fn written(&self, messages: usize, bytes: u64, callbacks: &[Instant], now: Instant) {
        add(&self.link.written_messages, messages as u64);
        add(&self.link.written_bytes, bytes);
        add(&self.link.written_callbacks, callbacks.len() as u64);
        add(&self.session.messages_sent, messages as u64);
        add(&self.session.bytes_sent, bytes);
        for pushed_at in callbacks {
            self.session.queue_time.record(now.saturating_duration_since(*pushed_at));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use microrti_proto::{ConnectWithConfigurationAndCredentialsRequest, Credentials, RtiConfiguration};

    #[test]
    fn durations_add_up_and_the_peak_resets_when_taken() {
        let accumulator = DurationAccumulator::default();
        assert_eq!(accumulator.totals().mean(), None);
        accumulator.record(Duration::from_millis(3));
        accumulator.record(Duration::from_millis(7));
        let totals = accumulator.totals();
        assert_eq!(totals.count, 2);
        assert_eq!(totals.total, Duration::from_millis(10));
        assert_eq!(totals.max, Duration::from_millis(7));
        assert_eq!(totals.mean(), Some(Duration::from_millis(5)));
        assert_eq!(accumulator.take_peak(), Duration::from_millis(7));
        assert_eq!(accumulator.take_peak(), Duration::ZERO);
        accumulator.record(Duration::from_millis(2));
        assert_eq!(accumulator.take_peak(), Duration::from_millis(2));
        assert_eq!(accumulator.totals().max, Duration::from_millis(7), "the maximum is cumulative");
    }

    #[test]
    fn a_connect_call_gives_its_configuration_without_the_credential_data() {
        let call = ConnectWithConfigurationAndCredentialsRequest {
            rti_configuration: Some(RtiConfiguration {
                configuration_name: "lab".to_owned(),
                rti_address: "tcp://rti:15164".to_owned(),
                additional_settings: "FED_INT_HEART=5".to_owned(),
            }),
            credentials: Some(Credentials {
                r#type: "HLAplainTextPassword".to_owned(),
                data: bytes::Bytes::from_static(b"secret"),
            }),
        };
        let request = CallRequest {
            call_request: Some(call_request::CallRequest::ConnectWithConfigurationAndCredentialsRequest(
                call,
            )),
        };
        let configuration = ConnectConfiguration::of(&request).expect("a Connect call");
        assert_eq!(configuration.configuration_name, "lab");
        assert_eq!(configuration.rti_address, "tcp://rti:15164");
        assert_eq!(configuration.additional_settings, "FED_INT_HEART=5");
        assert_eq!(configuration.credentials_type.as_deref(), Some("HLAplainTextPassword"));
        assert!(!format!("{configuration:?}").contains("secret"));

        let plain =
            CallRequest { call_request: Some(call_request::CallRequest::ConnectRequest(Default::default())) };
        assert_eq!(ConnectConfiguration::of(&plain), Some(ConnectConfiguration::default()));
        let other = CallRequest {
            call_request: Some(call_request::CallRequest::DisconnectRequest(Default::default())),
        };
        assert_eq!(ConnectConfiguration::of(&other), None);
        assert_eq!(ConnectConfiguration::of(&CallRequest::default()), None);
    }

    #[test]
    fn long_texts_are_cut_at_a_character_boundary() {
        let text = "é".repeat(ConnectConfiguration::MAX_TEXT);
        let kept = bounded(&text);
        assert!(kept.len() <= ConnectConfiguration::MAX_TEXT);
        assert!(kept.len() > ConnectConfiguration::MAX_TEXT - 2);
        assert!(kept.chars().all(|character| character == 'é'));
        assert_eq!(bounded("short"), "short");
    }
}
