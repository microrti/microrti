//! End-to-end: a connection that ends while its callbacks are evoked or delivered, and callbacks in progress
//! that end the connection of each other, over the Federate Protocol and with the embedded RTI. Nothing may
//! wait for ever, no callback may follow the end.

use crate::common;

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use common::{TcpProxy, TestRti, wait_until};
use microrti::{RtiConfig, TransportKind};
use microrti_client::embedded::EmbeddedRti;
use microrti_client::{
    Callback, CallbackModel, CallbackResult, ExceptionKind, FederateAmbassador, RtiAmbassador,
    RtiConfiguration, RtiResult,
};

const LONG: Duration = Duration::from_secs(30);

/// Where the RTI is.
enum Place {
    Network(Box<TestRti>),
    Embedded(EmbeddedRti),
}

impl Place {
    fn all() -> [Place; 2] {
        [Place::Network(Box::new(TestRti::start())), Place::Embedded(EmbeddedRti::new(RtiConfig::default()))]
    }

    fn name(&self) -> &'static str {
        match self {
            Place::Network(_) => "network",
            Place::Embedded(_) => "embedded",
        }
    }

    fn connect(&self, federate: Acting, model: CallbackModel) -> RtiAmbassador {
        match self {
            Place::Network(server) => connect(&server.address(TransportKind::Tcp), federate, model),
            Place::Embedded(embedded) => {
                let rti = embedded.ambassador();
                rti.connect(federate, model).unwrap();
                rti
            }
        }
    }
}

fn connect(address: &str, federate: Acting, model: CallbackModel) -> RtiAmbassador {
    let rti = RtiAmbassador::new();
    let configuration = RtiConfiguration::new().with_rti_address(address);
    rti.connect_with_configuration(federate, model, &configuration).unwrap();
    rti
}

/// What a test sees of a federate ambassador.
#[derive(Clone, Default)]
struct Seen {
    received: Arc<AtomicUsize>,
    dropped: Arc<AtomicBool>,
}

impl Seen {
    fn received(&self) -> usize {
        self.received.load(Ordering::SeqCst)
    }

    fn dropped(&self) -> bool {
        self.dropped.load(Ordering::SeqCst)
    }
}

type Action = Box<dyn FnMut(usize) + Send>;

/// Calls the action in each callback, with its number, from 1.
struct Acting {
    action: Action,
    seen: Seen,
}

impl FederateAmbassador for Acting {
    fn handle_callback(&mut self, callback: Callback) -> CallbackResult {
        assert!(matches!(callback, Callback::ReportFederationExecutions { .. }), "{callback:?}");
        let number = self.seen.received.fetch_add(1, Ordering::SeqCst) + 1;
        (self.action)(number);
        Ok(())
    }
}

impl Drop for Acting {
    fn drop(&mut self) {
        self.seen.dropped.store(true, Ordering::SeqCst);
    }
}

fn acting(action: impl FnMut(usize) + Send + 'static) -> (Acting, Seen) {
    let seen = Seen::default();
    (Acting { action: Box::new(action), seen: seen.clone() }, seen)
}

/// Runs `body` on a thread of its own and fails when it does not return.
fn returns<T: Send + 'static>(what: &str, body: impl FnOnce() -> T + Send + 'static) -> T {
    let (sender, receiver) = mpsc::channel();
    thread::spawn(move || sender.send(body()));
    receiver.recv_timeout(LONG).unwrap_or_else(|_| panic!("{what} does not return"))
}

/// The ways to wait for a callback.
#[derive(Clone, Copy, Debug)]
enum Evoke {
    /// A loop with a time of zero, which never sleeps.
    Zero,
    /// A loop with a time that passes.
    Bounded,
    /// One invocation without end.
    Endless,
    /// The thread of the IMMEDIATE model.
    Immediate,
}

impl Evoke {
    const ALL: [Evoke; 4] = [Evoke::Zero, Evoke::Bounded, Evoke::Endless, Evoke::Immediate];

    fn model(self) -> CallbackModel {
        if matches!(self, Evoke::Immediate) { CallbackModel::Immediate } else { CallbackModel::Evoked }
    }

    /// Evokes until the connection has ended.
    fn run(self, rti: &RtiAmbassador) {
        let multiple = |time| rti.evoke_multiple_callbacks(time, time).unwrap();
        match self {
            Evoke::Zero => {
                while rti.is_connected() {
                    rti.evoke_callback(Duration::ZERO).unwrap();
                    multiple(Duration::ZERO);
                }
            }
            Evoke::Bounded => {
                while rti.is_connected() {
                    rti.evoke_callback(Duration::from_micros(300)).unwrap();
                    multiple(Duration::from_millis(3));
                }
            }
            Evoke::Endless => {
                multiple(Duration::MAX);
            }
            Evoke::Immediate => {}
        }
    }
}

/// The ways to end a connection. The last clone of the ambassador is dropped where nobody else holds one.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Close,
    Disconnect,
    Drop,
}

