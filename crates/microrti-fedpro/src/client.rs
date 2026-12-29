//! The federate side of a Federate Protocol session (IEEE 1516.1-2025, 12.13.4).
//!
//! [`ClientSession::connect`] opens the transport, creates a session and returns a handle for calls plus
//! the stream of callbacks. A background task then runs the federate state machine of Figures 27 to 29:
//!
//! * **MAIN.** Calls are sent as `HLA_CALL_REQUEST` and matched with their `HLA_CALL_RESPONSE` through the
//!   in-response-to field; any number may be in flight. Callback requests are handed to the consumer one
//!   at a time, each answered with `HLA_CALLBACK_RESPONSE` before the next one is delivered
//!   (12.13.4.6 b) 7). A heartbeat is sent when nothing was sent for `FED_INT_HEART`.
//! * **Resume.** When the connection breaks, or the RTI stays silent for `FED_TIMEOUT_HEART`, the session
//!   reconnects and sends `CTRL_RESUME_REQUEST`; on success the HLA messages the RTI has not received are
//!   sent again, in order and with their original sequence numbers. Calls issued meanwhile are buffered
//!   and pending calls stay pending. The session is given up after `FED_TIMEOUT_RECONNECT`.
//! * **Shutdown.** [`ClientSession::terminate`] sends `CTRL_TERMINATE_SESSION`, waits for
//!   `CTRL_SESSION_TERMINATED` and closes the connection.
//! * **Fatal error.** A bad message, a refused resume or an expired time limit ends the session: the
//!   connection is closed, pending calls fail with the reason and the state becomes
//!   [`SessionState::Lost`].
//! * **Oversized messages.** An `HLA_CALL_RESPONSE` larger than `max_message_size` is read to its end
//!   without being kept and its call fails with [`FedProError::MessageTooLarge`]; the session goes on.
//!   An oversized `HLA_CALLBACK_REQUEST` ends the session with that error, since the callback would be
//!   lost without the federate knowing.

use std::collections::{BTreeMap, VecDeque};
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Bytes, BytesMut};
use microrti_proto::{
    CallRequest, CallResponse, CallbackRequest, CallbackResponse, CallbackSucceeded, ExceptionData,
};
use tokio::sync::{broadcast, mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;
use tracing::{debug, warn};

use crate::blocking;
use crate::config::ClientConfig;
use crate::error::FedProError;
use crate::frame::{
    Frame, Message, MessageType, NO_SESSION_ID, NewSessionStatus, PROTOCOL_VERSION, ResumeStatus,
    decode_call_response, decode_callback_request, set_last_received,
};
use crate::history::HistoryBuffer;
use crate::link::{Link, LinkEvent};
use crate::seq::{SequenceCounter, SequenceNumber};
use crate::transport::MessageStream;

/// Exception name reported to the RTI when a callback is dropped without an answer.
const DROPPED_CALLBACK_EXCEPTION: &str = "FederateInternalError";

/// How long an orderly closed connection may take to deliver its last messages.
const CLOSE_LINGER: Duration = Duration::from_secs(1);

/// Life-cycle state of a federate session, as seen through [`ClientSession::state`].
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum SessionState {
    /// The session is established and its connection is up.
    Connected,
    /// A connection fault occurred; the session is trying to reconnect and resume.
    Reconnecting,
    /// The session was resumed on a new connection and all lost messages were sent again.
    Resumed,
    /// The session was terminated on request.
    Terminated,
    /// The session is lost for good; the error says why.
    Lost(FedProError),
}

impl SessionState {
    /// `true` while calls can still succeed: connected, reconnecting or resumed.
    pub fn is_active(&self) -> bool {
        matches!(self, SessionState::Connected | SessionState::Reconnecting | SessionState::Resumed)
    }

    /// `true` when the connection to the RTI is up.
    pub fn is_connected(&self) -> bool {
        matches!(self, SessionState::Connected | SessionState::Resumed)
    }

    /// The error calls fail with in this state, `None` while the session is active.
    fn closing_error(&self) -> Option<FedProError> {
        match self {
            SessionState::Terminated => Some(FedProError::Closed),
            SessionState::Lost(reason) => Some(reason.clone()),
            _ => None,
        }
    }
}

type CallResult = Result<CallResponse, FedProError>;

enum Command {
    Call { payload: Bytes, reply: oneshot::Sender<CallResult> },
    Terminate { reply: oneshot::Sender<Result<(), FedProError>> },
    HandleDropped,
}

struct Answer {
    in_response_to: SequenceNumber,
    response: CallbackResponse,
}

struct Inner {
    session_id: u64,
    commands: mpsc::UnboundedSender<Command>,
    state: watch::Receiver<SessionState>,
    events: broadcast::Sender<SessionState>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::HandleDropped);
    }
}

/// Handle of a federate session. Cloning gives another handle of the same session; when the last handle
/// is dropped the session is terminated in the background.
#[derive(Clone)]
pub struct ClientSession {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for ClientSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ClientSession")
            .field("session_id", &format_args!("{:#018x}", self.inner.session_id))
            .field("state", &*self.inner.state.borrow())
            .finish()
    }
}

