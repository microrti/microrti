//! An Evoke that has no connection waits for one (10.57 has no precondition). It holds back neither the end of
//! a connection nor a Connect meanwhile, on another thread or inside a callback of another ambassador. Nor does
//! what serves the next connection hold back the end of the last one, or the reverse.

use crate::common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;

use common::*;

const LONG: Duration = Duration::from_secs(20);
/// For a thread that has just said what it is about to do to be doing it. When this is not enough, a test
/// may miss a fault, but does not fail without one.
const MOMENT: Duration = Duration::from_millis(100);

type Action = Box<dyn FnOnce() + Send>;

/// A scripted link that acts when the ambassador closes it: its connection has ended, and what is left of it
/// is not gone yet.
struct ActingLink {
    inner: Arc<MockLink>,
    when_closed: Mutex<Option<Action>>,
}

impl RtiLink for ActingLink {
    fn call(&self, request: proto::CallRequest) -> Result<proto::CallResponse, LinkError> {
        self.inner.call(request)
    }

    fn next_callback(&self, timeout: Option<Duration>) -> Result<Option<LinkCallback>, LinkError> {
        self.inner.next_callback(timeout)
    }

    fn respond(&self, id: u64, response: proto::CallbackResponse) -> Result<(), LinkError> {
        self.inner.respond(id, response)
    }

    fn state(&self) -> LinkState {
        self.inner.state()
    }

    fn close(&self) {
        let action = self.when_closed.lock().unwrap().take();
        if let Some(action) = action {
            action();
        }
        self.inner.close();
    }
}

/// An ambassador whose Connect uses these links, one after the other, and tells each time.
fn ambassador(links: Vec<Arc<ActingLink>>) -> (RtiAmbassador, mpsc::Receiver<()>) {
    let links = Mutex::new(links.into_iter());
    let (opening, opens) = mpsc::channel();
    let connector = move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
        let link = links.lock().unwrap().next().expect("a link");
        let _ = opening.send(());
        Ok(link)
    };
    (RtiAmbassador::with_connector(connector), opens)
}

fn links(count: usize) -> Vec<Arc<ActingLink>> {
    (0..count)
        .map(|_| Arc::new(ActingLink { inner: MockLink::new(), when_closed: Mutex::default() }))
        .collect()
}

fn announce() -> WireCallback {
    WireCallback::AnnounceSynchronizationPoint(proto::AnnounceSynchronizationPoint {
        synchronization_point_label: "point".to_owned(),
        user_supplied_tag: Vec::new().into(),
    })
}

/// Runs an action inside its first callback.
struct Acting(Option<Action>);

impl FederateAmbassador for Acting {
    fn handle_callback(&mut self, _: Callback) -> CallbackResult {
        if let Some(action) = self.0.take() {
            action();
        }
        Ok(())
    }
}

/// [`Acting`] that also acts when it is dropped.
struct Leaving(Acting, Option<Action>);

