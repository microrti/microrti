//! Callbacks in progress on several threads that end the connection of each other, or wait for each other in
//! another way, and what is left to whom when one connection ends while another begins.

use crate::common;

use std::sync::Barrier;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;

use common::*;

const LONG: Duration = Duration::from_secs(20);

fn announce(label: &str) -> WireCallback {
    WireCallback::AnnounceSynchronizationPoint(proto::AnnounceSynchronizationPoint {
        synchronization_point_label: label.to_owned(),
        user_supplied_tag: Vec::new().into(),
    })
}

type Action = Box<dyn FnOnce() + Send>;

/// Runs an action inside its first callback, and tells how many it got and when it is dropped.
struct Acting {
    action: Option<Action>,
    received: Arc<AtomicUsize>,
    dropped: Arc<AtomicBool>,
}

impl FederateAmbassador for Acting {
    fn handle_callback(&mut self, _: Callback) -> CallbackResult {
        self.received.fetch_add(1, Ordering::SeqCst);
        if let Some(action) = self.action.take() {
            action();
        }
        Ok(())
    }
}

impl Drop for Acting {
    fn drop(&mut self) {
        self.dropped.store(true, Ordering::SeqCst);
    }
}

/// One member of a circle.
struct Member {
    /// The strong clone of the test; an action may take the one of the next member away.
    rti: Arc<Mutex<Option<RtiAmbassador>>>,
    links: Arc<Mutex<Vec<Arc<MockLink>>>>,
    received: Arc<AtomicUsize>,
    dropped: Arc<AtomicBool>,
}

impl Member {
    fn link(&self) -> Arc<MockLink> {
        self.links.lock().unwrap()[0].clone()
    }

    fn rti(&self) -> RtiAmbassador {
        self.rti.lock().unwrap().clone().expect("the ambassador")
    }
}

type Slot = Arc<Mutex<Option<RtiAmbassador>>>;

/// How the callbacks of a circle begin.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Begin {
    Announced,
    /// The connection is lost, and the callback is Connection Lost (4.4).
    Lost,
}

/// Connects `size` ambassadors, brings each into a callback on a thread of its own, and there lets every one
/// act on the next while all the others are still inside theirs. Fails when an action does not return.
fn circle<T: Send + 'static>(
    size: usize,
    model: CallbackModel,
    begin: Begin,
    act: impl Fn(&Slot) -> T + Copy + Send + 'static,
) -> (Vec<Member>, Vec<T>) {
    let members: Vec<Member> = (0..size)
        .map(|_| {
            let links: Arc<Mutex<Vec<Arc<MockLink>>>> = Arc::default();
            let opened = links.clone();
            let rti = RtiAmbassador::with_connector(
                move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
                    let link = MockLink::new();
                    opened.lock().unwrap().push(link.clone());
                    Ok(link)
                },
            );
            Member {
                rti: Arc::new(Mutex::new(Some(rti))),
                links,
                received: Arc::default(),
                dropped: Arc::default(),
            }
        })
        .collect();
    let inside = Arc::new(Barrier::new(size));
    let (returned, returns) = mpsc::channel();
    for (i, member) in members.iter().enumerate() {
        let next = members[(i + 1) % size].rti.clone();
        let (inside, returned) = (inside.clone(), returned.clone());
        let action: Action = Box::new(move || {
            inside.wait();
            let result = act(&next);
            returned.send((i, result)).unwrap();
        });
        let (received, dropped) = (member.received.clone(), member.dropped.clone());
        member.rti().connect(Acting { action: Some(action), received, dropped }, model).unwrap();
    }
    for member in &members {
        match begin {
            Begin::Announced => {
                member.link().push_callback(announce("first"));
                member.link().push_callback(announce("second"));
            }
            Begin::Lost => member.link().lose_connection("cut"),
        }
        if model == CallbackModel::Evoked {
            let rti = member.rti();
            thread::spawn(move || rti.evoke_callback(LONG));
        }
    }
    let mut results: Vec<(usize, T)> = (0..size)
        .map(|n| match returns.recv_timeout(LONG) {
            Ok(result) => result,
            Err(_) => panic!("{size} callbacks, {model:?}, {begin:?}: only {n} calls returned"),
        })
        .collect();
    results.sort_by_key(|(i, _)| *i);
    (members, results.into_iter().map(|(_, result)| result).collect())
}