impl End {
    fn run(self, rti: RtiAmbassador) {
        match self {
            End::Close => rti.close(),
            End::Disconnect => rti.disconnect().unwrap(),
            End::Drop => drop(rti),
        }
    }
}

/// Sends requests whose answers are one callback each. Returns how many the ambassador took: all of them,
/// unless a callback has ended the connection meanwhile.
fn ask(rti: &RtiAmbassador, count: usize) -> usize {
    (0..count)
        .take_while(|_| match rti.list_federation_executions() {
            Ok(()) => true,
            Err(error) => {
                assert_eq!(error.kind, ExceptionKind::NotConnected, "{error}");
                false
            }
        })
        .count()
}

#[test]
fn a_connection_ends_on_one_thread_while_another_evokes() {
    for place in Place::all() {
        for evoke in Evoke::ALL {
            for end in [End::Close, End::Disconnect, End::Drop] {
                if end == End::Drop && !matches!(evoke, Evoke::Immediate) {
                    // Whoever evokes holds the ambassador.
                    continue;
                }
                // With callbacks on their way, received by the library, being delivered, or none left.
                for (requests, first) in [(0, 0), (40, 0), (40, 1), (40, 20), (40, 40)] {
                    let what = format!("{}, {evoke:?}, {end:?}, {first} of {requests}", place.name());
                    let (federate, seen) = acting(|_| {});
                    let rti = place.connect(federate, evoke.model());
                    let evoking = (evoke.model() == CallbackModel::Evoked).then(|| {
                        let rti = rti.clone();
                        thread::spawn(move || evoke.run(&rti))
                    });
                    // An evoke that begins after the end would wait for the next connection: this one has begun.
                    assert_eq!(ask(&rti, 1), 1, "{what}");
                    wait_until(&what, || seen.received() == 1);
                    assert_eq!(ask(&rti, requests), requests, "{what}");
                    wait_until(&what, || seen.received() > first);
                    let (received, dropped) = returns(&what, {
                        let seen = seen.clone();
                        move || {
                            end.run(rti);
                            (seen.received(), seen.dropped())
                        }
                    });
                    assert!(dropped, "{what}: the federate ambassador is still there");
                    if let Some(evoking) = evoking {
                        returns(&what, move || evoking.join().unwrap());
                    }
                    assert_eq!(seen.received(), received, "{what}: a callback after the end");
                }
            }
        }
    }
}

#[test]
fn a_callback_ends_its_own_connection_whatever_evoked_it() {
    for place in Place::all() {
        for evoke in Evoke::ALL {
            // The first callback, and one in the middle of those the library has received.
            for last in [1, 7] {
                let what = format!("{}, {evoke:?}, callback {last}", place.name());
                let own: Arc<Mutex<Option<RtiAmbassador>>> = Arc::default();
                let slot = own.clone();
                let (federate, seen) = acting(move |number| {
                    if number == last {
                        let rti = slot.lock().unwrap().take().expect("the ambassador");
                        rti.close();
                        assert!(!rti.is_connected());
                    }
                });
                let rti = place.connect(federate, evoke.model());
                *own.lock().unwrap() = Some(rti.clone());
                assert!(ask(&rti, 20) >= last, "{what}");
                returns(&what, move || evoke.run(&rti));
                wait_until(&what, || seen.dropped());
                assert_eq!(seen.received(), last, "{what}: a callback after the end");
            }
        }
    }
}

/// The RTI answers nothing any more, not even the end of the session: Close gives up after its own time, and
/// an evoke notices the end of the connection at once.
#[test]
fn a_connection_to_a_frozen_rti_ends_while_another_thread_evokes() {
    let server = TestRti::start();
    let ends: Vec<_> = [Evoke::Zero, Evoke::Bounded, Evoke::Endless, Evoke::Immediate]
        .into_iter()
        .map(|evoke| {
            let proxy = TcpProxy::start(server.socket_addr(TransportKind::Tcp));
            let (federate, seen) = acting(|_| {});
            let rti = connect(&proxy.address(), federate, evoke.model());
            thread::spawn(move || {
                let (over, evoke_over) = mpsc::channel();
                if evoke.model() == CallbackModel::Evoked {
                    let rti = rti.clone();
                    thread::spawn(move || {
                        evoke.run(&rti);
                        over.send(()).unwrap();
                    });
                } else {
                    over.send(()).unwrap();
                }
                assert_eq!(ask(&rti, 10), 10);
                wait_until("the first callbacks", || seen.received() >= 3);
                proxy.stall();
                let closing = {
                    let rti = rti.clone();
                    thread::spawn(move || rti.close())
                };
                let start = Instant::now();
                let evoked = evoke_over.recv_timeout(LONG).map(|()| start.elapsed());
                returns("close", move || closing.join().unwrap());
                assert!(seen.dropped(), "{evoke:?}");
                (evoke, evoked)
            })
        })
        .collect();
    for end in ends {
        let (evoke, evoked) = end.join().unwrap();
        let waited = evoked.unwrap_or_else(|_| panic!("{evoke:?} does not return"));
        assert!(waited < Duration::from_secs(5), "{evoke:?} returned after {waited:?}");
    }
}

