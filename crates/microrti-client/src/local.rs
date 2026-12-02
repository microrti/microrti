//! An [`RtiLink`] to an RTI that lives in the same process.
//!
//! [`LocalRti`] is the shape of a synchronous in-process RTI: it executes one call at a time and queues the
//! callbacks it produces per connection. [`LocalRtiHub`] shares one such RTI between any number of
//! federates of the process and gives each of them a link; it is also a [`LinkFactory`], so it can be
//! registered as a connector.

use std::collections::{BTreeMap, VecDeque};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use microrti_proto::{CallRequest, CallResponse, CallbackRequest, CallbackResponse};

use microrti_core::settings::{Setting, entries};

use crate::link::{ConfigurationUsage, LinkCallback, LinkError, LinkFactory, LinkState, RtiLink};
use crate::types::RtiConfiguration;

/// A synchronous RTI in the same process.
pub trait LocalRti: Send {
    /// A federate session appears; returns the identifier used for it in the other methods.
    fn open_connection(&mut self) -> u64;

    /// Executes one federate-initiated service. Exceptions come back as the `ExceptionData` alternative.
    fn call(&mut self, connection: u64, request: CallRequest) -> CallResponse;

    /// Removes and returns the callbacks queued for a connection, in delivery order.
    fn take_callbacks(&mut self, connection: u64) -> Vec<CallbackRequest>;

    /// The federate answered a callback: `callback` is the position of the callback among all those
    /// [`LocalRti::take_callbacks`] has returned for the connection, from zero. An RTI that has no use
    /// for the outcome of a callback keeps the default, which ignores it.
    fn callback_response(&mut self, connection: u64, callback: u64, response: CallbackResponse) {
        let _ = (connection, callback, response);
    }

    /// The federate session ended.
    fn close_connection(&mut self, connection: u64);

    /// Called with the lock of the hub held, before a call is executed. `None`, the default, executes it
    /// at once with [`LocalRti::call`]. `Some(work)` asks for work that may take long to be done first,
    /// without the lock, so that the other federates of the hub are served meanwhile (the embedded RTI
    /// reads the FOM modules the request names by URL): the hub releases the lock, runs `work` on the
    /// calling thread, takes the lock again and executes the call with the [`FinishCall`] that `work`
    /// returned, instead of [`LocalRti::call`]. The RTI may have changed in between.
    fn prepare_call(&mut self, connection: u64, request: &CallRequest) -> Option<OutsideWork<Self>>
    where
        Self: Sized,
    {
        let _ = (connection, request);
        None
    }
}

/// Work a [`LocalRti`] has done without the lock of its hub before a call: see [`LocalRti::prepare_call`].
pub type OutsideWork<R> = Box<dyn FnOnce() -> FinishCall<R> + Send>;

/// How a [`LocalRti`] executes a call after its [`OutsideWork`], with the lock of the hub held: the RTI,
/// the connection, the request.
pub type FinishCall<R> = Box<dyn FnOnce(&mut R, u64, CallRequest) -> CallResponse + Send>;

struct Session {
    queue: VecDeque<CallbackRequest>,
    next_id: u64,
}

struct Hub<R> {
    rti: R,
    /// The open links, by connection identifier.
    sessions: BTreeMap<u64, Session>,
}

struct Inner<R> {
    hub: Mutex<Hub<R>>,
    /// Signalled whenever the RTI may have produced callbacks or a link was closed.
    wake: Condvar,
}

impl<R> Inner<R> {
    fn lock(&self) -> MutexGuard<'_, Hub<R>> {
        self.hub.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

/// Shares one in-process RTI between the federates of this process.
pub struct LocalRtiHub<R: LocalRti> {
    inner: Arc<Inner<R>>,
}

impl<R: LocalRti> Clone for LocalRtiHub<R> {
    fn clone(&self) -> Self {
        Self { inner: Arc::clone(&self.inner) }
    }
}

impl<R: LocalRti + 'static> LocalRtiHub<R> {
    /// Wraps the RTI.
    pub fn new(rti: R) -> Self {
        Self {
            inner: Arc::new(Inner {
                hub: Mutex::new(Hub { rti, sessions: BTreeMap::new() }),
                wake: Condvar::new(),
            }),
        }
    }

    /// Opens a connection on the RTI and returns the link for it.
    pub fn link(&self) -> Arc<dyn RtiLink> {
        self.open_link(ConfigurationUsage::default())
    }

    fn open_link(&self, usage: ConfigurationUsage) -> Arc<dyn RtiLink> {
        let mut hub = self.inner.lock();
        let connection = hub.rti.open_connection();
        hub.sessions.insert(connection, Session { queue: VecDeque::new(), next_id: 1 });
        Arc::new(LocalLink { inner: Arc::clone(&self.inner), connection, usage })
    }

    /// Runs `action` on the RTI (for example its periodic tick) and wakes the links, since the action may
    /// have produced callbacks.
    pub fn with_rti<T>(&self, action: impl FnOnce(&mut R) -> T) -> T {
        let mut hub = self.inner.lock();
        let value = action(&mut hub.rti);
        self.inner.wake.notify_all();
        value
    }
}

