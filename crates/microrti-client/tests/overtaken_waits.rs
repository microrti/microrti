//! A thread inside a callback has looked at an ambassador and is about to say what it waits for there. Before it
//! does, other threads connect that ambassador, and lose the connection while its callback is in progress. What
//! the thread says has to be about that connection, or the circle it closes goes unseen, and all wait for ever.
//!
//! In an executable of its own: [`hold_back_the_waits`] stops every thread of the process that begins to wait
//! inside a callback.

mod common;

use std::fmt::Write;
use std::sync::{MutexGuard, PoisonError, mpsc};
use std::thread;

use common::acting::*;
use common::*;

const LONG: Duration = Duration::from_secs(20);
/// For a thread that has just said what it is about to do to be doing it. When this is not enough, a test
/// may miss a fault, but does not fail without one.
const MOMENT: Duration = Duration::from_millis(100);

/// Stops at the first text it is given: whoever writes keeps what it has locked.
struct Stopping(Option<(mpsc::Sender<()>, mpsc::Receiver<()>)>);

impl Write for Stopping {
    fn write_str(&mut self, _: &str) -> std::fmt::Result {
        if let Some((stopped, goes_on)) = self.0.take() {
            stopped.send(()).unwrap();
            let _ = goes_on.recv();
        }
        Ok(())
    }
}

/// Until this is dropped, no thread begins to wait inside a callback.
struct HeldBack {
    _go_on: mpsc::Sender<()>,
    _one_test: MutexGuard<'static, ()>,
}

/// The library looks for a circle for one thread at a time. Here it does for a callback that closes `closed`, and
/// has to read the state of `closed`, which another thread keeps locked while it formats that ambassador.
fn hold_back_the_waits() -> HeldBack {
    static ONE_TEST: Mutex<()> = Mutex::new(());
    let one_test = ONE_TEST.lock().unwrap_or_else(PoisonError::into_inner);
    let (links_of_closed, links_of_closing) = (links(1), links(1));
    let (closed, _) = ambassador(links_of_closed.clone());
    let (closing, _) = ambassador(links_of_closing.clone());
    closed.connect(NullFederateAmbassador, CallbackModel::Evoked).unwrap();
    let (go_on, goes_on) = mpsc::channel();
    let (locked, locks) = mpsc::channel();
    let formatted = closed.clone();
    *links_of_closed[0].when_closed.lock().unwrap() = Some(Box::new(move || {
        let (stopped, stops) = mpsc::channel();
        thread::spawn(move || write!(Stopping(Some((stopped, goes_on))), "{formatted:?}"));
        stops.recv().unwrap();
        locked.send(()).unwrap();
    }));
    let callback: Action = Box::new(move || closed.close());
    closing.connect(Acting(Some(callback)), CallbackModel::Immediate).unwrap();
    links_of_closing[0].inner.push_callback(announce());
    locks.recv_timeout(LONG).expect("the state of the ambassador is locked");
    thread::sleep(MOMENT);
    // Ends with its callback.
    thread::spawn(move || closing.close());
    HeldBack { _go_on: go_on, _one_test: one_test }
}

/// Runs `action` in a callback of `x`, on a thread of the library, and returns when it is about to.
fn begin_in_a_callback(x: &RtiAmbassador, link: &MockLink, action: Action) {
    let (about, begins) = mpsc::channel();
    let callback: Action = Box::new(move || {
        about.send(()).unwrap();
        action();
    });
    x.connect(Acting(Some(callback)), CallbackModel::Immediate).unwrap();
    link.push_callback(announce());
    begins.recv_timeout(LONG).expect("the callback of `x` begins");
    thread::sleep(MOMENT);
}

/// The federate ambassador of the connection of `a` that overtakes: its callback closes `x`.
fn closes(x: &RtiAmbassador, inside: mpsc::Sender<()>, returned: mpsc::Sender<&'static str>) -> Acting {
    let x = x.clone();
    Acting(Some(Box::new(move || {
        inside.send(()).unwrap();
        x.close();
        returned.send("Close").unwrap();
    })))
}

