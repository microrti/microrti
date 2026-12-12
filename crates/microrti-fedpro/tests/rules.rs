//! The rules of the session layer (IEEE 1516.1-2025, 12.13.4) that the other test files leave without a
//! proof of their own, each checked for both roles where it applies, by a scripted peer that writes and
//! reads the bytes on the wire. The clause of each rule is named on its test.

use crate::common;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use common::*;
use microrti_fedpro::frame::{
    Frame, Message, MessageType, NO_SESSION_ID, NewSessionStatus, PROTOCOL_VERSION, ResumeStatus,
    decode_call_request, decode_callback_request,
};
use microrti_fedpro::transport::MessageStream;
use microrti_fedpro::{ClientSession, CloseReason, FedProError, LossCause, SequenceNumber, SessionState};
use microrti_proto::{CallbackResponse, CallbackSucceeded, callback_response};

const SESSION: u64 = 0x0a0b_0c0d_0e0f_1011;
/// The largest sequence number, `2^31 - 1`: the next one is 0 (12.13.4.5).
const MAX: u32 = 0x7fff_ffff;

fn seq(value: u32) -> SequenceNumber {
    SequenceNumber::new(value).expect("valid sequence number")
}

/// A message whose header carries no valid sequence number.
fn unnumbered(session_id: u64, message: Message) -> Bytes {
    Frame { sequence_number: None, session_id, last_received: None, message }.encode().expect("encodable")
}

fn call(sequence_number: u32, session_id: u64, name: &str) -> Bytes {
    encode(sequence_number, session_id, None, Message::call_request(&echo_request(name)))
}

fn success() -> CallbackResponse {
    CallbackResponse {
        callback_response: Some(callback_response::CallbackResponse::CallbackSucceeded(CallbackSucceeded {})),
    }
}

fn resume_request(
    sequence_number: u32,
    session_id: u64,
    last_received: Option<u32>,
    oldest: Option<u32>,
) -> Bytes {
    let message = Message::ResumeRequest {
        last_received_rti: last_received.map(seq),
        oldest_available_federate: oldest.map(seq),
    };
    encode(sequence_number, session_id, last_received, message)
}

/// A well-formed message of each of the twelve types of Table 34.
fn sample(message_type: MessageType) -> Message {
    match message_type {
        MessageType::NewSession => Message::NewSession { protocol_version: PROTOCOL_VERSION },
        MessageType::NewSessionStatus => Message::NewSessionStatus { status: NewSessionStatus::Success },
        MessageType::Heartbeat => Message::Heartbeat,
        MessageType::HeartbeatResponse => Message::HeartbeatResponse { in_response_to: 1 },
        MessageType::TerminateSession => Message::TerminateSession,
        MessageType::SessionTerminated => Message::SessionTerminated,
        MessageType::ResumeRequest => {
            Message::ResumeRequest { last_received_rti: None, oldest_available_federate: None }
        }
        MessageType::ResumeStatus => {
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: None }
        }
        MessageType::CallRequest => Message::call_request(&echo_request("sample")),
        MessageType::CallResponse => Message::call_response(seq(1), &echo_response("sample")),
        MessageType::CallbackRequest => Message::callback_request(&named_callback("sample")),
        MessageType::CallbackResponse => Message::callback_response(seq(1), &success()),
    }
}

/// Receives the next message and checks its type and session identifier.
async fn expect_message(stream: &mut MessageStream, message_type: MessageType, session_id: u64) -> Frame {
    let frame = recv_frame(stream).await;
    assert_eq!(frame.message_type(), message_type, "{frame:?}");
    assert_eq!(frame.session_id, session_id, "{frame:?}");
    frame
}

/// The sequence number of a received message.
fn number(frame: &Frame) -> u32 {
    frame.sequence_number.expect("a valid sequence number").get()
}

/// The name carried by a received `HLA_CALLBACK_REQUEST`.
fn callback_named(frame: &Frame) -> String {
    let Message::CallbackRequest(payload) = &frame.message else {
        panic!("expected a callback, got {frame:?}")
    };
    callback_name(&decode_callback_request(payload).expect("callback"))
}

/// The name carried by a received `HLA_CALL_REQUEST`.
fn call_named(frame: &Frame) -> String {
    let Message::CallRequest(payload) = &frame.message else { panic!("expected a call, got {frame:?}") };
    match decode_call_request(payload).expect("call").call_request {
        Some(microrti_proto::call_request::CallRequest::GetObjectClassHandleRequest(request)) => {
            request.object_class_name
        }
        other => panic!("not an echo request: {other:?}"),
    }
}

/// The in-response-to field of a received response.
fn answered(frame: &Frame) -> u32 {
    match &frame.message {
        Message::CallResponse { in_response_to, .. }
        | Message::CallbackResponse { in_response_to, .. }
        | Message::HeartbeatResponse { in_response_to } => *in_response_to,
        other => panic!("not a response: {other:?}"),
    }
}

/// Connects a federate to the scripted RTI, which grants `SESSION` with the status numbered `status`.
async fn federate_session(
    fake: &FakeRti,
    config: microrti_fedpro::ClientConfig,
    status: u32,
) -> (ClientSession, microrti_fedpro::CallbackStream, MessageStream) {
    let connecting = tokio::spawn(ClientSession::connect(config));
    let mut connection = fake.accept().await;
    let request = expect_message(&mut connection, MessageType::NewSession, NO_SESSION_ID).await;
    assert_eq!(request.message, Message::NewSession { protocol_version: PROTOCOL_VERSION });
    let granted = Message::NewSessionStatus { status: NewSessionStatus::Success };
    connection.send(encode(status, SESSION, None, granted)).await.expect("send");
    let (session, callbacks) = connecting.await.expect("task").expect("connect");
    (session, callbacks, connection)
}