impl ClientSession {
    /// Connects to the RTI and establishes a session with protocol version 1 (Figure 27).
    ///
    /// Fails when the connection cannot be established, when the RTI refuses the session
    /// ([`FedProError::SessionRefused`]) or when it answers with anything but a new session status with a
    /// valid header (session identifier and sequence number, 12.13.4.6 a) 8).
    pub async fn connect(config: ClientConfig) -> Result<(ClientSession, CallbackStream), FedProError> {
        ClientSession::connect_numbered_from(config, SequenceNumber::ZERO).await
    }

    /// [`ClientSession::connect`] with the first sequence number of the federate given: 12.13.4.5 leaves
    /// it open, and the tests of the wrap-around after `2^31 - 1` start close to it.
    pub(crate) async fn connect_numbered_from(
        config: ClientConfig,
        first: SequenceNumber,
    ) -> Result<(ClientSession, CallbackStream), FedProError> {
        config.validate()?;
        let (stream, session_id, counter) = start_session(&config, first).await?;
        let (command_tx, command_rx) = mpsc::unbounded_channel();
        let (answer_tx, answer_rx) = mpsc::unbounded_channel();
        let (callback_tx, callback_rx) = mpsc::unbounded_channel();
        let progress = Arc::new(CallbackProgress::default());
        let (state_tx, state_rx) = watch::channel(SessionState::Connected);
        let (event_tx, _) = broadcast::channel(64);
        let now = Instant::now();
        let actor = Actor {
            history: HistoryBuffer::new(config.history_limit),
            config,
            session_id,
            commands: command_rx,
            commands_closed: false,
            answers: answer_rx,
            answers_tx: answer_tx,
            callbacks: Some(callback_tx),
            progress: progress.clone(),
            state: state_tx,
            events: event_tx.clone(),
            counter,
            last_received: None,
            pending: BTreeMap::new(),
            callback_queue: VecDeque::new(),
            callback_outstanding: None,
            link: Some(Link::spawn(stream)),
            connecting: None,
            phase: Phase::Main,
            last_sent: now,
            last_heard: now,
            finished: false,
        };
        tokio::spawn(actor.run());
        let inner = Inner { session_id, commands: command_tx, state: state_rx, events: event_tx };
        let callbacks = CallbackStream { receiver: callback_rx, taken: 0, progress };
        Ok((ClientSession { inner: Arc::new(inner) }, callbacks))
    }

    /// The session identifier the RTI assigned.
    pub fn session_id(&self) -> u64 {
        self.inner.session_id
    }

    /// Performs one HLA service call and waits for its response.
    ///
    /// Calls may be issued concurrently. A call issued while the session is reconnecting is buffered and
    /// sent after the resume. When the session ends before the response arrives the call fails with the
    /// reason: [`FedProError::Closed`] after a termination, the cause of the loss otherwise.
    pub async fn call(&self, request: CallRequest) -> Result<CallResponse, FedProError> {
        self.start_call(&request).wait().await
    }

    /// Sends one HLA service call and returns at once; the response is awaited through the result.
    pub fn start_call(&self, request: &CallRequest) -> PendingCall {
        let (reply, receiver) = oneshot::channel();
        let payload = Bytes::from(microrti_proto::Message::encode_to_vec(request));
        if let Err(mpsc::error::SendError(Command::Call { reply, .. })) =
            self.inner.commands.send(Command::Call { payload, reply })
        {
            let _ = reply.send(Err(self.closing_error()));
        }
        PendingCall { receiver, state: self.inner.state.clone() }
    }

    /// Terminates the session: `CTRL_TERMINATE_SESSION`, wait for `CTRL_SESSION_TERMINATED`, close
    /// (Figure 29). Calls still pending at that point fail with [`FedProError::Closed`].
    ///
    /// Returns an error when the termination could not be confirmed by the RTI (connection fault, bad
    /// message, time-out, or the session was disconnected); the session is over in every case.
    pub async fn terminate(&self) -> Result<(), FedProError> {
        let (reply, receiver) = oneshot::channel();
        if self.inner.commands.send(Command::Terminate { reply }).is_err() {
            return self.termination_result();
        }
        match receiver.await {
            Ok(result) => result,
            Err(_) => self.termination_result(),
        }
    }

    fn termination_result(&self) -> Result<(), FedProError> {
        match &*self.inner.state.borrow() {
            SessionState::Lost(reason) => Err(reason.clone()),
            _ => Ok(()),
        }
    }

    fn closing_error(&self) -> FedProError {
        self.inner.state.borrow().closing_error().unwrap_or(FedProError::Closed)
    }

    /// The current state of the session.
    pub fn state(&self) -> SessionState {
        self.inner.state.borrow().clone()
    }

    /// Subscribes to the state changes that happen from now on, each reported once and in order.
    pub fn subscribe(&self) -> StateEvents {
        let receiver = self.inner.events.subscribe();
        let finished = !self.inner.state.borrow().is_active();
        StateEvents { receiver, finished }
    }

    /// Waits until the session is over and returns its final state ([`SessionState::Terminated`] or
    /// [`SessionState::Lost`]).
    pub async fn closed(&self) -> SessionState {
        let mut state = self.inner.state.clone();
        match state.wait_for(|state| !state.is_active()).await {
            Ok(state) => state.clone(),
            Err(_) => SessionState::Lost(FedProError::Closed),
        }
    }
}

