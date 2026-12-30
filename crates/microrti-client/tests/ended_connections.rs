//! What is left of a connection when Close or Disconnect has returned, in a circle too: no callback begins any
//! more, and the federate ambassador is not kept.
//!
//! The circle here goes through the drop of a federate ambassador. The first connection of `a` ends in its own
//! callback, and the thread of that callback then drops the federate ambassador, which closes `b` and so waits for
//! the callback of `b`. That callback ends the second connection of `a`: it cannot wait for the drop, but the
//! second connection is in no circle.

use crate::common;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;

use common::acting::*;
use common::*;

const LONG: Duration = Duration::from_secs(20);
/// For a thread that has just said what it is about to do to be doing it. When this is not enough, a test
/// may miss a fault, but does not fail without one.
const MOMENT: Duration = Duration::from_millis(100);

#[derive(Clone, Copy, Debug)]
enum End {
    Close,
    Disconnect,
    /// Connect, once the connection is lost.
    Connect,
}

impl End {
    fn run(self, a: &RtiAmbassador) -> RtiResult<()> {
        match self {
            End::Close => a.close(),
            End::Disconnect => a.disconnect()?,
            End::Connect => drop(a.connect(NullFederateAmbassador, CallbackModel::Evoked)?),
        }
        Ok(())
    }
}

/// Runs an action in its first callback, another when it is dropped.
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

/// Sets the flag, then closes the ambassador if there is one.
fn setting(flag: &Arc<AtomicBool>, closed: Option<&RtiAmbassador>) -> Action {
    let (flag, closed) = (flag.clone(), closed.cloned());
    Box::new(move || {
        flag.store(true, Ordering::SeqCst);
        if let Some(closed) = closed {
            closed.close();
        }
    })
}

/// Which code of the federate of the second connection of `a` closes `b` too, and so waits for the callback of `b`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ClosesB {
    Nothing,
    /// The callback: it is in the circle as well, once it has begun.
    TheCallback,
    /// The drop of the federate ambassador, which the thread of the callback does when that one has returned.
    TheDrop,
}

/// What the callback of `b` saw when the end of the second connection of `a` had returned.
#[derive(Debug)]
struct Seen {
    result: RtiResult<()>,
    /// The federate ambassador of the first connection was still being dropped: that drop waits for the callback of
    /// `b`, which has not waited for it. It was in the circle.
    circle: bool,
    /// The callback of the second connection had begun.
    begun: bool,
    /// The federate ambassador of the second connection was dropped.
    dropped: bool,
}

/// The circle, with the callback of `b` about to end the second connection of `a`.
struct Stage {
    a: RtiAmbassador,
    b: RtiAmbassador,
    /// The link of the second connection of `a`.
    link: Arc<MockLink>,
    begun: Arc<AtomicBool>,
    go: mpsc::Sender<()>,
    returned: mpsc::Receiver<Seen>,
}

/// `moment` is the time given to a thread that has just said what it is about to do to be doing it.
fn stage(end: End, model: CallbackModel, second: ClosesB, moment: Duration) -> Stage {
    let (links_of_a, links_of_b) = (links(3), links(1));
    let (a, _) = ambassador(links_of_a.clone());
    let (b, _) = ambassador(links_of_b.clone());
    let [first_dropped, begun, dropped] = [(); 3].map(|()| Arc::new(AtomicBool::new(false)));

    let (inside, enters) = mpsc::channel();
    let (go, goes) = mpsc::channel::<()>();
    let (returns, returned) = mpsc::channel();
    let ends_a: Action = {
        let (a, first_dropped, begun, dropped) =
            (a.clone(), first_dropped.clone(), begun.clone(), dropped.clone());
        Box::new(move || {
            inside.send(()).unwrap();
            let _ = goes.recv();
            let result = end.run(&a);
            let seen = Seen {
                result,
                circle: !first_dropped.load(Ordering::SeqCst),
                begun: begun.load(Ordering::SeqCst),
                dropped: dropped.load(Ordering::SeqCst),
            };
            let _ = returns.send(seen);
        })
    };
    b.connect(Acting(Some(ends_a)), CallbackModel::Immediate).unwrap();
    links_of_b[0].inner.push_callback(announce());
    enters.recv_timeout(LONG).expect("the callback of `b` begins");

    let (closing, closes) = mpsc::channel();
    *links_of_b[0].when_closed.lock().unwrap() = Some(Box::new(move || closing.send(()).unwrap()));
    let (own, other) = (a.downgrade(), b.clone());
    let ends_itself: Action = Box::new(move || own.upgrade().expect("the test holds `a`").close());
    let closes_b: Action = Box::new(move || {
        other.close();
        first_dropped.store(true, Ordering::SeqCst);
    });
    a.connect(Leaving(Acting(Some(ends_itself)), Some(closes_b)), CallbackModel::Immediate).unwrap();
    links_of_a[0].inner.push_callback(announce());
    closes.recv_timeout(LONG).expect("the federate ambassador of the first connection is dropped");
    thread::sleep(moment);

    let callback = setting(&begun, (second == ClosesB::TheCallback).then_some(&b));
    let last = setting(&dropped, (second == ClosesB::TheDrop).then_some(&b));
    a.connect(Leaving(Acting(Some(callback)), Some(last)), model).unwrap();
    Stage { a, b, link: links_of_a[1].inner.clone(), begun, go, returned }
}