/// 12.13.4.6 a) 2-3, b) 1-2, c) 1-2: each message type is sent by one side only; received from the other
/// side it is a message of the wrong type (12.13.4.7), which ends the session for good (12.13.4.4).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_message_type_reserved_to_the_other_side_is_a_bad_message() {
    bounded(async {
        let federate_only: Vec<MessageType> =
            MessageType::ALL.into_iter().filter(|message_type| message_type.sent_by_federate()).collect();
        assert_eq!(
            federate_only,
            [
                MessageType::NewSession,
                MessageType::Heartbeat,
                MessageType::TerminateSession,
                MessageType::ResumeRequest,
                MessageType::CallRequest,
                MessageType::CallbackResponse,
            ]
        );
        for message_type in MessageType::ALL {
            assert_eq!(sample(message_type).message_type(), message_type);
        }

        // RTI side: a federate sends what only the RTI may send.
        let server = TestServer::start(tcp_server_config()).await;
        let rti_only: Vec<MessageType> =
            MessageType::ALL.into_iter().filter(|message_type| !message_type.sent_by_federate()).collect();
        assert_eq!(rti_only.len(), 6);
        for (index, message_type) in rti_only.into_iter().enumerate() {
            let (mut connection, id) = raw_session(server.addr()).await;
            connection.send(encode(1, id, None, sample(message_type))).await.expect("send");
            expect_closed(&mut connection).await;
            wait_until("the session to end", || server.service.closed().len() == index + 1).await;
            let (closed, reason) = server.service.closed().remove(index);
            assert_eq!(closed.get(), id);
            let expected = format!("{message_type} is not allowed");
            assert!(
                matches!(&reason, CloseReason::Lost(LossCause::BadMessage(detail)) if detail.contains(&expected)),
                "{message_type}: {reason:?}"
            );
            // The RTI closed the socket: the recovery fails (12.13.4.6 a) 8).
            let mut retry = raw_connect(server.addr()).await;
            retry.send(resume_request(2, id, None, None)).await.expect("send");
            let status = expect_message(&mut retry, MessageType::ResumeStatus, id).await;
            assert_eq!(
                status.message,
                Message::ResumeStatus { status: ResumeStatus::InvalidSession, last_received_federate: None },
                "{message_type}"
            );
        }
        assert!(server.service.calls().is_empty());
        assert_eq!(server.handle.session_count(), 0);
        server.stop().await;

        // Federate side: the RTI sends what only a federate may send.
        let fake = FakeRti::bind().await;
        for message_type in federate_only {
            let (session, _callbacks, mut connection) =
                federate_session(&fake, client_config(fake.endpoint()), 0).await;
            connection.send(encode(1, SESSION, None, sample(message_type))).await.expect("send");
            let lost = session.closed().await;
            let expected = format!("{message_type} is not allowed");
            assert!(
                matches!(&lost, SessionState::Lost(FedProError::Protocol(detail)) if detail.contains(&expected)),
                "{message_type}: {lost:?}"
            );
            expect_closed(&mut connection).await;
            assert!(fake.stays_quiet(Duration::from_millis(60)).await, "{message_type}: no attempt to resume");
        }
    })
    .await;
}

/// 12.13.4.6 a) 8: only `CTRL_NEW_SESSION` is exempt from the check of the sequence number. A
/// `CTRL_NEW_SESSION_STATUS` without a valid one is a bad message: the federate closes and gives up.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_session_status_without_a_valid_sequence_number_is_a_bad_message() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
        let mut connection = fake.accept().await;
        expect_message(&mut connection, MessageType::NewSession, NO_SESSION_ID).await;
        let granted = Message::NewSessionStatus { status: NewSessionStatus::Success };
        connection.send(unnumbered(SESSION, granted.clone())).await.expect("send");
        let refused = connecting.await.expect("task").err();
        assert!(
            matches!(&refused, Some(FedProError::Protocol(detail)) if detail.contains("invalid sequence number")),
            "{refused:?}"
        );
        expect_closed(&mut connection).await;
        assert!(fake.stays_quiet(Duration::from_millis(60)).await, "no further attempt");

        // The same status with a valid number establishes the session: the number is the only difference.
        let (session, _callbacks, _connection) = federate_session(&fake, client_config(fake.endpoint()), 0).await;
        assert_eq!(session.session_id(), SESSION);
        assert_eq!(session.state(), SessionState::Connected);
    })
    .await;
}

/// 12.13.4.3 e): once the session is terminated its identifier is no longer valid. A resume request that
/// names it is refused with status 1 (Table 42), even when nothing was lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_terminated_session_cannot_be_resumed() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        connection.send(call(1, id, "before")).await.expect("send");
        let response = expect_message(&mut connection, MessageType::CallResponse, id).await;
        let last = number(&response);
        connection.send(encode(2, id, Some(last), Message::TerminateSession)).await.expect("send");
        expect_message(&mut connection, MessageType::SessionTerminated, id).await;
        expect_closed(&mut connection).await;
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;

        let mut retry = raw_connect(server.addr()).await;
        retry.send(resume_request(3, id, Some(last), Some(1))).await.expect("send");
        let status = expect_message(&mut retry, MessageType::ResumeStatus, id).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::InvalidSession, last_received_federate: None }
        );
        expect_closed(&mut retry).await;
        drop(retry);
        assert_eq!(server.service.close_reasons(), vec![CloseReason::Terminated]);
        assert_eq!(server.service.calls(), vec!["before".to_owned()]);
        assert_eq!(server.handle.session_count(), 0);
        server.stop().await;
    })
    .await;
}