/// The state changes of a session, from [`ClientSession::subscribe`].
#[derive(Debug)]
pub struct StateEvents {
    receiver: broadcast::Receiver<SessionState>,
    /// The final state was reported (or the session was already over when subscribing).
    finished: bool,
}

impl StateEvents {
    /// The next state change; `None` once the final state ([`SessionState::Terminated`] or
    /// [`SessionState::Lost`]) was reported.
    ///
    /// A subscriber that falls more than 64 changes behind misses the oldest ones.
    pub async fn next(&mut self) -> Option<SessionState> {
        if self.finished {
            return None;
        }
        loop {
            match self.receiver.recv().await {
                Ok(state) => {
                    self.finished = !state.is_active();
                    return Some(state);
                }
                Err(broadcast::error::RecvError::Lagged(_)) => {}
                Err(broadcast::error::RecvError::Closed) => {
                    self.finished = true;
                    return None;
                }
            }
        }
    }
}

/// A call that was sent and whose response is awaited.
#[derive(Debug)]
pub struct PendingCall {
    receiver: oneshot::Receiver<CallResult>,
    state: watch::Receiver<SessionState>,
}

impl PendingCall {
    fn interrupted(state: &watch::Receiver<SessionState>) -> FedProError {
        state.borrow().closing_error().unwrap_or(FedProError::Closed)
    }

    /// Waits for the response.
    pub async fn wait(self) -> Result<CallResponse, FedProError> {
        match self.receiver.await {
            Ok(result) => result,
            Err(_) => Err(PendingCall::interrupted(&self.state)),
        }
    }

    /// Waits for the response on the current thread. Must not be used inside an asynchronous task.
    pub fn wait_blocking(self) -> Result<CallResponse, FedProError> {
        let result = if blocking::thread_is_ending() {
            blocking::block_until(None, self.receiver).and_then(Result::ok)
        } else {
            self.receiver.blocking_recv().ok()
        };
        result.unwrap_or_else(|| Err(PendingCall::interrupted(&self.state)))
    }
}

/// How far a session is with its callbacks. The session task hands over one callback at a time and needs a
/// moment to do it after the answer to the previous one: these counts, which only grow, tell a consumer that
/// has no time to wait whether a callback is on its way to the stream or there is none.
#[derive(Debug, Default)]
struct CallbackProgress {
    /// Callbacks the session received, each counted before it can reach the stream.
    received: AtomicU64,
    /// Callbacks answered, each counted before its answer reaches the session task.
    answered: AtomicU64,
}

/// The callback requests of a session, in the order the RTI sent them.
///
/// The session delivers one callback at a time: the next one becomes available once the previous one was
/// answered through its [`Callback`] (12.13.4.6 b) 7). The stream ends when the session is over.
#[derive(Debug)]
pub struct CallbackStream {
    receiver: mpsc::UnboundedReceiver<Callback>,
    /// Callbacks taken from this stream.
    taken: u64,
    progress: Arc<CallbackProgress>,
}

impl CallbackStream {
    /// The next callback request; `None` when the session is over.
    pub async fn next(&mut self) -> Option<Callback> {
        std::future::poll_fn(|context| self.poll_take(context)).await
    }

    /// The next callback request if one is ready.
    pub fn try_next(&mut self) -> Option<Callback> {
        self.try_take().ok()
    }

    /// [`CallbackStream::try_next`] that tells a stream without a callback from one that ended.
    pub(crate) fn try_take(&mut self) -> Result<Callback, mpsc::error::TryRecvError> {
        let callback = self.receiver.try_recv()?;
        self.taken += 1;
        Ok(callback)
    }

    /// Whether [`CallbackStream::next`] is certain to end without anything more from the RTI: the session
    /// received a callback that was not taken yet, and nothing but its own task keeps it from the stream,
    /// since every callback taken was answered.
    pub(crate) fn is_next_on_its_way(&self) -> bool {
        self.progress.received.load(Ordering::Acquire) > self.taken
            && self.progress.answered.load(Ordering::Acquire) == self.taken
    }

    fn poll_take(&mut self, context: &mut Context<'_>) -> Poll<Option<Callback>> {
        let next = self.receiver.poll_recv(context);
        if let Poll::Ready(Some(_)) = &next {
            self.taken += 1;
        }
        next
    }
}

impl futures_util::Stream for CallbackStream {
    type Item = Callback;

    fn poll_next(mut self: Pin<&mut Self>, context: &mut Context<'_>) -> Poll<Option<Callback>> {
        self.poll_take(context)
    }
}

/// One callback request together with the means to answer it.
#[derive(Debug)]
pub struct Callback {
    /// The callback request sent by the RTI.
    pub request: CallbackRequest,
    /// Answers the request; see [`CallbackResponder`].
    pub responder: CallbackResponder,
}

impl Callback {
    /// Reports that the callback was processed; the session sends the `HLA_CALLBACK_RESPONSE`.
    pub fn succeed(self) {
        self.responder.succeed();
    }

    /// Reports that the callback failed with the given exception.
    pub fn fail(self, exception_name: impl Into<String>, details: impl Into<String>) {
        self.responder.fail(exception_name, details);
    }

    /// Separates the request from its responder.
    pub fn into_parts(self) -> (CallbackRequest, CallbackResponder) {
        (self.request, self.responder)
    }
}