/// The time given to the other threads doubles until a round has met what it is about.
fn rounds(round: impl Fn(Duration) -> bool) {
    let met = (0..7).map(|n| Duration::from_millis(20 << n)).any(round);
    assert!(met, "no round met the circle");
}

/// The library has taken a callback of the second connection when that is ended, and has not begun it yet: it waits
/// for the outcome of a Join, which decides how the callback is decoded.
fn end_with_a_callback_taken(end: End, model: CallbackModel, second: ClosesB) {
    let case = format!("{end:?}, {model:?}, closes `b`: {second:?}");
    rounds(|moment| {
        let Stage { a, b, link, begun, go, returned } = stage(end, model, second, moment);
        let (asked, asks) = mpsc::channel();
        let (answer, answers) = mpsc::channel::<()>();
        let channels = Mutex::new((asked, answers));
        link.set_responder(move |request| {
            if let Call::JoinFederationExecutionRequest(_) = request {
                let channels = channels.lock().unwrap();
                channels.0.send(()).unwrap();
                let _ = channels.1.recv();
            }
            None
        });
        let joining = a.clone();
        let join = thread::spawn(move || drop(joining.join_federation_execution("type", "name")));
        asks.recv_timeout(LONG).expect("the Join is in flight");
        link.push_callback(announce());
        if model == CallbackModel::Evoked {
            let a = a.clone();
            thread::spawn(move || a.evoke_callback(LONG));
        }
        assert!(wait_until(LONG, || link.queued_callbacks() == 0));
        thread::sleep(moment);

        go.send(()).unwrap();
        let early = returned.recv_timeout(moment).ok();
        drop(answer);
        let seen = early
            .or_else(|| returned.recv_timeout(LONG).ok())
            .unwrap_or_else(|| panic!("{case}: the end of the connection does not return"));
        join.join().unwrap();
        // Waits for a callback that has been taken.
        a.close();
        b.close();
        let begun = begun.load(Ordering::SeqCst);
        assert!(seen.result.is_ok(), "{case}: {seen:?}");
        assert!(!begun || seen.begun, "{case}: a callback began after the end: {seen:?}");
        begun && seen.circle
    });
}

#[test]
fn no_callback_begins_after_the_end_of_the_connection_in_a_circle_through_a_drop() {
    for end in [End::Close, End::Disconnect] {
        for &model in CallbackModel::ALL {
            end_with_a_callback_taken(end, model, ClosesB::Nothing);
        }
    }
}

/// The end of the connection waits for the callback that had been taken. That one then closes `b`, whose callback
/// waits for it: a second circle, and one of the two does not wait.
#[test]
fn a_callback_waited_for_in_place_of_a_drop_may_wait_in_turn() {
    for end in [End::Close, End::Disconnect] {
        for &model in CallbackModel::ALL {
            end_with_a_callback_taken(end, model, ClosesB::TheCallback);
        }
    }
}

/// It does not wait for what comes after that callback: the thread that delivered it drops the federate ambassador,
/// and that drop waits for the callback of `b`.
#[test]
fn the_drop_that_follows_the_callback_waited_for_may_wait_for_the_caller() {
    for end in [End::Close, End::Disconnect] {
        for &model in CallbackModel::ALL {
            end_with_a_callback_taken(end, model, ClosesB::TheDrop);
        }
    }
}

/// Nothing keeps the federate ambassador of the second connection, which is in no callback.
#[test]
fn the_federate_ambassador_is_dropped_in_a_circle_through_the_drop_of_an_older_one() {
    for end in [End::Close, End::Disconnect] {
        for &model in CallbackModel::ALL {
            rounds(|moment| {
                let Stage { a, b, link, go, returned, .. } = stage(end, model, ClosesB::Nothing, moment);
                go.send(()).unwrap();
                let seen = returned.recv_timeout(LONG).expect("the end returns");
                assert!(link.is_closed());
                assert!(seen.dropped, "{end:?}, {model:?}: the federate ambassador is still there: {seen:?}");
                a.close();
                b.close();
                seen.circle
            });
        }
    }
}

