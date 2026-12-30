//! [`RtiAmbassador`]: connection handling, callback delivery and the plumbing shared by every service.
//!
//! The service methods themselves are generated into `services.rs`; this file holds everything that is
//! implemented in the client library and not by the RTI: the callback models and the four services of
//! 12.13.3.2, the checks of 12.8, and the bookkeeping around Connect, Disconnect, Join and Resign.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError, TryLockError, Weak};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use microrti_core::{ExceptionKind, HLA_VERSION, RtiError, RtiResult, TimeKind};
use microrti_proto as proto;
pub(crate) use proto::call_request::CallRequest as Call;
pub(crate) use proto::call_response::CallResponse as Reply;
use proto::callback_request::CallbackRequest as WireCallback;
use proto::callback_response::CallbackResponse as CallbackReply;

use crate::callback::{Callback, FederateAmbassador};
use crate::federate::{CallbackResult, FederateInternalError, RawFederateAmbassador};
use crate::handles::FederateHandle;
use crate::link::{Connectors, LinkCallback, LinkError, LinkFactory, LinkState, RtiLink, global_connectors};
use crate::services::request_name;
use crate::types::{
    CallbackModel, ConfigurationResult, Credentials, FomModule, JoinResult, RawJoinResult, ResignAction,
    RtiConfiguration,
};
use crate::waiting::{Awaited, InCallback, ThreadMark, Until, Wait};
use crate::wire::{FromWire, JoinedTime, ToWire, WireCx, malformed};