/// Answers one callback request. Dropping it without an answer reports a failure to the RTI, so that
/// every callback request gets its response (12.13.4.6 b) 5).
#[derive(Debug)]
pub struct CallbackResponder {
    in_response_to: SequenceNumber,
    answers: Option<mpsc::UnboundedSender<Answer>>,
    progress: Arc<CallbackProgress>,
}

impl CallbackResponder {
    /// Sequence number of the callback request this responder answers.
    pub fn in_response_to(&self) -> SequenceNumber {
        self.in_response_to
    }

    /// Answers with success.
    pub fn succeed(self) {
        use microrti_proto::callback_response::CallbackResponse as Alternative;
        self.respond(CallbackResponse {
            callback_response: Some(Alternative::CallbackSucceeded(CallbackSucceeded {})),
        });
    }

    /// Answers with a failure: the name of the exception and a description.
    pub fn fail(self, exception_name: impl Into<String>, details: impl Into<String>) {
        use microrti_proto::callback_response::CallbackResponse as Alternative;
        let exception = ExceptionData { exception_name: exception_name.into(), details: details.into() };
        self.respond(CallbackResponse { callback_response: Some(Alternative::CallbackFailed(exception)) });
    }

    /// Answers with a ready-made response.
    pub fn respond(mut self, response: CallbackResponse) {
        self.send(response);
    }

    fn send(&mut self, response: CallbackResponse) {
        if let Some(answers) = self.answers.take() {
            self.progress.answered.fetch_add(1, Ordering::Release);
            let _ = answers.send(Answer { in_response_to: self.in_response_to, response });
        }
    }
}

impl Drop for CallbackResponder {
    fn drop(&mut self) {
        if self.answers.is_some() {
            use microrti_proto::callback_response::CallbackResponse as Alternative;
            let exception = ExceptionData {
                exception_name: DROPPED_CALLBACK_EXCEPTION.to_owned(),
                details: "the callback was dropped without a response".to_owned(),
            };
            self.send(CallbackResponse { callback_response: Some(Alternative::CallbackFailed(exception)) });
        }
    }
}

/// Session start-up (Figure 27, INIT-1 to INIT-3): returns the connection, the session identifier and
/// the federate's sequence counter.
async fn start_session(
    config: &ClientConfig,
    first: SequenceNumber,
) -> Result<(MessageStream, u64, SequenceCounter), FedProError> {
    let mut attempts = 0u32;
    let mut last_error = FedProError::Transport("the session could not be started".to_owned());
    'connect: loop {
        // INIT-1: a connection that cannot be established is fatal.
        attempts += 1;
        if attempts > config.startup_attempts {
            return Err(last_error);
        }
        let connecting = MessageStream::connect(&config.endpoint, config.max_message_size);
        let mut stream = match tokio::time::timeout(config.connect_timeout, connecting).await {
            Ok(stream) => stream?,
            Err(_) => {
                return Err(FedProError::Timeout(format!(
                    "no connection to {} within {:?}",
                    config.endpoint, config.connect_timeout
                )));
            }
        };
        let mut counter = SequenceCounter::starting_at(first);
        let mut requests = 0u32;
        loop {
            // INIT-2: request the session; a broken connection leads back to INIT-1.
            requests += 1;
            if requests > config.startup_attempts {
                return Err(FedProError::Timeout(format!(
                    "no CTRL_NEW_SESSION_STATUS from {} within {:?}",
                    config.endpoint, config.new_session_timeout
                )));
            }
            let request = Frame::new(
                counter.allocate(),
                NO_SESSION_ID,
                None,
                Message::NewSession { protocol_version: PROTOCOL_VERSION },
            );
            if let Err(error) = stream.send(request.encode()?).await {
                last_error = error;
                continue 'connect;
            }
            // INIT-3: wait for the status; a time-out leads back to INIT-2.
            let frame = match tokio::time::timeout(config.new_session_timeout, stream.recv()).await {
                Err(_) => continue,
                Ok(Ok(Some(frame))) => frame,
                Ok(Ok(None)) => {
                    last_error =
                        FedProError::Transport("connection closed by the RTI during session start".into());
                    continue 'connect;
                }
                Ok(Err(error @ FedProError::Protocol(_))) => return Err(error),
                Ok(Err(error)) => {
                    last_error = error;
                    continue 'connect;
                }
            };
            return match frame.message {
                Message::NewSessionStatus { status: NewSessionStatus::Success } => {
                    if frame.session_id == NO_SESSION_ID {
                        Err(FedProError::Protocol(
                            "CTRL_NEW_SESSION_STATUS reports success without a session id".into(),
                        ))
                    } else if frame.sequence_number.is_none() {
                        // 12.13.4.6 a) 8: only CTRL_NEW_SESSION is exempt from the sequence number check.
                        Err(FedProError::Protocol(
                            "CTRL_NEW_SESSION_STATUS with an invalid sequence number".into(),
                        ))
                    } else {
                        Ok((stream, frame.session_id, counter))
                    }
                }
                Message::NewSessionStatus { status } => Err(FedProError::SessionRefused(status)),
                other => Err(FedProError::Protocol(format!(
                    "{} received while waiting for CTRL_NEW_SESSION_STATUS",
                    other.message_type()
                ))),
            };
        }
    }
}

