//! The waits for a callback, and what a wait of no time answers. The RTI is scripted, and the thread that
//! performs the I/O of the session is stopped where a test must tell what depends on it from what does not:
//! nothing here measures a time.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;

use super::*;
use crate::config::{Endpoint, ListenerConfig};
use crate::frame::{Message, MessageType, NO_SESSION_ID, NewSessionStatus};
use crate::transport::{Listener, MessageStream};
use crate::wrap_tests::{echo_request, echo_response, encode, expect, loopback, named_callback, seq};

const SESSION: u64 = 0x0ca1_1bac;

/// Much longer than anything here takes: reached by a test that fails only.
const PATIENCE: Duration = Duration::from_secs(20);

/// The RTI side of one session, written message by message.
struct Rti {
    runtime: Runtime,
    connection: MessageStream,
    /// Sequence number of the last message sent.
    sent: u32,
    /// Sequence number of the last message received.
    received: u32,
}

impl Rti {
    /// A session with a scripted RTI, which does not try for long to come back from a fault.
    fn open() -> (Rti, ClientSession) {
        let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("runtime");
        let listener = runtime.block_on(Listener::bind(&ListenerConfig::tcp(loopback()))).expect("bind");
        let mut config = ClientConfig::new(Endpoint::tcp("127.0.0.1", listener.local_addr().port()));
        config.fed_timeout_reconnect = Duration::from_millis(100);
        let connecting = thread::spawn(move || ClientSession::connect(config));
        let connection = runtime.block_on(async {
            let incoming = listener.accept().await.expect("accept");
            let mut connection = incoming.handshake(1 << 20).await.expect("handshake");
            expect(&mut connection, MessageType::NewSession, NO_SESSION_ID, 0).await;
            let granted = Message::NewSessionStatus { status: NewSessionStatus::Success };
            connection.send(encode(0, SESSION, None, granted)).await.expect("send");
            connection
        });
        let session = connecting.join().expect("thread").expect("connect");
        (Rti { runtime, connection, sent: 0, received: 0 }, session)
    }

    fn send(&mut self, message: Message) {
        self.sent += 1;
        let frame = encode(self.sent, SESSION, Some(self.received), message);
        self.runtime.block_on(self.connection.send(frame)).expect("send");
    }

    fn callback(&mut self, name: &str) {
        self.send(Message::callback_request(&named_callback(name)));
    }

    fn receive(&mut self, message_type: MessageType) {
        self.received += 1;
        self.runtime.block_on(expect(&mut self.connection, message_type, SESSION, self.received));
    }

    /// Returns once `session` received everything sent so far: the response to a call comes after it.
    fn settle(&mut self, session: &ClientSession) {
        let call = session.start_call(&echo_request("settled"));
        self.receive(MessageType::CallRequest);
        self.send(Message::call_response(seq(self.received), &echo_response("settled")));
        assert_eq!(call.wait_blocking(), Ok(echo_response("settled")));
    }
}

/// The thread that performs the I/O of a session, held in a task until this value is dropped.
struct IoStopped {
    _release: mpsc::Sender<()>,
}

impl IoStopped {
    fn of(session: &ClientSession) -> IoStopped {
        let (entered, stopped) = mpsc::channel();
        let (release, released) = mpsc::channel::<()>();
        session.runtime().expect("runtime").spawn(async move {
            entered.send(()).expect("the test waits");
            let _ = released.recv();
        });
        stopped.recv_timeout(PATIENCE).expect("the thread of the session takes the task");
        IoStopped { _release: release }
    }
}

/// The name of the callback a wait gave, or `None` when it gave none.
fn name(callback: &Option<Callback>) -> Option<String> {
    let callback = callback.as_ref()?;
    for name in ["first", "second", "third"] {
        if callback.request == named_callback(name) {
            return Some(name.to_owned());
        }
    }
    panic!("not a callback of these tests: {callback:?}")
}

/// Runs `wait` on a thread of its own; its result comes through the channel.
fn started<'scope, T: Send + 'scope>(
    scope: &'scope thread::Scope<'scope, '_>,
    wait: impl FnOnce() -> T + Send + 'scope,
) -> mpsc::Receiver<T> {
    let (sender, receiver) = mpsc::channel();
    scope.spawn(move || {
        let _ = sender.send(wait());
    });
    receiver
}

/// The limit of a wait is kept by the thread that waits. A timer of the runtime would never end here.
#[test]
fn a_wait_ends_without_the_thread_that_performs_the_io() {
    let (_rti, session) = Rti::open();
    thread::scope(|scope| {
        let stopped = IoStopped::of(&session);
        for timeout in [Duration::ZERO, Duration::from_micros(100), Duration::from_millis(3)] {
            let session = &session;
            let result = started(scope, move || session.next_callback(timeout));
            let result = result.recv_timeout(PATIENCE);
            assert!(matches!(result, Ok(Ok(None))), "{timeout:?}: {result:?}");
        }
        drop(stopped);
    });
}