/// 12.8 forbids none of this: each callback ends another ambassador than its own. The one that would close
/// the circle cannot wait for the callback in progress, so it does not.
#[test]
fn callbacks_that_close_each_other_in_a_circle_all_return() {
    for size in [1, 2, 3, 5] {
        for &model in CallbackModel::ALL {
            let (members, _) = circle(size, model, Begin::Announced, |next| {
                next.lock().unwrap().clone().expect("the ambassador").close();
            });
            for member in members {
                assert!(
                    wait_until(LONG, || member.dropped.load(Ordering::SeqCst)),
                    "{size}, {model:?}: not dropped"
                );
                assert!(member.link().is_closed());
                assert!(!member.rti().is_connected());
                assert_eq!(
                    member.received.load(Ordering::SeqCst),
                    1,
                    "{size}, {model:?}: a callback after the end"
                );
            }
        }
    }
}

#[test]
fn callbacks_that_drop_the_last_clone_of_each_other_all_return() {
    for size in [1, 2, 3] {
        let (members, _) = circle(size, CallbackModel::Immediate, Begin::Announced, |next| {
            let last = next.lock().unwrap().take();
            drop(last);
        });
        for member in members {
            assert!(wait_until(LONG, || member.dropped.load(Ordering::SeqCst)), "{size}: not dropped");
            assert!(member.link().is_closed());
            assert_eq!(member.received.load(Ordering::SeqCst), 1);
        }
    }
}

#[test]
fn callbacks_that_disconnect_each_other_all_return() {
    for size in [2, 3] {
        for &model in CallbackModel::ALL {
            let (members, results) = circle(size, model, Begin::Announced, |next| {
                next.lock().unwrap().clone().expect("the ambassador").disconnect()
            });
            assert_eq!(results, vec![Ok(()); size], "{model:?}");
            for member in members {
                assert!(
                    wait_until(LONG, || member.dropped.load(Ordering::SeqCst)),
                    "{size}, {model:?}: not dropped"
                );
                assert!(member.link().is_closed());
                assert_eq!(member.received.load(Ordering::SeqCst), 1);
            }
        }
    }
}

/// Whoever does not wait still has its effect: no other callback until Enable Callbacks (10.60).
#[test]
fn callbacks_that_disable_the_callbacks_of_each_other_all_return() {
    for size in [1, 2, 3] {
        for &model in CallbackModel::ALL {
            let (members, results) = circle(size, model, Begin::Announced, |next| {
                next.lock().unwrap().clone().expect("the ambassador").disable_callbacks()
            });
            assert_eq!(results, vec![Ok(()); size], "{model:?}");
            for member in members {
                assert!(member.link().wait_for_callback_responses(1, LONG));
                if model == CallbackModel::Evoked {
                    member.rti().evoke_callback(Duration::from_millis(20)).unwrap();
                } else {
                    thread::sleep(Duration::from_millis(20));
                }
                assert_eq!(
                    member.received.load(Ordering::SeqCst),
                    1,
                    "{size}, {model:?}: a callback while disabled"
                );
                member.rti().enable_callbacks().unwrap();
                if model == CallbackModel::Evoked {
                    member.rti().evoke_callback(LONG).unwrap();
                }
                assert!(
                    member.link().wait_for_callback_responses(2, LONG),
                    "{size}, {model:?}: enabled again"
                );
                assert_eq!(member.received.load(Ordering::SeqCst), 2);
            }
        }
    }
}