/// 12.13.4.3 e) and 12.13.4.6 a) 7, Figure 29 SHUTDOWN-2: after `CTRL_TERMINATE_SESSION` the federate
/// keeps reading until `CTRL_SESSION_TERMINATED`, then it closes the connection itself.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_federate_reads_until_the_termination_is_confirmed_then_closes() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let mut config = client_config(fake.endpoint());
        config.terminate_timeout = Duration::from_secs(20);
        let (session, _callbacks, mut connection) = federate_session(&fake, config, 0).await;
        let pending = session.start_call(&echo_request("pending"));
        let request = expect_message(&mut connection, MessageType::CallRequest, SESSION).await;
        let terminating = tokio::spawn({
            let session = session.clone();
            async move { session.terminate().await }
        });
        let request_number = number(&request);
        let termination = expect_message(&mut connection, MessageType::TerminateSession, SESSION).await;
        assert_eq!(number(&termination), request_number + 1);

        // Still in SHUTDOWN-2: the response to the call sent before the termination is read and delivered.
        let response = Message::call_response(seq(request_number), &echo_response("pending"));
        connection.send(encode(1, SESSION, Some(request_number), response)).await.expect("send");
        assert_eq!(pending.wait().await, Ok(echo_response("pending")));
        assert!(!terminating.is_finished(), "the federate waits for the confirmation");

        connection
            .send(encode(2, SESSION, Some(request_number), Message::SessionTerminated))
            .await
            .expect("send");
        assert_eq!(terminating.await.expect("task"), Ok(()));
        assert_eq!(session.state(), SessionState::Terminated);
        // The federate closes the connection: nothing more comes, the stream ends.
        expect_closed(&mut connection).await;
        assert!(fake.stays_quiet(Duration::from_millis(60)).await, "no reconnection after a termination");
    })
    .await;
}

/// 12.13.4.3 c) and Table 32: the federate sends a heartbeat only after `FED_INT_HEART` without sending
/// anything. While calls leave more often than that, no heartbeat may appear.
///
/// The check cannot be fooled by a slow machine: a heartbeat is allowed whenever the gap between the
/// moment the previous call was issued and the arrival of the heartbeat is at least `FED_INT_HEART`
/// (a stalled test only makes heartbeats legitimate). With the rule broken, heartbeats arrive a few
/// milliseconds after a call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn no_heartbeat_is_sent_while_other_messages_are() {
    bounded(async {
        const INTERVAL: Duration = Duration::from_millis(300);
        const CALLS: usize = 30;
        let fake = FakeRti::bind().await;
        let mut config = client_config(fake.endpoint());
        config.fed_int_heart = INTERVAL;
        config.fed_timeout_heart = Duration::from_secs(60);
        let (session, _callbacks, connection) = federate_session(&fake, config, 0).await;
        let (mut reader, _writer) = connection.split();
        let received = Arc::new(Mutex::new(Vec::<(Instant, Frame)>::new()));
        let recorder = tokio::spawn({
            let received = received.clone();
            async move {
                while let Ok(Some(frame)) = reader.recv().await {
                    received.lock().unwrap().push((Instant::now(), frame));
                }
            }
        });

        // About 1.2 s of traffic, four times FED_INT_HEART, a call every 40 ms. The RTI answers nothing.
        let mut issued = Vec::new();
        let mut pending = Vec::new();
        for index in 0..CALLS {
            issued.push(Instant::now());
            pending.push(session.start_call(&echo_request(&format!("busy-{index}"))));
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        // Once the traffic stops, the heartbeat comes: the timer runs in this configuration.
        let last = format!("busy-{}", CALLS - 1);
        wait_until("a heartbeat after the last call", || {
            let received = received.lock().unwrap();
            let after_last = received.iter().position(|(_, frame)| {
                frame.message_type() == MessageType::CallRequest && call_named(frame) == last
            });
            after_last.is_some_and(|position| {
                received[position..].iter().any(|(_, frame)| frame.message_type() == MessageType::Heartbeat)
            })
        })
        .await;

        let received = received.lock().unwrap().clone();
        let mut previous_call: Option<Instant> = None;
        let mut calls = 0;
        for (arrival, frame) in &received {
            match frame.message_type() {
                MessageType::CallRequest => {
                    let name = call_named(frame);
                    let index: usize =
                        name.strip_prefix("busy-").expect("a busy call").parse().expect("index");
                    previous_call = Some(issued[index]);
                    calls += 1;
                }
                MessageType::Heartbeat => {
                    if let Some(previous) = previous_call {
                        let gap = arrival.duration_since(previous);
                        assert!(gap >= INTERVAL, "a heartbeat {gap:?} after a call, before FED_INT_HEART");
                    }
                }
                other => panic!("unexpected {other} from the federate"),
            }
        }
        assert_eq!(calls, CALLS);
        recorder.abort();
        drop(pending);
    })
    .await;
}