fn all_return(returns: &mpsc::Receiver<&'static str>, mut expected: Vec<&'static str>) {
    while !expected.is_empty() {
        let returned = returns
            .recv_timeout(LONG)
            .unwrap_or_else(|_| panic!("{expected:?} wait for each other: a circle nobody has seen"));
        expected.retain(|what| *what != returned);
    }
}

/// The callback of `x` connects `a`, whose connection was lost. Another thread does so first, and that connection
/// is lost as well, while its callback closes `x`: Connect waits for that callback.
#[test]
fn a_connect_overtaken_by_a_whole_connection_waits_for_the_callback_of_that_one() {
    let staged = (0..20).any(|_| {
        let (links_of_a, links_of_x) = (links(3), links(1));
        let (a, _) = ambassador(links_of_a.clone());
        let (x, _) = ambassador(links_of_x.clone());
        a.connect(NullFederateAmbassador, CallbackModel::Immediate).unwrap();
        links_of_a[0].inner.lose_connection("cut");
        assert!(!a.is_connected());

        let (returned, returns) = mpsc::channel();
        let held_back = hold_back_the_waits();
        let (connected, tell) = (a.clone(), returned.clone());
        let connect: Action = Box::new(move || {
            let result = connected.connect(NullFederateAmbassador, CallbackModel::Evoked);
            // One of the two calls does not wait, whichever closes the circle: Connect then fails.
            assert!(
                result.is_ok() || result.is_err_and(|error| error.kind == ExceptionKind::RTIinternalError)
            );
            tell.send("Connect").unwrap();
        });
        begin_in_a_callback(&x, &links_of_x[0].inner, connect);

        let (inside, enters) = mpsc::channel();
        if a.connect(closes(&x, inside, returned), CallbackModel::Immediate).is_err() {
            // The callback of `x` was not held back in time: it is the one that connects.
            return false;
        }
        links_of_a[1].inner.push_callback(announce());
        enters.recv_timeout(LONG).expect("the callback of `a` begins");
        links_of_a[1].inner.lose_connection("cut");
        assert!(!a.is_connected());
        drop(held_back);
        all_return(&returns, vec!["Connect", "Close"]);
        true
    });
    assert!(staged, "the callback of `x` always came first");
}

/// The callback of `x` evokes `a` while another thread connects `a`, and has to wait for that. The connection is
/// made and lost, while its callback closes `x`, and `a` connects again, which waits for that callback: so does
/// the Evoke now.
#[test]
fn an_evoke_overtaken_by_a_whole_connection_waits_for_the_callback_of_that_one() {
    let (links_of_a, links_of_x) = (links(2), links(1));
    let (a, opens) = ambassador(links_of_a.clone());
    let (x, _) = ambassador(links_of_x.clone());
    let (returned, returns) = mpsc::channel();
    let (inside, enters) = mpsc::channel();

    // The first Connect of `a` lasts until it is told to end.
    let (go, goes) = mpsc::channel::<()>();
    let goes = Mutex::new(goes);
    links_of_a[0].inner.set_responder(move |_| {
        let _ = goes.lock().unwrap().recv();
        None
    });
    links_of_a[0].inner.push_callback(announce());
    let (first, federate) = (a.clone(), closes(&x, inside, returned.clone()));
    let first = thread::spawn(move || first.connect(federate, CallbackModel::Immediate).map(|_| ()));
    opens.recv_timeout(LONG).expect("the first Connect begins");

    let held_back = hold_back_the_waits();
    let (evoked, tell) = (a.clone(), returned.clone());
    let evoke: Action = Box::new(move || {
        assert_eq!(evoked.evoke_callback(Duration::MAX), Ok(false));
        tell.send("Evoke").unwrap();
    });
    begin_in_a_callback(&x, &links_of_x[0].inner, evoke);

    drop(go);
    assert_eq!(first.join().unwrap(), Ok(()));
    enters.recv_timeout(LONG).expect("the callback of `a` begins");
    links_of_a[0].inner.lose_connection("cut");
    assert!(!a.is_connected());
    let again = a.clone();
    thread::spawn(move || {
        again.connect(NullFederateAmbassador, CallbackModel::Immediate).unwrap();
        returned.send("Connect").unwrap();
    });
    thread::sleep(MOMENT);
    drop(held_back);
    all_return(&returns, vec!["Evoke", "Close", "Connect"]);
}
