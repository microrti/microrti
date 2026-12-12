//! Calls answered later ([`CallOutcome::Pending`]): the session awaits them without a thread, keeps its
//! heartbeats and the order of its calls, and abandons them when it ends first.

use crate::common;

use std::sync::atomic::Ordering;
use std::time::Duration;

use common::*;
use microrti_fedpro::frame::{Message, decode_call_response};
use microrti_fedpro::{CloseReason, LossCause};

fn call(sequence_number: u32, session_id: u64, name: &str) -> bytes::Bytes {
    encode(sequence_number, session_id, None, Message::call_request(&echo_request(name)))
}

/// The response to the call numbered `number`, echoed.
async fn response(connection: &mut microrti_fedpro::transport::MessageStream, number: u32) -> String {
    let frame = recv_frame(connection).await;
    match frame.message {
        Message::CallResponse { in_response_to, .. } if in_response_to == number => {}
        other => panic!("expected the response to {number}, got {other:?}"),
    }
    let Message::CallResponse { response, .. } = frame.message else { unreachable!() };
    echoed(&decode_call_response(&response).expect("a call response"))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pending_call_holds_up_only_the_calls_of_its_session() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut waiting, waiting_id) = raw_session(server.addr()).await;
        let (mut other, other_id) = raw_session(server.addr()).await;
        waiting.send(call(1, waiting_id, "later:1")).await.expect("send");
        waiting.send(call(2, waiting_id, "after")).await.expect("send");
        wait_until("the pending call", || server.service.pending().begun.load(Ordering::SeqCst) == 1).await;
        // Another session is served, and the waiting one keeps its heartbeats.
        other.send(call(1, other_id, "other")).await.expect("send");
        assert_eq!(response(&mut other, 1).await, "other");
        waiting.send(encode(3, waiting_id, None, Message::Heartbeat)).await.expect("send");
        let frame = recv_frame(&mut waiting).await;
        assert_eq!(frame.message, Message::HeartbeatResponse { in_response_to: 3 });
        // The call that follows in the same session waits for the pending one.
        assert!(!server.service.calls().contains(&"after".to_owned()), "{:?}", server.service.calls());
        server.service.release_pending();
        assert_eq!(response(&mut waiting, 1).await, "later:1");
        assert_eq!(response(&mut waiting, 2).await, "after");
        assert_eq!(server.service.pending().dropped.load(Ordering::SeqCst), 0);
        assert!(server.service.violations().is_empty(), "{:?}", server.service.violations());
        server.stop().await;
    })
    .await;
}

/// The federate asks to terminate its session while a call is pending and not executed: the service is
/// told to abandon it, the call is answered with the exception the service gives, then the termination
/// is confirmed, without waiting for the reading.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_termination_abandons_a_pending_call() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        connection.send(call(1, id, "later:t")).await.expect("send");
        wait_until("the pending call", || server.service.pending().begun.load(Ordering::SeqCst) == 1).await;
        connection.send(encode(2, id, None, Message::TerminateSession)).await.expect("send");
        let frame = recv_frame(&mut connection).await;
        let Message::CallResponse { in_response_to: 1, response } = frame.message else {
            panic!("expected the response to the pending call, got {frame:?}");
        };
        let response = decode_call_response(&response).expect("a call response");
        let exception = exception_of(&response).expect("an exception");
        assert_eq!(exception.exception_name, "RTIinternalError");
        assert_eq!(exception.details, "abandoned: later:t");
        assert_eq!(recv_frame(&mut connection).await.message, Message::SessionTerminated);
        expect_closed(&mut connection).await;
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;
        assert_eq!(server.service.close_reasons(), vec![CloseReason::Terminated]);
        assert_eq!(server.service.pending().abandoned.load(Ordering::SeqCst), 1);
        server.stop().await;
    })
    .await;
}

/// The federate asks to terminate its session while its call is being executed: the session waits for
/// the true response, sends it, then confirms the termination.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_termination_waits_for_a_call_being_executed() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        connection.send(call(1, id, "busy:x")).await.expect("send");
        wait_until("the pending call", || server.service.pending().begun.load(Ordering::SeqCst) == 1).await;
        connection.send(encode(2, id, None, Message::TerminateSession)).await.expect("send");
        wait_until("the abandon request", || server.service.pending().abandoned.load(Ordering::SeqCst) == 1)
            .await;
        server.service.release_pending();
        assert_eq!(response(&mut connection, 1).await, "busy:x");
        assert_eq!(recv_frame(&mut connection).await.message, Message::SessionTerminated);
        expect_closed(&mut connection).await;
        assert_eq!(server.service.pending().dropped.load(Ordering::SeqCst), 0);
        server.stop().await;
    })
    .await;
}

/// The RTI shuts down while a call is pending: the shutdown does not wait for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_shutdown_abandons_a_pending_call() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        // A call already executing can only answer when released, even after an abandon request.
        connection.send(call(1, id, "busy:s")).await.expect("send");
        wait_until("the session to await the response", || {
            server.service.pending().polled.load(Ordering::SeqCst) == 1
        })
        .await;
        let service = server.service.clone();
        // `stop` bounds the wait for `serve` with ten seconds: a session that waited for the pending
        // call would never end, since nothing releases it.
        let stopped = tokio::time::timeout(Duration::from_secs(20), server.stop()).await;
        assert!(stopped.is_ok(), "the shutdown waited for the pending call");
        // The aborted response task can be dropped after `serve` returns.
        wait_until("the pending response to be dropped", || {
            service.pending().dropped.load(Ordering::SeqCst) == 1
        })
        .await;
        assert_eq!(service.pending().abandoned.load(Ordering::SeqCst), 1);
        assert_eq!(service.close_reasons(), vec![CloseReason::Lost(LossCause::Shutdown)]);
    })
    .await;
}
