//! Session resume across the wrap of a side's own sequence numbers, from `2^31 - 1` to 0 (IEEE
//! 1516.1-2025, 12.13.4.4 and 12.13.4.5), for both roles.
//!
//! A session would have to send two thousand million messages to get there, so these tests start the
//! numbering of the side under test close to the end, through entry points that only the tests of this
//! crate see (`Server::numbering_from`, `ClientSession::connect_numbered_from`). The peer is scripted:
//! it writes and reads the messages on the wire. The wrap of the peer's numbers is tested from the
//! outside in `tests/rules.rs`.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use bytes::Bytes;
use microrti_proto::{
    CallRequest, CallResponse, CallbackRequest, GetObjectClassHandleRequest, GetObjectClassHandleResponse,
    ObjectClassHandle, ObjectInstanceNameReservationSucceeded, call_request, call_response, callback_request,
};

use crate::client::ClientSession;
use crate::config::{ClientConfig, Endpoint, ListenerConfig, ServerConfig};
use crate::frame::{
    Frame, Message, MessageType, NO_SESSION_ID, NewSessionStatus, PROTOCOL_VERSION, ResumeStatus,
    decode_call_request, decode_call_response, decode_callback_request,
};
use crate::server::{CallbackSender, CloseReason, LossCause, RtiService, Server, SessionId};
use crate::transport::{Listener, MessageStream};
use crate::{FedProError, SequenceNumber, SessionState};

/// The largest sequence number; the next one is 0.
const MAX: u32 = 0x7fff_ffff;
const SESSION: u64 = 0x1122_3344_5566_7788;
const PATIENCE: Duration = Duration::from_secs(5);

pub(crate) fn seq(value: u32) -> SequenceNumber {
    SequenceNumber::new(value).expect("valid sequence number")
}

pub(crate) fn encode(number: u32, session_id: u64, last_received: Option<u32>, message: Message) -> Bytes {
    Frame::new(seq(number), session_id, last_received.map(seq), message).encode().expect("encodable")
}

pub(crate) fn echo_request(name: &str) -> CallRequest {
    let request = GetObjectClassHandleRequest { object_class_name: name.to_owned() };
    CallRequest { call_request: Some(call_request::CallRequest::GetObjectClassHandleRequest(request)) }
}

pub(crate) fn echo_response(name: &str) -> CallResponse {
    let handle = ObjectClassHandle { data: Bytes::from(name.as_bytes().to_vec()) };
    let response = GetObjectClassHandleResponse { result: Some(handle) };
    CallResponse { call_response: Some(call_response::CallResponse::GetObjectClassHandleResponse(response)) }
}

pub(crate) fn named_callback(name: &str) -> CallbackRequest {
    let callback = ObjectInstanceNameReservationSucceeded { object_instance_name: name.to_owned() };
    CallbackRequest {
        callback_request: Some(callback_request::CallbackRequest::ObjectInstanceNameReservationSucceeded(
            callback,
        )),
    }
}

pub(crate) fn loopback() -> std::net::SocketAddr {
    std::net::SocketAddr::from(([127, 0, 0, 1], 0))
}

async fn recv(stream: &mut MessageStream) -> Frame {
    match tokio::time::timeout(PATIENCE, stream.recv()).await {
        Ok(Ok(Some(frame))) => frame,
        other => panic!("expected a message, got {other:?}"),
    }
}

/// Receives the next message and checks its type, session and sequence number.
pub(crate) async fn expect(
    stream: &mut MessageStream,
    message_type: MessageType,
    session_id: u64,
    number: u32,
) -> Frame {
    let frame = recv(stream).await;
    assert_eq!(frame.message_type(), message_type, "{frame:?}");
    assert_eq!(frame.session_id, session_id, "{frame:?}");
    assert_eq!(frame.sequence_number, Some(seq(number)), "{frame:?}");
    frame
}

async fn expect_closed(stream: &mut MessageStream) {
    match tokio::time::timeout(PATIENCE, stream.recv()).await {
        Ok(Ok(None) | Err(FedProError::Transport(_))) => {}
        other => panic!("expected the connection to be closed, got {other:?}"),
    }
}