/// Defines one service method of [`RtiAmbassador`]: build the request message from the arguments, exchange
/// it over the link, check the response alternative and decode the result.
macro_rules! service {
    (
        $(#[$doc:meta])*
        fn $name:ident($($arg:ident : $ty:ty),* $(,)?) -> $ret:ty;
        $request:ident { $($field:ident : $value:expr),* $(,)? } => $response:ident $(. $result:ident)?
    ) => {
        $(#[$doc])*
        pub fn $name(&self, $($arg: $ty),*) -> $crate::RtiResult<$ret> {
            let cx = self.connected_wire_cx()?;
            let request = $crate::proto::$request { $($field: $crate::wire::ToWire::to_wire($value, &cx)?),* };
            match self.invoke($crate::ambassador::Call::$request(request))? {
                $crate::ambassador::Reply::$response(response) => {
                    $crate::ambassador::service!(@result response, cx $(, $result)?)
                }
                _ => Err($crate::ambassador::unexpected_response(stringify!($request))),
            }
        }
    };
    (@result $response:ident, $cx:ident) => {{
        let _ = ($response, $cx);
        Ok(())
    }};
    (@result $response:ident, $cx:ident, $result:ident) => {
        $crate::wire::FromWire::from_wire($response.$result, &$cx)
    };
}
pub(crate) use service;

/// The error for a response that is neither the expected alternative nor an exception.
pub(crate) fn unexpected_response(request: &str) -> RtiError {
    RtiError::internal(format!("the RTI answered {request} with a response of another service"))
}

fn not_allowed(service: &str) -> RtiError {
    RtiError::new(
        ExceptionKind::CallNotAllowedFromWithinCallback,
        format!("{service} cannot be invoked from within a callback"),
    )
}

/// How the message of the error of a service given up at its call timeout begins.
const CALL_TIMEOUT_MESSAGE: &str = "no response from the RTI within the call timeout";

/// The error of a service whose request got no response within `timeout`.
fn call_timed_out(request: &str, timeout: Duration) -> RtiError {
    RtiError::internal(format!(
        "{CALL_TIMEOUT_MESSAGE} of {timeout:?} to {request}; the RTI may still carry it out, its response \
         will be ignored"
    ))
}

/// True for the error of a service given up at the call timeout of its RTI ambassador (see
/// [`RtiAmbassador::with_call_timeout`]): an `RTIinternalError` whose message begins with
/// `no response from the RTI within the call timeout`. An extension of this library.
///
/// The test reads the message: an `RTIinternalError` the RTI itself raised with that text would pass it.
pub fn is_call_timeout(error: &RtiError) -> bool {
    error.kind == ExceptionKind::RTIinternalError && error.message.starts_with(CALL_TIMEOUT_MESSAGE)
}

/// Longest time a waiting thread goes without looking at the ambassador state again.
const POLL_INTERVAL: Duration = Duration::from_millis(50);

/// Longest time the delivery of a callback waits for a Join Federation Execution in flight.
const JOIN_WAIT: Duration = Duration::from_secs(5);

/// The federate ambassador of a connection.
enum BoxedFederate {
    /// Receives the decoded callbacks.
    Typed(Box<dyn FederateAmbassador + Send>),
    /// Receives the callback request messages as they came ([`RtiAmbassador::connect_raw`]).
    Raw(Box<dyn RawFederateAmbassador + Send>),
}

/// Where Connect gets its link from.
enum LinkSource {
    /// The process-wide connectors, looked up at connect time.
    Global,
    /// Connectors given to this ambassador.
    Connectors(Connectors),
    /// One connector given to this ambassador, used for every RTI address.
    Factory(Box<dyn LinkFactory>),
    /// A link built by the application; it serves one connection.
    Link(Mutex<Option<Arc<dyn RtiLink>>>),
}

impl LinkSource {
    /// Opens the link for `configuration`; the flag tells that the scheme of the RTI address chose the
    /// connector.
    fn open(&self, configuration: &RtiConfiguration) -> Result<(Arc<dyn RtiLink>, bool), LinkError> {
        match self {
            LinkSource::Global => global_connectors().open_selected(configuration),
            LinkSource::Connectors(connectors) => connectors.open_selected(configuration),
            LinkSource::Factory(factory) => factory.open_selected(configuration),
            LinkSource::Link(slot) => {
                let link = slot.lock().unwrap_or_else(PoisonError::into_inner).take().ok_or_else(|| {
                    LinkError::Unreachable(
                        "the link given to RtiAmbassador::with_link was already used".to_owned(),
                    )
                })?;
                Ok((link, false))
            }
        }
    }
}

/// Everything that changes while the ambassador is used. One mutex guards it; it is never held while the
/// link or the federate ambassador is called.
struct State {
    /// The link; `Some` exactly while in the Connected state.
    link: Option<Arc<dyn RtiLink>>,
    /// A Connect invocation is in progress.
    connecting: bool,
    /// The delivery thread of the last connection, by its mark, while the Connect in progress waits for its end.
    joined: Option<Arc<OnceLock<ThreadMark>>>,
    /// The connections that threads are ending, by number, one for each thread that still wants the delivery lock.
    ending: Vec<u64>,
    /// Incremented when a connection is established or released; waiting threads of an older connection
    /// notice it and stop.
    generation: u64,
    model: CallbackModel,
    callbacks_enabled: bool,
    /// The federate ambassador of the connection takes the callback request messages as they came
    /// ([`RtiAmbassador::connect_raw`]): it decodes logical times itself.
    raw_federate: bool,
    /// Logical time implementation of the joined federation execution; `Some` exactly while joined.
    joined_time: Option<JoinedTime>,
    /// Logical time implementation used to decode callbacks: the one of the latest join on this
    /// connection. It outlives a resignation, because callbacks sent before it may still be queued.
    callback_time: Option<JoinedTime>,
    /// The one of the callback in progress (`in_callback`), taken from `callback_time` when the callback
    /// was taken for delivery; `None` between callbacks and for a Connection Lost.
    delivering_time: Option<JoinedTime>,
    /// Number of Join Federation Execution invocations in flight.
    joining: u32,
    /// Number of Join Federation Execution invocations that have sent their request on this ambassador.
    joins_started: u64,
    /// The thread that is executing a callback right now.
    in_callback: Option<ThreadMark>,
    /// The threads that are dropping the federate ambassador of a connection that has ended, each with the
    /// number of that connection.
    retiring: Vec<(ThreadMark, u64)>,
    /// Fault description of a lost connection the federate has not been told about yet.
    lost: Option<String>,
    /// Callbacks pulled from the link and not delivered yet, oldest first.
    pending: VecDeque<Received>,
    /// The delivery thread of the IMMEDIATE model.
    thread: Option<DeliveryThread>,
    /// Number of successful Connect invocations: whose federate ambassador `Shared::federate` holds.
    connections: u64,
    /// The last connection has not been released yet; still true once it is lost.
    unreleased: bool,
    /// The turns of the threads that want the delivery lock, in the order they get it. A mutex may go again and
    /// again to a thread that releases it and takes it back at once, as one that evokes in a loop does: such a
    /// thread queues behind those that are already waiting.
    queue: VecDeque<u64>,
    /// Number of turns given so far.
    turns: u64,
    save_in_progress: bool,
    restore_in_progress: bool,
}

impl State {
    fn within_callback(&self) -> bool {
        self.in_callback == Some(ThreadMark::current())
    }

    /// There is no connection, and a thread that makes or ends one needs the delivery lock: an Evoke, which has
    /// nothing to deliver, must not keep it. Who ends an older connection than the last one needs it no more.
    fn needs_delivery_lock(&self) -> bool {
        self.link.is_none() && (self.connecting || self.ending.contains(&self.connections))
    }

    /// The delivery thread of the last connection when it was lost, which the next Connect waits for.
    fn stale_thread(&self) -> Option<ThreadMark> {
        let mark = self.thread.as_ref().map(|thread| &thread.mark).or(self.joined.as_ref())?;
        mark.get().copied()
    }

    /// Forgets everything tied to a federation execution membership.
    fn leave_federation(&mut self) {
        self.joined_time = None;
        self.save_in_progress = false;
        self.restore_in_progress = false;
    }

    /// Forgets everything tied to a connection.
    fn leave_connection(&mut self) -> Option<Arc<dyn RtiLink>> {
        self.leave_federation();
        self.callback_time = None;
        self.pending.clear();
        self.link.take()
    }

    fn check_save_restore(&self) -> RtiResult<()> {
        if self.save_in_progress {
            return Err(RtiError::new(ExceptionKind::SaveInProgress, "a federate save is in progress"));
        }
        if self.restore_in_progress {
            return Err(RtiError::new(ExceptionKind::RestoreInProgress, "a federate restore is in progress"));
        }
        Ok(())
    }
}

/// The delivery thread of a connection in the IMMEDIATE model.
struct DeliveryThread {
    handle: JoinHandle<()>,
    /// Which thread it is, once it runs.
    mark: Arc<OnceLock<ThreadMark>>,
}

impl DeliveryThread {
    /// Waits for the end of the thread, unless it is the calling one.
    fn join(self) {
        if self.mark.get() != Some(&ThreadMark::current()) {
            let _ = self.handle.join();
        }
    }
}

/// Something to hand to the federate ambassador.
enum Item {
    /// The link reported a fault: Connection Lost (4.4), produced locally.
    Lost(String),
    /// A callback request from the RTI.
    Callback(Box<Received>),
}

/// The federation execution membership a callback belongs to, for the logical time implementation its
/// times are in.
enum Membership {
    /// The one current when the callback was taken from the link (the logical time implementation of the
    /// latest successful Join of the connection, `None` before the first).
    Fixed(Option<JoinedTime>),
    /// Taken while a Join was in flight, or one began while the library waited for it: the RTI may have
    /// sent it as the first callback of the new membership. It belongs to the outcome of that Join, known
    /// when the callback is delivered (`Shared::deliver_request`).
    OfJoinInFlight,
}

/// A callback taken from the link and not delivered yet.
struct Received {
    callback: LinkCallback,
    membership: Membership,
}

/// What a callback tells the ambassador about the federate, read from the alternative of its message:
/// whether a federate save or restore is in progress (needed by 10.59 and 10.60), whether the federate
/// stays joined and connected.
#[derive(Clone, Copy)]
enum Effect {
    Nothing,
    SaveBegun,
    SaveEnded,
    RestoreBegun,
    RestoreEnded,
    Resigned,
    Severed,
}

impl Effect {
    fn of(callback: &WireCallback) -> Self {
        match callback {
            WireCallback::InitiateFederateSave(_) | WireCallback::InitiateFederateSaveWithTime(_) => {
                Effect::SaveBegun
            }
            WireCallback::FederationSaved(_) | WireCallback::FederationNotSaved(_) => Effect::SaveEnded,
            WireCallback::FederationRestoreBegun(_) => Effect::RestoreBegun,
            WireCallback::FederationRestored(_) | WireCallback::FederationNotRestored(_) => {
                Effect::RestoreEnded
            }
            WireCallback::FederateResigned(_) => Effect::Resigned,
            WireCallback::ConnectionLost(_) => Effect::Severed,
            _ => Effect::Nothing,
        }
    }
}

/// What remains to be done once a callback has returned.
enum After {
    Nothing,
    /// The RTI resigned the federate: it is no longer joined.
    Resigned,
    /// The RTI announced the end of the connection.
    Severed,
}

struct Shared {
    source: LinkSource,
    state: Mutex<State>,
    /// Signalled on every change of `state` a waiting thread may care about.
    changed: Condvar,
    /// The federate ambassador. Its mutex is the delivery lock: whoever holds it is the only one pulling
    /// callbacks from the link and invoking the federate (12.8). Never waited for with `state` held, and only
    /// taken through `Shared::lock_federate`, `lock_federate_unless` and `try_lock_federate`, which give it with
    /// what tells the threads in the queue that it is free again.
    federate: Mutex<Option<BoxedFederate>>,
}

impl Shared {
    fn new(source: LinkSource) -> Self {
        Shared {
            source,
            state: Mutex::new(State {
                link: None,
                connecting: false,
                joined: None,
                ending: Vec::new(),
                generation: 0,
                model: CallbackModel::Evoked,
                callbacks_enabled: true,
                raw_federate: false,
                joined_time: None,
                callback_time: None,
                delivering_time: None,
                joining: 0,
                joins_started: 0,
                in_callback: None,
                retiring: Vec::new(),
                lost: None,
                pending: VecDeque::new(),
                thread: None,
                connections: 0,
                unreleased: false,
                queue: VecDeque::new(),
                turns: 0,
                save_in_progress: false,
                restore_in_progress: false,
            }),
            changed: Condvar::new(),
            federate: Mutex::new(None),
        }
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the delivery lock, in turn with the other threads that want it.
    fn lock_federate(&self) -> Delivery<'_> {
        loop {
            if let Some(delivery) = self.lock_federate_unless(|_| false) {
                return delivery;
            }
        }
    }

    /// [`Shared::lock_federate`], unless there is no reason to wait for it, or none any more: `None` once `over`.
    /// Whoever makes it so signals `changed`.
    fn lock_federate_unless(&self, over: impl Fn(&State) -> bool) -> Option<Delivery<'_>> {
        let mut state = self.lock();
        let turn = state.turns;
        state.turns += 1;
        state.queue.push_back(turn);
        let delivery = loop {
            if over(&state) {
                break None;
            }
            if state.queue.front() == Some(&turn)
                && let Some(delivery) = self.try_lock_federate()
            {
                break Some(delivery);
            }
            state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        };
        state.queue.retain(|other| *other != turn);
        if delivery.is_none() && !state.queue.is_empty() {
            // It may have been the turn of the calling thread.
            self.changed.notify_all();
        }
        delivery
    }

    /// Takes the delivery lock if it is free, whoever waits for it.
    fn try_lock_federate(&self) -> Option<Delivery<'_>> {
        let federate = match self.federate.try_lock() {
            Ok(federate) => federate,
            Err(TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
            Err(TryLockError::WouldBlock) => return None,
        };
        Some(Delivery { federate, _free: Free(self) })
    }

    /// The link reported a fault: enter the Not Connected state and remember that the federate has to be
    /// told with Connection Lost (4.4). Does nothing if `link` is not the current link any more.
    fn mark_lost(&self, link: &Arc<dyn RtiLink>, reason: String) {
        {
            let mut state = self.lock();
            if !state.link.as_ref().is_some_and(|current| Arc::ptr_eq(current, link)) {
                return;
            }
            state.leave_connection();
            state.lost = Some(reason);
            self.changed.notify_all();
        }
        link.close();
    }

    /// The RTI itself announced the end of the connection: enter the Not Connected state silently.
    fn sever(&self, link: &Arc<dyn RtiLink>) {
        {
            let mut state = self.lock();
            if !state.link.as_ref().is_some_and(|current| Arc::ptr_eq(current, link)) {
                return;
            }
            state.leave_connection();
            self.changed.notify_all();
        }
        link.close();
    }

    /// Leaves the Connected state on purpose (Disconnect or drop): closes the link, stops the delivery
    /// thread and drops the federate ambassador.
    ///
    /// Waits for the callback in progress, unless that callback waits for the calling thread
    /// ([`Wait::begin`]): it then drops the federate ambassador once it has returned, as it does when it has
    /// ended the connection itself (`Shared::deliver`). A callback that waits has begun, so that none begins
    /// after this has returned. When only the drop of a federate ambassador waits for the calling thread, the
    /// callback in progress is still waited for: the library may have taken it without having begun it. Waits
    /// for no Evoke that has nothing to deliver, nor for anything of a connection that another thread makes
    /// meanwhile. Only who ends the connection waits for the drops that follow.
    ///
    /// Does nothing when `only` is the number of an older connection: another thread has ended that one, and what
    /// is there now is none of the caller's business.
    fn release(self: &Arc<Self>, only: Option<u64>) {
        let (link, thread, connection, ends, ending) = {
            let mut state = self.lock();
            if only.is_some_and(|connection| connection != state.connections) {
                return;
            }
            state.generation += 1;
            state.lost = None;
            state.callbacks_enabled = true;
            let ends = std::mem::take(&mut state.unreleased);
            let link = state.leave_connection();
            let thread = state.thread.take();
            let connection = state.connections;
            let ending = (!state.within_callback()).then(|| {
                state.ending.push(connection);
                Ending(self, connection)
            });
            self.changed.notify_all();
            (link, thread, connection, ends, ending)
        };
        if let Some(link) = link {
            link.close();
        }
        // Within a callback, the delivery lock is the caller's.
        let Some(ending) = ending else { return };
        let for_the_drops = if ends { Wait::begin(self, Until::Dropped(connection)) } else { None };
        let drops = for_the_drops.is_some();
        let Some(wait) = for_the_drops.or_else(|| Wait::begin(self, Until::Replaced(connection))) else {
            return;
        };
        // Another thread may connect meanwhile: the federate ambassador is then the one of its connection.
        let federate = self
            .lock_federate_unless(|state| state.connections != connection)
            .and_then(|mut delivery| delivery.federate.take());
        // Before the thread is waited for, which may be dropping the federate ambassador: that may take long, and
        // needs no delivery lock.
        drop(ending);
        if let Some(thread) = thread.filter(|_| drops) {
            thread.join();
        }
        // Over before the federate ambassador is dropped, which may take long: a callback of a new connection
        // that ends the one of the calling thread meanwhile closes no circle.
        drop(wait);
        drop(federate);
        // The thread that evoked the last callback may be dropping the federate ambassador. Only who ended the
        // connection waits for that: the drop may itself be waiting for a thread that calls Close again.
        if drops {
            let Some(_wait) = Wait::begin(self, Until::Dropped(connection)) else { return };
            let current = ThreadMark::current();
            let mut state = self.lock();
            while state.connections == connection
                && state.retiring.iter().any(|(thread, _)| *thread != current)
            {
                state = self.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
            }
        }
    }

    /// Before an Evoke takes the delivery lock: waits while there is no connection and another thread needs that
    /// lock to make one or to end the last one, no later than `deadline` (10.57). False when that thread waits
    /// for the calling one, directly or through others: the Evoke then delivers nothing, as in any circle.
    fn give_way(self: &Arc<Self>, deadline: Option<Instant>) -> bool {
        loop {
            let connections = {
                let state = self.lock();
                if !state.needs_delivery_lock() {
                    return true;
                }
                if state.stale_thread() == Some(ThreadMark::current()) {
                    // The federate ambassador of the last connection evokes while it is dropped: the Connect waits
                    // for the end of this thread.
                    return false;
                }
                state.connections
            };
            let Some(_wait) = Wait::begin(self, Until::Connected(connections)) else { return false };
            let mut state = self.lock();
            // Another thread may need the lock again after a connection made and lost meanwhile, whose callback it
            // waits for: that is another wait, to be announced.
            while state.needs_delivery_lock() && state.connections == connections {
                state = match deadline {
                    Some(deadline) => {
                        let now = Instant::now();
                        if now >= deadline {
                            return true;
                        }
                        self.changed
                            .wait_timeout(state, deadline - now)
                            .unwrap_or_else(PoisonError::into_inner)
                            .0
                    }
                    None => self.changed.wait(state).unwrap_or_else(PoisonError::into_inner),
                };
            }
        }
    }

    /// Waits up to `wait` for the next thing to deliver and marks the calling thread as executing a
    /// callback. Must be called with the delivery lock held. Returns `None` on timeout and when the
    /// connection `generation` belongs to is gone. A wait too long to be represented has no end.
    fn take_deliverable(&self, generation: u64, wait: Duration) -> Option<Item> {
        let deadline = Instant::now().checked_add(wait);
        loop {
            let (link, joins) = {
                let mut state = self.lock();
                loop {
                    if state.generation != generation {
                        return None;
                    }
                    if state.callbacks_enabled {
                        if let Some(reason) = state.lost.take() {
                            state.in_callback = Some(ThreadMark::current());
                            return Some(Item::Lost(reason));
                        }
                        if let Some(callback) = state.pending.pop_front() {
                            state.in_callback = Some(ThreadMark::current());
                            return Some(Item::Callback(Box::new(callback)));
                        }
                        if let Some(link) = state.link.clone() {
                            break (link, state.joins_started);
                        }
                    }
                    // The delivery lock, which this thread holds, is needed to make a connection or to end
                    // the last one: give up the wait, nothing can be delivered before that is done.
                    if state.needs_delivery_lock() {
                        return None;
                    }
                    // Callbacks are disabled or there is no connection: wait for that to change.
                    state = match deadline {
                        Some(deadline) => {
                            let now = Instant::now();
                            if now >= deadline {
                                return None;
                            }
                            self.changed
                                .wait_timeout(state, deadline - now)
                                .unwrap_or_else(PoisonError::into_inner)
                                .0
                        }
                        None => self.changed.wait(state).unwrap_or_else(PoisonError::into_inner),
                    };
                }
            };
            let slice = deadline.map_or(POLL_INTERVAL, |deadline| {
                deadline.saturating_duration_since(Instant::now()).min(POLL_INTERVAL)
            });
            match link.next_callback(Some(slice)) {
                Ok(Some(callback)) => self.receive(generation, joins, callback),
                Ok(None) => {
                    if deadline.is_some_and(|deadline| Instant::now() >= deadline) {
                        return None;
                    }
                }
                Err(LinkError::Lost(reason)) => self.mark_lost(&link, reason),
                Err(error) => self.mark_lost(&link, error.to_string()),
            }
        }
    }

    /// An Evoke Multiple Callbacks with nothing to deliver stops early: its connection is gone, or there is
    /// none and another thread needs the delivery lock.
    fn evoke_over(&self, generation: u64) -> bool {
        let state = self.lock();
        state.generation != generation || state.needs_delivery_lock()
    }

    /// Queues a callback just taken from the link of the connection `generation`, with its membership:
    /// the current one, unless a Join is in flight or one began since `joins` was read, before the library
    /// started to wait for the callback.
    fn receive(&self, generation: u64, joins: u64, callback: LinkCallback) {
        let mut state = self.lock();
        if state.generation != generation {
            return;
        }
        let membership = if state.joining == 0 && state.joins_started == joins {
            Membership::Fixed(state.callback_time.clone())
        } else {
            Membership::OfJoinInFlight
        };
        state.pending.push_back(Received { callback, membership });
    }

    /// Before a Join sends its request: takes the callbacks already waiting in the link, which the RTI sent
    /// before it saw that Join, so that they keep the membership current now. Only when no other thread
    /// holds the delivery lock (a callback in progress, an Evoke, the thread of the IMMEDIATE model, which
    /// take the callbacks themselves as they arrive), and for no longer than `POLL_INTERVAL`.
    fn take_waiting_callbacks(&self) {
        let Some(_delivery) = self.try_lock_federate() else { return };
        let deadline = Instant::now() + POLL_INTERVAL;
        while Instant::now() < deadline {
            let (link, generation, joins) = {
                let state = self.lock();
                match state.link.clone() {
                    Some(link) => (link, state.generation, state.joins_started),
                    None => return,
                }
            };
            match link.next_callback(Some(Duration::ZERO)) {
                Ok(Some(callback)) => self.receive(generation, joins, callback),
                Ok(None) => return,
                Err(LinkError::Lost(reason)) => return self.mark_lost(&link, reason),
                Err(error) => return self.mark_lost(&link, error.to_string()),
            }
        }
    }

    /// The pending callback indicator of 10.57 and 10.58. Must be called with the delivery lock held.
    fn has_pending(&self, generation: u64) -> bool {
        let (link, joins) = {
            let state = self.lock();
            if state.generation != generation {
                return false;
            }
            if !state.pending.is_empty() || state.lost.is_some() {
                return true;
            }
            match state.link.clone() {
                Some(link) => (link, state.joins_started),
                None => return false,
            }
        };
        match link.next_callback(Some(Duration::ZERO)) {
            Ok(Some(callback)) => {
                self.receive(generation, joins, callback);
                true
            }
            Ok(None) => false,
            Err(LinkError::Lost(reason)) => {
                self.mark_lost(&link, reason);
                true
            }
            Err(error) => {
                self.mark_lost(&link, error.to_string());
                true
            }
        }
    }

    /// Hands one item to the federate ambassador and answers the RTI. `take_deliverable` has already
    /// marked the calling thread as executing a callback, for the connection `generation` belongs to.
    ///
    /// When that connection was released during the callback (Close, or the last clone of the ambassador
    /// dropped by the callback itself), the federate ambassador goes with it: it is taken out and returned,
    /// for the caller to drop once it has let go of the delivery lock, since dropping it may release the
    /// ambassador and take that lock again.
    #[must_use]
    fn deliver(
        &self,
        federate: &mut Option<BoxedFederate>,
        item: Item,
        generation: u64,
    ) -> Option<Retired<'_>> {
        let in_callback = InCallback::begin();
        match item {
            Item::Lost(fault_description) => {
                let outcome = match federate.as_mut() {
                    Some(BoxedFederate::Typed(federate)) => {
                        run(federate, Callback::ConnectionLost { fault_description })
                    }
                    Some(BoxedFederate::Raw(federate)) => {
                        let lost = WireCallback::ConnectionLost(proto::ConnectionLost { fault_description });
                        run_raw(federate, proto::CallbackRequest { callback_request: Some(lost) })
                    }
                    None => Ok(()),
                };
                if let Err(error) = outcome {
                    tracing::warn!(%error, "the Connection Lost callback failed");
                }
            }
            Item::Callback(delivery) => self.deliver_request(federate, *delivery),
        }
        let mut state = self.lock();
        state.in_callback = None;
        state.delivering_time = None;
        self.changed.notify_all();
        if state.generation == generation {
            return None;
        }
        let federate = federate.take()?;
        // The delivery lock is held: there has been no Connect since.
        let connection = state.connections;
        state.retiring.push((ThreadMark::current(), connection));
        Some(Retired { _federate: federate, _retiring: Retiring { shared: self, _in_callback: in_callback } })
    }

    fn deliver_request(&self, federate: &mut Option<BoxedFederate>, delivery: Received) {
        let Received { callback: LinkCallback { id, request }, membership } = delivery;
        let (link, cx) = {
            let mut state = self.lock();
            // A join in flight decides how logical times are decoded, and its success starts the
            // membership afresh: a callback the RTI sent after its response (Initiate Federate Save,
            // Federation Restore Begun) must be noted after it, for a raw federate ambassador too. Wait for
            // its outcome (bounded, so that an RTI holding back the join response cannot block delivery for
            // good).
            let deadline = Instant::now() + JOIN_WAIT;
            while state.joining > 0 {
                let now = Instant::now();
                if now >= deadline {
                    break;
                }
                state = self
                    .changed
                    .wait_timeout(state, deadline - now)
                    .unwrap_or_else(PoisonError::into_inner)
                    .0;
            }
            let time = match membership {
                Membership::Fixed(time) => time,
                Membership::OfJoinInFlight => state.callback_time.clone(),
            };
            let cx = WireCx::joined(time.as_ref());
            state.delivering_time = time;
            (state.link.clone(), cx)
        };
        let mut after = After::Nothing;
        let outcome = match request.callback_request {
            None => Err(FederateInternalError::new("callback request without a known alternative")),
            Some(wire) => {
                let effect = Effect::of(&wire);
                match federate.as_mut() {
                    Some(BoxedFederate::Raw(federate)) => {
                        after = self.note(effect);
                        run_raw(federate, proto::CallbackRequest { callback_request: Some(wire) })
                    }
                    typed => match Callback::from_wire(wire, &cx) {
                        Ok(callback) => {
                            after = self.note(effect);
                            match typed {
                                Some(BoxedFederate::Typed(federate)) => run(federate, callback),
                                _ => Ok(()),
                            }
                        }
                        Err(error) => {
                            Err(FederateInternalError::new(format!("cannot decode the callback: {error}")))
                        }
                    },
                }
            }
        };
        let response = match outcome {
            Ok(()) => CallbackReply::CallbackSucceeded(proto::CallbackSucceeded {}),
            Err(error) => {
                tracing::warn!(%error, "a callback failed");
                CallbackReply::CallbackFailed(proto::ExceptionData {
                    exception_name: FederateInternalError::NAME.to_owned(),
                    details: error.message,
                })
            }
        };
        if let Some(link) = &link {
            let response = proto::CallbackResponse { callback_response: Some(response) };
            if let Err(error) = link.respond(id, response) {
                tracing::debug!(%error, "could not send a callback response");
            }
        }
        match after {
            After::Nothing => {}
            After::Resigned => self.lock().leave_federation(),
            After::Severed => {
                if let Some(link) = &link {
                    self.sever(link);
                }
            }
        }
    }

    /// Bookkeeping driven by the callbacks themselves: whether a federate save or restore is in progress
    /// (needed by 10.59 and 10.60) and whether the federate stays joined and connected.
    fn note(&self, effect: Effect) -> After {
        let mut state = self.lock();
        match effect {
            Effect::SaveBegun => state.save_in_progress = true,
            Effect::SaveEnded => state.save_in_progress = false,
            Effect::RestoreBegun => state.restore_in_progress = true,
            Effect::RestoreEnded => state.restore_in_progress = false,
            Effect::Resigned => return After::Resigned,
            Effect::Severed => return After::Severed,
            Effect::Nothing => {}
        }
        After::Nothing
    }
}

