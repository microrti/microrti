//! A blocking facade over the federate side, for callers that are not asynchronous.
//!
//! [`ClientSession`] owns a small tokio runtime with one background thread that performs all the I/O;
//! its methods block the calling thread. They must not be called from inside an asynchronous task.

use std::pin::pin;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use microrti_proto::{CallRequest, CallResponse};
use tokio::runtime::Runtime;
use tokio::sync::mpsc::error::TryRecvError;

use crate::client::{self, Callback, CallbackStream, PendingCall, SessionState, StateEvents};
use crate::config::ClientConfig;
use crate::error::FedProError;

/// A federate session with a blocking interface. All methods take `&self`: calls can be issued from
/// several threads while another thread pulls the callbacks.
pub struct ClientSession {
    session: client::ClientSession,
    callbacks: Mutex<CallbackStream>,
    /// `None` only while the session is being dropped.
    runtime: Option<Runtime>,
}

impl std::fmt::Debug for ClientSession {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.session.fmt(f)
    }
}

impl ClientSession {
    /// Connects to the RTI and establishes a session; see [`client::ClientSession::connect`].
    pub fn connect(config: ClientConfig) -> Result<ClientSession, FedProError> {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .thread_name("microrti-fedpro")
            .enable_all()
            .build()
            .map_err(|error| FedProError::Config(format!("cannot start the I/O runtime: {error}")))?;
        let (session, callbacks) = runtime.block_on(client::ClientSession::connect(config))?;
        Ok(ClientSession { session, callbacks: Mutex::new(callbacks), runtime: Some(runtime) })
    }

    fn runtime(&self) -> Result<&Runtime, FedProError> {
        self.runtime.as_ref().ok_or(FedProError::Closed)
    }

    /// The session identifier the RTI assigned.
    pub fn session_id(&self) -> u64 {
        self.session.session_id()
    }

    /// Performs one HLA service call and blocks until its response arrives or the session ends; see
    /// [`client::ClientSession::call`].
    pub fn call(&self, request: CallRequest) -> Result<CallResponse, FedProError> {
        self.session.start_call(&request).wait_blocking()
    }

    /// [`ClientSession::call`] that waits at most `timeout` for the response: `Ok(None)` when it has not
    /// arrived by then. A timeout too long to be added to the current instant waits without end.
    ///
    /// The call was sent all the same, and the RTI may still carry it out. Its response, when it arrives,
    /// is dropped: calls are matched with their responses by the sequence number of the request
    /// (12.13.4), so it is never taken for the response of another call.
    pub fn call_timeout(
        &self,
        request: CallRequest,
        timeout: Duration,
    ) -> Result<Option<CallResponse>, FedProError> {
        let runtime = self.runtime()?;
        let pending = self.session.start_call(&request);
        if thread_is_ending() {
            return block_until(Instant::now().checked_add(timeout), pending.wait()).transpose();
        }
        // The timer is made inside the runtime, which drives it.
        match runtime.block_on(async { tokio::time::timeout(timeout, pending.wait()).await }) {
            Ok(result) => result.map(Some),
            Err(_) => Ok(None),
        }
    }

    /// Sends one HLA service call without waiting; [`PendingCall::wait_blocking`] collects the response.
    pub fn start_call(&self, request: &CallRequest) -> PendingCall {
        self.session.start_call(request)
    }

    /// Waits up to `timeout` for the next callback request.
    ///
    /// `Ok(None)` means that no callback arrived in time. Once the session is over the call fails with
    /// [`FedProError::Closed`] after a termination, or with the cause of the loss. The next callback only
    /// becomes available after the previous one was answered.
    ///
    /// A zero `timeout` asks for what the session has now, and does not wait for the RTI: the next callback
    /// when it was received and the previous one was answered, the end of the session when it is over.
    pub fn next_callback(&self, timeout: Duration) -> Result<Option<Callback>, FedProError> {
        let mut callbacks = self.callbacks.lock().unwrap_or_else(PoisonError::into_inner);
        match callbacks.try_take() {
            Ok(callback) => return Ok(Some(callback)),
            Err(TryRecvError::Disconnected) => return Err(self.end_of_session()),
            Err(TryRecvError::Empty) => {}
        }
        // What the session knows already and its task is about to put in the stream is waited for, whatever
        // the timeout: that task alone is in the way, not the RTI. It is the next callback, handed over once
        // the task has seen the answer to the previous one, or the end of the stream, which follows the
        // final state.
        let on_its_way = callbacks.is_next_on_its_way() || !self.session.state().is_active();
        let deadline = if on_its_way {
            None
        } else if timeout.is_zero() {
            return Ok(None);
        } else {
            Instant::now().checked_add(timeout)
        };
        match block_until(deadline, callbacks.next()) {
            Some(Some(callback)) => Ok(Some(callback)),
            Some(None) => Err(self.end_of_session()),
            None => Ok(None),
        }
    }

    /// Why the stream of callbacks ended.
    fn end_of_session(&self) -> FedProError {
        match self.session.state() {
            SessionState::Lost(reason) => reason,
            _ => FedProError::Closed,
        }
    }