enum Phase {
    /// MAIN: session available.
    Main,
    /// RESUME-1 to RESUME-3; `deadline` is when `FED_TIMEOUT_RECONNECT` expires.
    Resume { deadline: Instant, step: ResumeStep },
    /// SHUTDOWN-2: waiting for the termination confirmation.
    Terminating { deadline: Instant, replies: Vec<oneshot::Sender<Result<(), FedProError>>> },
}

enum ResumeStep {
    /// RESUME-1: a connection attempt is running.
    Connecting,
    /// RESUME-1: pause before the next connection attempt.
    Waiting { retry_at: Instant },
    /// RESUME-3: the resume request was sent.
    AwaitingStatus { deadline: Instant },
}

enum Due {
    Nothing,
    Unresponsive,
    Heartbeat,
    GiveUp,
    Reconnect,
    RepeatResumeRequest,
    TerminationTimeout,
}

struct Actor {
    config: ClientConfig,
    session_id: u64,
    commands: mpsc::UnboundedReceiver<Command>,
    commands_closed: bool,
    answers: mpsc::UnboundedReceiver<Answer>,
    answers_tx: mpsc::UnboundedSender<Answer>,
    callbacks: Option<mpsc::UnboundedSender<Callback>>,
    progress: Arc<CallbackProgress>,
    state: watch::Sender<SessionState>,
    events: broadcast::Sender<SessionState>,
    counter: SequenceCounter,
    history: HistoryBuffer,
    /// LRR: last HLA message received from the RTI.
    last_received: Option<SequenceNumber>,
    pending: BTreeMap<u32, oneshot::Sender<CallResult>>,
    callback_queue: VecDeque<(SequenceNumber, CallbackRequest)>,
    callback_outstanding: Option<SequenceNumber>,
    link: Option<Link>,
    connecting: Option<JoinHandle<Result<MessageStream, FedProError>>>,
    phase: Phase,
    last_sent: Instant,
    last_heard: Instant,
    finished: bool,
}

async fn next_link_event(link: &mut Option<Link>) -> Option<LinkEvent> {
    match link {
        Some(link) => link.next_event().await,
        None => std::future::pending().await,
    }
}

async fn connection_attempt(
    task: &mut Option<JoinHandle<Result<MessageStream, FedProError>>>,
) -> Result<MessageStream, FedProError> {
    let Some(handle) = task else { return std::future::pending().await };
    let result = handle.await;
    *task = None;
    match result {
        Ok(result) => result,
        Err(error) => Err(FedProError::Transport(format!("connection attempt aborted: {error}"))),
    }
}

impl Actor {
    async fn run(mut self) {
        while !self.finished {
            let timer = self.next_deadline();
            tokio::select! {
                command = self.commands.recv(), if !self.commands_closed => match command {
                    Some(command) => self.on_command(command),
                    None => {
                        self.commands_closed = true;
                        self.on_command(Command::HandleDropped);
                    }
                },
                Some(answer) = self.answers.recv() => self.on_answer(answer),
                event = next_link_event(&mut self.link), if self.link.is_some() => self.on_link_event(event),
                result = connection_attempt(&mut self.connecting), if self.connecting.is_some() => {
                    self.on_connection_attempt(result);
                }
                () = tokio::time::sleep_until(timer) => self.on_timer(),
            }
        }
        // Whatever was queued while the session ended gets its answer. The channel is closed first: a
        // command sent from now on is refused to its sender, and `recv` also waits for one that is being
        // sent at this moment. Emptying it with `try_recv` and dropping it could miss that one, which
        // then stayed in the channel with its reply, and its call never ended.
        let state = self.state.borrow().clone();
        self.commands.close();
        while let Some(command) = self.commands.recv().await {
            match command {
                Command::Call { reply, .. } => {
                    let _ = reply.send(Err(state.closing_error().unwrap_or(FedProError::Closed)));
                }
                Command::Terminate { reply } => {
                    let _ = reply.send(match &state {
                        SessionState::Lost(reason) => Err(reason.clone()),
                        _ => Ok(()),
                    });
                }
                Command::HandleDropped => {}
            }
        }
    }

    fn next_deadline(&self) -> Instant {
        match &self.phase {
            Phase::Main => (self.last_sent + self.config.fed_int_heart)
                .min(self.last_heard + self.config.fed_timeout_heart),
            Phase::Resume { deadline, step } => match step {
                ResumeStep::Connecting => *deadline,
                ResumeStep::Waiting { retry_at } => (*retry_at).min(*deadline),
                ResumeStep::AwaitingStatus { deadline: status_deadline } => (*status_deadline).min(*deadline),
            },
            Phase::Terminating { deadline, .. } => *deadline,
        }
    }