impl Awaited for Shared {
    fn busy_threads(&self, until: Until) -> Vec<ThreadMark> {
        let state = self.lock();
        let last = match until {
            Until::Returned => u64::MAX,
            Until::Dropped(last) | Until::Replaced(last) | Until::Connected(last) => last,
        };
        // The callback in progress is one of the last connection: a Connect needs the delivery lock.
        let callback = state.in_callback.filter(|_| state.connections <= last);
        let stale = state.stale_thread().filter(|_| state.connections <= last);
        let retiring = state.retiring.iter().filter(|(thread, connection)| match until {
            Until::Dropped(_) => *connection <= last,
            Until::Connected(_) => stale == Some(*thread),
            Until::Returned | Until::Replaced(_) => false,
        });
        callback.into_iter().chain(retiring.map(|(thread, _)| *thread)).collect()
    }
}

/// The delivery lock, held.
struct Delivery<'a> {
    // Released first, then the threads in the queue are told: in the order of the fields.
    federate: MutexGuard<'a, Option<BoxedFederate>>,
    _free: Free<'a>,
}

/// Tells the threads in the queue that the delivery lock is free, when this is dropped. Never dropped with `state`
/// held.
struct Free<'a>(&'a Shared);

impl Drop for Free<'_> {
    fn drop(&mut self) {
        // A thread that found the lock taken waits by the time `state` can be locked: it cannot miss this.
        if !self.0.lock().queue.is_empty() {
            self.0.changed.notify_all();
        }
    }
}

/// The federate ambassador of a connection that was released during its last callback, to be dropped by the
/// thread of that callback, without a lock.
struct Retired<'a> {
    // Dropped first, then the mark that says so: in the order of the fields, also when the drop panics.
    _federate: BoxedFederate,
    _retiring: Retiring<'a>,
}

/// The calling thread is dropping a federate ambassador, until this is dropped.
struct Retiring<'a> {
    shared: &'a Shared,
    /// The code of the federate runs, as in a callback.
    _in_callback: InCallback,
}

impl Drop for Retiring<'_> {
    fn drop(&mut self) {
        let current = ThreadMark::current();
        let mut state = self.shared.lock();
        if let Some(last) = state.retiring.iter().rposition(|(thread, _)| *thread == current) {
            state.retiring.remove(last);
        }
        self.shared.changed.notify_all();
    }
}

/// Runs the federate's code. A panic in it is reported like a failed callback instead of tearing down the
/// delivery thread.
fn run(federate: &mut Box<dyn FederateAmbassador + Send>, callback: Callback) -> CallbackResult {
    match catch_unwind(AssertUnwindSafe(|| federate.handle_callback(callback))) {
        Ok(result) => result,
        Err(_) => Err(FederateInternalError::new("the federate ambassador panicked")),
    }
}

/// [`run`] for a raw federate ambassador.
fn run_raw(
    federate: &mut Box<dyn RawFederateAmbassador + Send>,
    request: proto::CallbackRequest,
) -> CallbackResult {
    match catch_unwind(AssertUnwindSafe(|| federate.handle_callback_request(request))) {
        Ok(result) => result,
        Err(_) => Err(FederateInternalError::new("the federate ambassador panicked")),
    }
}

/// Body of the delivery thread of the IMMEDIATE callback model.
fn immediate_loop(shared: &Shared, generation: u64) {
    let over =
        |state: &State| state.generation != generation || (state.link.is_none() && state.lost.is_none());
    while let Some(mut delivery) = shared.lock_federate_unless(over) {
        if let Some(item) = shared.take_deliverable(generation, POLL_INTERVAL) {
            let retired = shared.deliver(&mut delivery.federate, item, generation);
            drop(delivery);
            drop(retired);
        }
    }
}

/// What one invocation of [`RtiAmbassador::evoke_callback_counted`] or
/// [`RtiAmbassador::evoke_multiple_callbacks_counted`] did. An extension of this library: the services of
/// the standard (10.57, 10.58) return the pending callback indicator alone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct EvokeOutcome {
    /// The callbacks this invocation delivered, each taken once: the RTI-initiated services it invoked on
    /// the federate ambassador, the Connection Lost of a fault the library detected (4.4), and a callback
    /// request it could not decode, answered to the RTI with `FederateInternalError` instead of being
    /// invoked (an RTI that conforms to Annex D sends none). At most one for Evoke Callback; zero in the
    /// IMMEDIATE callback model.
    pub delivered: usize,
    /// The pending callback indicator of 10.57 and 10.58: what the services of the standard return.
    pub pending: bool,
}