/// Evoke Callback waits for its turn when another thread is inside a callback of that ambassador.
#[test]
fn callbacks_that_evoke_each_other_all_return() {
    for size in [2, 3] {
        let (_, results) = circle(size, CallbackModel::Evoked, Begin::Announced, |next| {
            next.lock().unwrap().clone().expect("the ambassador").evoke_callback_counted(Duration::ZERO)
        });
        // The one that would have closed the circle delivered nothing; its callback then ended, and the others
        // had their turn, one after the other.
        let mut delivered: Vec<usize> =
            results.into_iter().map(|outcome| outcome.unwrap().delivered).collect();
        delivered.sort_unstable();
        let mut expected = vec![1; size];
        expected[0] = 0;
        assert_eq!(delivered, expected);
    }
}

/// Connect waits for the last callback of the connection that was lost. In a circle that cannot be, and
/// Connect must have its effect or fail.
#[test]
fn callbacks_that_connect_each_other_after_a_loss_all_return() {
    for size in [2, 3] {
        for &model in CallbackModel::ALL {
            let (members, results) = circle(size, model, Begin::Lost, |next| {
                let rti = next.lock().unwrap().clone().expect("the ambassador");
                rti.connect(NullFederateAmbassador, CallbackModel::Evoked).map(|_| ())
            });
            let refused = results.iter().filter(|result| result.is_err()).count();
            assert!((1..size).contains(&refused), "{size}, {model:?}: {results:?}");
            for (i, result) in results.iter().enumerate() {
                let next = members[(i + 1) % size].rti();
                assert_eq!(next.is_connected(), result.is_ok());
                if let Err(error) = result {
                    assert_eq!(error.kind, ExceptionKind::RTIinternalError, "{error}");
                    // Nothing is left of the attempt: once the callback is over, Connect succeeds.
                    next.connect(NullFederateAmbassador, model).unwrap();
                }
            }
        }
    }
}

/// The witness of the tests above: without a circle, who ends the connection of another ambassador inside a
/// callback does wait for the callback in progress there.
#[test]
fn a_callback_that_closes_another_ambassador_waits_for_its_callback() {
    for &model in CallbackModel::ALL {
        let (first, second) = (MockLink::new(), MockLink::new());
        let (one, other) =
            (RtiAmbassador::with_link(first.clone()), RtiAmbassador::with_link(second.clone()));
        let (entered, entries) = mpsc::channel();
        let (go, gone) = mpsc::channel::<()>();
        let over = Arc::new(AtomicBool::new(false));
        let seen = Arc::new(Mutex::new(None));
        let dropped = Arc::new(AtomicBool::new(false));
        let inside_other = {
            let (over, entered) = (over.clone(), entered.clone());
            move || {
                entered.send(()).unwrap();
                gone.recv().unwrap();
                over.store(true, Ordering::SeqCst);
            }
        };
        let inside_one = {
            let (over, seen, other, dropped) = (over.clone(), seen.clone(), other.clone(), dropped.clone());
            move || {
                entered.send(()).unwrap();
                other.close();
                *seen.lock().unwrap() = Some((over.load(Ordering::SeqCst), dropped.load(Ordering::SeqCst)));
            }
        };
        other
            .connect(
                Acting { action: Some(Box::new(inside_other)), received: Arc::default(), dropped },
                model,
            )
            .unwrap();
        one.connect(
            Acting { action: Some(Box::new(inside_one)), received: Arc::default(), dropped: Arc::default() },
            model,
        )
        .unwrap();
        for (rti, link) in [(&other, &second), (&one, &first)] {
            link.push_callback(announce("first"));
            if model == CallbackModel::Evoked {
                let rti = rti.clone();
                thread::spawn(move || rti.evoke_callback(LONG));
            }
            entries.recv_timeout(LONG).expect("the callback began");
        }
        assert!(wait_until(LONG, || second.is_closed()), "{model:?}");
        assert!(seen.lock().unwrap().is_none(), "{model:?}: the other callback is still in progress");
        go.send(()).unwrap();
        assert!(first.wait_for_callback_responses(1, LONG));
        // The callback was over, and the federate ambassador dropped, when Close returned.
        assert_eq!(*seen.lock().unwrap(), Some((true, true)), "{model:?}");
    }
}