    fn on_timer(&mut self) {
        let now = Instant::now();
        let due = match &self.phase {
            Phase::Main => {
                if now >= self.last_heard + self.config.fed_timeout_heart {
                    Due::Unresponsive
                } else if now >= self.last_sent + self.config.fed_int_heart {
                    Due::Heartbeat
                } else {
                    Due::Nothing
                }
            }
            Phase::Resume { deadline, step } => match step {
                _ if now >= *deadline => Due::GiveUp,
                ResumeStep::Waiting { retry_at } if now >= *retry_at => Due::Reconnect,
                ResumeStep::AwaitingStatus { deadline: status_deadline } if now >= *status_deadline => {
                    Due::RepeatResumeRequest
                }
                _ => Due::Nothing,
            },
            Phase::Terminating { deadline, .. } => {
                if now >= *deadline {
                    Due::TerminationTimeout
                } else {
                    Due::Nothing
                }
            }
        };
        match due {
            Due::Nothing => {}
            // Figure 29, UNRESPONSIVE: close and try to resume.
            Due::Unresponsive => self.begin_resume("no message from the RTI within FED_TIMEOUT_HEART"),
            // Figure 27, HEARTBEAT.
            Due::Heartbeat => self.send_control(Message::Heartbeat),
            Due::GiveUp => self.fail(FedProError::Timeout(format!(
                "the session could not be resumed within FED_TIMEOUT_RECONNECT ({:?})",
                self.config.fed_timeout_reconnect
            ))),
            Due::Reconnect => self.start_connecting(),
            // Figure 28, RESUME-3 back to RESUME-2: ask again on the same connection.
            Due::RepeatResumeRequest => self.send_resume_request(),
            Due::TerminationTimeout => self.fail(FedProError::Timeout(format!(
                "no CTRL_SESSION_TERMINATED within {:?}",
                self.config.terminate_timeout
            ))),
        }
    }

    fn set_state(&mut self, state: SessionState) {
        self.state.send_replace(state.clone());
        let _ = self.events.send(state);
    }

    /// Sends a control message: numbered, not kept in the history.
    fn send_control(&mut self, message: Message) {
        let frame = Frame::new(self.counter.allocate(), self.session_id, self.last_received, message);
        match frame.encode() {
            Ok(encoded) => {
                if let Some(link) = &self.link {
                    link.send(encoded);
                }
                self.last_sent = Instant::now();
            }
            Err(error) => warn!(%error, "control message not sent"),
        }
    }

    /// Sends an HLA message: numbered, kept in the history, transmitted now when the session is connected
    /// and after the resume otherwise.
    fn send_hla(&mut self, message: Message) -> Result<SequenceNumber, FedProError> {
        let sequence_number = self.counter.allocate();
        let encoded = Frame::new(sequence_number, self.session_id, self.last_received, message).encode()?;
        self.history.push(sequence_number, encoded.clone());
        if !matches!(self.phase, Phase::Resume { .. }) {
            if let Some(link) = &self.link {
                link.send(encoded);
            }
            self.last_sent = Instant::now();
        }
        Ok(sequence_number)
    }

    fn on_command(&mut self, command: Command) {
        match command {
            Command::Call { payload, reply } => {
                if matches!(self.phase, Phase::Terminating { .. }) {
                    let _ = reply.send(Err(FedProError::Closed));
                    return;
                }
                match self.send_hla(Message::CallRequest(payload)) {
                    Ok(sequence_number) => {
                        self.pending.insert(sequence_number.get(), reply);
                    }
                    Err(error) => {
                        let _ = reply.send(Err(error));
                    }
                }
            }
            Command::Terminate { reply } => self.begin_termination(Some(reply)),
            Command::HandleDropped => self.begin_termination(None),
        }
    }

    /// Figure 29, SHUTDOWN-1.
    fn begin_termination(&mut self, reply: Option<oneshot::Sender<Result<(), FedProError>>>) {
        match &mut self.phase {
            Phase::Terminating { replies, .. } => replies.extend(reply),
            Phase::Resume { .. } => {
                // No connection: the RTI cannot be told. The session ends here and the RTI will purge it.
                self.finish(SessionState::Terminated, Ok(()));
                if let Some(reply) = reply {
                    let _ = reply.send(Err(FedProError::Transport(
                        "the session was terminated while disconnected; the RTI was not informed".to_owned(),
                    )));
                }
            }
            Phase::Main => {
                self.send_control(Message::TerminateSession);
                self.phase = Phase::Terminating {
                    deadline: Instant::now() + self.config.terminate_timeout,
                    replies: reply.into_iter().collect(),
                };
            }
        }
    }

    fn on_answer(&mut self, answer: Answer) {
        if self.callback_outstanding != Some(answer.in_response_to) {
            return;
        }
        self.callback_outstanding = None;
        if !matches!(self.phase, Phase::Terminating { .. }) {
            let message = Message::callback_response(answer.in_response_to, &answer.response);
            if let Err(error) = self.send_hla(message) {
                warn!(%error, "callback response not sent");
            }
        }
        self.deliver_callback();
    }

    /// Hands the next queued callback to the consumer unless one is still being processed.
    fn deliver_callback(&mut self) {
        if self.callback_outstanding.is_some() {
            return;
        }
        let Some((sequence_number, request)) = self.callback_queue.pop_front() else { return };
        self.callback_outstanding = Some(sequence_number);
        let responder = CallbackResponder {
            in_response_to: sequence_number,
            answers: Some(self.answers_tx.clone()),
            progress: self.progress.clone(),
        };
        let callback = Callback { request, responder };
        // When nobody consumes the stream the callback is dropped here, which answers it with a failure.
        if let Some(callbacks) = &self.callbacks {
            let _ = callbacks.send(callback);
        }
    }