/// A thread ends the connection of this number and is about to take the delivery lock, until this is dropped.
struct Ending<'a>(&'a Shared, u64);

impl Drop for Ending<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        if let Some(one) = state.ending.iter().position(|connection| *connection == self.1) {
            state.ending.swap_remove(one);
        }
        self.0.changed.notify_all();
    }
}

/// Releases the connection when the last [`RtiAmbassador`] clone goes away.
struct Owner {
    shared: Arc<Shared>,
}

impl Drop for Owner {
    fn drop(&mut self) {
        self.shared.release(None);
    }
}

/// The federate's access to the RTI: every federate-initiated service of clauses 4 to 10 as a method.
///
/// The ambassador is `Send + Sync` and cheap to clone; all clones are the same ambassador and services may
/// be invoked from several threads at once (12.8). Each ambassador has at most one connection to an RTI
/// and one federate ambassador (12.7). Dropping the last clone releases the connection, as
/// [`RtiAmbassador::close`] does.
///
/// A federate ambassador that wants to invoke services from inside its callbacks should keep a
/// [`WeakRtiAmbassador`] (see [`RtiAmbassador::downgrade`]): a strong clone stored inside the federate
/// ambassador keeps the connection alive until Disconnect is invoked.
#[derive(Clone)]
pub struct RtiAmbassador {
    owner: Arc<Owner>,
    /// How long a service waits for the RTI; this handle's own, see [`RtiAmbassador::with_call_timeout`].
    call_timeout: Option<Duration>,
}

/// A reference to an [`RtiAmbassador`] that does not keep its connection alive.
#[derive(Clone)]
pub struct WeakRtiAmbassador {
    owner: Weak<Owner>,
    call_timeout: Option<Duration>,
}

impl WeakRtiAmbassador {
    /// The ambassador, unless its last clone was dropped. The handle has the call timeout of the one this
    /// reference was made from.
    pub fn upgrade(&self) -> Option<RtiAmbassador> {
        self.owner.upgrade().map(|owner| RtiAmbassador { owner, call_timeout: self.call_timeout })
    }
}

impl std::fmt::Debug for WeakRtiAmbassador {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("WeakRtiAmbassador")
    }
}

impl Default for RtiAmbassador {
    fn default() -> Self {
        Self::new()
    }
}

impl std::fmt::Debug for RtiAmbassador {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let state = self.shared().lock();
        f.debug_struct("RtiAmbassador")
            .field("connected", &state.link.is_some())
            .field("callback_model", &state.model)
            .field("callbacks_enabled", &state.callbacks_enabled)
            .field("time_kind", &state.joined_time.as_ref().and_then(JoinedTime::kind))
            .field("time_implementation", &state.joined_time.as_ref().map(JoinedTime::name))
            .field("call_timeout", &self.call_timeout)
            .finish()
    }
}

impl RtiAmbassador {
    fn from_source(source: LinkSource) -> Self {
        RtiAmbassador { owner: Arc::new(Owner { shared: Arc::new(Shared::new(source)) }), call_timeout: None }
    }

    /// An ambassador whose Connect opens its link with the process-wide connectors (see
    /// [`register_connector`](crate::register_connector)), selected by the scheme of the RTI address.
    pub fn new() -> Self {
        Self::from_source(LinkSource::Global)
    }

    /// An ambassador whose Connect opens its link with the given connectors.
    pub fn with_connectors(connectors: Connectors) -> Self {
        Self::from_source(LinkSource::Connectors(connectors))
    }

    /// An ambassador whose Connect opens its link with `factory`, whatever the RTI address. The result of
    /// Connect tells that the RTI address was used when the factory says the address chose it
    /// ([`LinkFactory::open_selected`]).
    pub fn with_connector(factory: impl LinkFactory + 'static) -> Self {
        Self::from_source(LinkSource::Factory(Box::new(factory)))
    }

    /// An ambassador whose Connect uses a link the application has already built. The link serves one
    /// connection: after Disconnect, a second Connect fails with `ConnectionFailed`.
    pub fn with_link(link: Arc<dyn RtiLink>) -> Self {
        Self::from_source(LinkSource::Link(Mutex::new(Some(link))))
    }

    /// A reference that does not keep the connection alive, for use inside a federate ambassador.
    pub fn downgrade(&self) -> WeakRtiAmbassador {
        WeakRtiAmbassador { owner: Arc::downgrade(&self.owner), call_timeout: self.call_timeout }
    }

    /// A handle to this same ambassador whose services wait at most `timeout` for the answer of the RTI;
    /// `None` waits without limit, as every new ambassador does. An extension of this library, not part
    /// of the standard.
    ///
    /// The handle shares everything with this one (connection, federate ambassador, joined federation
    /// execution) but the time limit: keep it to bound every service of the federate, or make one for a
    /// single invocation.
    ///
    /// ```
    /// # use std::time::Duration;
    /// # use microrti_client::testing::MockLink;
    /// # use microrti_client::{CallbackModel, NullFederateAmbassador, RtiAmbassador, is_call_timeout};
    /// # let link = MockLink::new();
    /// # let rti = RtiAmbassador::with_link(link.clone());
    /// # rti.connect(NullFederateAmbassador, CallbackModel::Evoked)?;
    /// # link.push_no_reply();
    /// let bounded = rti.with_call_timeout(Some(Duration::from_millis(50)));
    /// match bounded.get_object_class_handle("HLAobjectRoot.Food") {
    ///     Err(error) if is_call_timeout(&error) => println!("the RTI is slow: {error}"),
    ///     other => println!("{other:?}"),
    /// }
    /// # Ok::<(), microrti_client::RtiError>(())
    /// ```
    ///
    /// When the time limit passes, the service fails with `RTIinternalError`, recognized by
    /// [`is_call_timeout`]:
    ///
    /// * the request was sent, and the RTI may still carry the service out. Its response, when it arrives,
    ///   is dropped and never taken for the response of another invocation: the Federate Protocol session
    ///   matches each response with its request by sequence number (12.13.4);
    /// * the connection stays, and what the ambassador knows of it does not change. After Join Federation
    ///   Execution or Resign Federation Execution given up, whether the federate is joined is unknown:
    ///   Resign Federation Execution, or [`RtiAmbassador::close`], settles it. After Disconnect given up,
    ///   `close` ends the connection whatever the RTI did;
    /// * Connect given up closes the link it opened and fails with `ConnectionFailed`;
    /// * the services the library carries out itself (Evoke Callback, Evoke Multiple Callbacks, Enable and
    ///   Disable Callbacks) have no time limit;
    /// * the link decides how the limit is kept ([`RtiLink::call_timeout`]): the Federate Protocol link
    ///   keeps it within the resolution of its timer (about a millisecond); an RTI in the same process
    ///   (`embedded`, [`crate::local`]) answers within the call and ignores it. A limit too long to be
    ///   added to the current instant waits without end.
    pub fn with_call_timeout(&self, timeout: Option<Duration>) -> RtiAmbassador {
        RtiAmbassador { owner: Arc::clone(&self.owner), call_timeout: timeout }
    }

    /// The time limit of the services of this handle, `None` without one (see
    /// [`RtiAmbassador::with_call_timeout`]). An extension of this library.
    pub fn call_timeout(&self) -> Option<Duration> {
        self.call_timeout
    }

    /// Sends one request over `link`, waiting for the response no longer than the call timeout of this
    /// handle: `Ok(None)` when it did not come in time.
    fn send(&self, link: &dyn RtiLink, request: Call) -> Result<Option<proto::CallResponse>, LinkError> {
        let request = proto::CallRequest { call_request: Some(request) };
        match self.call_timeout {
            Some(timeout) => link.call_timeout(request, timeout),
            None => link.call(request).map(Some),
        }
    }

    fn shared(&self) -> &Arc<Shared> {
        &self.owner.shared
    }