/// 12.13.4.6, last paragraph: several messages may travel in one write, and over TCP a message may be
/// split between two reads. The RTI handles every message of a bundle, holds a partial message until
/// its end arrives, and answers in its turn.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rti_reads_bundled_and_split_messages_over_tcp() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        let split = call(5, id, "c");
        let mut bundle = BytesMut::new();
        for message in [
            encode(1, id, None, Message::Heartbeat),
            call(2, id, "a"),
            encode(3, id, None, Message::Heartbeat),
            call(4, id, "b"),
            // Ten bytes: less than a header.
            split.slice(..10),
        ] {
            bundle.extend_from_slice(&message);
        }
        connection.send(bundle.freeze()).await.expect("send");

        // Heartbeats are answered by the session at once, calls once the service returns: the two kinds
        // interleave, each kind in order.
        let mut heartbeats = Vec::new();
        let mut calls = Vec::new();
        for _ in 0..4 {
            let frame = recv_frame(&mut connection).await;
            match frame.message_type() {
                MessageType::HeartbeatResponse => heartbeats.push(answered(&frame)),
                MessageType::CallResponse => calls.push(answered(&frame)),
                other => panic!("unexpected {other}"),
            }
        }
        assert_eq!(heartbeats, [1, 3]);
        assert_eq!(calls, [2, 4]);
        assert_eq!(server.service.calls(), ["a", "b"], "the partial call is not executed yet");

        // The rest of the partial call, in two writes, then a heartbeat in the same write as its end.
        connection.send(split.slice(10..30)).await.expect("send");
        let mut end = BytesMut::from(&split[30..]);
        end.extend_from_slice(&encode(6, id, None, Message::Heartbeat));
        connection.send(end.freeze()).await.expect("send");
        let mut rest = Vec::new();
        for _ in 0..2 {
            let frame = recv_frame(&mut connection).await;
            if frame.message_type() == MessageType::CallResponse {
                let Message::CallResponse { response, .. } = &frame.message else { unreachable!() };
                assert_eq!(microrti_fedpro::frame::decode_call_response(response), Ok(echo_response("c")));
                assert_eq!(frame.last_received, Some(seq(5)));
            }
            rest.push((frame.message_type(), answered(&frame)));
        }
        rest.sort_by_key(|(_, number)| *number);
        assert_eq!(rest, [(MessageType::CallResponse, 5), (MessageType::HeartbeatResponse, 6)]);
        assert_eq!(server.service.calls(), ["a", "b", "c"]);
        assert!(server.service.closed().is_empty());
        server.stop().await;
    })
    .await;
}

/// 12.13.4.6, last paragraph, federate side: responses and callbacks bundled in one write are all
/// handled; a callback split between two reads is delivered once complete, and only then counts as the
/// last received message (12.13.4.5).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_federate_reads_bundled_and_split_messages_over_tcp() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let (session, mut callbacks, mut connection) =
            federate_session(&fake, client_config(fake.endpoint()), 0).await;
        let a = session.start_call(&echo_request("a"));
        let b = session.start_call(&echo_request("b"));
        let first = number(&expect_message(&mut connection, MessageType::CallRequest, SESSION).await);
        let second = number(&expect_message(&mut connection, MessageType::CallRequest, SESSION).await);

        let split = encode(5, SESSION, Some(second), Message::callback_request(&named_callback("cb-2")));
        let mut bundle = BytesMut::new();
        for message in [
            encode(1, SESSION, Some(second), Message::call_response(seq(first), &echo_response("a"))),
            encode(3, SESSION, Some(second), Message::callback_request(&named_callback("cb-1"))),
            encode(4, SESSION, Some(second), Message::call_response(seq(second), &echo_response("b"))),
            split.slice(..30),
        ] {
            bundle.extend_from_slice(&message);
        }
        connection.send(bundle.freeze()).await.expect("send");
        assert_eq!(a.wait().await, Ok(echo_response("a")));
        let delivered = callbacks.next().await.expect("callback");
        assert_eq!(callback_name(&delivered.request), "cb-1");
        // Answered once the response to "b", behind it in the bundle, was handled.
        assert_eq!(b.wait().await, Ok(echo_response("b")));
        delivered.succeed();
        let answer = expect_message(&mut connection, MessageType::CallbackResponse, SESSION).await;
        assert_eq!(answered(&answer), 3);
        assert_eq!(answer.last_received, Some(seq(4)), "the partial callback is not received yet");

        connection.send(split.slice(30..)).await.expect("send");
        let delivered = callbacks.next().await.expect("callback");
        assert_eq!(callback_name(&delivered.request), "cb-2");
        delivered.succeed();
        let answer = expect_message(&mut connection, MessageType::CallbackResponse, SESSION).await;
        assert_eq!(answered(&answer), 5);
        assert_eq!(answer.last_received, Some(seq(5)));
        assert_eq!(session.state(), SessionState::Connected);
    })
    .await;
}

/// 12.13.4.6 b) 7: the federate handles one callback request at a time, its response included. It goes
/// on reading meanwhile (here, a call response behind the second callback), but delivers the second
/// callback only after the first one was answered.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_federate_handles_one_callback_at_a_time() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let (session, mut callbacks, mut connection) =
            federate_session(&fake, client_config(fake.endpoint()), 0).await;
        let pending = session.start_call(&echo_request("x"));
        let request = number(&expect_message(&mut connection, MessageType::CallRequest, SESSION).await);
        let mut bundle = BytesMut::new();
        for message in [
            encode(1, SESSION, Some(request), Message::callback_request(&named_callback("first"))),
            encode(2, SESSION, Some(request), Message::callback_request(&named_callback("second"))),
            encode(3, SESSION, Some(request), Message::call_response(seq(request), &echo_response("x"))),
        ] {
            bundle.extend_from_slice(&message);
        }
        connection.send(bundle.freeze()).await.expect("send");

        let first = callbacks.next().await.expect("callback");
        assert_eq!(callback_name(&first.request), "first");
        // The message behind the second callback was read and handled...
        assert_eq!(pending.wait().await, Ok(echo_response("x")));
        // ...but the second callback waits for the answer to the first one.
        assert!(callbacks.try_next().is_none(), "second callback delivered before the first was answered");
        first.succeed();
        let first_answer = expect_message(&mut connection, MessageType::CallbackResponse, SESSION).await;
        assert_eq!(answered(&first_answer), 1);
        let second = callbacks.next().await.expect("callback");
        assert_eq!(callback_name(&second.request), "second");
        second.succeed();
        let second_answer = expect_message(&mut connection, MessageType::CallbackResponse, SESSION).await;
        assert_eq!(answered(&second_answer), 2);
        assert_eq!(number(&second_answer), number(&first_answer) + 1, "nothing in between");
    })
    .await;
}