impl FederateAmbassador for Leaving {
    fn handle_callback(&mut self, callback: Callback) -> CallbackResult {
        self.0.handle_callback(callback)
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        if let Some(action) = self.1.take() {
            action();
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum End {
    Close,
    Disconnect,
}

impl End {
    fn run(self, rti: &RtiAmbassador) {
        match self {
            End::Close => rti.close(),
            End::Disconnect => rti.disconnect().unwrap(),
        }
    }
}

/// The Evoke begins when the connection has ended and before Close or Disconnect has returned: there is nothing
/// for it to deliver, and nothing for them to wait for.
#[test]
fn an_evoke_that_begins_while_a_connection_ends_does_not_hold_that_back() {
    for (end, model) in [End::Close, End::Disconnect]
        .into_iter()
        .flat_map(|end| CallbackModel::ALL.iter().map(move |model| (end, *model)))
    {
        // In turn: a minimum time far longer than the test waits, and one without end.
        for (minimum, multiple) in
            [(10 * LONG, false), (10 * LONG, true), (Duration::MAX, false), (Duration::MAX, true)]
        {
            let what = format!("{end:?}, {model:?}, {minimum:?}, multiple: {multiple}");
            let links = links(2);
            let (rti, _) = ambassador(links.clone());
            rti.connect(NullFederateAmbassador, model).unwrap();
            let (evoked, evokes) = mpsc::channel();
            let evoking = rti.clone();
            *links[0].when_closed.lock().unwrap() = Some(Box::new(move || {
                let (about, begins) = mpsc::channel();
                thread::spawn(move || {
                    about.send(()).unwrap();
                    let outcome = if multiple {
                        evoking.evoke_multiple_callbacks_counted(minimum, minimum)
                    } else {
                        evoking.evoke_callback_counted(minimum)
                    };
                    evoked.send(outcome).unwrap();
                });
                begins.recv().unwrap();
                thread::sleep(MOMENT);
            }));

            let (ended, ends) = mpsc::channel();
            let ending = rti.clone();
            thread::spawn(move || {
                end.run(&ending);
                ended.send(()).unwrap();
            });
            assert!(ends.recv_timeout(LONG).is_ok(), "{what}: waits for an Evoke without a connection");
            assert!(evokes.try_recv().is_err(), "{what}: the Evoke has its minimum time");

            // A Connect ends that wait, or the Evoke serves the new connection.
            rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
            links[1].inner.push_callback(announce());
            let answered = || links[1].inner.callback_responses().len();
            let outcome = Mutex::new(None);
            let returned = || {
                let mut outcome = outcome.lock().unwrap();
                *outcome = outcome.take().or_else(|| evokes.try_recv().ok());
                outcome.is_some()
            };
            assert!(wait_until(LONG, || returned() || answered() == 1), "{what}: the Evoke still waits");
            rti.close();
            assert!(wait_until(LONG, returned), "{what}: the Evoke does not return");
            let delivered = outcome.into_inner().unwrap().unwrap().unwrap().delivered;
            assert_eq!(delivered, answered(), "{what}");
        }
    }
}

/// The drop of the last clone ends the connection as Close does, but nobody can evoke meanwhile.
#[test]
fn nobody_can_evoke_while_the_last_clone_is_dropped() {
    let links = links(1);
    let (rti, _) = ambassador(links.clone());
    rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
    let (weak, (told, tells)) = (rti.downgrade(), mpsc::channel());
    *links[0].when_closed.lock().unwrap() =
        Some(Box::new(move || told.send(weak.upgrade().is_none()).unwrap()));
    drop(rti);
    assert_eq!(tells.recv_timeout(LONG), Ok(true));
}

/// The callback of `a` ends the connection of `x`, whose callback evokes `a` while `a` connects again or is
/// closed, which waits for the callback of `a`: a circle, although the Evoke waits for a connection only.
#[test]
fn an_evoke_that_waits_for_another_thread_is_seen_in_a_circle() {
    for (what, model) in ["Connect", "Close"]
        .into_iter()
        .flat_map(|what| CallbackModel::ALL.iter().map(move |model| (what, *model)))
    {
        let connects = what == "Connect";
        let (links_of_a, links_of_x) = (links(2), links(1));
        let (a, opens) = ambassador(links_of_a.clone());
        let (x, _) = ambassador(links_of_x.clone());
        let (inside, enters) = mpsc::channel();
        let (returned, returns) = mpsc::channel();

        // The callback of `a`: closes `x` when it is told to.
        let (go_a, goes_a) = mpsc::channel::<()>();
        let (entered, tell, closed) = (inside.clone(), returned.clone(), x.clone());
        let callback_of_a: Action = Box::new(move || {
            entered.send(()).unwrap();
            goes_a.recv().unwrap();
            closed.close();
            tell.send("the callback that closes").unwrap();
        });
        a.connect(Acting(Some(callback_of_a)), model).unwrap();
        opens.recv().unwrap();
        links_of_a[0].inner.push_callback(announce());
        if model == CallbackModel::Evoked {
            let evoking = a.clone();
            thread::spawn(move || evoking.evoke_callback(LONG));
        }

        // The callback of `x`: evokes `a`, without end.
        let (go_x, goes_x) = mpsc::channel::<()>();
        let (about, begins) = mpsc::channel();
        let (tell, evoked) = (returned.clone(), a.clone());
        let callback_of_x: Action = Box::new(move || {
            inside.send(()).unwrap();
            goes_x.recv().unwrap();
            about.send(()).unwrap();
            evoked.evoke_callback(Duration::MAX).unwrap();
            tell.send("the callback that evokes").unwrap();
        });
        x.connect(Acting(Some(callback_of_x)), CallbackModel::Immediate).unwrap();
        links_of_x[0].inner.push_callback(announce());
        for _ in 0..2 {
            enters.recv_timeout(LONG).expect("both callbacks begin");
        }

        // `a` connects again or is closed: waits for its callback.
        let (tell, ended) = (returned.clone(), a.clone());
        if connects {
            links_of_a[0].inner.lose_connection("cut");
            assert!(!a.is_connected());
            thread::spawn(move || {
                ended.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
                tell.send(what).unwrap();
            });
            if model == CallbackModel::Evoked {
                opens.recv_timeout(LONG).expect("Connect begins");
            } else {
                // It waits for the delivery thread before it opens the link.
                thread::sleep(MOMENT);
            }
        } else {
            let (closing, closes) = mpsc::channel();
            *links_of_a[0].when_closed.lock().unwrap() = Some(Box::new(move || closing.send(()).unwrap()));
            thread::spawn(move || {
                ended.close();
                tell.send(what).unwrap();
            });
            closes.recv_timeout(LONG).expect("Close begins");
        }
        go_x.send(()).unwrap();
        begins.recv_timeout(LONG).expect("the callback evokes");
        thread::sleep(MOMENT);
        go_a.send(()).unwrap();

        // The Evoke may be the one to go on without waiting, or serve the next connection.
        let mut done = Vec::new();
        while !done.contains(&what) || !done.contains(&"the callback that closes") {
            done.push(
                returns
                    .recv_timeout(LONG)
                    .unwrap_or_else(|_| panic!("{what}, {model:?}: only {done:?} returned")),
            );
        }
        if !connects {
            a.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
        }
        if !done.contains(&"the callback that evokes") {
            links_of_a[1].inner.push_callback(announce());
            assert_eq!(returns.recv_timeout(LONG), Ok("the callback that evokes"), "{what}, {model:?}");
        }
        assert!(!x.is_connected());
    }
}

/// The callback of `x` evokes `a` while another thread connects `a`, whose first callback closes `x`. The Evoke
/// waits for the connection only, and has nothing to do once it is there (IMMEDIATE model): this is no circle,
/// and Close waits for the callback of `x`.
#[test]
fn an_evoke_that_waits_for_a_connection_waits_for_none_of_its_callbacks() {
    for round in 0..300 {
        let (links_of_a, links_of_x) = (links(1), links(1));
        let (a, opens) = ambassador(links_of_a.clone());
        let (x, _) = ambassador(links_of_x.clone());
        links_of_a[0].inner.push_callback(announce());
        links_of_x[0].inner.push_callback(announce());
        let x_returns = Arc::new(AtomicBool::new(false));

        let (inside, enters) = mpsc::channel();
        let (evoked, returns) = (a.clone(), x_returns.clone());
        let callback_of_x: Action = Box::new(move || {
            inside.send(()).unwrap();
            opens.recv().unwrap();
            assert_eq!(evoked.evoke_callback(LONG), Ok(false));
            thread::sleep(Duration::from_micros(300));
            returns.store(true, Ordering::SeqCst);
        });
        x.connect(Acting(Some(callback_of_x)), CallbackModel::Immediate).unwrap();
        enters.recv_timeout(LONG).expect("the callback of `x` begins");

        // `a` takes a moment to connect.
        links_of_a[0].inner.set_responder(|_| {
            thread::sleep(Duration::from_millis(2));
            None
        });
        let (closed, tells) = mpsc::channel();
        let ended = x.clone();
        let callback_of_a: Action = Box::new(move || {
            ended.close();
            closed.send(x_returns.load(Ordering::SeqCst)).unwrap();
        });
        a.connect(Acting(Some(callback_of_a)), CallbackModel::Immediate).unwrap();
        assert_eq!(tells.recv_timeout(LONG), Ok(true), "round {round}: Close did not wait");
    }
}

/// Another thread connects again before Close or Disconnect has got the delivery lock, and that connection is
/// being served: a callback in progress, an Evoke without end, a second one in line behind it. All that belongs to
/// the next connection.
#[test]
fn the_end_of_a_connection_waits_for_nothing_of_the_next_one() {
    for (end, model) in [End::Close, End::Disconnect]
        .into_iter()
        .flat_map(|end| CallbackModel::ALL.iter().map(move |model| (end, *model)))
    {
        // The next connection: a callback that does not return, or as many threads that evoke without end.
        for evoking in [None, Some(1), Some(2)] {
            let what = format!("{end:?}, {model:?}, threads that evoke the next connection: {evoking:?}");
            let links = links(2);
            let (rti, _) = ambassador(links.clone());
            rti.connect(NullFederateAmbassador, model).unwrap();
            let (go, goes) = mpsc::channel::<()>();
            let (again, next) = (rti.clone(), links[1].inner.clone());
            *links[0].when_closed.lock().unwrap() = Some(Box::new(move || {
                let (inside, enters) = mpsc::channel();
                let callback: Action = Box::new(move || {
                    inside.send(()).unwrap();
                    if evoking.is_none() {
                        let _ = goes.recv();
                    }
                });
                let next_model =
                    if evoking.is_none() { CallbackModel::Immediate } else { CallbackModel::Evoked };
                again.connect(Acting(Some(callback)), next_model).unwrap();
                next.push_callback(announce());
                for _ in 0..evoking.unwrap_or(0) {
                    let evoking = again.clone();
                    thread::spawn(move || evoking.evoke_multiple_callbacks(Duration::MAX, Duration::MAX));
                }
                enters.recv_timeout(LONG).expect("the next connection is served");
                thread::sleep(MOMENT);
            }));

            let (ended, ends) = mpsc::channel();
            let ending = rti.clone();
            thread::spawn(move || {
                end.run(&ending);
                ended.send(()).unwrap();
            });
            assert!(ends.recv_timeout(LONG).is_ok(), "{what}: waits for the next connection");
            assert!(rti.is_connected(), "{what}: the next connection goes on");
            drop(go);
            rti.close();
        }
    }
}

/// The federate ambassador of a connection takes its time to be dropped while Close waits for that. The next
/// connection is lost meanwhile, with its callbacks disabled: an Evoke waits for them to be enabled, and has
/// Connection Lost to deliver then.
#[test]
fn an_evoke_of_the_next_connection_keeps_its_minimum_time_while_the_last_one_ends() {
    let links = links(2);
    let (rti, _) = ambassador(links.clone());
    let (inside, enters) = mpsc::channel();
    let (go, goes) = mpsc::channel::<()>();
    let (leaving, leaves) = mpsc::channel();
    let (free, frees) = mpsc::channel::<()>();
    let callback: Action = Box::new(move || {
        inside.send(()).unwrap();
        goes.recv().unwrap();
    });
    let last: Action = Box::new(move || {
        leaving.send(()).unwrap();
        frees.recv().unwrap();
    });
    rti.connect(Leaving(Acting(Some(callback)), Some(last)), CallbackModel::Immediate).unwrap();
    links[0].inner.push_callback(announce());
    enters.recv_timeout(LONG).expect("the callback begins");
    let (closing, closes) = mpsc::channel();
    *links[0].when_closed.lock().unwrap() = Some(Box::new(move || closing.send(()).unwrap()));
    let ending = rti.clone();
    let close = thread::spawn(move || ending.close());
    closes.recv_timeout(LONG).expect("Close begins");
    go.send(()).unwrap();
    leaves.recv_timeout(LONG).expect("the federate ambassador is being dropped");

    rti.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
    rti.disable_callbacks().unwrap();
    let (evoked, evokes) = mpsc::channel();
    let evoking = rti.clone();
    thread::spawn(move || evoked.send(evoking.evoke_callback_counted(Duration::MAX)).unwrap());
    thread::sleep(MOMENT);
    links[1].inner.lose_connection("cut");
    assert!(!rti.is_connected());
    assert!(evokes.recv_timeout(MOMENT).is_err(), "the Evoke gave up its minimum time");
    assert!(!close.is_finished(), "Close waits for the drop");
    rti.enable_callbacks().unwrap();
    let outcome = evokes.recv_timeout(LONG).expect("the Evoke has Connection Lost to deliver").unwrap();
    assert_eq!(outcome.delivered, 1);
    free.send(()).unwrap();
    close.join().unwrap();
}

/// The callback of `x` closes `a` and waits there for the federate ambassador of `a` to be dropped. Another
/// thread connects `a` again, and that connection closes `x`, in a callback or while its own federate ambassador
/// is dropped. The callback of `x` waits for nothing of that connection: this is no circle, and Close waits for
/// the callback of `x`.
#[test]
fn who_ends_a_connection_is_in_no_circle_with_the_next_one() {
    for in_the_drop in [false, true] {
        let (links_of_a, links_of_x) = (links(2), links(1));
        let (a, _) = ambassador(links_of_a.clone());
        let (x, _) = ambassador(links_of_x.clone());

        // The first connection of `a`: its callback returns when it is told to, and so does its drop.
        let (inside, enters) = mpsc::channel();
        let (go, goes) = mpsc::channel::<()>();
        let (leaving, leaves) = mpsc::channel();
        let (free, frees) = mpsc::channel::<()>();
        let entered = inside.clone();
        let callback: Action = Box::new(move || {
            entered.send(()).unwrap();
            goes.recv().unwrap();
        });
        let last: Action = Box::new(move || {
            leaving.send(()).unwrap();
            frees.recv().unwrap();
        });
        a.connect(Leaving(Acting(Some(callback)), Some(last)), CallbackModel::Immediate).unwrap();
        links_of_a[0].inner.push_callback(announce());
        enters.recv_timeout(LONG).expect("the callback of `a` begins");

        // The callback of `x` closes `a`.
        let (closing, closes) = mpsc::channel();
        *links_of_a[0].when_closed.lock().unwrap() = Some(Box::new(move || closing.send(()).unwrap()));
        let x_returns = Arc::new(AtomicBool::new(false));
        let (closed, returns) = (a.clone(), x_returns.clone());
        let callback_of_x: Action = Box::new(move || {
            closed.close();
            returns.store(true, Ordering::SeqCst);
        });
        x.connect(Acting(Some(callback_of_x)), CallbackModel::Immediate).unwrap();
        links_of_x[0].inner.push_callback(announce());
        closes.recv_timeout(LONG).expect("the callback of `x` closes `a`");
        go.send(()).unwrap();
        leaves.recv_timeout(LONG).expect("the federate ambassador of `a` is being dropped");

        // The next connection of `a` closes `x`.
        let (told, tells) = mpsc::channel();
        let (ended, returns) = (x.clone(), x_returns.clone());
        let close_x: Action = Box::new(move || {
            told.send(true).unwrap();
            ended.close();
            told.send(returns.load(Ordering::SeqCst)).unwrap();
        });
        let next = if in_the_drop {
            let own = a.clone();
            Leaving(Acting(Some(Box::new(move || own.close()))), Some(close_x))
        } else {
            Leaving(Acting(Some(close_x)), None)
        };
        a.connect(next, CallbackModel::Immediate).unwrap();
        links_of_a[1].inner.push_callback(announce());
        assert_eq!(tells.recv_timeout(LONG), Ok(true));
        let early = tells.recv_timeout(MOMENT);
        assert!(early.is_err(), "in the drop: {in_the_drop}: Close did not wait");
        free.send(()).unwrap();
        assert_eq!(tells.recv_timeout(LONG), Ok(true), "in the drop: {in_the_drop}");
    }
}