/// The callbacks received are all there for a consumer without time to wait (the pending callback indicator
/// of 10.57 and 10.58 rests on it): the session hands over the next one a moment after the answer to the
/// previous one, and that moment is not taken for the absence of a callback.
#[test]
fn a_wait_of_no_time_gives_the_next_callback_received() {
    let (mut rti, session) = Rti::open();
    for name in ["first", "second", "third"] {
        rti.callback(name);
    }
    rti.settle(&session);
    let first = session.next_callback(Duration::ZERO).expect("alive");
    assert_eq!(name(&first).as_deref(), Some("first"));
    // One callback at a time: the second one is not available before the answer.
    assert!(matches!(session.next_callback(Duration::ZERO), Ok(None)));

    thread::scope(|scope| {
        let stopped = IoStopped::of(&session);
        first.expect("first").succeed();
        // The session cannot see the answer yet: a premature "nothing" would come out here.
        let second = started(scope, || session.next_callback(Duration::ZERO));
        let early = second.recv_timeout(Duration::from_millis(50));
        assert!(matches!(early, Err(mpsc::RecvTimeoutError::Timeout)), "{early:?}");
        drop(stopped);
        let second = second.recv_timeout(PATIENCE).expect("an answer").expect("alive");
        assert_eq!(name(&second).as_deref(), Some("second"));
        // Dropped without an answer, which reports a failure: the third one follows all the same.
        drop(second);
    });
    let third = session.next_callback(Duration::ZERO).expect("alive");
    assert_eq!(name(&third).as_deref(), Some("third"));
    third.expect("third").succeed();
    assert!(matches!(session.next_callback(Duration::ZERO), Ok(None)), "nothing is left");
    for _ in 0..3 {
        rti.receive(MessageType::CallbackResponse);
    }
}

/// A wait of no time gives the callback handed over before the loss, then the loss, and keeps giving it.
#[test]
fn a_wait_of_no_time_reports_a_lost_session() {
    let (mut rti, session) = Rti::open();
    rti.callback("first");
    rti.settle(&session);
    assert!(session.state().is_active());
    drop(rti);
    let lost = session.wait_for_state(PATIENCE, |state| !state.is_active());
    let Some(SessionState::Lost(reason)) = lost else { panic!("not lost: {lost:?}") };
    let first = session.next_callback(Duration::ZERO).expect("the callback that came before the loss");
    assert_eq!(name(&first).as_deref(), Some("first"));
    for _ in 0..3 {
        assert_eq!(session.next_callback(Duration::ZERO).err(), Some(reason.clone()));
    }
}

/// A wait without end ends with the callback, or with the session.
#[test]
fn a_wait_without_end_is_woken() {
    let (mut rti, session) = Rti::open();
    thread::scope(|scope| {
        let waiting = started(scope, || session.next_callback(Duration::MAX));
        assert!(waiting.recv_timeout(Duration::from_millis(20)).is_err(), "nothing has come");
        rti.callback("first");
        let first = waiting.recv_timeout(PATIENCE).expect("woken by the callback").expect("alive");
        assert_eq!(name(&first).as_deref(), Some("first"));

        let waiting = started(scope, || session.next_callback(Duration::MAX));
        assert!(waiting.recv_timeout(Duration::from_millis(20)).is_err(), "nothing has come");
        drop(rti);
        let ended = waiting.recv_timeout(PATIENCE).expect("woken by the end of the session");
        let SessionState::Lost(reason) = session.state() else { panic!("not lost: {:?}", session.state()) };
        assert_eq!(ended.err(), Some(reason));
    });
}

/// A wait sleeps: its future is polled once, then once for each time it is woken.
#[test]
fn a_wait_polls_its_future_only_when_woken() {
    /// Ready at the poll number `ready_at`; wakes itself at the polls before `wakes`.
    struct Counted<'a> {
        polls: &'a AtomicUsize,
        wakes: usize,
        ready_at: usize,
    }
    impl Future for Counted<'_> {
        type Output = ();
        fn poll(self: std::pin::Pin<&mut Self>, context: &mut Context<'_>) -> Poll<()> {
            let poll = self.polls.fetch_add(1, Ordering::SeqCst) + 1;
            if poll == self.ready_at {
                return Poll::Ready(());
            }
            if poll < self.wakes {
                // From another thread, as the runtime does.
                let waker = context.waker().clone();
                thread::spawn(move || waker.wake());
            }
            Poll::Pending
        }
    }
    let soon = || Instant::now().checked_add(Duration::from_millis(60));
    let polls = AtomicUsize::new(0);
    assert_eq!(block_until(soon(), Counted { polls: &polls, wakes: 0, ready_at: usize::MAX }), None);
    assert_eq!(polls.load(Ordering::SeqCst), 1, "never woken");

    let polls = AtomicUsize::new(0);
    assert_eq!(block_until(None, Counted { polls: &polls, wakes: 5, ready_at: 5 }), Some(()));
    assert_eq!(polls.load(Ordering::SeqCst), 5, "woken four times");
}

/// Several threads that wait on one session share its callbacks: each callback goes to one of them, in the
/// order of the RTI, whatever the time they wait.
#[test]
fn threads_that_wait_together_share_the_callbacks_in_order() {
    const CALLBACKS: usize = 300;
    let (mut rti, session) = Rti::open();
    let taken = Mutex::new(Vec::new());
    thread::scope(|scope| {
        for timeout in [Duration::ZERO, Duration::from_micros(200), Duration::from_millis(2)] {
            let (session, taken) = (&session, &taken);
            scope.spawn(move || {
                let started = Instant::now();
                loop {
                    if let Some(callback) = session.next_callback(timeout).expect("alive") {
                        // Before the answer: no other callback is available until then.
                        taken.lock().unwrap().push(callback.request.clone());
                        callback.succeed();
                    }
                    if taken.lock().unwrap().len() == CALLBACKS || started.elapsed() > PATIENCE {
                        break;
                    }
                }
            });
        }
        for index in 0..CALLBACKS {
            rti.callback(&index.to_string());
        }
    });
    let expected: Vec<_> = (0..CALLBACKS).map(|index| named_callback(&index.to_string())).collect();
    assert_eq!(*taken.lock().unwrap(), expected);
}