/// The second connection is lost, and the callback of `b` connects `a` again. Connect waits for what the second
/// connection has left, not the first one: it is in no circle, and is not refused.
#[test]
fn connect_waits_for_no_drop_of_an_older_connection() {
    rounds(|moment| {
        let Stage { a, b, link, go, returned, .. } =
            stage(End::Connect, CallbackModel::Immediate, ClosesB::Nothing, moment);
        link.lose_connection("cut");
        assert!(wait_until(LONG, || !a.is_connected()));
        go.send(()).unwrap();
        let seen = returned.recv_timeout(LONG).expect("Connect returns");
        assert!(seen.result.is_ok(), "{seen:?}");
        a.close();
        b.close();
        seen.circle
    });
}

/// The RTI answers Disconnect when another thread has ended that connection and made the next one, which stays.
#[test]
fn disconnect_does_not_end_the_connection_that_another_thread_makes_meanwhile() {
    let links = links(2);
    let (a, _) = ambassador(links.clone());
    a.connect(NullFederateAmbassador, CallbackModel::Immediate).unwrap();
    let (entered, enters) = mpsc::channel();
    let other = Mutex::new(Some((a.clone(), entered)));
    links[0].inner.set_responder(move |request| {
        if let Call::DisconnectRequest(_) = request {
            let (a, entered) = other.lock().unwrap().take().expect("one Disconnect");
            a.close();
            let callback: Action = Box::new(move || entered.send(()).unwrap());
            a.connect(Acting(Some(callback)), CallbackModel::Immediate).unwrap();
        }
        None
    });
    a.disconnect().unwrap();
    assert!(a.is_connected(), "Disconnect has ended the next connection");
    assert!(!links[1].inner.is_closed());
    links[1].inner.push_callback(announce());
    enters.recv_timeout(LONG).expect("the callbacks of the next connection come");
    a.disconnect().unwrap();
    assert!(links[1].inner.is_closed());
}

/// Only who ends a connection waits for the drops. A callback of `b` that closes `a` once more waits for the callback
/// of `a` in progress, not for the federate ambassador of an earlier connection, whose drop closes `b`: that is no
/// circle, and the drop waits for the callback of `b`.
#[test]
fn who_closes_once_more_is_in_no_circle_with_a_drop() {
    let (links_of_a, links_of_b) = (links(2), links(1));
    let (a, _) = ambassador(links_of_a.clone());
    let (b, _) = ambassador(links_of_b.clone());
    let over = Arc::new(AtomicBool::new(false));

    let (inside, enters) = mpsc::channel();
    let (go, goes) = mpsc::channel::<()>();
    let closes_a: Action = {
        let (a, over) = (a.clone(), over.clone());
        Box::new(move || {
            inside.send(()).unwrap();
            let _ = goes.recv();
            a.close();
            // For a drop that has not waited to be seen.
            thread::sleep(MOMENT);
            over.store(true, Ordering::SeqCst);
        })
    };
    b.connect(Acting(Some(closes_a)), CallbackModel::Immediate).unwrap();
    links_of_b[0].inner.push_callback(announce());
    enters.recv_timeout(LONG).expect("the callback of `b` begins");

    let (dropping, drops) = mpsc::channel();
    let (go_on, goes_on) = mpsc::channel::<()>();
    let (closed, closes) = mpsc::channel();
    let (own, other) = (a.downgrade(), b.clone());
    let ends_itself: Action = Box::new(move || own.upgrade().expect("the test holds `a`").close());
    let closes_b: Action = Box::new(move || {
        dropping.send(()).unwrap();
        let _ = goes_on.recv();
        other.close();
        closed.send(over.load(Ordering::SeqCst)).unwrap();
    });
    a.connect(Leaving(Acting(Some(ends_itself)), Some(closes_b)), CallbackModel::Immediate).unwrap();
    links_of_a[0].inner.push_callback(announce());
    drops.recv_timeout(LONG).expect("the first federate ambassador is dropped");

    let (inside, enters) = mpsc::channel();
    let (finish, finishes) = mpsc::channel::<()>();
    let callback: Action = Box::new(move || {
        inside.send(()).unwrap();
        let _ = finishes.recv();
    });
    a.connect(Acting(Some(callback)), CallbackModel::Immediate).unwrap();
    links_of_a[1].inner.push_callback(announce());
    enters.recv_timeout(LONG).expect("the callback of the second connection begins");
    let first = a.clone();
    let first = thread::spawn(move || first.close());
    assert!(wait_until(LONG, || !a.is_connected()));
    // The second Close, then the drop that closes `b`, then the end of the callback that the second Close waits for.
    go.send(()).unwrap();
    thread::sleep(MOMENT);
    go_on.send(()).unwrap();
    thread::sleep(MOMENT);
    finish.send(()).unwrap();
    assert_eq!(closes.recv_timeout(LONG), Ok(true), "Close in the drop did not wait for the callback of `b`");
    first.join().unwrap();
    b.close();
}
