//! The threads of a server: one of the runtime that serves it stays for the calls of the sessions through
//! a quiet moment. The runtime lets an idle thread go, and when the system then refuses a new one, the
//! runtime panics where the call needed it and the session is lost. With a thread that stays, a call waits
//! for it instead.
//!
//! The system that refuses threads is not part of this test: `microrti/tests/resilience.rs`
//! (`a_federate_is_served_when_the_system_has_no_thread_to_give`) takes every thread a process may have,
//! and is ignored, since that limit belongs to the system and, on Linux, to every process of its user.
//! This test checks what keeps a session alive there, by counting the threads of the runtime.

use crate::common;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use common::*;
use microrti_fedpro::frame::{Message, decode_call_response};

/// How long an idle thread of the runtime of the test lives: more than the interval at which the server
/// uses the thread that must stay (four seconds), less than the ten seconds of a default runtime, so that
/// the test lasts less.
const KEEP_ALIVE: Duration = Duration::from_secs(7);

/// The longest stall of the runtime after which the test still concludes: the thread that must stay is
/// used at least every four seconds plus the stall, which must stay below [`KEEP_ALIVE`].
const LONGEST_STALL: Duration = Duration::from_millis(2500);

/// A call of the session `session_id`, answered by the echo of `name`, and its answer.
async fn echo(
    connection: &mut microrti_fedpro::transport::MessageStream,
    number: u32,
    session_id: u64,
    name: &str,
) {
    let request = encode(number, session_id, None, Message::call_request(&echo_request(name)));
    connection.send(request).await.expect("send");
    let frame = recv_frame(connection).await;
    let Message::CallResponse { in_response_to, response } = frame.message else {
        panic!("expected the response to {number}, got {frame:?}");
    };
    assert_eq!(in_response_to, number);
    assert_eq!(echoed(&decode_call_response(&response).expect("a call response")), name);
}

#[test]
fn a_thread_of_the_runtime_stays_for_the_calls_through_a_quiet_moment() {
    // Without worker threads (a runtime of the current thread), every thread the runtime starts is one of
    // those that carry out the calls of the sessions.
    let alive = Arc::new(AtomicUsize::new(0));
    let watching = Arc::new(AtomicBool::new(false));
    let emptied = Arc::new(AtomicBool::new(false));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .thread_keep_alive(KEEP_ALIVE)
        .on_thread_start({
            let alive = alive.clone();
            move || {
                alive.fetch_add(1, Ordering::SeqCst);
            }
        })
        .on_thread_stop({
            let (alive, watching, emptied) = (alive.clone(), watching.clone(), emptied.clone());
            move || {
                if alive.fetch_sub(1, Ordering::SeqCst) == 1 && watching.load(Ordering::SeqCst) {
                    emptied.store(true, Ordering::SeqCst);
                }
            }
        })
        .build()
        .expect("a runtime");
    runtime.block_on(bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        echo(&mut connection, 1, id, "before").await;
        assert!(alive.load(Ordering::SeqCst) >= 1, "the call was carried out on a thread of the runtime");

        // A quiet moment, longer than an idle thread lives.
        let stalls = StallWatch::start();
        watching.store(true, Ordering::SeqCst);
        tokio::time::sleep(KEEP_ALIVE + Duration::from_millis(1500)).await;
        watching.store(false, Ordering::SeqCst);
        let stalled = stalls.longest();
        if stalled < LONGEST_STALL {
            assert!(!emptied.load(Ordering::SeqCst), "the runtime was left without a thread for the calls");
            assert!(alive.load(Ordering::SeqCst) >= 1);
        } else {
            eprintln!("the runtime stalled for {stalled:?}: the thread may have been let go, not checked");
        }
        echo(&mut connection, 2, id, "after").await;
        server.stop().await;
    }));
}