impl<R: LocalRti + 'static> LinkFactory for LocalRtiHub<R> {
    /// Opens a link whatever the RTI address. Without a network session, the settings of the federate side
    /// (`FED_*`, `TLS_*`) have no effect: the link reports them as such in its
    /// [`RtiLink::configuration_usage`].
    fn open(&self, configuration: &RtiConfiguration) -> Result<Arc<dyn RtiLink>, LinkError> {
        let ignored_settings = entries(configuration.additional_settings())
            .filter(Setting::is_federate_side)
            .filter_map(|setting| setting.key.map(str::to_ascii_uppercase))
            .collect();
        Ok(self.open_link(ConfigurationUsage { ignored_settings, ..ConfigurationUsage::default() }))
    }
}

struct LocalLink<R: LocalRti> {
    inner: Arc<Inner<R>>,
    connection: u64,
    usage: ConfigurationUsage,
}

impl<R: LocalRti> RtiLink for LocalLink<R> {
    fn call(&self, request: CallRequest) -> Result<CallResponse, LinkError> {
        let mut hub = self.inner.lock();
        if !hub.sessions.contains_key(&self.connection) {
            return Err(LinkError::Closed);
        }
        let response = match hub.rti.prepare_call(self.connection, &request) {
            None => hub.rti.call(self.connection, request),
            Some(work) => {
                drop(hub);
                let finish = work();
                hub = self.inner.lock();
                if !hub.sessions.contains_key(&self.connection) {
                    return Err(LinkError::Closed);
                }
                finish(&mut hub.rti, self.connection, request)
            }
        };
        // Any call may have produced callbacks for any federate.
        self.inner.wake.notify_all();
        Ok(response)
    }

    fn next_callback(&self, timeout: Option<Duration>) -> Result<Option<LinkCallback>, LinkError> {
        // A timeout too long to be represented has no end.
        let deadline = timeout.and_then(|timeout| Instant::now().checked_add(timeout));
        let mut hub = self.inner.lock();
        loop {
            if !hub.sessions.contains_key(&self.connection) {
                return Err(LinkError::Closed);
            }
            let fresh = hub.rti.take_callbacks(self.connection);
            if let Some(session) = hub.sessions.get_mut(&self.connection) {
                session.queue.extend(fresh);
                if let Some(request) = session.queue.pop_front() {
                    let id = session.next_id;
                    session.next_id += 1;
                    return Ok(Some(LinkCallback { id, request }));
                }
            }
            hub = match deadline {
                None => self.inner.wake.wait(hub).unwrap_or_else(PoisonError::into_inner),
                Some(deadline) => {
                    let now = Instant::now();
                    if now >= deadline {
                        return Ok(None);
                    }
                    self.inner
                        .wake
                        .wait_timeout(hub, deadline - now)
                        .unwrap_or_else(PoisonError::into_inner)
                        .0
                }
            };
        }
    }

    fn respond(&self, id: u64, response: CallbackResponse) -> Result<(), LinkError> {
        // A synchronous RTI does not wait for callback responses, but it is told the outcome.
        if let Some(microrti_proto::callback_response::CallbackResponse::CallbackFailed(failure)) =
            &response.callback_response
        {
            tracing::debug!(callback = id, exception = %failure.exception_name, details = %failure.details, "callback failed");
        }
        let mut hub = self.inner.lock();
        // The identifiers of a session count its callbacks from one, in the order they were taken.
        if hub.sessions.contains_key(&self.connection)
            && let Some(position) = id.checked_sub(1)
        {
            hub.rti.callback_response(self.connection, position, response);
            // The outcome may have produced callbacks for other federates (MOM service reports).
            self.inner.wake.notify_all();
        }
        Ok(())
    }

    fn state(&self) -> LinkState {
        if self.inner.lock().sessions.contains_key(&self.connection) {
            LinkState::Open
        } else {
            LinkState::Closed
        }
    }

    fn close(&self) {
        let mut hub = self.inner.lock();
        if hub.sessions.remove(&self.connection).is_some() {
            hub.rti.close_connection(self.connection);
            self.inner.wake.notify_all();
        }
    }

    fn configuration_usage(&self) -> ConfigurationUsage {
        self.usage.clone()
    }
}

impl<R: LocalRti> Drop for LocalLink<R> {
    fn drop(&mut self) {
        self.close();
    }
}

#[cfg(test)]
mod tests {
    use microrti_proto::callback_request::CallbackRequest as WireCallback;
    use microrti_proto::{CallbackRequest, FederationSaved};

    use super::*;

    /// An RTI that queues one Federation Saved callback per connection.
    struct OneCallback;

    impl LocalRti for OneCallback {
        fn open_connection(&mut self) -> u64 {
            1
        }

        fn call(&mut self, _: u64, _: CallRequest) -> CallResponse {
            CallResponse::default()
        }

        fn take_callbacks(&mut self, _: u64) -> Vec<CallbackRequest> {
            let saved = WireCallback::FederationSaved(FederationSaved {});
            vec![CallbackRequest { callback_request: Some(saved) }]
        }

        fn close_connection(&mut self, _: u64) {}
    }

    #[test]
    fn a_timeout_too_long_to_be_represented_waits_without_end() {
        // `Instant::now() + Duration::MAX` overflows: it used to panic.
        let link = LocalRtiHub::new(OneCallback).link();
        let callback = link.next_callback(Some(Duration::MAX)).unwrap().unwrap();
        assert_eq!(callback.id, 1);
        assert!(link.next_callback(Some(Duration::ZERO)).unwrap().is_some());
        link.close();
        assert_eq!(link.next_callback(Some(Duration::MAX)), Err(LinkError::Closed));
    }
}