    /// The HLA version this API implements (`getHLAversion` of the standard APIs).
    pub fn hla_version(&self) -> &'static str {
        HLA_VERSION
    }

    /// True while in the Connected state. Also notices a fault the link has reported in the meantime.
    pub fn is_connected(&self) -> bool {
        let Some(link) = self.shared().lock().link.clone() else {
            return false;
        };
        match link.state() {
            LinkState::Open => true,
            LinkState::Lost(reason) => {
                self.shared().mark_lost(&link, reason);
                false
            }
            LinkState::Closed => {
                self.shared().mark_lost(&link, "the link to the RTI was closed".to_owned());
                false
            }
        }
    }

    /// True while joined to a federation execution: from a successful Join Federation Execution (4.11)
    /// until Resign Federation Execution (4.12) succeeds, the Federate Resigned callback (4.13) is
    /// delivered, or the connection ends. Like [`RtiAmbassador::is_connected`], it notices a fault the link
    /// has reported in the meantime. An extension of this library, not a service of the standard.
    ///
    /// [`RtiAmbassador::time_kind`] tells the same with the exception a service raises, `NotConnected`
    /// or `FederateNotExecutionMember`. After Join or Resign given up at a call timeout, the ambassador
    /// keeps what it knew before (see [`RtiAmbassador::with_call_timeout`]).
    pub fn is_joined(&self) -> bool {
        self.is_connected() && self.shared().lock().joined_time.is_some()
    }

    /// True when the calling thread is executing a callback of this ambassador, in either callback model,
    /// Connection Lost included. An extension of this library, not a service of the standard.
    ///
    /// The six services 12.8 forbids there (Connect, Disconnect, Join Federation Execution, Resign
    /// Federation Execution, Evoke Callback, Evoke Multiple Callbacks) fail with
    /// `CallNotAllowedFromWithinCallback` on such a thread. A binding to another language that does work
    /// of its own before invoking one of them, such as reading a FOM module file, asks first. Another
    /// thread gets `false` while a callback runs.
    pub fn is_within_callback(&self) -> bool {
        self.shared().lock().within_callback()
    }

    /// The callback model chosen at Connect, while connected.
    pub fn callback_model(&self) -> Option<CallbackModel> {
        let state = self.shared().lock();
        state.link.as_ref().map(|_| state.model)
    }

    /// The time representation of the federation execution the federate is joined to (the role of
    /// `getTimeFactory` in the standard APIs): use it to create and interpret logical times.
    ///
    /// Fails with `NotConnected` or `FederateNotExecutionMember`, and with `CouldNotCreateLogicalTimeFactory`
    /// when [`RtiAmbassador::join_raw`] joined a federation execution whose logical time implementation is
    /// none of the two this API provides: its times are bytes for the federate to decode.
    pub fn time_kind(&self) -> RtiResult<TimeKind> {
        let state = self.shared().lock();
        if state.link.is_none() {
            return Err(RtiError::new(ExceptionKind::NotConnected, "not connected to an RTI"));
        }
        match &state.joined_time {
            None => Err(RtiError::new(
                ExceptionKind::FederateNotExecutionMember,
                "not joined to a federation execution",
            )),
            Some(JoinedTime::Known(kind)) => Ok(*kind),
            Some(JoinedTime::Foreign(name)) => Err(RtiError::new(
                ExceptionKind::CouldNotCreateLogicalTimeFactory,
                format!(
                    "the federation execution uses logical time implementation {name:?}, which this API does \
                     not provide: its times are only available as bytes"
                ),
            )),
        }
    }

    /// The name of the logical time implementation (4.1.5) the logical times of a callback are in. An
    /// extension of this library, not a service of the standard: for a federate ambassador that decodes
    /// logical times itself ([`RtiAmbassador::connect_raw`]), above all with a logical time implementation
    /// of its own ([`RtiAmbassador::join_raw`]). The typed federate ambassador gets its times decoded in
    /// the same implementation.
    ///
    /// A callback is in the implementation of the federation execution the federate was a member of when
    /// the library took the callback from the link: the one of the latest Join Federation Execution that
    /// had succeeded on the connection, also after Resign Federation Execution or Federate Resigned, since
    /// callbacks sent before them may still be queued. The Federate Protocol does not say which membership
    /// a callback belongs to, so two cases are decided otherwise:
    ///
    /// * a callback taken while a Join is in flight may be the first one the RTI sends for the new
    ///   membership: it belongs to the outcome of that Join, which its delivery waits for, at most 5
    ///   seconds; after that it is in the implementation known then;
    /// * when Join is invoked, the library first takes the callbacks already waiting in the link, which
    ///   keep the current membership. Another thread delivering callbacks at that moment (in Evoke
    ///   Callback, Evoke Multiple Callbacks, or the thread of the IMMEDIATE model) takes them itself as
    ///   they arrive; but one that arrives while that thread executes a callback is taken later, and is
    ///   then decided as in the first case.
    ///
    /// Invoked by a callback of this ambassador, on the thread executing it, it tells the implementation
    /// of that callback, whatever another thread joins meanwhile: `None` for a callback taken before the
    /// first successful Join of the connection, and within the Connection Lost of a fault the library
    /// detected (4.4), which belongs to no federation execution. Elsewhere it tells the implementation of
    /// the latest successful Join of the connection, `None` before the first one and without a connection.
    pub fn callback_time_implementation_name(&self) -> Option<String> {
        let state = self.shared().lock();
        let time = if state.within_callback() { &state.delivering_time } else { &state.callback_time };
        time.as_ref().map(|time| time.name().to_owned())
    }

    pub(crate) fn wire_cx(&self) -> WireCx {
        WireCx::joined(self.shared().lock().joined_time.as_ref())
    }

    /// [`RtiAmbassador::wire_cx`] for a service that needs a connection: `NotConnected` comes before any
    /// exception the encoding of the arguments can raise, such as `CouldNotOpenFOM` for a module file that
    /// cannot be read (1.6, 4.5.5, 4.11.5), and nothing is read then.
    pub(crate) fn connected_wire_cx(&self) -> RtiResult<WireCx> {
        let state = self.shared().lock();
        if state.link.is_none() {
            return Err(RtiError::new(ExceptionKind::NotConnected, "not connected to an RTI"));
        }
        Ok(WireCx::joined(state.joined_time.as_ref()))
    }

    /// Exchanges one request over the link. Exceptions raised by the RTI and link failures become errors;
    /// anything else is the response alternative for the caller to check.
    pub(crate) fn invoke(&self, request: Call) -> RtiResult<Reply> {
        match self.exchange(request)?.call_response {
            Some(Reply::ExceptionData(data)) => Err(RtiError::from_exception_data(&data)),
            Some(reply) => Ok(reply),
            None => Err(malformed("call response without a known alternative")),
        }
    }

    /// Exchanges one request over the link and returns the response message, an exception of the RTI
    /// included. Link failures become errors; a lost link leaves the Connected state (4.4).
    fn exchange(&self, request: Call) -> RtiResult<proto::CallResponse> {
        let Some(link) = self.shared().lock().link.clone() else {
            return Err(RtiError::new(ExceptionKind::NotConnected, "not connected to an RTI"));
        };
        let name = request_name(&request);
        match self.send(&*link, request) {
            Ok(Some(response)) => Ok(response),
            Ok(None) => Err(call_timed_out(name, self.call_timeout.unwrap_or_default())),
            Err(LinkError::Lost(reason)) => {
                let error = RtiError::new(ExceptionKind::NotConnected, format!("connection lost: {reason}"));
                self.shared().mark_lost(&link, reason);
                Err(error)
            }
            Err(LinkError::Closed) => {
                Err(RtiError::new(ExceptionKind::NotConnected, "the link to the RTI is closed"))
            }
            Err(error) => Err(RtiError::internal(error.to_string())),
        }
    }

    /// Exchanges a service request the caller has encoded and returns the response of the RTI as it
    /// came, exception included. An extension of this library, not a service of the standard: for a
    /// binding to another language that encodes and decodes the Federate Protocol messages (Annex D)
    /// itself, while this ambassador keeps the state of the connection.
    ///
    /// The exchange is the one of the typed methods: it needs a connection, waits no longer than the call
    /// timeout of this handle ([`RtiAmbassador::with_call_timeout`]), and a link lost on the way leaves
    /// the Connected state as with any service: the error is `NotConnected` and the federate ambassador
    /// receives Connection Lost (4.4) once. It may be invoked from inside a callback.
    ///
    /// The response holds the alternative of the service, or `ExceptionData` for an exception the RTI
    /// raised, for the caller to map to its own exceptions (the typed methods use
    /// [`RtiError::from_exception_data`]). Its alternative is not compared with the one of the request.
    ///
    /// Fails, before anything is sent, with `RTIinternalError` for a request without an alternative and
    /// for the services whose outcome this ambassador must know: Connect (4.2) and Join Federation
    /// Execution (4.11) in their four forms, Disconnect (4.3), Resign Federation Execution (4.12). Their
    /// methods carry them out. Then with `NotConnected` without a connection or when the link is lost or
    /// closed, and with `RTIinternalError` when the call timeout passes ([`is_call_timeout`]), for a
    /// response without an alternative, or for another failure of the link.
    ///
    /// ```
    /// # use microrti_client::testing::MockLink;
    /// use microrti_client::proto::{self, call_request::CallRequest as Call, call_response::CallResponse as Reply};
    /// use microrti_client::{CallbackModel, NullFederateAmbassador, RtiAmbassador};
    /// # let link = MockLink::new();
    /// # let rti = RtiAmbassador::with_link(link.clone());
    /// rti.connect(NullFederateAmbassador, CallbackModel::Evoked)?;
    /// let request = Call::GetObjectClassHandleRequest(proto::GetObjectClassHandleRequest {
    ///     object_class_name: "HLAobjectRoot.Food".to_owned(),
    /// });
    /// # link.push_exception("FederateNotExecutionMember", "not joined");
    /// let response = rti.call_raw(proto::CallRequest { call_request: Some(request) })?;
    /// match response.call_response {
    ///     Some(Reply::GetObjectClassHandleResponse(found)) => println!("{:?}", found.result),
    ///     Some(Reply::ExceptionData(raised)) => println!("the RTI raised {}", raised.exception_name),
    ///     _ => println!("the response of another service"),
    /// }
    /// # Ok::<(), microrti_client::RtiError>(())
    /// ```
    pub fn call_raw(&self, request: proto::CallRequest) -> RtiResult<proto::CallResponse> {
        let Some(request) = request.call_request else {
            return Err(RtiError::internal("call request without a known alternative"));
        };
        if let Some(method) = typed_only(&request) {
            let also = if method.starts_with("join_") { " or RtiAmbassador::join_raw" } else { "" };
            return Err(RtiError::internal(format!(
                "{} is not exchanged as a raw call request: invoke RtiAmbassador::{method}{also}",
                request_name(&request)
            )));
        }
        let response = self.exchange(request)?;
        if response.call_response.is_none() {
            return Err(malformed("call response without a known alternative"));
        }
        Ok(response)
    }

    fn forbid_within_callback(&self, service: &str) -> RtiResult<()> {
        if self.shared().lock().within_callback() { Err(not_allowed(service)) } else { Ok(()) }
    }

    // ---- Connect and Disconnect (4.2, 4.3) ----

    /// Connect service (4.2) without configuration and credentials; wire message `ConnectRequest`.
    ///
    /// `federate_ambassador` receives the callbacks of this connection according to `callback_model`. The
    /// link is opened for the default (empty) RTI address.
    ///
    /// After a connection in the IMMEDIATE model that was lost, Connect waits for its delivery thread to end; see
    /// [`RtiAmbassador::close`] for what the destructors of the thread-local variables of that thread must not do.
    pub fn connect(
        &self,
        federate_ambassador: impl FederateAmbassador + Send + 'static,
        callback_model: CallbackModel,
    ) -> RtiResult<ConfigurationResult> {
        self.connect_impl(BoxedFederate::Typed(Box::new(federate_ambassador)), callback_model, None, None)
    }

    /// Connect service (4.2) with credentials; wire message `ConnectWithCredentialsRequest`.
    pub fn connect_with_credentials(
        &self,
        federate_ambassador: impl FederateAmbassador + Send + 'static,
        callback_model: CallbackModel,
        credentials: &Credentials,
    ) -> RtiResult<ConfigurationResult> {
        let federate = BoxedFederate::Typed(Box::new(federate_ambassador));
        self.connect_impl(federate, callback_model, None, Some(credentials))
    }

    /// Connect service (4.2) with a configuration; wire message `ConnectWithConfigurationRequest`.
    ///
    /// The RTI address of the configuration selects the connector that opens the link. The result is the
    /// answer of the RTI completed with what the link did itself with the configuration (see
    /// [`ConfigurationUsage`](crate::ConfigurationUsage)): with the Federate Protocol link, the RTI address
    /// it reached and the settings `FED_*` and `TLS_*` it applied or could not parse.
    pub fn connect_with_configuration(
        &self,
        federate_ambassador: impl FederateAmbassador + Send + 'static,
        callback_model: CallbackModel,
        configuration: &RtiConfiguration,
    ) -> RtiResult<ConfigurationResult> {
        let federate = BoxedFederate::Typed(Box::new(federate_ambassador));
        self.connect_impl(federate, callback_model, Some(configuration), None)
    }

    /// Connect service (4.2) with a configuration and credentials; wire message
    /// `ConnectWithConfigurationAndCredentialsRequest`.
    pub fn connect_with_configuration_and_credentials(
        &self,
        federate_ambassador: impl FederateAmbassador + Send + 'static,
        callback_model: CallbackModel,
        configuration: &RtiConfiguration,
        credentials: &Credentials,
    ) -> RtiResult<ConfigurationResult> {
        let federate = BoxedFederate::Typed(Box::new(federate_ambassador));
        self.connect_impl(federate, callback_model, Some(configuration), Some(credentials))
    }

    /// Connect service (4.2) with a federate ambassador that receives each callback request message as
    /// the RTI sent it ([`RawFederateAmbassador`]). An extension of this library, not a service of the
    /// standard: for a binding to another language that decodes the messages itself.
    ///
    /// The alternative of Connect follows from the arguments: `ConnectRequest` without configuration and
    /// credentials, `ConnectWithCredentialsRequest`, `ConnectWithConfigurationRequest`,
    /// `ConnectWithConfigurationAndCredentialsRequest`. Everything else is as with the four typed methods:
    /// the callback models, the result, the exceptions.
    ///
    /// The callbacks are not decoded, so a logical time stays the bytes the RTI sent (the message is the
    /// one the protobuf files of this crate read, see [`RawFederateAmbassador`]). The ambassador
    /// reads only the alternative of each message, for its own bookkeeping: whether a federate save or
    /// restore is in progress (10.59, 10.60), whether the federate stays joined (4.13) and connected
    /// (4.4). A message without a known alternative is answered with `FederateInternalError` and does
    /// not reach the federate ambassador, as with a typed one.
    ///
    /// The four typed methods of Join Federation Execution still need a federation execution whose
    /// logical time implementation is one of [`TimeKind`]; [`RtiAmbassador::join_raw`] joins one whose
    /// implementation is the federate's own, and [`RtiAmbassador::callback_time_implementation_name`]
    /// tells which implementation the times of a callback are in.
    pub fn connect_raw(
        &self,
        federate_ambassador: impl RawFederateAmbassador + Send + 'static,
        callback_model: CallbackModel,
        configuration: Option<&RtiConfiguration>,
        credentials: Option<&Credentials>,
    ) -> RtiResult<ConfigurationResult> {
        let federate = BoxedFederate::Raw(Box::new(federate_ambassador));
        self.connect_impl(federate, callback_model, configuration, credentials)
    }

    fn connect_impl(
        &self,
        federate: BoxedFederate,
        model: CallbackModel,
        configuration: Option<&RtiConfiguration>,
        credentials: Option<&Credentials>,
    ) -> RtiResult<ConfigurationResult> {
        let shared = self.shared();
        let allowed = |state: &State| {
            if state.within_callback() {
                return Err(not_allowed("Connect"));
            }
            if state.link.is_some() || state.connecting {
                return Err(RtiError::new(
                    ExceptionKind::AlreadyConnected,
                    "this RTI ambassador is already connected",
                ));
            }
            Ok(())
        };
        let (wait, stale_thread) = loop {
            let connections = {
                let state = shared.lock();
                allowed(&state)?;
                state.connections
            };
            // The last callback of the previous connection may still be in progress; and the delivery thread of a
            // connection that was lost, which has nothing left to do, may be dropping its federate ambassador.
            let Some(wait) = Wait::begin(shared, Until::Connected(connections)) else {
                return Err(RtiError::internal(
                    "the callback in progress of the previous connection waits for the one that invokes Connect",
                ));
            };
            let mut state = shared.lock();
            allowed(&state)?;
            if state.connections != connections {
                // Another thread connected meanwhile, and that connection was lost or ended: announce the wait for
                // what is there now. Nothing changes any more once `connecting` is set.
                continue;
            }
            state.connecting = true;
            state.lost = None;
            let thread = state.thread.take();
            state.joined = thread.as_ref().map(|thread| Arc::clone(&thread.mark));
            // An Evoke waiting without a connection holds the delivery lock this Connect needs: wake it.
            shared.changed.notify_all();
            break (wait, thread);
        };
        if let Some(thread) = stale_thread {
            thread.join();
            // What is left to wait for is the delivery lock, which nobody holds who drops a federate ambassador.
            shared.lock().joined = None;
        }
        let opened = self.open(configuration, credentials);
        let mut delivery = shared.lock_federate();
        // No callback is in progress any more. The next ones are those of the new connection, for which nobody
        // waits here, not even while the previous federate ambassador is dropped.
        drop(wait);
        let mut state = shared.lock();
        state.connecting = false;
        let (link, result) = match opened {
            Ok(opened) => opened,
            Err(error) => {
                // An Evoke waiting for this Connect stops waiting for it.
                shared.changed.notify_all();
                return Err(error);
            }
        };
        state.generation += 1;
        state.model = model;
        state.callbacks_enabled = true;
        state.lost = None;
        state.leave_connection();
        if model == CallbackModel::Immediate {
            let generation = state.generation;
            let thread_shared = Arc::clone(shared);
            let mark = Arc::new(OnceLock::new());
            let own_mark = Arc::clone(&mark);
            let spawned = thread::Builder::new().name("microrti-callbacks".to_owned()).spawn(move || {
                let _ = own_mark.set(ThreadMark::current());
                immediate_loop(&thread_shared, generation);
            });
            match spawned {
                Ok(handle) => state.thread = Some(DeliveryThread { handle, mark }),
                Err(error) => {
                    drop(state);
                    link.close();
                    return Err(RtiError::internal(format!("cannot start the callback thread: {error}")));
                }
            }
        }
        state.link = Some(link);
        state.raw_federate = matches!(federate, BoxedFederate::Raw(_));
        state.connections += 1;
        state.unreleased = true;
        let previous = delivery.federate.replace(federate);
        shared.changed.notify_all();
        // The federate ambassador of a connection that was lost may use this ambassador while it is dropped.
        drop(state);
        drop(delivery);
        drop(previous);
        Ok(result)
    }

    /// Opens the link and performs the Connect exchange on it.
    fn open(
        &self,
        configuration: Option<&RtiConfiguration>,
        credentials: Option<&Credentials>,
    ) -> RtiResult<(Arc<dyn RtiLink>, ConfigurationResult)> {
        let cx = WireCx::default();
        let request = match (configuration, credentials) {
            (None, None) => Call::ConnectRequest(proto::ConnectRequest {}),
            (None, Some(credentials)) => {
                Call::ConnectWithCredentialsRequest(proto::ConnectWithCredentialsRequest {
                    credentials: credentials.to_wire(&cx)?,
                })
            }
            (Some(configuration), None) => {
                Call::ConnectWithConfigurationRequest(proto::ConnectWithConfigurationRequest {
                    rti_configuration: configuration.to_wire(&cx)?,
                })
            }
            (Some(configuration), Some(credentials)) => Call::ConnectWithConfigurationAndCredentialsRequest(
                proto::ConnectWithConfigurationAndCredentialsRequest {
                    rti_configuration: configuration.to_wire(&cx)?,
                    credentials: credentials.to_wire(&cx)?,
                },
            ),
        };
        let connection_failed =
            |error: LinkError| RtiError::new(ExceptionKind::ConnectionFailed, error.to_string());
        let default_configuration = RtiConfiguration::default();
        let (link, address_chose_connector) = self
            .shared()
            .source
            .open(configuration.unwrap_or(&default_configuration))
            .map_err(connection_failed)?;
        let name = request_name(&request);
        let outcome = match self.send(&*link, request) {
            Ok(None) => Err(RtiError::new(
                ExceptionKind::ConnectionFailed,
                format!("{CALL_TIMEOUT_MESSAGE} of {:?} to {name}", self.call_timeout.unwrap_or_default()),
            )),
            Ok(Some(response)) => {
                match (configuration.is_some(), credentials.is_some(), response.call_response) {
                    (_, _, Some(Reply::ExceptionData(data))) => Err(RtiError::from_exception_data(&data)),
                    (false, false, Some(Reply::ConnectResponse(response))) => {
                        Ok(response.configuration_result)
                    }
                    (false, true, Some(Reply::ConnectWithCredentialsResponse(response))) => {
                        Ok(response.configuration_result)
                    }
                    (true, false, Some(Reply::ConnectWithConfigurationResponse(response))) => {
                        Ok(response.configuration_result)
                    }
                    (true, true, Some(Reply::ConnectWithConfigurationAndCredentialsResponse(response))) => {
                        Ok(response.configuration_result)
                    }
                    _ => Err(unexpected_response("Connect")),
                }
            }
            Err(error) => Err(connection_failed(error)),
        };
        // Seen from the federate, the link is part of the RTI (4.2): it completes the RTI's answer.
        match outcome.and_then(|result| ConfigurationResult::from_wire(result, &cx)) {
            Ok(result) => {
                let result = link.configuration_usage().complete(result, address_chose_connector);
                Ok((link, result))
            }
            Err(error) => {
                link.close();
                Err(error)
            }
        }
    }

    /// Disconnect service (4.3); wire message `DisconnectRequest`.
    ///
    /// On success the link is closed, the delivery thread of the IMMEDIATE model has ended and the
    /// federate ambassador is dropped, except where it cannot wait for the callback in progress (see
    /// [`RtiAmbassador::close`], also for what the destructor of a thread-local variable must not do). Does
    /// nothing when not connected. A connection that another thread makes after it has ended this one meanwhile
    /// stays.
    pub fn disconnect(&self) -> RtiResult<()> {
        let shared = self.shared();
        let (link, connection) = {
            let state = shared.lock();
            if state.within_callback() {
                return Err(not_allowed("Disconnect"));
            }
            (state.link.clone(), state.connections)
        };
        if let Some(link) = &link {
            let request = Call::DisconnectRequest(proto::DisconnectRequest {});
            match self.send(&**link, request) {
                Ok(Some(response)) => match response.call_response {
                    Some(Reply::DisconnectResponse(_)) => {}
                    Some(Reply::ExceptionData(data)) => return Err(RtiError::from_exception_data(&data)),
                    _ => return Err(unexpected_response("DisconnectRequest")),
                },
                // Given up: the connection stays, see `with_call_timeout`.
                Ok(None) => {
                    return Err(call_timed_out("DisconnectRequest", self.call_timeout.unwrap_or_default()));
                }
                // The connection is gone already: there is nothing left to disconnect from.
                Err(LinkError::Lost(_) | LinkError::Closed) => {}
                Err(error) => return Err(RtiError::internal(error.to_string())),
            }
        }
        shared.release(Some(connection));
        Ok(())
    }

    /// Ends the connection without the Disconnect service, whatever the state of the federate. An extension
    /// of this library, not a service of the standard.
    ///
    /// The link is closed at once: for the Federate Protocol, the session is terminated
    /// (`CTRL_TERMINATE_SESSION`). The RTI sees the connection of the federate end as it would see it
    /// lost: a federate still joined is a lost federate (4.1.6), which the RTI resigns with its Automatic
    /// Resign Directive (4.12, 10.45), and the other federates are told as for any lost federate. The
    /// federate ambassador does not receive Connection Lost: nothing was lost. The delivery thread of the
    /// IMMEDIATE model ends, the federate ambassador is dropped, and the ambassador is in the Not
    /// Connected state: services fail with `NotConnected`, Connect may be invoked again (an ambassador made
    /// with [`RtiAmbassador::with_link`] has no second link).
    ///
    /// `close` cannot fail and may be invoked at any time: when not connected it does nothing, so a second
    /// invocation has no effect. Unlike Disconnect, which 12.8 forbids inside a callback, it may be invoked
    /// by a callback of this ambassador: the connection ends at once, services invoked afterwards by that
    /// callback fail with `NotConnected`, no other callback is delivered, and the federate ambassador is
    /// dropped once the callback has returned. Invoked on another thread while a callback is in progress,
    /// it returns when that callback has returned, as Disconnect does. A Connect in progress on another
    /// thread is not interrupted. Dropping the last clone of the ambassador does the same as `close`.
    ///
    /// On Windows, an ambassador kept in a thread-local variable of the main thread has to be closed before
    /// `main` returns: the system ends the other threads before it drops the variables of that one, and the
    /// drop of a connected ambassador then panics or never returns. In a program built with a Rust older than
    /// 1.98 the same goes for the variables of any thread: that thread may not end.
    ///
    /// One case cannot wait: a callback that ends the connection of another ambassador, whose callback in
    /// progress waits for the first one, directly or through others (two callbacks that close the
    /// ambassador of each other). The last to call then returns at once. The connection is ended all the
    /// same, no other callback is delivered, and the federate ambassador is dropped when its callback in
    /// progress has returned. When it is not that callback which waits for the first one, but the drop of a
    /// federate ambassador that an ended connection of the other ambassador has left, `close` waits for the
    /// callback, but for no drop: neither for that one nor for the one of the federate ambassador of the
    /// connection it ends, which the thread of the callback may still be dropping when `close` returns.
    ///
    /// Between two ambassadors whose callbacks end or disable each other, the last to call may also not wait
    /// when the other wait has only just ended: it then returns although a callback of the other ambassador is
    /// still in progress. This is rare, and goes for [`RtiAmbassador::disable_callbacks`] too.
    ///
    /// The delivery thread of the IMMEDIATE model is waited for until it has ended, the destructors of its
    /// thread-local variables included. Such a destructor must not call another ambassador: when a callback of
    /// that one is ending this connection or connecting again, the library does not see the circle, and neither
    /// call returns.
    pub fn close(&self) {
        self.shared().release(None);
    }

    // ---- Join and Resign (4.11, 4.12) ----

    /// Join Federation Execution service (4.11); wire message `JoinFederationExecutionRequest`.
    ///
    /// On success the ambassador knows the time representation of the federation execution (see
    /// [`RtiAmbassador::time_kind`]). If the RTI names a logical time implementation other than the two
    /// standardized ones, the federate is resigned again and `CouldNotCreateLogicalTimeFactory` is raised
    /// ([`RtiAmbassador::join_raw`] joins such a federation execution for a federate that decodes its
    /// logical times itself). The same holds for the three other alternatives of Join.
    pub fn join_federation_execution(
        &self,
        federate_type: &str,
        federation_name: &str,
    ) -> RtiResult<JoinResult> {
        self.join(|cx| {
            Ok(Call::JoinFederationExecutionRequest(proto::JoinFederationExecutionRequest {
                federate_type: federate_type.to_wire(cx)?,
                federation_name: federation_name.to_wire(cx)?,
            }))
        })
    }

    /// Join Federation Execution service (4.11) with additional FOM modules; wire message
    /// `JoinFederationExecutionWithModulesRequest`.
    pub fn join_federation_execution_with_modules(
        &self,
        federate_type: &str,
        federation_name: &str,
        additional_fom_modules: &[FomModule],
    ) -> RtiResult<JoinResult> {
        self.join(|cx| {
            Ok(Call::JoinFederationExecutionWithModulesRequest(
                proto::JoinFederationExecutionWithModulesRequest {
                    federate_type: federate_type.to_wire(cx)?,
                    federation_name: federation_name.to_wire(cx)?,
                    additional_fom_modules: additional_fom_modules.to_wire(cx)?,
                },
            ))
        })
    }

    /// Join Federation Execution service (4.11) with a federate name; wire message
    /// `JoinFederationExecutionWithNameRequest`.
    pub fn join_federation_execution_with_name(
        &self,
        federate_name: &str,
        federate_type: &str,
        federation_name: &str,
    ) -> RtiResult<JoinResult> {
        self.join(|cx| {
            Ok(Call::JoinFederationExecutionWithNameRequest(proto::JoinFederationExecutionWithNameRequest {
                federate_name: federate_name.to_wire(cx)?,
                federate_type: federate_type.to_wire(cx)?,
                federation_name: federation_name.to_wire(cx)?,
            }))
        })
    }

    /// Join Federation Execution service (4.11) with a federate name and additional FOM modules; wire
    /// message `JoinFederationExecutionWithNameAndModulesRequest`.
    pub fn join_federation_execution_with_name_and_modules(
        &self,
        federate_name: &str,
        federate_type: &str,
        federation_name: &str,
        additional_fom_modules: &[FomModule],
    ) -> RtiResult<JoinResult> {
        self.join(|cx| {
            Ok(Call::JoinFederationExecutionWithNameAndModulesRequest(
                proto::JoinFederationExecutionWithNameAndModulesRequest {
                    federate_name: federate_name.to_wire(cx)?,
                    federate_type: federate_type.to_wire(cx)?,
                    federation_name: federation_name.to_wire(cx)?,
                    additional_fom_modules: additional_fom_modules.to_wire(cx)?,
                },
            ))
        })
    }

    /// Join Federation Execution service (4.11) for a federate that may decode logical times itself:
    /// the federation execution may use a logical time implementation of the federate's own (4.1.5). An
    /// extension of this library, not a service of the standard: the standard APIs find the time
    /// factory of the federate by the name the RTI gives (12.13.3.3 b); a binding to another language, or
    /// a federate that takes logical times as bytes, does that itself.
    ///
    /// The alternative of Join follows from the arguments: `JoinFederationExecutionRequest` without a
    /// federate name and modules, `JoinFederationExecutionWithModulesRequest`,
    /// `JoinFederationExecutionWithNameRequest`, `JoinFederationExecutionWithNameAndModulesRequest`.
    /// Everything else is as with the four typed methods: refused from within a callback before a module
    /// file is read (12.8), `NotConnected` before an unreadable module file, callbacks that arrive during
    /// the Join delivered after its outcome (waited for at most 5 seconds), the exceptions of the RTI. Which
    /// implementation the times of a callback are in: [`RtiAmbassador::callback_time_implementation_name`].
    ///
    /// When the federate ambassador of the connection is a raw one ([`RtiAmbassador::connect_raw`]), any
    /// logical time implementation is accepted. Its name is in the result; with one of the two this API
    /// provides, `time_kind` is set and the typed services work as after a typed Join. With another one,
    /// logical times are bytes encoded as the implementation defines (12.13.3.3 f), which the library
    /// carries without reading them: in the callback request messages, and in the requests and responses
    /// of [`RtiAmbassador::call_raw`]. Then, until the federate leaves the federation execution:
    ///
    /// * [`RtiAmbassador::is_joined`] is true, [`RtiAmbassador::time_kind`] fails with
    ///   `CouldNotCreateLogicalTimeFactory`;
    /// * the typed services that take a logical time or a lookahead send it without bytes, as a value of the
    ///   other representation: the RTI raises `InvalidLogicalTime` (`InvalidLookahead` for a lookahead),
    ///   or an exception that has precedence over it (1.6);
    /// * the typed queries that return one (Query GALT, Query Logical Time, Query LITS, Query Lookahead)
    ///   fail with `RTIinternalError` once the answer of the RTI has come;
    /// * every other typed service works as usual.
    ///
    /// With a typed federate ambassador, which could not receive the times of such a federation execution,
    /// an implementation other than those of [`TimeKind`] is refused as by the typed methods: the federate
    /// is resigned again and `CouldNotCreateLogicalTimeFactory` is raised. A federate that has no use for
    /// the implementation it got resigns itself.
    ///
    /// ```
    /// # use microrti_client::testing::MockLink;
    /// # use microrti_client::proto::{self, call_response::CallResponse as Reply};
    /// use microrti_client::{CallbackModel, CallbackResult, ExceptionKind, RtiAmbassador};
    /// # let link = MockLink::new();
    /// # let rti = RtiAmbassador::with_link(link.clone());
    /// let federate = |_request: proto::CallbackRequest| -> CallbackResult { Ok(()) };
    /// rti.connect_raw(federate, CallbackModel::Evoked, None, None)?;
    /// # link.push_reply(Reply::JoinFederationExecutionWithNameResponse(proto::JoinFederationExecutionWithNameResponse {
    /// #     result: Some(proto::JoinResult {
    /// #         federate_handle: Some(proto::FederateHandle { data: vec![1].into() }),
    /// #         logical_time_implementation_name: "DecimalTime".to_owned(),
    /// #     }),
    /// # }));
    /// let joined = rti.join_raw(Some("chef-1"), "Chef", "Lunch", None)?;
    /// assert_eq!(joined.logical_time_implementation_name, "DecimalTime");
    /// assert_eq!(joined.time_kind, None);
    /// assert!(rti.is_joined());
    /// assert_eq!(rti.time_kind().unwrap_err().kind, ExceptionKind::CouldNotCreateLogicalTimeFactory);
    /// assert_eq!(rti.callback_time_implementation_name().as_deref(), Some("DecimalTime"));
    /// # Ok::<(), microrti_client::RtiError>(())
    /// ```
    pub fn join_raw(
        &self,
        federate_name: Option<&str>,
        federate_type: &str,
        federation_name: &str,
        additional_fom_modules: Option<&[FomModule]>,
    ) -> RtiResult<RawJoinResult> {
        let (federate_handle, time) = self.join_with(true, |cx| {
            let federate_type = federate_type.to_wire(cx)?;
            let federation_name = federation_name.to_wire(cx)?;
            Ok(match (federate_name, additional_fom_modules) {
                (None, None) => Call::JoinFederationExecutionRequest(proto::JoinFederationExecutionRequest {
                    federate_type,
                    federation_name,
                }),
                (None, Some(modules)) => Call::JoinFederationExecutionWithModulesRequest(
                    proto::JoinFederationExecutionWithModulesRequest {
                        federate_type,
                        federation_name,
                        additional_fom_modules: modules.to_wire(cx)?,
                    },
                ),
                (Some(name), None) => Call::JoinFederationExecutionWithNameRequest(
                    proto::JoinFederationExecutionWithNameRequest {
                        federate_name: name.to_wire(cx)?,
                        federate_type,
                        federation_name,
                    },
                ),
                (Some(name), Some(modules)) => Call::JoinFederationExecutionWithNameAndModulesRequest(
                    proto::JoinFederationExecutionWithNameAndModulesRequest {
                        federate_name: name.to_wire(cx)?,
                        federate_type,
                        federation_name,
                        additional_fom_modules: modules.to_wire(cx)?,
                    },
                ),
            })
        })?;
        Ok(RawJoinResult {
            federate_handle,
            logical_time_implementation_name: time.name().to_owned(),
            time_kind: time.kind(),
        })
    }

    /// Join Federation Execution with the request `build` encodes, for the typed methods: the logical time
    /// implementation must be one of [`TimeKind`].
    fn join(&self, build: impl FnOnce(&WireCx) -> RtiResult<Call>) -> RtiResult<JoinResult> {
        let (federate_handle, time) = self.join_with(false, build)?;
        match time {
            JoinedTime::Known(time_kind) => Ok(JoinResult {
                federate_handle,
                logical_time_implementation_name: time_kind.name().to_owned(),
                time_kind,
            }),
            // Not reached: `exchange_join` has refused it, and resigned.
            JoinedTime::Foreign(name) => Err(no_time_factory(&name, false)),
        }
    }

    /// Join Federation Execution with the request `build` encodes. Inside a callback it is refused before
    /// the arguments are encoded (12.8): a module file is not even read. `foreign` accepts a logical time
    /// implementation other than those of [`TimeKind`] for a raw federate ambassador.
    fn join_with(
        &self,
        foreign: bool,
        build: impl FnOnce(&WireCx) -> RtiResult<Call>,
    ) -> RtiResult<(FederateHandle, JoinedTime)> {
        self.forbid_within_callback("Join Federation Execution")?;
        let request = build(&self.connected_wire_cx()?)?;
        let shared = self.shared();
        // The callbacks the RTI sent before this Join belong to the current membership.
        shared.take_waiting_callbacks();
        // Callbacks pulled while the join is in flight wait for its outcome, see `deliver_request`.
        {
            let mut state = shared.lock();
            state.joining += 1;
            state.joins_started += 1;
        }
        let outcome = self.exchange_join(request, foreign);
        let mut state = shared.lock();
        state.joining -= 1;
        if let Ok((_, time)) = &outcome {
            state.leave_federation();
            state.joined_time = Some(time.clone());
            state.callback_time = Some(time.clone());
        }
        shared.changed.notify_all();
        drop(state);
        outcome
    }

    fn exchange_join(&self, request: Call, foreign: bool) -> RtiResult<(FederateHandle, JoinedTime)> {
        let result = match self.invoke(request)? {
            Reply::JoinFederationExecutionResponse(response) => response.result,
            Reply::JoinFederationExecutionWithModulesResponse(response) => response.result,
            Reply::JoinFederationExecutionWithNameResponse(response) => response.result,
            Reply::JoinFederationExecutionWithNameAndModulesResponse(response) => response.result,
            _ => return Err(unexpected_response("JoinFederationExecution")),
        };
        // The implementation is judged before the rest of the result, as 0.7.1 did.
        let accept = |time: &JoinedTime| match time {
            JoinedTime::Foreign(name) if !(foreign && self.shared().lock().raw_federate) => {
                Err(no_time_factory(name, foreign))
            }
            _ => Ok(()),
        };
        decode_join_result(result, accept).inspect_err(|_| {
            // The RTI considers the federate joined, but this ambassador cannot serve it: undo the join.
            let undo =
                proto::ResignFederationExecutionRequest { resign_action: ResignAction::NoAction.to_i32() };
            if let Err(resign_error) = self.invoke(Call::ResignFederationExecutionRequest(undo)) {
                tracing::warn!(error = %resign_error, "could not resign after a join that cannot be used");
            }
        })
    }

    /// Resign Federation Execution service (4.12); wire message `ResignFederationExecutionRequest`.
    pub fn resign_federation_execution(&self, resign_action: ResignAction) -> RtiResult<()> {
        self.forbid_within_callback("Resign Federation Execution")?;
        let cx = self.wire_cx();
        let request = proto::ResignFederationExecutionRequest { resign_action: resign_action.to_wire(&cx)? };
        match self.invoke(Call::ResignFederationExecutionRequest(request))? {
            Reply::ResignFederationExecutionResponse(_) => {
                self.shared().lock().leave_federation();
                Ok(())
            }
            _ => Err(unexpected_response("ResignFederationExecutionRequest")),
        }
    }

    // ---- Callback delivery (10.57 to 10.60), implemented here and not by the RTI (12.13.3.2) ----

    /// Evoke Callback service (10.57).
    ///
    /// Delivers at most one callback on the calling thread. If none is available it waits for one for up to
    /// `approximate_minimum_time`. Returns whether more callbacks are pending. Has no effect in the
    /// IMMEDIATE callback model. [`RtiAmbassador::evoke_callback_counted`] also tells whether a callback
    /// was delivered.
    ///
    /// Without a connection it waits all the same (10.57 has no precondition), and delivers the Connection
    /// Lost of a fault not reported yet. The standard does not say how it meets a Connect invoked on
    /// another thread, which needs what a waiting Evoke holds to install its federate ambassador: a Connect
    /// ends the wait of an Evoke already waiting without a connection, and an Evoke invoked while a Connect
    /// is in progress waits for it, no longer than its minimum time, then serves the new connection. Nor does
    /// an Evoke hold back Disconnect or [`RtiAmbassador::close`]: one invoked meanwhile waits for it in the same
    /// way, then goes on without a connection.
    /// Invocations on several threads at once are served one after the other: callbacks are never
    /// concurrent (12.8). Invoked by a callback of another ambassador that the callback in progress of this
    /// one waits for (see [`RtiAmbassador::close`]), it delivers nothing and returns false at once.
    pub fn evoke_callback(&self, approximate_minimum_time: Duration) -> RtiResult<bool> {
        self.evoke(approximate_minimum_time, None).map(|outcome| outcome.pending)
    }

    /// Evoke Multiple Callbacks service (10.58).
    ///
    /// Delivers callbacks on the calling thread as they become available until
    /// `approximate_minimum_time` has passed, then goes on only while callbacks are immediately available
    /// and `approximate_maximum_time` has not passed. Returns whether more callbacks are pending. Has no
    /// effect in the IMMEDIATE callback model. [`RtiAmbassador::evoke_multiple_callbacks_counted`] also
    /// tells how many callbacks were delivered. Without a connection, and on several threads at once, it
    /// behaves as [`RtiAmbassador::evoke_callback`] does.
    pub fn evoke_multiple_callbacks(
        &self,
        approximate_minimum_time: Duration,
        approximate_maximum_time: Duration,
    ) -> RtiResult<bool> {
        self.evoke(approximate_minimum_time, Some(approximate_maximum_time)).map(|outcome| outcome.pending)
    }

    /// [`RtiAmbassador::evoke_callback`] that also tells whether it delivered a callback. An extension of
    /// this library, not a service of the standard.
    ///
    /// The same service, with the same effect and the same exceptions; the result counts what it
    /// delivered (see [`EvokeOutcome`]). Since Evoke Callback delivers at most one callback, a federate can
    /// split a long wait into short ones, to look at something else in between, without ever taking two
    /// callbacks:
    ///
    /// ```
    /// # use std::time::Duration;
    /// # use microrti_client::testing::MockLink;
    /// # use microrti_client::{CallbackModel, NullFederateAmbassador, RtiAmbassador};
    /// # let rti = RtiAmbassador::with_link(MockLink::new());
    /// # rti.connect(NullFederateAmbassador, CallbackModel::Evoked)?;
    /// # let interrupted = || true;
    /// // At most one callback within a second, giving up early when asked to.
    /// for _ in 0..10 {
    ///     let outcome = rti.evoke_callback_counted(Duration::from_millis(100))?;
    ///     if outcome.delivered > 0 || interrupted() {
    ///         break;
    ///     }
    /// }
    /// # Ok::<(), microrti_client::RtiError>(())
    /// ```
    pub fn evoke_callback_counted(&self, approximate_minimum_time: Duration) -> RtiResult<EvokeOutcome> {
        self.evoke(approximate_minimum_time, None)
    }

    /// [`RtiAmbassador::evoke_multiple_callbacks`] that also tells how many callbacks it delivered. An
    /// extension of this library, not a service of the standard.
    ///
    /// The same service, with the same effect and the same exceptions; the result counts what it
    /// delivered (see [`EvokeOutcome`]).
    pub fn evoke_multiple_callbacks_counted(
        &self,
        approximate_minimum_time: Duration,
        approximate_maximum_time: Duration,
    ) -> RtiResult<EvokeOutcome> {
        self.evoke(approximate_minimum_time, Some(approximate_maximum_time))
    }

    /// A duration too long to be added to the current instant waits without end.
    fn evoke(&self, minimum: Duration, maximum: Option<Duration>) -> RtiResult<EvokeOutcome> {
        let shared = self.shared();
        let start = Instant::now();
        let minimum_deadline = start.checked_add(minimum);
        if shared.lock().within_callback() {
            return Err(not_allowed("Evoke Callback"));
        }
        if !shared.give_way(minimum_deadline) {
            return Ok(EvokeOutcome::default());
        }
        let generation = {
            let state = shared.lock();
            if state.link.is_some() && state.model == CallbackModel::Immediate {
                return Ok(EvokeOutcome::default());
            }
            state.generation
        };
        let passed = |deadline: Option<Instant>| deadline.is_some_and(|deadline| Instant::now() >= deadline);
        let mut delivered = 0;
        let mut retired = None;
        let mut delivery = {
            let Some(_wait) = Wait::begin(shared, Until::Returned) else {
                return Ok(EvokeOutcome::default());
            };
            shared.lock_federate()
        };
        match maximum {
            None => {
                let wait = minimum_deadline
                    .map_or(Duration::MAX, |deadline| deadline.saturating_duration_since(Instant::now()));
                if let Some(item) = shared.take_deliverable(generation, wait) {
                    retired = shared.deliver(&mut delivery.federate, item, generation);
                    delivered += 1;
                }
            }
            Some(maximum) => {
                let maximum_deadline = start.checked_add(maximum.max(minimum));
                loop {
                    let wait = minimum_deadline
                        .map_or(Duration::MAX, |deadline| deadline.saturating_duration_since(Instant::now()));
                    match shared.take_deliverable(generation, wait) {
                        Some(item) => {
                            retired = retired.or(shared.deliver(&mut delivery.federate, item, generation));
                            delivered += 1;
                        }
                        None => {
                            if passed(minimum_deadline) || shared.evoke_over(generation) {
                                break;
                            }
                        }
                    }
                    if passed(maximum_deadline) {
                        break;
                    }
                }
            }
        }
        let pending = shared.has_pending(generation);
        // The delivery lock first: dropping a released federate ambassador may take it (`Shared::deliver`).
        drop(delivery);
        drop(retired);
        Ok(EvokeOutcome { delivered, pending })
    }

    /// Enable Callbacks service (10.59): callbacks are delivered again (the initial condition).
    ///
    /// Fails with `SaveInProgress` or `RestoreInProgress` between the callbacks that start and end a
    /// federate save or restore.
    pub fn enable_callbacks(&self) -> RtiResult<()> {
        let shared = self.shared();
        let mut state = shared.lock();
        state.check_save_restore()?;
        state.callbacks_enabled = true;
        shared.changed.notify_all();
        Ok(())
    }

    /// Disable Callbacks service (10.60): callbacks stay queued until Enable Callbacks.
    ///
    /// When invoked from another thread than the one executing a callback, it returns once that callback
    /// has finished, so that no callback is in progress afterwards. Only a callback of another ambassador
    /// that the one in progress waits for does not wait (see [`RtiAmbassador::close`]). Fails with
    /// `SaveInProgress` or `RestoreInProgress` like Enable Callbacks.
    pub fn disable_callbacks(&self) -> RtiResult<()> {
        let shared = self.shared();
        let current = ThreadMark::current();
        {
            let mut state = shared.lock();
            state.check_save_restore()?;
            state.callbacks_enabled = false;
            shared.changed.notify_all();
            if state.in_callback.is_none_or(|busy| busy == current) {
                return Ok(());
            }
        }
        let Some(_wait) = Wait::begin(shared, Until::Returned) else { return Ok(()) };
        let mut state = shared.lock();
        while state.in_callback.is_some_and(|busy| busy != current) {
            state = shared.changed.wait(state).unwrap_or_else(PoisonError::into_inner);
        }
        Ok(())
    }
}