    /// Terminates the session and blocks until the RTI confirmed it; see
    /// [`client::ClientSession::terminate`].
    pub fn terminate(&self) -> Result<(), FedProError> {
        let runtime = self.runtime()?;
        if thread_is_ending() {
            return block_until(None, self.session.terminate()).unwrap_or(Err(FedProError::Closed));
        }
        runtime.block_on(self.session.terminate())
    }

    /// The current state of the session.
    pub fn state(&self) -> SessionState {
        self.session.state()
    }

    /// Subscribes to the state changes that happen from now on; pull them with [`StateWatcher::next`].
    pub fn subscribe(&self) -> Result<StateWatcher<'_>, FedProError> {
        Ok(StateWatcher { runtime: self.runtime()?, events: self.session.subscribe() })
    }

    /// Blocks until the session is in a state for which `accept` returns `true`, or until `timeout`
    /// expired. Returns the state reached, `None` on a time-out.
    pub fn wait_for_state(
        &self,
        timeout: Duration,
        mut accept: impl FnMut(&SessionState) -> bool,
    ) -> Option<SessionState> {
        let runtime = self.runtime().ok()?;
        let mut events = self.session.subscribe();
        let current = self.session.state();
        if accept(&current) {
            return Some(current);
        }
        runtime
            .block_on(async {
                tokio::time::timeout(timeout, async {
                    loop {
                        match events.next().await {
                            Some(state) if accept(&state) => return Some(state),
                            Some(_) => {}
                            None => return None,
                        }
                    }
                })
                .await
            })
            .ok()
            .flatten()
    }
}

/// Whether the calling thread is ending and the runtime has lost its data of it already. To wait on the runtime
/// panics there: a session kept in a thread-local variable, which ends with its thread, waits with
/// [`block_until`].
pub(crate) fn thread_is_ending() -> bool {
    tokio::runtime::Handle::try_current().is_err_and(|error| error.is_thread_local_destroyed())
}

/// Runs `future` on the calling thread, which sleeps in between, until it is ready or `deadline` has passed;
/// `None` in the latter case. Without a deadline it waits as long as it takes.
///
/// For the futures that need nothing of the runtime, such as the receivers of its channels. The timer of
/// the runtime counts in whole milliseconds and is served by the thread that performs the I/O: a wait
/// bounded by it ends one to two milliseconds late, which is much for a wait shorter than that.
///
/// It needs no thread-local data either: it also waits on a thread that is ending ([`thread_is_ending`]).
pub(crate) fn block_until<F: Future>(deadline: Option<Instant>, future: F) -> Option<F::Output> {
    let mut future = pin!(future);
    let sleeper = Arc::new(Sleeper::default());
    let waker = Waker::from(sleeper.clone());
    let mut context = Context::from_waker(&waker);
    loop {
        if let Poll::Ready(output) = future.as_mut().poll(&mut context) {
            return Some(output);
        }
        if !sleeper.sleep_until(deadline) {
            return None;
        }
    }
}

/// A thread that sleeps until its future is worth polling again.
#[derive(Default)]
struct Sleeper {
    woken: Mutex<bool>,
    changed: Condvar,
}

impl Sleeper {
    /// Sleeps until the next wake-up, which may already have come; `false` when `deadline` passed first.
    fn sleep_until(&self, deadline: Option<Instant>) -> bool {
        let mut woken = self.woken.lock().unwrap_or_else(PoisonError::into_inner);
        while !*woken {
            woken = match deadline {
                Some(deadline) => {
                    let left = deadline.saturating_duration_since(Instant::now());
                    if left.is_zero() {
                        return false;
                    }
                    self.changed.wait_timeout(woken, left).unwrap_or_else(PoisonError::into_inner).0
                }
                None => self.changed.wait(woken).unwrap_or_else(PoisonError::into_inner),
            };
        }
        *woken = false;
        true
    }
}

impl Wake for Sleeper {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        *self.woken.lock().unwrap_or_else(PoisonError::into_inner) = true;
        self.changed.notify_one();
    }
}

impl Drop for ClientSession {
    fn drop(&mut self) {
        let Some(runtime) = self.runtime.take() else { return };
        // Best effort: tell the RTI when the session is still connected, without blocking for long.
        if self.session.state().is_connected() && tokio::runtime::Handle::try_current().is_err() {
            let _ = block_until(Some(Instant::now() + Duration::from_secs(1)), self.session.terminate());
        }
        runtime.shutdown_background();
    }
}

/// The state changes of a blocking session, from [`ClientSession::subscribe`].
#[derive(Debug)]
pub struct StateWatcher<'a> {
    runtime: &'a Runtime,
    events: StateEvents,
}

impl StateWatcher<'_> {
    /// Waits up to `timeout` for the next state change; `None` on a time-out or when the session is over
    /// and every change was reported.
    pub fn next(&mut self, timeout: Duration) -> Option<SessionState> {
        self.runtime
            .block_on(async { tokio::time::timeout(timeout, self.events.next()).await })
            .ok()
            .flatten()
    }
}

#[cfg(test)]
mod tests;