/// Who ends the connection finds the federate ambassador dropped, whichever thread drops it.
#[test]
fn close_returns_after_a_slow_drop_of_the_federate_ambassador() {
    struct Slow(Arc<Mutex<Vec<&'static str>>>, mpsc::Sender<()>, mpsc::Receiver<()>);
    impl FederateAmbassador for Slow {
        fn handle_callback(&mut self, _: Callback) -> CallbackResult {
            self.1.send(()).unwrap();
            self.2.recv().unwrap();
            Ok(())
        }
    }
    impl Drop for Slow {
        fn drop(&mut self) {
            thread::sleep(Duration::from_millis(100));
            self.0.lock().unwrap().push("dropped");
        }
    }
    for &model in CallbackModel::ALL {
        let link = MockLink::new();
        let rti = RtiAmbassador::with_link(link.clone());
        let order: Arc<Mutex<Vec<&'static str>>> = Arc::default();
        let (entered, entries) = mpsc::channel();
        let (go, gone) = mpsc::channel();
        rti.connect(Slow(order.clone(), entered, gone), model).unwrap();
        link.push_callback(announce("first"));
        if model == CallbackModel::Evoked {
            let rti = rti.clone();
            thread::spawn(move || rti.evoke_callback(LONG));
        }
        entries.recv_timeout(LONG).expect("the callback began");
        let closing = {
            let (rti, order) = (rti.clone(), order.clone());
            thread::spawn(move || {
                rti.close();
                order.lock().unwrap().push("closed");
            })
        };
        assert!(wait_until(LONG, || link.is_closed()));
        go.send(()).unwrap();
        closing.join().unwrap();
        assert_eq!(*order.lock().unwrap(), ["dropped", "closed"], "{model:?}");
    }
}

/// The federate ambassador of a lost connection stays until the next Connect, and may use its RTI ambassador
/// while it is dropped.
#[test]
fn connect_after_a_loss_drops_a_federate_ambassador_that_uses_the_ambassador() {
    struct Asking(WeakRtiAmbassador, Arc<Mutex<Option<bool>>>);
    impl FederateAmbassador for Asking {}
    impl Drop for Asking {
        fn drop(&mut self) {
            *self.1.lock().unwrap() = self.0.upgrade().map(|rti| rti.is_connected());
        }
    }
    for &model in CallbackModel::ALL {
        let links: Arc<Mutex<Vec<Arc<MockLink>>>> = Arc::default();
        let opened = links.clone();
        let rti = RtiAmbassador::with_connector(
            move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
                let link = MockLink::new();
                opened.lock().unwrap().push(link.clone());
                Ok(link)
            },
        );
        let connected = Arc::new(Mutex::new(None));
        rti.connect(Asking(rti.downgrade(), connected.clone()), model).unwrap();
        links.lock().unwrap()[0].lose_connection("cut");
        if model == CallbackModel::Evoked {
            rti.evoke_callback(LONG).unwrap();
        }
        assert!(wait_until(LONG, || !rti.is_connected()));
        let (done, outcome) = mpsc::channel();
        let again = rti.clone();
        thread::spawn(move || done.send(again.connect(NullFederateAmbassador, model).map(|_| ())));
        assert_eq!(outcome.recv_timeout(LONG), Ok(Ok(())), "{model:?}: Connect did not return");
        assert_eq!(*connected.lock().unwrap(), Some(true), "{model:?}: the new connection is there");
    }
}