/// 12.13.4.4 and 12.13.4.5: the last received RTI message (LRR) that a resume request reports counts HLA
/// messages only, even when control messages of the RTI came after them (`CTRL_NEW_SESSION_STATUS`,
/// `CTRL_RESUME_STATUS`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_last_received_rti_message_of_a_resume_request_ignores_control_messages() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let (session, _callbacks, connection) =
            federate_session(&fake, client_config(fake.endpoint()), 7).await;
        let mut events = session.subscribe();

        // Nothing but the status (7) received: no last received message.
        drop(connection);
        let mut connection = fake.accept().await;
        let request = expect_message(&mut connection, MessageType::ResumeRequest, SESSION).await;
        assert_eq!(
            request.message,
            Message::ResumeRequest { last_received_rti: None, oldest_available_federate: None }
        );
        assert_eq!(request.last_received, None);
        let resumed = Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: None };
        connection.send(encode(8, SESSION, None, resumed)).await.expect("send");
        assert_eq!(events.next().await, Some(SessionState::Reconnecting));
        assert_eq!(events.next().await, Some(SessionState::Resumed));

        // A call answered by RTI message 9, then a resume status numbered 10.
        let pending = session.start_call(&echo_request("x"));
        let request = number(&expect_message(&mut connection, MessageType::CallRequest, SESSION).await);
        let response = Message::call_response(seq(request), &echo_response("x"));
        connection.send(encode(9, SESSION, Some(request), response)).await.expect("send");
        assert_eq!(pending.wait().await, Ok(echo_response("x")));
        drop(connection);
        let mut connection = fake.accept().await;
        let resume = expect_message(&mut connection, MessageType::ResumeRequest, SESSION).await;
        assert_eq!(
            resume.message,
            Message::ResumeRequest {
                last_received_rti: Some(seq(9)),
                oldest_available_federate: Some(seq(request))
            }
        );
        let resumed =
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(request)) };
        connection.send(encode(10, SESSION, Some(request), resumed)).await.expect("send");
        assert_eq!(events.next().await, Some(SessionState::Reconnecting));
        assert_eq!(events.next().await, Some(SessionState::Resumed));

        // The next fault: still 9, not the status numbered 10.
        drop(connection);
        let mut connection = fake.accept().await;
        let resume = expect_message(&mut connection, MessageType::ResumeRequest, SESSION).await;
        assert_eq!(
            resume.message,
            Message::ResumeRequest {
                last_received_rti: Some(seq(9)),
                oldest_available_federate: Some(seq(request))
            }
        );
        assert_eq!(resume.last_received, Some(seq(9)));
    })
    .await;
}

/// 12.13.4.4 and 12.13.4.5: the last received federate message (LRF) of a resume status counts HLA
/// messages only: heartbeats and the resume requests themselves that came after the last call do not.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_last_received_federate_message_of_a_resume_status_ignores_control_messages() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        connection.send(call(1, id, "one")).await.expect("send");
        let last = number(&expect_message(&mut connection, MessageType::CallResponse, id).await);
        connection.send(encode(2, id, Some(last), Message::Heartbeat)).await.expect("send");
        let response = expect_message(&mut connection, MessageType::HeartbeatResponse, id).await;
        assert_eq!(response.last_received, Some(seq(1)));
        drop(connection);

        for (attempt, resume_number) in [3, 5].into_iter().enumerate() {
            let mut connection = raw_connect(server.addr()).await;
            connection.send(resume_request(resume_number, id, Some(last), Some(1))).await.expect("send");
            let status = expect_message(&mut connection, MessageType::ResumeStatus, id).await;
            assert_eq!(
                status.message,
                Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(1)) },
                "attempt {attempt}"
            );
            assert_eq!(status.last_received, Some(seq(1)));
            connection
                .send(encode(resume_number + 1, id, Some(last), Message::Heartbeat))
                .await
                .expect("send");
            expect_message(&mut connection, MessageType::HeartbeatResponse, id).await;
        }
        assert!(server.service.closed().is_empty());
        server.stop().await;
    })
    .await;
}