fn callback_named(frame: &Frame) -> String {
    let Message::CallbackRequest(payload) = &frame.message else {
        panic!("expected a callback, got {frame:?}")
    };
    match decode_callback_request(payload).expect("callback").callback_request {
        Some(callback_request::CallbackRequest::ObjectInstanceNameReservationSucceeded(callback)) => {
            callback.object_instance_name
        }
        other => panic!("not a named callback: {other:?}"),
    }
}

fn call_named(frame: &Frame) -> String {
    let Message::CallRequest(payload) = &frame.message else { panic!("expected a call, got {frame:?}") };
    match decode_call_request(payload).expect("call").call_request {
        Some(call_request::CallRequest::GetObjectClassHandleRequest(request)) => request.object_class_name,
        other => panic!("not an echo request: {other:?}"),
    }
}

/// An RTI service that echoes the class name of Get Object Class Handle and records the rest.
#[derive(Default)]
struct Echo {
    senders: Mutex<Vec<CallbackSender>>,
    closed: Mutex<Vec<CloseReason>>,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl RtiService for Echo {
    fn session_opened(&self, _session: SessionId, callbacks: CallbackSender) {
        lock(&self.senders).push(callbacks);
    }

    fn call(&self, _session: SessionId, request: CallRequest) -> CallResponse {
        match request.call_request {
            Some(call_request::CallRequest::GetObjectClassHandleRequest(request)) => {
                echo_response(&request.object_class_name)
            }
            _ => CallResponse::default(),
        }
    }

    fn session_closed(&self, _session: SessionId, reason: CloseReason) {
        lock(&self.closed).push(reason);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_rti_resumes_across_the_wrap_of_its_own_numbers() {
    let test = async {
        let config = ServerConfig::new(vec![ListenerConfig::tcp(loopback())]);
        let server = Server::bind(config).await.expect("bind").numbering_from(seq(MAX - 2));
        let addr = server.local_addrs()[0];
        let endpoint = Endpoint::tcp("127.0.0.1", addr.port());
        let handle = server.handle();
        let service = Arc::new(Echo::default());
        let serving = tokio::spawn(server.serve(service.clone()));
        let connect = || MessageStream::connect(&endpoint, 1 << 20);

        let mut connection = connect().await.expect("connect");
        let request = Message::NewSession { protocol_version: PROTOCOL_VERSION };
        connection.send(encode(0, NO_SESSION_ID, None, request)).await.expect("send");
        // The first number of the RTI side is MAX - 2.
        let status = recv(&mut connection).await;
        assert_eq!(status.message, Message::NewSessionStatus { status: NewSessionStatus::Success });
        assert_eq!(status.sequence_number, Some(seq(MAX - 2)));
        let id = status.session_id;
        assert_ne!(id, NO_SESSION_ID);
        connection
            .send(encode(1, id, None, Message::call_request(&echo_request("one"))))
            .await
            .expect("send");
        let response = expect(&mut connection, MessageType::CallResponse, id, MAX - 1).await;
        let Message::CallResponse { in_response_to: 1, response: payload } = &response.message else {
            panic!("{response:?}")
        };
        assert_eq!(decode_call_response(payload), Ok(echo_response("one")));
        let sender = lock(&service.senders)[0].clone();
        // The RTI's numbers wrap while it sends: MAX, then 0 and 1.
        for (number, name) in [(MAX, "cb-0"), (0, "cb-1"), (1, "cb-2")] {
            sender.send(named_callback(name)).expect("session open");
            let frame = expect(&mut connection, MessageType::CallbackRequest, id, number).await;
            assert_eq!(callback_named(&frame), name);
        }
        drop(connection);

        // The federate received the call response only: the three callbacks come again, in their order,
        // with their numbers, across the wrap. The status goes on from the last number sent.
        let mut connection = connect().await.expect("connect");
        let resume = Message::ResumeRequest {
            last_received_rti: Some(seq(MAX - 1)),
            oldest_available_federate: Some(seq(1)),
        };
        connection.send(encode(2, id, Some(MAX - 1), resume)).await.expect("send");
        let status = expect(&mut connection, MessageType::ResumeStatus, id, 2).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(1)) }
        );
        for (number, name) in [(MAX, "cb-0"), (0, "cb-1"), (1, "cb-2")] {
            let frame = expect(&mut connection, MessageType::CallbackRequest, id, number).await;
            assert_eq!(callback_named(&frame), name);
            assert_eq!(frame.last_received, Some(seq(1)));
        }
        // This time the federate gets as far as callback 0 and acknowledges it: the older messages, MAX
        // among them, may be discarded (12.13.4.4).
        connection.send(encode(3, id, Some(0), Message::Heartbeat)).await.expect("send");
        expect(&mut connection, MessageType::HeartbeatResponse, id, 3).await;
        drop(connection);

        // Last received MAX: callbacks 0 and 1 are still available.
        let mut connection = connect().await.expect("connect");
        let resume = Message::ResumeRequest {
            last_received_rti: Some(seq(MAX)),
            oldest_available_federate: Some(seq(1)),
        };
        connection.send(encode(4, id, Some(MAX), resume)).await.expect("send");
        let status = expect(&mut connection, MessageType::ResumeStatus, id, 4).await;
        assert!(
            matches!(status.message, Message::ResumeStatus { status: ResumeStatus::Ok, .. }),
            "{status:?}"
        );
        for (number, name) in [(0, "cb-1"), (1, "cb-2")] {
            let frame = expect(&mut connection, MessageType::CallbackRequest, id, number).await;
            assert_eq!(callback_named(&frame), name);
        }
        drop(connection);

        // Last received MAX - 1: callback MAX was discarded, the resume is refused with status 2.
        let mut connection = connect().await.expect("connect");
        let resume = Message::ResumeRequest {
            last_received_rti: Some(seq(MAX - 1)),
            oldest_available_federate: Some(seq(1)),
        };
        connection.send(encode(5, id, Some(MAX - 1), resume)).await.expect("send");
        let status = expect(&mut connection, MessageType::ResumeStatus, id, 5).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus {
                status: ResumeStatus::NotEnoughBufferedMessages,
                last_received_federate: Some(seq(1))
            }
        );
        expect_closed(&mut connection).await;
        drop(connection);
        handle.shutdown();
        serving.await.expect("serve task").expect("serve");
        let refused = CloseReason::Lost(LossCause::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages));
        assert_eq!(*lock(&service.closed), [refused]);
    };
    tokio::time::timeout(Duration::from_secs(30), test).await.expect("the test exceeded its time limit");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_federate_resumes_across_the_wrap_of_its_own_numbers() {
    let test = async {
        let listener = Listener::bind(&ListenerConfig::tcp(loopback())).await.expect("bind");
        let mut config = ClientConfig::new(Endpoint::tcp("127.0.0.1", listener.local_addr().port()));
        config.connect_timeout = Duration::from_secs(3);
        config.reconnect_interval = Duration::from_millis(20);
        let accept = || async {
            let incoming = tokio::time::timeout(PATIENCE, listener.accept()).await.expect("a connection");
            incoming.expect("accept").handshake(1 << 20).await.expect("handshake")
        };

        // The federate numbers CTRL_NEW_SESSION MAX - 1, then its calls MAX, 0 and 1.
        let connecting = tokio::spawn(ClientSession::connect_numbered_from(config.clone(), seq(MAX - 1)));
        let mut connection = accept().await;
        expect(&mut connection, MessageType::NewSession, NO_SESSION_ID, MAX - 1).await;
        let granted = Message::NewSessionStatus { status: NewSessionStatus::Success };
        connection.send(encode(0, SESSION, None, granted.clone())).await.expect("send");
        let (session, _callbacks) = connecting.await.expect("task").expect("connect");
        let calls: Vec<_> =
            ["a", "b", "c"].iter().map(|name| session.start_call(&echo_request(name))).collect();
        for (number, name) in [(MAX, "a"), (0, "b"), (1, "c")] {
            let frame = expect(&mut connection, MessageType::CallRequest, SESSION, number).await;
            assert_eq!(call_named(&frame), name);
        }
        // The RTI received "a" only, and says so in the last-received field.
        let response = Message::call_response(seq(MAX), &echo_response("a"));
        connection.send(encode(1, SESSION, Some(MAX), response)).await.expect("send");
        let mut calls = calls.into_iter();
        assert_eq!(calls.next().expect("a").wait().await, Ok(echo_response("a")));
        drop(connection);

        // The resume request goes on from 1; the oldest call kept is the acknowledged one, from before
        // the wrap.
        let mut connection = accept().await;
        let request = expect(&mut connection, MessageType::ResumeRequest, SESSION, 2).await;
        assert_eq!(
            request.message,
            Message::ResumeRequest {
                last_received_rti: Some(seq(1)),
                oldest_available_federate: Some(seq(MAX))
            }
        );
        let resumed =
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(MAX)) };
        connection.send(encode(2, SESSION, Some(MAX), resumed)).await.expect("send");
        for (number, name) in [(0, "b"), (1, "c")] {
            let frame = expect(&mut connection, MessageType::CallRequest, SESSION, number).await;
            assert_eq!(call_named(&frame), name);
            assert_eq!(frame.last_received, Some(seq(1)));
        }
        for (number, request, name) in [(3, 0, "b"), (4, 1, "c")] {
            let response = Message::call_response(seq(request), &echo_response(name));
            connection.send(encode(number, SESSION, Some(request), response)).await.expect("send");
            assert_eq!(calls.next().expect(name).wait().await, Ok(echo_response(name)));
        }
        let next = session.start_call(&echo_request("d"));
        expect(&mut connection, MessageType::CallRequest, SESSION, 3).await;
        drop(next);
        // The session ends in order, so that it does not try to resume on the connections to come.
        let terminating = tokio::spawn(async move { session.terminate().await });
        expect(&mut connection, MessageType::TerminateSession, SESSION, 4).await;
        connection.send(encode(5, SESSION, Some(3), Message::SessionTerminated)).await.expect("send");
        assert_eq!(terminating.await.expect("task"), Ok(()));
        expect_closed(&mut connection).await;

        // A federate that keeps one message: after MAX, 0 and 1 it holds 1 only. An RTI that received
        // MAX lacks 0, which is gone: the federate cannot send everything again and gives up.
        let mut narrow = config;
        narrow.history_limit = 1;
        let connecting = tokio::spawn(ClientSession::connect_numbered_from(narrow, seq(MAX - 1)));
        let mut connection = accept().await;
        expect(&mut connection, MessageType::NewSession, NO_SESSION_ID, MAX - 1).await;
        connection.send(encode(0, SESSION, None, granted)).await.expect("send");
        let (session, _callbacks) = connecting.await.expect("task").expect("connect");
        let pending: Vec<_> =
            ["a", "b", "c"].iter().map(|name| session.start_call(&echo_request(name))).collect();
        for number in [MAX, 0, 1] {
            expect(&mut connection, MessageType::CallRequest, SESSION, number).await;
        }
        drop(connection);
        let mut connection = accept().await;
        let request = expect(&mut connection, MessageType::ResumeRequest, SESSION, 2).await;
        assert_eq!(
            request.message,
            Message::ResumeRequest { last_received_rti: None, oldest_available_federate: Some(seq(1)) }
        );
        let resumed =
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(MAX)) };
        connection.send(encode(1, SESSION, None, resumed)).await.expect("send");
        let expected = FedProError::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages);
        assert_eq!(session.closed().await, SessionState::Lost(expected.clone()));
        for call in pending {
            assert_eq!(call.wait().await, Err(expected.clone()));
        }
    };
    tokio::time::timeout(Duration::from_secs(30), test).await.expect("the test exceeded its time limit");
}