/// The callback in progress of a connection is over when its federate ambassador is dropped, however long that
/// takes. A callback of the next connection that closes the ambassador whose callback drops it is in no circle:
/// it waits for that callback.
#[test]
fn a_federate_ambassador_that_takes_long_to_drop_is_in_no_circle() {
    struct Slow {
        dropping: mpsc::Sender<()>,
        closing: mpsc::Receiver<()>,
        closed: mpsc::Receiver<()>,
    }
    impl FederateAmbassador for Slow {}
    impl Drop for Slow {
        fn drop(&mut self) {
            let _ = self.dropping.send(());
            let _ = self.closing.recv_timeout(LONG);
            // Nothing comes, since Close waits for the callback this is part of.
            let _ = self.closed.recv_timeout(Duration::from_millis(300));
        }
    }
    // Dropped by the Connect that follows a lost connection, or by Close.
    for by_connect in [true, false] {
        let links: Arc<Mutex<Vec<Arc<MockLink>>>> = Arc::default();
        let opened = links.clone();
        let one = RtiAmbassador::with_connector(
            move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
                let link = MockLink::new();
                let mut opened = opened.lock().unwrap();
                if !opened.is_empty() {
                    link.push_callback(announce("next"));
                }
                opened.push(link.clone());
                Ok(link)
            },
        );
        let link = MockLink::new();
        let other = RtiAmbassador::with_link(link.clone());
        let (dropping, dropped) = mpsc::channel();
        let (closing, close_begins) = mpsc::channel();
        let (closed, close_ends) = mpsc::channel();
        let (outcome, over_after_close) = mpsc::channel();
        let over = Arc::new(AtomicBool::new(false));
        one.connect(Slow { dropping, closing: close_begins, closed: close_ends }, CallbackModel::Immediate)
            .unwrap();
        let inside_one: Action = {
            let (other, over) = (other.clone(), over.clone());
            Box::new(move || {
                closing.send(()).unwrap();
                other.close();
                outcome.send(over.load(Ordering::SeqCst)).unwrap();
                let _ = closed.send(());
            })
        };
        let next = Acting { action: Some(inside_one), received: Arc::default(), dropped: Arc::default() };
        let mut next = Some(next);
        let inside_other: Action = {
            let one = one.clone();
            let next = if by_connect { next.take() } else { None };
            Box::new(move || {
                match next {
                    Some(next) => drop(one.connect(next, CallbackModel::Immediate).unwrap()),
                    None => one.close(),
                }
                over.store(true, Ordering::SeqCst);
            })
        };
        other
            .connect(
                Acting { action: Some(inside_other), received: Arc::default(), dropped: Arc::default() },
                CallbackModel::Immediate,
            )
            .unwrap();
        if by_connect {
            links.lock().unwrap()[0].lose_connection("cut");
            assert!(wait_until(LONG, || !one.is_connected()));
        }
        link.push_callback(announce("first"));
        dropped.recv_timeout(LONG).expect("the federate ambassador is being dropped");
        if let Some(next) = next {
            one.connect(next, CallbackModel::Immediate).unwrap();
        }
        assert_eq!(
            over_after_close.recv_timeout(LONG),
            Ok(true),
            "by Connect: {by_connect}; Close returned while the callback was in progress"
        );
        one.close();
    }
}