/// The method of [`RtiAmbassador`] that carries out `request`, when the ambassador must know its outcome
/// and [`RtiAmbassador::call_raw`] refuses it.
fn typed_only(request: &Call) -> Option<&'static str> {
    Some(match request {
        Call::ConnectRequest(_) => "connect",
        Call::ConnectWithCredentialsRequest(_) => "connect_with_credentials",
        Call::ConnectWithConfigurationRequest(_) => "connect_with_configuration",
        Call::ConnectWithConfigurationAndCredentialsRequest(_) => {
            "connect_with_configuration_and_credentials"
        }
        Call::DisconnectRequest(_) => "disconnect",
        Call::JoinFederationExecutionRequest(_) => "join_federation_execution",
        Call::JoinFederationExecutionWithModulesRequest(_) => "join_federation_execution_with_modules",
        Call::JoinFederationExecutionWithNameRequest(_) => "join_federation_execution_with_name",
        Call::JoinFederationExecutionWithNameAndModulesRequest(_) => {
            "join_federation_execution_with_name_and_modules"
        }
        Call::ResignFederationExecutionRequest(_) => "resign_federation_execution",
        _ => return None,
    })
}

/// The result of Join; `accept` refuses an implementation the ambassador cannot serve, before the federate
/// handle is read.
fn decode_join_result(
    result: Option<proto::JoinResult>,
    accept: impl FnOnce(&JoinedTime) -> RtiResult<()>,
) -> RtiResult<(FederateHandle, JoinedTime)> {
    let result = result.ok_or_else(|| malformed("missing join result"))?;
    let time = JoinedTime::from_name(&result.logical_time_implementation_name);
    accept(&time)?;
    let federate_handle = FederateHandle::from_wire(result.federate_handle, &WireCx::default())?;
    Ok((federate_handle, time))
}

/// The error of a Join whose logical time implementation is none of [`TimeKind`]: by a typed method
/// (`raw_join` false), or by [`RtiAmbassador::join_raw`] for a typed federate ambassador.
fn no_time_factory(name: &str, raw_join: bool) -> RtiError {
    let remedy = if raw_join {
        "a typed federate ambassador cannot receive its logical times: connect with RtiAmbassador::connect_raw \
         to join it"
    } else {
        "RtiAmbassador::join_raw joins it for a raw federate ambassador, which decodes logical times itself"
    };
    RtiError::new(
        ExceptionKind::CouldNotCreateLogicalTimeFactory,
        format!(
            "the federation execution uses logical time implementation {name:?}; this API provides {} and {}; \
             {remedy}",
            TimeKind::Integer64,
            TimeKind::Float64
        ),
    )
}