/// 12.13.4.4: after a resume the RTI sends again the HLA messages the federate lost, with their numbers,
/// and not the control messages that were lost among them (here a `CTRL_HEARTBEAT_RESPONSE`).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rti_does_not_resend_control_messages() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        connection.send(call(1, id, "one")).await.expect("send");
        let first = number(&expect_message(&mut connection, MessageType::CallResponse, id).await);
        let sender = server.service.only_sender();
        sender.send(named_callback("lost-0")).expect("session open");
        let lost_0 = expect_message(&mut connection, MessageType::CallbackRequest, id).await;
        connection.send(encode(2, id, Some(first), Message::Heartbeat)).await.expect("send");
        let heartbeat_response = expect_message(&mut connection, MessageType::HeartbeatResponse, id).await;
        sender.send(named_callback("lost-1")).expect("session open");
        let lost_1 = expect_message(&mut connection, MessageType::CallbackRequest, id).await;
        assert_eq!(
            [number(&lost_0), number(&heartbeat_response), number(&lost_1)],
            [first + 1, first + 2, first + 3]
        );
        drop(connection);

        // The federate reports the call response as its last received message.
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(3, id, Some(first), Some(1))).await.expect("send");
        let status = expect_message(&mut connection, MessageType::ResumeStatus, id).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(1)) }
        );
        let mut resent = Vec::new();
        for _ in 0..2 {
            let frame = expect_message(&mut connection, MessageType::CallbackRequest, id).await;
            assert_eq!(frame.last_received, Some(seq(1)));
            resent.push((number(&frame), callback_named(&frame)));
        }
        assert_eq!(resent, [(first + 1, "lost-0".to_owned()), (first + 3, "lost-1".to_owned())]);
        // The heartbeat response numbered first + 2 is not among them: the next message answers this probe.
        connection.send(encode(4, id, Some(first + 3), Message::Heartbeat)).await.expect("send");
        let probe = expect_message(&mut connection, MessageType::HeartbeatResponse, id).await;
        assert_eq!(answered(&probe), 4);
        assert_eq!(probe.sequence_number, status.sequence_number.map(SequenceNumber::next));
        server.stop().await;
    })
    .await;
}

/// 12.13.4.4: after a resume the federate sends again the HLA messages the RTI lost, with their numbers
/// and in their order, and not the heartbeats that were lost among them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_federate_does_not_resend_control_messages() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let mut config = client_config(fake.endpoint());
        config.fed_int_heart = Duration::from_millis(100);
        config.fed_timeout_heart = Duration::from_secs(20);
        let (session, _callbacks, mut connection) = federate_session(&fake, config, 0).await;
        let a = session.start_call(&echo_request("a"));
        let first = expect_message(&mut connection, MessageType::CallRequest, SESSION).await;
        // At least one heartbeat between the two calls.
        let heartbeat = expect_message(&mut connection, MessageType::Heartbeat, SESSION).await;
        let b = session.start_call(&echo_request("b"));
        let mut heartbeats = vec![number(&heartbeat)];
        let second = loop {
            let frame = recv_frame(&mut connection).await;
            match frame.message_type() {
                MessageType::Heartbeat => heartbeats.push(number(&frame)),
                MessageType::CallRequest => break frame,
                other => panic!("unexpected {other}"),
            }
        };
        assert_eq!(call_named(&second), "b");
        drop(connection);

        // The RTI received nothing: everything the federate keeps is sent again, calls only.
        let mut connection = fake.accept().await;
        let request = expect_message(&mut connection, MessageType::ResumeRequest, SESSION).await;
        assert_eq!(
            request.message,
            Message::ResumeRequest {
                last_received_rti: None,
                oldest_available_federate: first.sequence_number
            }
        );
        let resumed = Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: None };
        connection.send(encode(1, SESSION, None, resumed)).await.expect("send");
        let mut resent = Vec::new();
        for _ in 0..2 {
            let frame = recv_frame(&mut connection).await;
            resent.push((frame.message_type(), number(&frame), call_named(&frame)));
        }
        assert_eq!(
            resent,
            [
                (MessageType::CallRequest, number(&first), "a".to_owned()),
                (MessageType::CallRequest, number(&second), "b".to_owned()),
            ]
        );
        assert!(
            heartbeats.iter().all(|heartbeat| *heartbeat > number(&first) && *heartbeat < number(&second))
        );
        for (call, frame) in [(a, &first), (b, &second)] {
            let response = Message::call_response(seq(number(frame)), &echo_response(&call_named(frame)));
            connection
                .send(encode(2 + number(frame), SESSION, Some(number(frame)), response))
                .await
                .expect("send");
            assert_eq!(call.wait().await, Ok(echo_response(&call_named(frame))));
        }
    })
    .await;
}

/// 12.13.4.4 and Table 42, Figure 28: every refusal of a resume (status 1, 2, 99, or a value the table
/// does not define) ends the session for good: pending calls fail with the status, no new attempt.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_refusal_of_a_resume_loses_the_session() {
    bounded(async {
        let fake = FakeRti::bind().await;
        for status in [
            ResumeStatus::InvalidSession,
            ResumeStatus::NotEnoughBufferedMessages,
            ResumeStatus::OtherError,
            ResumeStatus::Unassigned(3),
        ] {
            let (session, mut callbacks, mut connection) =
                federate_session(&fake, client_config(fake.endpoint()), 0).await;
            let pending = session.start_call(&echo_request("pending"));
            expect_message(&mut connection, MessageType::CallRequest, SESSION).await;
            drop(connection);
            let mut connection = fake.accept().await;
            expect_message(&mut connection, MessageType::ResumeRequest, SESSION).await;
            let refusal = Message::ResumeStatus { status, last_received_federate: None };
            connection.send(encode(1, SESSION, None, refusal)).await.expect("send");
            let expected = FedProError::ResumeFailed(status);
            assert_eq!(session.closed().await, SessionState::Lost(expected.clone()), "{status}");
            assert_eq!(pending.wait().await, Err(expected), "{status}");
            assert!(callbacks.next().await.is_none());
            expect_closed(&mut connection).await;
            assert!(fake.stays_quiet(Duration::from_millis(60)).await, "{status}: no new attempt");
        }
    })
    .await;
}