/// Disable Callbacks, Evoke Callback and Connect wait for the callback in progress, not for the drop of the
/// federate ambassador that an ended connection leaves behind: a drop that waits for the callback that invokes
/// them is in no circle.
#[test]
fn what_does_not_wait_for_the_drop_of_a_federate_ambassador_is_in_no_circle() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum By {
        Disable,
        Evoke,
        Connect,
    }
    /// Ends its own connection in its callback, and the one of `other` while it is dropped.
    struct Leaving {
        own: WeakRtiAmbassador,
        other: RtiAmbassador,
        over: Arc<AtomicBool>,
        dropping: mpsc::Sender<()>,
        calling: mpsc::Receiver<()>,
        outcome: mpsc::Sender<bool>,
    }
    impl FederateAmbassador for Leaving {
        fn handle_callback(&mut self, _: Callback) -> CallbackResult {
            self.own.upgrade().expect("the ambassador").close();
            Ok(())
        }
    }
    impl Drop for Leaving {
        fn drop(&mut self) {
            let _ = self.dropping.send(());
            // The callback of `other` is about to wait: nothing tells when it does.
            let _ = self.calling.recv_timeout(LONG);
            thread::sleep(Duration::from_millis(100));
            self.other.close();
            let _ = self.outcome.send(self.over.load(Ordering::SeqCst));
        }
    }
    for by in [By::Disable, By::Evoke, By::Connect] {
        let model = if by == By::Evoke { CallbackModel::Evoked } else { CallbackModel::Immediate };
        // Keeps waiting who invokes one of the three: a network that takes its time, or a callback in progress of
        // the next connection.
        let released = Arc::new(AtomicBool::new(false));
        let hold = {
            let released = released.clone();
            move || assert!(wait_until(LONG, || released.load(Ordering::SeqCst)))
        };
        let links: Arc<Mutex<Vec<Arc<MockLink>>>> = Arc::default();
        let (opened, slow) = (links.clone(), hold.clone());
        let one = RtiAmbassador::with_connector(
            move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
                if by == By::Connect && !opened.lock().unwrap().is_empty() {
                    slow();
                }
                let link = MockLink::new();
                opened.lock().unwrap().push(link.clone());
                Ok(link)
            },
        );
        let evoke = || {
            if model == CallbackModel::Evoked {
                let one = one.clone();
                thread::spawn(move || one.evoke_callback(LONG));
            }
        };
        let link = MockLink::new();
        let other = RtiAmbassador::with_link(link.clone());
        let over = Arc::new(AtomicBool::new(false));
        let (dropping, dropped) = mpsc::channel();
        let (call, calling) = mpsc::channel();
        let (outcome, over_after_close) = mpsc::channel();
        let leaving = Leaving {
            own: one.downgrade(),
            other: other.clone(),
            over: over.clone(),
            dropping,
            calling,
            outcome,
        };
        one.connect(leaving, model).unwrap();
        links.lock().unwrap()[0].push_callback(announce("last"));
        evoke();
        dropped.recv_timeout(LONG).expect("the federate ambassador is being dropped");
        if by != By::Connect {
            let (entered, entries) = mpsc::channel();
            let action: Action = Box::new(move || {
                entered.send(()).unwrap();
                hold();
            });
            one.connect(
                Acting { action: Some(action), received: Arc::default(), dropped: Arc::default() },
                model,
            )
            .unwrap();
            links.lock().unwrap()[1].push_callback(announce("next"));
            evoke();
            entries.recv_timeout(LONG).expect("the callback of the next connection began");
        }
        let inside_other: Action = {
            let one = one.clone();
            Box::new(move || {
                call.send(()).unwrap();
                match by {
                    By::Disable => one.disable_callbacks().unwrap(),
                    By::Evoke => drop(one.evoke_callback(Duration::ZERO).unwrap()),
                    By::Connect => drop(one.connect(NullFederateAmbassador, model).unwrap()),
                }
                over.store(true, Ordering::SeqCst);
            })
        };
        other
            .connect(
                Acting { action: Some(inside_other), received: Arc::default(), dropped: Arc::default() },
                CallbackModel::Immediate,
            )
            .unwrap();
        link.push_callback(announce("first"));
        // Close, in the drop, waits for the callback, which waits for what is held.
        let early = over_after_close.recv_timeout(Duration::from_millis(400));
        assert_eq!(early, Err(mpsc::RecvTimeoutError::Timeout), "{by:?}: Close did not wait");
        released.store(true, Ordering::SeqCst);
        assert_eq!(over_after_close.recv_timeout(LONG), Ok(true), "{by:?}");
        one.close();
    }
}

