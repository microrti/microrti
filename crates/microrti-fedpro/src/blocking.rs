//! A blocking facade over the federate side, for callers that are not asynchronous.
//!
//! [`ClientSession`] owns a small tokio runtime with one background thread that performs all the I/O;
//! its methods block the calling thread. They must not be called from inside an asynchronous task.

use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use microrti_proto::{CallRequest, CallResponse};
use tokio::runtime::Runtime;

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
    pub fn next_callback(&self, timeout: Duration) -> Result<Option<Callback>, FedProError> {
        let runtime = self.runtime()?;
        let mut callbacks = self.callbacks.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(callback) = callbacks.try_next() {
            return Ok(Some(callback));
        }
        match runtime.block_on(async { tokio::time::timeout(timeout, callbacks.next()).await }) {
            Ok(Some(callback)) => Ok(Some(callback)),
            Ok(None) => Err(match self.session.state() {
                SessionState::Lost(reason) => reason,
                _ => FedProError::Closed,
            }),
            Err(_) => Ok(None),
        }
    }

    /// Terminates the session and blocks until the RTI confirmed it; see
    /// [`client::ClientSession::terminate`].
    pub fn terminate(&self) -> Result<(), FedProError> {
        self.runtime()?.block_on(self.session.terminate())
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

impl Drop for ClientSession {
    fn drop(&mut self) {
        let Some(runtime) = self.runtime.take() else { return };
        // Best effort: tell the RTI when the session is still connected, without blocking for long.
        if self.session.state().is_connected() && tokio::runtime::Handle::try_current().is_err() {
            let _ = runtime.block_on(async {
                tokio::time::timeout(Duration::from_secs(1), self.session.terminate()).await
            });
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