/// 12.13.4.6 a) 8 in RESUME-3 (Figure 28): a resume status that accepts the resume but carries another
/// session identifier or an invalid sequence number is a bad message; the session is lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_status_with_a_bad_header_is_a_bad_message() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let accepted = Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: None };
        let cases = [
            ("session id", encode(1, SESSION + 1, None, accepted.clone())),
            ("invalid sequence number", unnumbered(SESSION, accepted)),
        ];
        for (expected, status) in cases {
            let (session, _callbacks, connection) =
                federate_session(&fake, client_config(fake.endpoint()), 0).await;
            drop(connection);
            let mut connection = fake.accept().await;
            expect_message(&mut connection, MessageType::ResumeRequest, SESSION).await;
            connection.send(status).await.expect("send");
            let lost = session.closed().await;
            assert!(
                matches!(&lost, SessionState::Lost(FedProError::Protocol(detail)) if detail.contains(expected)),
                "{expected}: {lost:?}"
            );
            expect_closed(&mut connection).await;
            assert!(fake.stays_quiet(Duration::from_millis(60)).await, "{expected}: no new attempt");
        }
    })
    .await;
}

/// Figure 28: when the connection breaks while the federate waits for the resume status (RESUME-3), it
/// connects again (RESUME-1) and sends a new resume request, with a new sequence number; the session is
/// then resumed and the lost call sent again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_whose_connection_breaks_is_tried_again_on_a_new_connection() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let (session, _callbacks, mut connection) =
            federate_session(&fake, client_config(fake.endpoint()), 0).await;
        let mut events = session.subscribe();
        let pending = session.start_call(&echo_request("lost"));
        let lost = expect_message(&mut connection, MessageType::CallRequest, SESSION).await;
        drop(connection);

        let mut connection = fake.accept().await;
        let first = expect_message(&mut connection, MessageType::ResumeRequest, SESSION).await;
        let expected = Message::ResumeRequest {
            last_received_rti: None,
            oldest_available_federate: lost.sequence_number,
        };
        assert_eq!(first.message, expected);
        drop(connection);

        let mut connection = fake.accept().await;
        let second = expect_message(&mut connection, MessageType::ResumeRequest, SESSION).await;
        assert_eq!(second.message, expected);
        assert!(seq(number(&second)).is_newer_than(seq(number(&first))), "{second:?} after {first:?}");
        let resumed = Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: None };
        connection.send(encode(1, SESSION, None, resumed)).await.expect("send");
        let resent = expect_message(&mut connection, MessageType::CallRequest, SESSION).await;
        assert_eq!((number(&resent), call_named(&resent)), (number(&lost), "lost".to_owned()));
        let response = Message::call_response(seq(number(&lost)), &echo_response("lost"));
        connection.send(encode(2, SESSION, Some(number(&lost)), response)).await.expect("send");
        assert_eq!(pending.wait().await, Ok(echo_response("lost")));
        assert_eq!(events.next().await, Some(SessionState::Reconnecting));
        assert_eq!(events.next().await, Some(SessionState::Resumed));
    })
    .await;
}

/// 12.13.4.4: the RTI may discard from its history what the federate acknowledges in the last-received
/// field of its headers. It then resends only what follows the federate's last received message, and
/// refuses with status 2 a resume that needs a discarded message.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rti_discards_what_the_federate_acknowledged() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        connection.send(call(1, id, "one")).await.expect("send");
        let response = number(&expect_message(&mut connection, MessageType::CallResponse, id).await);
        let sender = server.service.only_sender();
        for name in ["a", "b"] {
            sender.send(named_callback(name)).expect("session open");
            expect_message(&mut connection, MessageType::CallbackRequest, id).await;
        }
        let (a, b) = (response + 1, response + 2);
        // The federate acknowledges "b": what is older may go.
        connection.send(encode(2, id, Some(b), Message::Heartbeat)).await.expect("send");
        expect_message(&mut connection, MessageType::HeartbeatResponse, id).await;
        drop(connection);

        // The federate lost "b" only: it comes again, alone.
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(3, id, Some(a), Some(1))).await.expect("send");
        let status = expect_message(&mut connection, MessageType::ResumeStatus, id).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(1)) }
        );
        let resent = expect_message(&mut connection, MessageType::CallbackRequest, id).await;
        assert_eq!((number(&resent), callback_named(&resent)), (b, "b".to_owned()));
        connection.send(encode(4, id, Some(b), Message::Heartbeat)).await.expect("send");
        expect_message(&mut connection, MessageType::HeartbeatResponse, id).await;
        drop(connection);

        // A federate that now claims to miss "a" asks for a message the RTI no longer holds.
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(5, id, Some(response), Some(1))).await.expect("send");
        let status = expect_message(&mut connection, MessageType::ResumeStatus, id).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus {
                status: ResumeStatus::NotEnoughBufferedMessages,
                last_received_federate: Some(seq(1))
            }
        );
        expect_closed(&mut connection).await;
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;
        assert_eq!(
            server.service.close_reasons(),
            vec![CloseReason::Lost(LossCause::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages))]
        );
        server.stop().await;
    })
    .await;
}