/// A Connect that succeeds while another thread ends the last connection has a federate ambassador.
#[test]
fn close_does_not_take_the_federate_ambassador_of_the_next_connection() {
    let links: Arc<Mutex<Vec<Arc<MockLink>>>> = Arc::default();
    let opened = links.clone();
    let rti =
        RtiAmbassador::with_connector(move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
            let link = MockLink::new();
            opened.lock().unwrap().push(link.clone());
            Ok(link)
        });
    let (entered, entries) = mpsc::channel();
    let (go, gone) = mpsc::channel::<()>();
    let weak = rti.downgrade();
    let action: Action = Box::new(move || {
        weak.upgrade().expect("the ambassador").close();
        entered.send(()).unwrap();
        gone.recv().unwrap();
    });
    rti.connect(
        Acting { action: Some(action), received: Arc::default(), dropped: Arc::default() },
        CallbackModel::Immediate,
    )
    .unwrap();
    links.lock().unwrap()[0].push_callback(announce("first"));
    entries.recv_timeout(LONG).expect("the callback began");
    // The callback in progress keeps both of these waiting; Connect comes first.
    let received = Arc::new(AtomicUsize::new(0));
    let connecting = {
        let (rti, received) = (rti.clone(), received.clone());
        thread::spawn(move || {
            let federate = Acting { action: None, received, dropped: Arc::default() };
            rti.connect(federate, CallbackModel::Immediate).map(|_| ())
        })
    };
    assert!(wait_until(LONG, || links.lock().unwrap().len() == 2), "Connect opened its link");
    thread::sleep(Duration::from_millis(100));
    let closing = {
        let rti = rti.clone();
        thread::spawn(move || rti.close())
    };
    thread::sleep(Duration::from_millis(100));
    go.send(()).unwrap();
    closing.join().unwrap();
    connecting.join().unwrap().unwrap();
    // Whichever came first, the federate of a connection that stands gets its callbacks.
    if rti.is_connected() {
        let link = links.lock().unwrap()[1].clone();
        link.push_callback(announce("second"));
        assert!(link.wait_for_callback_responses(1, LONG));
        assert_eq!(received.load(Ordering::SeqCst), 1, "the callback was answered and the federate not told");
    }
}

/// The thread that drops the federate ambassador of a connection does not wait for itself.
#[test]
fn a_federate_ambassador_may_connect_again_while_it_is_dropped() {
    struct Again(WeakRtiAmbassador, CallbackModel, mpsc::Sender<RtiResult<()>>);
    impl FederateAmbassador for Again {
        fn handle_callback(&mut self, _: Callback) -> CallbackResult {
            self.0.upgrade().expect("the ambassador").close();
            Ok(())
        }
    }
    impl Drop for Again {
        fn drop(&mut self) {
            let rti = self.0.upgrade().expect("the ambassador");
            let _ = self.2.send(rti.connect(NullFederateAmbassador, self.1).map(|_| ()));
        }
    }
    for &model in CallbackModel::ALL {
        let links: Arc<Mutex<Vec<Arc<MockLink>>>> = Arc::default();
        let opened = links.clone();
        let rti = RtiAmbassador::with_connector(
            move |_: &RtiConfiguration| -> Result<Arc<dyn RtiLink>, LinkError> {
                let link = MockLink::new();
                opened.lock().unwrap().push(link.clone());
                Ok(link)
            },
        );
        let (sender, connected) = mpsc::channel();
        rti.connect(Again(rti.downgrade(), model, sender), model).unwrap();
        let first = links.lock().unwrap()[0].clone();
        first.push_callback(announce("first"));
        if model == CallbackModel::Evoked {
            rti.evoke_callback(LONG).unwrap();
        }
        assert_eq!(connected.recv_timeout(LONG), Ok(Ok(())), "{model:?}");
        assert!(rti.is_connected());
        rti.disconnect().unwrap();
        assert!(links.lock().unwrap()[1].is_closed());
    }
}