/// Connects `size` ambassadors, brings each into a callback on a thread of its own, and there lets every one
/// act on the next while all the others are still inside theirs.
fn circle(
    place: &Place,
    size: usize,
    model: CallbackModel,
    act: impl Fn(&Mutex<Option<RtiAmbassador>>) -> RtiResult<()> + Copy + Send + 'static,
) -> Vec<(Arc<Mutex<Option<RtiAmbassador>>>, Seen)> {
    let what = format!("{}, {size}, {model:?}", place.name());
    let slots: Vec<Arc<Mutex<Option<RtiAmbassador>>>> = (0..size).map(|_| Arc::default()).collect();
    // The callbacks act once this thread is done with the ambassadors: it holds none of those they drop.
    let inside = Arc::new(Barrier::new(size + 1));
    let (returned, results) = mpsc::channel();
    let members: Vec<_> = (0..size)
        .map(|i| {
            let (next, inside, returned) = (slots[(i + 1) % size].clone(), inside.clone(), returned.clone());
            let (federate, seen) = acting(move |number| {
                if number == 1 {
                    inside.wait();
                    returned.send(act(&next)).unwrap();
                }
            });
            *slots[i].lock().unwrap() = Some(place.connect(federate, model));
            (slots[i].clone(), seen)
        })
        .collect();
    for (slot, _) in &members {
        let rti = slot.lock().unwrap().clone().expect("the ambassador");
        assert_eq!(ask(&rti, 5), 5, "{what}");
        if model == CallbackModel::Evoked {
            thread::spawn(move || rti.evoke_callback(LONG));
        }
    }
    inside.wait();
    for n in 0..size {
        match results.recv_timeout(LONG) {
            Ok(result) => assert_eq!(result, Ok(()), "{what}"),
            Err(_) => panic!("{what}: only {n} calls returned"),
        }
    }
    members
}

#[test]
fn callbacks_that_end_the_connection_of_each_other_all_return() {
    type Act = fn(&Mutex<Option<RtiAmbassador>>) -> RtiResult<()>;
    let acts: [(&str, Act); 3] = [
        ("close", |slot| {
            let rti = slot.lock().unwrap().clone().expect("the ambassador");
            rti.close();
            Ok(())
        }),
        ("disconnect", |slot| {
            let rti = slot.lock().unwrap().clone().expect("the ambassador");
            rti.disconnect()
        }),
        ("drop", |slot| {
            let rti = slot.lock().unwrap().take();
            drop(rti);
            Ok(())
        }),
    ];
    for place in Place::all() {
        for size in [2, 3] {
            for &model in CallbackModel::ALL {
                for (name, act) in acts {
                    if name == "drop" && model == CallbackModel::Evoked {
                        // Whoever evokes holds the ambassador.
                        continue;
                    }
                    for (slot, seen) in circle(&place, size, model, act) {
                        let what = format!("{}, {size}, {model:?}, {name}", place.name());
                        wait_until(&what, || seen.dropped());
                        assert_eq!(seen.received(), 1, "{what}: a callback after the end");
                        if let Some(rti) = slot.lock().unwrap().as_ref() {
                            assert!(!rti.is_connected(), "{what}");
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn callbacks_that_disable_or_evoke_the_callbacks_of_each_other_all_return() {
    for place in Place::all() {
        for size in [2, 3] {
            for &model in CallbackModel::ALL {
                let members = circle(&place, size, model, |slot| {
                    let rti = slot.lock().unwrap().clone().expect("the ambassador");
                    rti.disable_callbacks()
                });
                for (slot, seen) in members {
                    let what = format!("{}, {size}, {model:?}, disabled", place.name());
                    let rti = slot.lock().unwrap().take().expect("the ambassador");
                    // The callback in progress may only be about to return.
                    rti.disable_callbacks().unwrap();
                    thread::sleep(Duration::from_millis(20));
                    assert_eq!(seen.received(), 1, "{what}: a callback while disabled");
                    rti.enable_callbacks().unwrap();
                    wait_until(&what, || {
                        rti.evoke_callback(Duration::ZERO).unwrap();
                        seen.received() == 5
                    });
                    returns(&what, move || rti.disconnect().unwrap());
                }
            }
            let evoked = |time: Duration| {
                move |slot: &Mutex<Option<RtiAmbassador>>| {
                    let rti = slot.lock().unwrap().clone().expect("the ambassador");
                    rti.evoke_multiple_callbacks(time, time).map(|_| ())
                }
            };
            for time in [Duration::ZERO, Duration::from_millis(2)] {
                circle(&place, size, CallbackModel::Evoked, evoked(time));
            }
        }
    }
}
