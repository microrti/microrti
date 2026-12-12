//! `RtiAmbassador::close`: the end of a connection without Disconnect, whatever the state of the federate,
//! from outside a callback, from inside one, and from another thread while one is in progress.

use crate::common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;

use common::*;

const LONG: Duration = Duration::from_secs(5);

fn discover(n: u8) -> WireCallback {
    WireCallback::DiscoverObjectInstance(proto::DiscoverObjectInstance {
        object_instance: p_object_instance_handle(n),
        object_class: p_object_class_handle(1),
        object_instance_name: format!("object-{n}"),
        producing_federate: p_federate_handle(2),
    })
}

/// A federate ambassador that records the callbacks it receives and tells when it is dropped.
struct Recorder {
    seen: Arc<Mutex<Vec<String>>>,
    dropped: Arc<AtomicBool>,
    /// Runs inside the first Discover Object Instance callback.
    inside: Option<Box<dyn FnOnce() + Send>>,
}

impl FederateAmbassador for Recorder {
    fn handle_callback(&mut self, callback: Callback) -> CallbackResult {
        self.seen.lock().unwrap().push(callback.name().to_owned());
        if let Callback::DiscoverObjectInstance { .. } = callback
            && let Some(inside) = self.inside.take()
        {
            inside();
        }
        Ok(())
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

struct Observed {
    seen: Arc<Mutex<Vec<String>>>,
    dropped: Arc<AtomicBool>,
}

fn recorder(inside: Option<Box<dyn FnOnce() + Send>>) -> (Recorder, Observed) {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let dropped = Arc::new(AtomicBool::new(false));
    let observed = Observed { seen: seen.clone(), dropped: dropped.clone() };
    (Recorder { seen, dropped, inside }, observed)
}

fn joined(link: &Arc<MockLink>, rti: &RtiAmbassador, federate: Recorder, model: CallbackModel) {
    rti.connect(federate, model).unwrap();
    link.push_reply(join_reply("HLAfloat64Time"));
    rti.join_federation_execution("Chef", "Lunch").unwrap();
    link.take_requests();
}

#[test]
fn close_ends_a_joined_connection_without_disconnect_and_twice_is_once() {
    for &model in CallbackModel::ALL {
        let link = MockLink::new();
        let rti = RtiAmbassador::with_link(link.clone());
        let (federate, observed) = recorder(None);
        joined(&link, &rti, federate, model);
        assert!(rti.is_connected());

        rti.close();
        assert!(link.is_closed(), "{model:?}");
        assert!(!rti.is_connected());
        assert_eq!(rti.callback_model(), None);
        assert!(link.requests().is_empty(), "neither Resign nor Disconnect is sent: {:?}", link.requests());
        assert!(observed.dropped.load(Ordering::SeqCst), "the federate ambassador is dropped");
        assert_eq!(rti.time_kind().unwrap_err().kind, ExceptionKind::NotConnected);
        assert_eq!(rti.query_lookahead().unwrap_err().kind, ExceptionKind::NotConnected);
        // Nothing was lost: the federate is not told Connection Lost.
        assert_eq!(rti.evoke_multiple_callbacks(Duration::ZERO, Duration::ZERO), Ok(false));
        assert!(observed.seen.lock().unwrap().is_empty(), "{:?}", observed.seen.lock().unwrap());
        // The delivery thread of the IMMEDIATE model is gone with the link.
        assert!(wait_until(LONG, || Arc::strong_count(&link) == 1), "{model:?}: the link is still held");

        // Again, and on a clone: nothing more happens.
        rti.close();
        rti.clone().close();
        assert!(link.requests().is_empty());
        assert!(!rti.is_connected());

        // The link given to `with_link` served its connection.
        let again = rti.connect(NullFederateAmbassador, model).unwrap_err();
        assert_eq!(again.kind, ExceptionKind::ConnectionFailed);
    }
}

#[test]
fn close_without_a_connection_does_nothing_and_connect_follows_close() {
    let opened: Arc<Mutex<Vec<Arc<MockLink>>>> = Arc::default();
    let links = opened.clone();
    let rti =
        RtiAmbassador::with_connector(move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
            let link = MockLink::new();
            links.lock().unwrap().push(link.clone());
            Ok(link)
        });
    rti.close();
    assert!(opened.lock().unwrap().is_empty());
    assert!(!rti.is_connected());

    rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
    rti.close();
    rti.connect(NullFederateAmbassador, CallbackModel::Immediate).unwrap();
    assert!(rti.is_connected());
    let opened = opened.lock().unwrap().clone();
    assert_eq!(opened.len(), 2);
    assert!(opened[0].is_closed());
    assert!(!opened[1].is_closed());
    rti.disconnect().unwrap();
    assert!(opened[1].is_closed());
}

/// What a callback saw right after Close: connected, the outcome of a service, its federate ambassador
/// dropped.
type Inside = (bool, Option<ExceptionKind>, bool);

/// Unlike Disconnect (12.8), Close is allowed inside a callback: the connection ends at once, the callback
/// goes on without it, no other callback follows, and the federate ambassador is dropped afterwards.
#[test]
fn close_inside_a_callback_ends_the_connection_at_once() {
    for &model in CallbackModel::ALL {
        let link = MockLink::new();
        let rti = RtiAmbassador::with_link(link.clone());
        let weak = rti.downgrade();
        let inside_outcome: Arc<Mutex<Option<Inside>>> = Arc::default();
        let sink = inside_outcome.clone();
        let dropped_inside = Arc::new(Mutex::new(None::<Arc<AtomicBool>>));
        let flag = dropped_inside.clone();
        let (federate, observed) = recorder(Some(Box::new(move || {
            let rti = weak.upgrade().expect("the ambassador");
            rti.close();
            let after = rti.query_lookahead().err().map(|error| error.kind);
            let dropped = flag.lock().unwrap().as_ref().is_some_and(|dropped| dropped.load(Ordering::SeqCst));
            *sink.lock().unwrap() = Some((rti.is_connected(), after, dropped));
        })));
        *dropped_inside.lock().unwrap() = Some(observed.dropped.clone());
        joined(&link, &rti, federate, model);

        link.push_callback(discover(1));
        link.push_callback(discover(2));
        if model == CallbackModel::Evoked {
            let outcome = rti.evoke_multiple_callbacks_counted(Duration::ZERO, LONG).unwrap();
            assert_eq!((outcome.delivered, outcome.pending), (1, false), "{model:?}");
        }
        assert!(wait_until(LONG, || observed.dropped.load(Ordering::SeqCst)), "{model:?}: not dropped");

        let inside = inside_outcome.lock().unwrap().take().expect("the callback ran");
        assert_eq!(inside, (false, Some(ExceptionKind::NotConnected), false), "{model:?}");
        assert!(link.is_closed());
        assert_eq!(*observed.seen.lock().unwrap(), ["DiscoverObjectInstance"], "{model:?}");
        assert!(link.requests().is_empty(), "{model:?}: {:?}", link.requests());
        assert!(wait_until(LONG, || Arc::strong_count(&link) == 1), "{model:?}: the link is still held");
        assert!(!rti.is_connected());
    }
}

/// A federate ambassador that holds the last strong clone of its RTI ambassador closes it from a
/// callback: once the callback has returned it is dropped, and with it the ambassador, without deadlock.
#[test]
fn a_federate_ambassador_owning_its_rti_ambassador_can_close_it() {
    let link = MockLink::new();
    let rti = RtiAmbassador::with_link(link.clone());
    let owned: Arc<Mutex<Option<RtiAmbassador>>> = Arc::default();
    let slot = owned.clone();
    let (federate, observed) = recorder(Some(Box::new(move || {
        let rti = slot.lock().unwrap().clone().expect("the ambassador");
        rti.close();
    })));
    joined(&link, &rti, federate, CallbackModel::Immediate);
    // From now on the federate ambassador holds the only strong clone, through `owned`.
    *owned.lock().unwrap() = Some(rti);
    let weak = owned.lock().unwrap().as_ref().unwrap().downgrade();
    let federate_side = owned;
    link.push_callback(discover(1));
    assert!(wait_until(LONG, || observed.dropped.load(Ordering::SeqCst)), "not dropped");
    assert!(link.is_closed());
    drop(federate_side.lock().unwrap().take());
    assert!(weak.upgrade().is_none(), "the RTI ambassador is gone");
    assert!(wait_until(LONG, || Arc::strong_count(&link) == 1), "the link is still held");
}

/// Invoked on another thread while a callback is in progress, Close returns when the callback has
/// returned and the federate ambassador is dropped, as Disconnect does.
#[test]
fn close_on_another_thread_returns_after_the_callback_in_progress() {
    let link = MockLink::new();
    let rti = RtiAmbassador::with_link(link.clone());
    let (entered_tx, entered) = mpsc::channel();
    let (go, go_rx) = mpsc::channel::<()>();
    let (federate, observed) = recorder(Some(Box::new(move || {
        entered_tx.send(()).unwrap();
        go_rx.recv().unwrap();
    })));
    joined(&link, &rti, federate, CallbackModel::Evoked);
    link.push_callback(discover(1));
    let evoking = {
        let rti = rti.clone();
        thread::spawn(move || rti.evoke_callback_counted(LONG))
    };
    entered.recv_timeout(LONG).expect("the callback started");
    let closing = {
        let rti = rti.clone();
        let dropped = observed.dropped.clone();
        thread::spawn(move || {
            rti.close();
            dropped.load(Ordering::SeqCst)
        })
    };
    // The connection ends at once, while the callback is still running.
    assert!(wait_until(LONG, || link.is_closed()));
    assert!(!observed.dropped.load(Ordering::SeqCst));
    go.send(()).unwrap();
    assert!(closing.join().unwrap(), "Close returned before the federate ambassador was dropped");
    let outcome = evoking.join().unwrap().unwrap();
    assert_eq!((outcome.delivered, outcome.pending), (1, false));
    assert!(!rti.is_connected());
}