/// The federate ambassador of an ended connection is dropped by the thread of its last callback. Who ended
/// the connection waits for that, so that a circle may go through the drop.
#[test]
fn a_federate_ambassador_dropped_in_a_circle_may_close_the_other_ambassador() {
    struct Closing {
        inside: Option<Action>,
        other: WeakRtiAmbassador,
        dropped: mpsc::Sender<()>,
    }
    impl FederateAmbassador for Closing {
        fn handle_callback(&mut self, _: Callback) -> CallbackResult {
            if let Some(inside) = self.inside.take() {
                inside();
            }
            Ok(())
        }
    }
    impl Drop for Closing {
        fn drop(&mut self) {
            self.other.upgrade().expect("the other ambassador").close();
            let _ = self.dropped.send(());
        }
    }
    for &model in CallbackModel::ALL {
        let (first, second) = (MockLink::new(), MockLink::new());
        let (one, other) =
            (RtiAmbassador::with_link(first.clone()), RtiAmbassador::with_link(second.clone()));
        let inside = Arc::new(Barrier::new(2));
        let (dropped, drops) = mpsc::channel();
        // Its callback goes on until the other one has ended its connection.
        let waiting = {
            let (inside, link) = (inside.clone(), first.clone());
            move || {
                inside.wait();
                assert!(wait_until(LONG, || link.is_closed()));
            }
        };
        let closing = {
            let one = one.clone();
            move || {
                inside.wait();
                one.close();
            }
        };
        one.connect(Closing { inside: Some(Box::new(waiting)), other: other.downgrade(), dropped }, model)
            .unwrap();
        let received = Arc::new(AtomicUsize::new(0));
        let federate =
            Acting { action: Some(Box::new(closing)), received: received.clone(), dropped: Arc::default() };
        other.connect(federate, model).unwrap();
        for (rti, link) in [(&one, &first), (&other, &second)] {
            link.push_callback(announce("first"));
            link.push_callback(announce("second"));
            if model == CallbackModel::Evoked {
                let rti = rti.clone();
                thread::spawn(move || rti.evoke_callback(LONG));
            }
        }
        assert_eq!(drops.recv_timeout(LONG), Ok(()), "{model:?}: the drop waits for ever");
        assert!(second.is_closed());
        other.close();
        assert_eq!(received.load(Ordering::SeqCst), 1, "{model:?}: a callback after the end");
    }
}

/// Close of a connection in the IMMEDIATE model returns when its thread has ended, not only its callback.
#[test]
fn the_delivery_thread_has_ended_when_close_returns() {
    struct Last(Arc<AtomicBool>);
    impl Drop for Last {
        fn drop(&mut self) {
            thread::sleep(Duration::from_millis(100));
            self.0.store(true, Ordering::SeqCst);
        }
    }
    thread_local!(static LAST: std::cell::RefCell<Option<Last>> = const { std::cell::RefCell::new(None) });
    let link = MockLink::new();
    let rti = RtiAmbassador::with_link(link.clone());
    let ended = Arc::new(AtomicBool::new(false));
    let last = Last(ended.clone());
    let action: Action = Box::new(move || LAST.with(|slot| *slot.borrow_mut() = Some(last)));
    let federate = Acting { action: Some(action), received: Arc::default(), dropped: Arc::default() };
    rti.connect(federate, CallbackModel::Immediate).unwrap();
    link.push_callback(announce("first"));
    assert!(link.wait_for_callback_responses(1, LONG));
    assert!(!ended.load(Ordering::SeqCst));
    rti.close();
    assert!(ended.load(Ordering::SeqCst), "the thread still runs");
}