/// 12.13.4.4 and 12.13.4.5, RTI side: the resume checks hold across the wrap of the federate's numbers
/// from 2^31 - 1 to 0. The federate's oldest available message must not come after the successor of the
/// last one the RTI received, the successor of 2^31 - 1 being 0.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rti_resumes_across_the_wrap_of_the_federate_numbers() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;

        // The RTI received MAX - 1; the federate kept nothing older than 1: MAX and 0 are lost for good.
        let (mut connection, short) = raw_session(server.addr()).await;
        connection.send(call(MAX - 1, short, "short")).await.expect("send");
        let last = number(&expect_message(&mut connection, MessageType::CallResponse, short).await);
        drop(connection);
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(2, short, Some(last), Some(1))).await.expect("send");
        let status = expect_message(&mut connection, MessageType::ResumeStatus, short).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus {
                status: ResumeStatus::NotEnoughBufferedMessages,
                last_received_federate: Some(seq(MAX - 1))
            }
        );
        expect_closed(&mut connection).await;

        // The RTI received MAX - 1 and MAX; the federate's call 0 was lost and is still available.
        let (mut connection, id) = raw_session(server.addr()).await;
        let mut last = 0;
        for number_sent in [MAX - 1, MAX] {
            connection.send(call(number_sent, id, &format!("call-{number_sent}"))).await.expect("send");
            let response = expect_message(&mut connection, MessageType::CallResponse, id).await;
            assert_eq!(answered(&response), number_sent);
            last = number(&response);
        }
        drop(connection);
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(1, id, Some(last), Some(0))).await.expect("send");
        let status = expect_message(&mut connection, MessageType::ResumeStatus, id).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(MAX)) }
        );
        connection.send(call(0, id, "call-0")).await.expect("send");
        let response = expect_message(&mut connection, MessageType::CallResponse, id).await;
        assert_eq!((answered(&response), response.last_received), (0, Some(seq(0))));
        last = number(&response);
        drop(connection);

        // An oldest available message from before the wrap is older than the last received one: accepted.
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(2, id, Some(last), Some(MAX - 1))).await.expect("send");
        let status = expect_message(&mut connection, MessageType::ResumeStatus, id).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(0)) }
        );
        connection.send(call(3, id, "call-3")).await.expect("send");
        let response = expect_message(&mut connection, MessageType::CallResponse, id).await;
        assert_eq!(answered(&response), 3);
        last = number(&response);
        drop(connection);

        // After 3, the federate claims to have kept nothing older than 5: message 4 may be lost.
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(6, id, Some(last), Some(5))).await.expect("send");
        let status = expect_message(&mut connection, MessageType::ResumeStatus, id).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus {
                status: ResumeStatus::NotEnoughBufferedMessages,
                last_received_federate: Some(seq(3))
            }
        );
        expect_closed(&mut connection).await;
        wait_until("both sessions to be closed", || server.service.closed().len() == 2).await;
        let expected: Vec<String> = [
            "short".to_owned(),
            format!("call-{}", MAX - 1),
            format!("call-{MAX}"),
            "call-0".into(),
            "call-3".into(),
        ]
        .into();
        assert_eq!(server.service.calls(), expected);
        server.stop().await;
    })
    .await;
}

/// 12.13.4.4 and 12.13.4.5, federate side: across the wrap of the RTI's numbers, the federate reports
/// the right last received message in its resume request, sends again what the RTI lost, and accepts the
/// RTI messages numbered from 0 again; a number from before the wrap is then an old one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_federate_resumes_across_the_wrap_of_the_rti_numbers() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let (session, mut callbacks, mut connection) =
            federate_session(&fake, client_config(fake.endpoint()), MAX - 2).await;
        let mut answers = Vec::new();
        for (number_sent, name) in [(MAX - 1, "a"), (MAX, "b")] {
            let callback = Message::callback_request(&named_callback(name));
            connection.send(encode(number_sent, SESSION, None, callback)).await.expect("send");
            let delivered = callbacks.next().await.expect("callback");
            assert_eq!(callback_name(&delivered.request), name);
            delivered.succeed();
            let answer = expect_message(&mut connection, MessageType::CallbackResponse, SESSION).await;
            assert_eq!((answered(&answer), answer.last_received), (number_sent, Some(seq(number_sent))));
            answers.push(answer);
        }
        drop(connection);

        let mut connection = fake.accept().await;
        let request = expect_message(&mut connection, MessageType::ResumeRequest, SESSION).await;
        assert_eq!(
            request.message,
            Message::ResumeRequest {
                last_received_rti: Some(seq(MAX)),
                oldest_available_federate: answers[0].sequence_number
            }
        );
        // The RTI received the first answer only; its own counter has wrapped: the status is number 0.
        let resumed =
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: answers[0].sequence_number };
        connection.send(encode(0, SESSION, None, resumed)).await.expect("send");
        let resent = expect_message(&mut connection, MessageType::CallbackResponse, SESSION).await;
        assert_eq!(resent.sequence_number, answers[1].sequence_number);
        assert_eq!((answered(&resent), resent.last_received), (MAX, Some(seq(MAX))));

        let callback = Message::callback_request(&named_callback("after the wrap"));
        connection.send(encode(1, SESSION, None, callback)).await.expect("send");
        let delivered = callbacks.next().await.expect("callback");
        assert_eq!(callback_name(&delivered.request), "after the wrap");
        delivered.succeed();
        let answer = expect_message(&mut connection, MessageType::CallbackResponse, SESSION).await;
        assert_eq!((answered(&answer), answer.last_received), (1, Some(seq(1))));

        let stale = Message::callback_request(&named_callback("from before the wrap"));
        connection.send(encode(MAX, SESSION, None, stale)).await.expect("send");
        let lost = session.closed().await;
        assert!(
            matches!(&lost, SessionState::Lost(FedProError::Protocol(detail)) if detail.contains("not newer than the last received 1")),
            "{lost:?}"
        );
    })
    .await;
}