    fn on_link_event(&mut self, event: Option<LinkEvent>) {
        let event = event.unwrap_or_else(|| LinkEvent::Closed("connection closed".to_owned()));
        match event {
            LinkEvent::Bad(detail) => self.fail(FedProError::Protocol(detail)),
            LinkEvent::Closed(reason) => match self.phase {
                Phase::Main => self.begin_resume(&reason),
                Phase::Resume { .. } => {
                    debug!(session = self.session_id, %reason, "connection lost while resuming");
                    self.retry_later();
                }
                Phase::Terminating { .. } => self.fail(FedProError::Transport(format!(
                    "connection lost before the RTI confirmed the termination: {reason}"
                ))),
            },
            LinkEvent::Frame(frame) => {
                self.last_heard = Instant::now();
                let result = match self.phase {
                    Phase::Main => self.on_session_frame(frame, false),
                    Phase::Terminating { .. } => self.on_session_frame(frame, true),
                    Phase::Resume { .. } => self.on_resume_frame(frame),
                };
                if let Err(error) = result {
                    self.fail(error);
                }
            }
        }
    }

    /// Checks the header fields every message of the RTI must get right and processes the acknowledgement.
    fn check_header(&mut self, frame: &Frame) -> Result<SequenceNumber, FedProError> {
        if frame.session_id != self.session_id {
            return Err(FedProError::Protocol(format!(
                "{} with session id {:#018x} instead of {:#018x}",
                frame.message_type(),
                frame.session_id,
                self.session_id
            )));
        }
        let Some(sequence_number) = frame.sequence_number else {
            return Err(FedProError::Protocol(format!(
                "{} with an invalid sequence number",
                frame.message_type()
            )));
        };
        if let Some(acknowledged) = frame.last_received {
            self.history.acknowledge(acknowledged);
        }
        Ok(sequence_number)
    }

    /// Records an HLA message of the RTI as received; its number must be newer than the previous one.
    fn accept_hla(&mut self, sequence_number: SequenceNumber, frame_type: &str) -> Result<(), FedProError> {
        if let Some(last) = self.last_received
            && !sequence_number.is_newer_than(last)
        {
            return Err(FedProError::Protocol(format!(
                "{frame_type} with sequence number {sequence_number}, not newer than the last received {last}"
            )));
        }
        self.last_received = Some(sequence_number);
        Ok(())
    }

    /// A message received in MAIN, or in SHUTDOWN-2 when `terminating`.
    fn on_session_frame(&mut self, frame: Frame, terminating: bool) -> Result<(), FedProError> {
        let sequence_number = self.check_header(&frame)?;
        match frame.message {
            Message::HeartbeatResponse { .. } => Ok(()),
            Message::CallResponse { in_response_to, response } => {
                let response = decode_call_response(&response)?;
                self.accept_hla(sequence_number, "HLA_CALL_RESPONSE")?;
                match self.pending.remove(&in_response_to) {
                    Some(reply) => {
                        let _ = reply.send(Ok(response));
                    }
                    None => warn!(
                        session = self.session_id,
                        in_response_to, "HLA_CALL_RESPONSE does not answer a pending call; ignored"
                    ),
                }
                Ok(())
            }
            // Larger than `max_message_size`: the call fails alone, the session goes on.
            Message::Oversized { message_type: MessageType::CallResponse, size, max, in_response_to } => {
                self.accept_hla(sequence_number, "HLA_CALL_RESPONSE")?;
                let error = FedProError::MessageTooLarge {
                    message_type: MessageType::CallResponse,
                    size: u64::from(size),
                    max,
                };
                warn!(session = self.session_id, %error, "call response dropped; the call fails");
                match in_response_to.and_then(|number| self.pending.remove(&number)) {
                    Some(reply) => {
                        let _ = reply.send(Err(error));
                    }
                    None => warn!(
                        session = self.session_id,
                        in_response_to, "the dropped HLA_CALL_RESPONSE does not answer a pending call"
                    ),
                }
                Ok(())
            }
            // During the termination no callback is delivered any more (see below), and the federate waits
            // for CTRL_SESSION_TERMINATED (12.13.4.3 e): one too large is dropped like the others.
            Message::Oversized { message_type: MessageType::CallbackRequest, size, max, .. }
                if terminating =>
            {
                self.accept_hla(sequence_number, "HLA_CALLBACK_REQUEST")?;
                debug!(
                    session = self.session_id,
                    size, max, "oversized callback request ignored while terminating"
                );
                Ok(())
            }
            // A callback that cannot be delivered would be lost without the federate knowing: the session
            // ends with the reason instead.
            Message::Oversized { message_type: MessageType::CallbackRequest, size, max, .. } => {
                Err(FedProError::MessageTooLarge {
                    message_type: MessageType::CallbackRequest,
                    size: u64::from(size),
                    max,
                })
            }
            Message::CallbackRequest(payload) => {
                let request = decode_callback_request(&payload)?;
                self.accept_hla(sequence_number, "HLA_CALLBACK_REQUEST")?;
                if !terminating {
                    self.progress.received.fetch_add(1, Ordering::Release);
                    self.callback_queue.push_back((sequence_number, request));
                    self.deliver_callback();
                }
                Ok(())
            }
            Message::SessionTerminated if terminating => {
                self.complete_termination();
                Ok(())
            }
            other => Err(FedProError::Protocol(format!(
                "{} is not allowed in the current session state",
                other.message_type()
            ))),
        }
    }

    /// Figure 29, SHUTDOWN-3: close the connection and clean up.
    fn complete_termination(&mut self) {
        if let Some(link) = self.link.take() {
            link.close(CLOSE_LINGER);
        }
        self.finish(SessionState::Terminated, Ok(()));
    }

    /// Figure 28, entry point 2: the connection is gone but the session may live on.
    fn begin_resume(&mut self, reason: &str) {
        warn!(session = self.session_id, reason, "connection fault; trying to resume the session");
        if let Some(link) = self.link.take() {
            link.abort();
        }
        self.phase = Phase::Resume {
            deadline: Instant::now() + self.config.fed_timeout_reconnect,
            step: ResumeStep::Connecting,
        };
        self.set_state(SessionState::Reconnecting);
        self.start_connecting();
    }

    fn set_resume_step(&mut self, next: ResumeStep) {
        if let Phase::Resume { step, .. } = &mut self.phase {
            *step = next;
        }
    }

    /// RESUME-1: try to establish a connection.
    fn start_connecting(&mut self) {
        let endpoint = self.config.endpoint.clone();
        let max_message_size = self.config.max_message_size;
        let limit = self.config.connect_timeout;
        self.connecting = Some(tokio::spawn(async move {
            match tokio::time::timeout(limit, MessageStream::connect(&endpoint, max_message_size)).await {
                Ok(result) => result,
                Err(_) => Err(FedProError::Timeout(format!("no connection to {endpoint} within {limit:?}"))),
            }
        }));
        self.set_resume_step(ResumeStep::Connecting);
    }

    fn retry_later(&mut self) {
        if let Some(link) = self.link.take() {
            link.abort();
        }
        self.set_resume_step(ResumeStep::Waiting {
            retry_at: Instant::now() + self.config.reconnect_interval,
        });
    }

    fn on_connection_attempt(&mut self, result: Result<MessageStream, FedProError>) {
        if !matches!(self.phase, Phase::Resume { .. }) {
            return;
        }
        match result {
            Ok(stream) => {
                self.link = Some(Link::spawn(stream));
                self.send_resume_request();
            }
            Err(error) => {
                debug!(session = self.session_id, %error, "reconnection attempt failed");
                self.retry_later();
            }
        }
    }

    /// RESUME-2: ask the RTI to resume, reporting LRR and OAF.
    fn send_resume_request(&mut self) {
        let message = Message::ResumeRequest {
            last_received_rti: self.last_received,
            oldest_available_federate: self.history.oldest_available(),
        };
        self.send_control(message);
        self.set_resume_step(ResumeStep::AwaitingStatus {
            deadline: Instant::now() + self.config.fed_timeout_heart,
        });
    }

    /// RESUME-3: only the resume status is acceptable.
    fn on_resume_frame(&mut self, frame: Frame) -> Result<(), FedProError> {
        match frame.message {
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate } => {
                self.check_header(&frame)?;
                // RESEND: everything the RTI has not received, original numbers, original order.
                let missing = self.history.resend_after(last_received_federate)?;
                if let Some(acknowledged) = last_received_federate {
                    self.history.acknowledge(acknowledged);
                }
                debug!(session = self.session_id, resent = missing.len(), "session resumed");
                if let Some(link) = &self.link {
                    for (_, encoded) in missing {
                        let mut copy = BytesMut::from(&encoded[..]);
                        set_last_received(&mut copy, self.last_received);
                        link.send(copy.freeze());
                    }
                }
                let now = Instant::now();
                self.last_sent = now;
                self.last_heard = now;
                self.phase = Phase::Main;
                self.set_state(SessionState::Resumed);
                Ok(())
            }
            Message::ResumeStatus { status, .. } => Err(FedProError::ResumeFailed(status)),
            other => Err(FedProError::Protocol(format!(
                "{} received while waiting for CTRL_RESUME_STATUS",
                other.message_type()
            ))),
        }
    }

    /// Figure 29, ERROR-1 and ERROR-2: best-effort close, clean up, report.
    fn fail(&mut self, error: FedProError) {
        warn!(session = self.session_id, %error, "session lost");
        self.finish(SessionState::Lost(error.clone()), Err(error));
    }

    /// Ends the session in `state`; `termination` answers the termination requests still waiting.
    fn finish(&mut self, state: SessionState, termination: Result<(), FedProError>) {
        if let Some(link) = self.link.take() {
            link.abort();
        }
        if let Some(task) = self.connecting.take() {
            task.abort();
        }
        let error = state.closing_error().unwrap_or(FedProError::Closed);
        // The state is published first: whoever learns the outcome through a reply, a failed call or the
        // end of the callback stream then finds the final state.
        self.set_state(state);
        for (_, reply) in std::mem::take(&mut self.pending) {
            let _ = reply.send(Err(error.clone()));
        }
        if let Phase::Terminating { replies, .. } = &mut self.phase {
            for reply in replies.drain(..) {
                let _ = reply.send(termination.clone());
            }
        }
        self.callback_queue.clear();
        self.callbacks = None;
        self.finished = true;
    }
}
