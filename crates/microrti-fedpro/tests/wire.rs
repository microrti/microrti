//! Wire-level behaviour of both roles against a scripted peer: header fields, bad messages (12.13.4.7),
//! protocol version, start-up, resume and termination errors, WebSocket framing.

use crate::common;

use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use common::*;
use futures_util::{SinkExt, StreamExt};
use microrti_fedpro::frame::{
    Frame, Message, NO_SESSION_ID, NewSessionStatus, PROTOCOL_VERSION, ResumeStatus, decode_call_request,
    decode_callback_request, decode_callback_response,
};
use microrti_fedpro::transport::MessageStream;
use microrti_fedpro::{
    ClientSession, CloseReason, FedProError, ListenerConfig, LossCause, SequenceNumber, ServerConfig,
    SessionState,
};
use tokio_tungstenite::tungstenite::Message as WsMessage;

const SESSION: u64 = 0x0102_0304_0506_0708;

fn seq(value: u32) -> SequenceNumber {
    SequenceNumber::new(value).expect("valid sequence number")
}

/// A message whose header carries no valid sequence number.
fn unnumbered(session_id: u64, message: Message) -> Bytes {
    Frame { sequence_number: None, session_id, last_received: None, message }.encode().expect("encodable")
}

/// Raw bytes with full control over every header field.
fn raw(packet_size: u32, sequence_number: u32, session_id: u64, message_type: u32, payload: &[u8]) -> Bytes {
    let mut bytes = BytesMut::new();
    bytes.extend_from_slice(&packet_size.to_be_bytes());
    bytes.extend_from_slice(&sequence_number.to_be_bytes());
    bytes.extend_from_slice(&session_id.to_be_bytes());
    bytes.extend_from_slice(&0x8000_0000u32.to_be_bytes());
    bytes.extend_from_slice(&message_type.to_be_bytes());
    bytes.extend_from_slice(payload);
    bytes.freeze()
}

fn call(sequence_number: u32, session_id: u64, name: &str) -> Bytes {
    encode(sequence_number, session_id, None, Message::call_request(&echo_request(name)))
}

/// Reads and discards messages until the peer closes the connection.
async fn drain_until_closed(stream: &mut MessageStream) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        assert!(Instant::now() < deadline, "the connection was not closed");
        match tokio::time::timeout(Duration::from_secs(5), stream.recv()).await {
            Ok(Ok(Some(_))) => {}
            Ok(Ok(None)) | Ok(Err(FedProError::Transport(_))) => return,
            other => panic!("expected the connection to be closed, got {other:?}"),
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_messages_end_the_session_on_the_rti_side() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        type Script = Box<dyn Fn(u64) -> Vec<Bytes>>;
        let callback = Message::callback_request(&named_callback("from a federate"));
        let cases: Vec<(&str, Script, &str)> = vec![
            (
                "wrong session id",
                Box::new(|id| vec![encode(1, id ^ 1, None, Message::Heartbeat)]),
                "session id",
            ),
            ("no session id", Box::new(|_| vec![call(1, NO_SESSION_ID, "x")]), "session id"),
            (
                "invalid sequence number",
                Box::new(|id| vec![unnumbered(id, Message::call_request(&echo_request("x")))]),
                "invalid sequence number",
            ),
            (
                "repeated sequence number",
                Box::new(|id| vec![call(5, id, "a"), call(5, id, "b")]),
                "not newer",
            ),
            ("older sequence number", Box::new(|id| vec![call(5, id, "a"), call(4, id, "b")]), "not newer"),
            (
                "new session request in an established session",
                Box::new(|id| {
                    vec![encode(1, id, None, Message::NewSession { protocol_version: PROTOCOL_VERSION })]
                }),
                "CTRL_NEW_SESSION is not allowed",
            ),
            (
                "resume request in an established session",
                Box::new(|id| {
                    let message =
                        Message::ResumeRequest { last_received_rti: None, oldest_available_federate: None };
                    vec![encode(1, id, None, message)]
                }),
                "CTRL_RESUME_REQUEST is not allowed",
            ),
            (
                "call response from a federate",
                Box::new(|id| vec![encode(1, id, None, Message::call_response(seq(0), &echo_response("x")))]),
                "HLA_CALL_RESPONSE is not allowed",
            ),
            (
                "callback request from a federate",
                Box::new(move |id| vec![encode(1, id, None, callback.clone())]),
                "HLA_CALLBACK_REQUEST is not allowed",
            ),
            (
                "termination confirmation from a federate",
                Box::new(|id| vec![encode(1, id, None, Message::SessionTerminated)]),
                "CTRL_SESSION_TERMINATED is not allowed",
            ),
            (
                "heartbeat response from a federate",
                Box::new(|id| vec![encode(1, id, None, Message::HeartbeatResponse { in_response_to: 0 })]),
                "CTRL_HEARTBEAT_RESPONSE is not allowed",
            ),
            (
                "garbage",
                Box::new(|_| vec![Bytes::from_static(b"GET / HTTP/1.1\r\nHost: rti.example\r\n\r\n")]),
                "exceeds the maximum message size",
            ),
            ("unknown message type", Box::new(|id| vec![raw(24, 1, id, 99, &[])]), "unknown message type 99"),
            (
                "packet size below the header size",
                Box::new(|id| vec![raw(10, 1, id, 3, &[])]),
                "smaller than",
            ),
            (
                "payload on a heartbeat",
                Box::new(|id| vec![raw(28, 1, id, 3, &[0; 4])]),
                "cannot have a payload",
            ),
            (
                "truncated callback response",
                Box::new(|id| vec![raw(26, 1, id, 23, &[0; 2])]),
                "cannot have a payload",
            ),
            (
                "malformed service call",
                Box::new(|id| {
                    vec![encode(1, id, None, Message::CallRequest(Bytes::from_static(&[0xff; 5])))]
                }),
                "invalid HLA_CALL_REQUEST payload",
            ),
            (
                "malformed callback response",
                Box::new(|id| {
                    let message = Message::CallbackResponse {
                        in_response_to: 1,
                        response: Bytes::from_static(&[0xff; 5]),
                    };
                    vec![encode(1, id, None, message)]
                }),
                "invalid HLA_CALLBACK_RESPONSE payload",
            ),
        ];
        for (index, (name, script, expected)) in cases.iter().enumerate() {
            let (mut connection, id) = raw_session(server.addr()).await;
            for message in script(id) {
                connection.send(message).await.expect("send");
            }
            // The RTI closes the socket and aborts the session.
            drain_until_closed(&mut connection).await;
            wait_until(name, || server.service.closed().len() == index + 1).await;
            let (closed, reason) = server.service.closed().remove(index);
            assert_eq!(closed.get(), id, "{name}");
            let CloseReason::Lost(LossCause::BadMessage(detail)) = &reason else {
                panic!("{name}: expected a bad message, got {reason:?}")
            };
            assert!(detail.contains(expected), "{name}: {detail}");
            // 12.13.4.6 a) 8: the federate may try to resume, but the recovery fails.
            let mut retry = raw_connect(server.addr()).await;
            let request = Message::ResumeRequest { last_received_rti: None, oldest_available_federate: None };
            retry.send(encode(9, id, None, request)).await.expect("send");
            let refusal =
                Message::ResumeStatus { status: ResumeStatus::InvalidSession, last_received_federate: None };
            assert_eq!(recv_frame(&mut retry).await.message, refusal, "{name}");
        }
        assert_eq!(server.handle.session_count(), 0);
        assert_eq!(server.service.violations(), Vec::<String>::new());
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_first_messages_only_close_the_connection() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut healthy, id) = raw_session(server.addr()).await;
        let bad_openers = [
            Bytes::from_static(
                b"\x16\x03\x01\x02\x00\x01\x00\x01\xfc\x03\x03 this is not the federate protocol",
            ),
            encode(0, NO_SESSION_ID, None, Message::Heartbeat),
            call(0, id, "call before any session"),
            encode(0, id, None, Message::TerminateSession),
            raw(32, 0, NO_SESSION_ID, 1, &[0, 0, 0, 1, 0, 0, 0, 1]),
            raw(24, 0, NO_SESSION_ID, 1, &[]),
        ];
        for opener in bad_openers {
            let mut connection = raw_connect(server.addr()).await;
            connection.send(opener).await.expect("send");
            expect_closed(&mut connection).await;
        }
        // A connection that says nothing and goes away.
        drop(raw_connect(server.addr()).await);

        // Nothing of that touched the existing session or the server.
        healthy.send(call(1, id, "still here")).await.expect("send");
        assert!(matches!(
            recv_frame(&mut healthy).await.message,
            Message::CallResponse { in_response_to: 1, .. }
        ));
        assert_eq!(server.service.recorded().opened.len(), 1);
        assert!(server.service.closed().is_empty());
        assert_eq!(server.service.calls(), vec!["still here".to_owned()]);
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_first_message_must_arrive_within_the_handshake_timeout() {
    bounded(async {
        let mut config = tcp_server_config();
        config.handshake_timeout = Duration::from_millis(100);
        let server = TestServer::start(config).await;
        let connected_at = Instant::now();
        let mut silent = raw_connect(server.addr()).await;
        expect_closed(&mut silent).await;
        assert!(connected_at.elapsed() >= Duration::from_millis(100));
        assert!(server.service.recorded().opened.is_empty());
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unsupported_protocol_versions_are_refused() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        for version in [0, 2, 4, u32::MAX] {
            let mut connection = raw_connect(server.addr()).await;
            let request = Message::NewSession { protocol_version: version };
            connection.send(encode(0, NO_SESSION_ID, None, request)).await.expect("send");
            let status = recv_frame(&mut connection).await;
            assert_eq!(
                status.message,
                Message::NewSessionStatus { status: NewSessionStatus::UnsupportedProtocolVersion },
                "version {version}"
            );
            assert_eq!(status.session_id, NO_SESSION_ID);
            expect_closed(&mut connection).await;
        }
        assert!(server.service.recorded().opened.is_empty());
        assert_eq!(server.handle.session_count(), 0);

        // The same refusal as the federate side reports it.
        let fake = FakeRti::bind().await;
        let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
        let mut connection = fake.accept().await;
        let request = recv_frame(&mut connection).await;
        assert_eq!(request.message, Message::NewSession { protocol_version: 1 });
        let status = Message::NewSessionStatus { status: NewSessionStatus::UnsupportedProtocolVersion };
        connection.send(encode(0, NO_SESSION_ID, None, status)).await.expect("send");
        let refused = connecting.await.expect("task").err();
        assert_eq!(refused, Some(FedProError::SessionRefused(NewSessionStatus::UnsupportedProtocolVersion)));
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn rti_side_wire_behaviour() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let mut connection = raw_connect(server.addr()).await;
        // The header of CTRL_NEW_SESSION is exempt from the session id and sequence number checks.
        let request = Frame {
            sequence_number: None,
            session_id: 77,
            last_received: None,
            message: Message::NewSession { protocol_version: PROTOCOL_VERSION },
        };
        connection.send(request.encode().expect("encodable")).await.expect("send");
        let status = recv_frame(&mut connection).await;
        assert_eq!(status.message, Message::NewSessionStatus { status: NewSessionStatus::Success });
        let id = status.session_id;
        assert_ne!(id, NO_SESSION_ID);
        // 12.13.4.5 leaves the first number open (range 0 to 2^31 - 1): the RTI side starts at 1.
        assert_eq!(status.sequence_number, Some(seq(1)));
        assert_eq!(status.last_received, None, "nothing received yet");

        // Every heartbeat gets a response naming its sequence number; control messages do not count as
        // last received message.
        connection.send(encode(7, id, None, Message::Heartbeat)).await.expect("send");
        let response = recv_frame(&mut connection).await;
        assert_eq!(response.message, Message::HeartbeatResponse { in_response_to: 7 });
        assert_eq!(response.session_id, id);
        assert_eq!(response.sequence_number, Some(seq(2)));
        assert_eq!(response.last_received, None);

        // A call response names the request; callbacks pushed during the call follow the response.
        connection.send(call(9, id, "burst:3")).await.expect("send");
        let response = recv_frame(&mut connection).await;
        let Message::CallResponse { in_response_to, response: payload } = &response.message else {
            panic!("expected the call response first, got {response:?}")
        };
        assert_eq!(*in_response_to, 9);
        assert_eq!(microrti_fedpro::frame::decode_call_response(payload), Ok(echo_response("burst:3")));
        assert_eq!(response.sequence_number, Some(seq(3)));
        assert_eq!(response.last_received, Some(seq(9)));
        let mut callbacks = Vec::new();
        for index in 0..3u32 {
            let frame = recv_frame(&mut connection).await;
            let Message::CallbackRequest(payload) = &frame.message else {
                panic!("expected a callback, got {frame:?}")
            };
            assert_eq!(
                callback_name(&decode_callback_request(payload).expect("callback")),
                format!("burst-{index}")
            );
            assert_eq!(frame.sequence_number, Some(seq(4 + index)));
            assert_eq!(frame.last_received, Some(seq(9)));
            callbacks.push(frame.sequence_number.expect("sequence number"));
        }

        // A callback response that answers nothing is ignored; real answers reach the service.
        let success = microrti_proto::CallbackResponse {
            callback_response: Some(microrti_proto::callback_response::CallbackResponse::CallbackSucceeded(
                microrti_proto::CallbackSucceeded {},
            )),
        };
        connection
            .send(encode(10, id, None, Message::callback_response(seq(4000), &success)))
            .await
            .expect("send");
        connection
            .send(encode(11, id, None, Message::callback_response(callbacks[0], &success)))
            .await
            .expect("send");
        wait_until("the callback response", || server.service.callback_response_count() == 1).await;
        connection.send(encode(12, id, None, Message::Heartbeat)).await.expect("send");
        let response = recv_frame(&mut connection).await;
        assert_eq!(response.message, Message::HeartbeatResponse { in_response_to: 12 });
        assert_eq!(response.last_received, Some(seq(11)), "the last HLA message, not the heartbeat");
        assert_eq!(server.service.callback_response_count(), 1);

        // Termination: the confirmation, then the RTI closes and deletes the session.
        connection.send(encode(13, id, None, Message::TerminateSession)).await.expect("send");
        assert_eq!(recv_frame(&mut connection).await.message, Message::SessionTerminated);
        expect_closed(&mut connection).await;
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;
        assert_eq!(server.service.close_reasons(), vec![CloseReason::Terminated]);
        assert_eq!(server.handle.session_count(), 0);
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callback_responses_and_calls_reach_the_service_in_arrival_order() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;

        connection.send(call(1, id, "burst:4")).await.expect("send");
        let response = recv_frame(&mut connection).await;
        assert!(matches!(response.message, Message::CallResponse { in_response_to: 1, .. }), "{response:?}");
        let mut callbacks = Vec::new();
        for _ in 0..4 {
            let frame = recv_frame(&mut connection).await;
            assert!(matches!(frame.message, Message::CallbackRequest(_)), "{frame:?}");
            callbacks.push(frame.sequence_number.expect("sequence number"));
        }

        // Callback responses pile up behind a call that is still running, mixed with further calls. One
        // of them makes the service fail: only that notification is affected, not the call that
        // follows it. Another one makes the service push a callback.
        let success = microrti_proto::CallbackResponse {
            callback_response: Some(microrti_proto::callback_response::CallbackResponse::CallbackSucceeded(
                microrti_proto::CallbackSucceeded {},
            )),
        };
        let failed = |name: &str| microrti_proto::CallbackResponse {
            callback_response: Some(microrti_proto::callback_response::CallbackResponse::CallbackFailed(
                microrti_proto::ExceptionData { exception_name: name.to_owned(), details: String::new() },
            )),
        };
        let answer = |number: u32, callback: usize, response: &microrti_proto::CallbackResponse| {
            encode(number, id, None, Message::callback_response(callbacks[callback], response))
        };
        let messages = [
            call(2, id, "gate-a"),
            answer(3, 0, &success),
            answer(4, 1, &failed("callback:from-answer")),
            call(5, id, "b"),
            answer(6, 2, &failed("panic")),
            call(7, id, "c"),
            answer(8, 3, &success),
        ];
        for message in messages {
            connection.send(message).await.expect("send");
        }
        // The session answers a heartbeat itself and reads in order: when the answer is here, every
        // message above waits in the session behind the first call, which the gate still holds. The
        // path taken from here on does not depend on any timing.
        connection.send(encode(9, id, None, Message::Heartbeat)).await.expect("send");
        let alive = recv_frame(&mut connection).await;
        assert_eq!(alive.message, Message::HeartbeatResponse { in_response_to: 9 });
        // The session has handed the first call over, but the service records it from its own thread:
        // wait for that record instead of assuming it is already there.
        wait_until("the first call to reach the service", || server.service.events().len() >= 2).await;
        assert_eq!(server.service.events(), ["call:burst:4", "call:gate-a"]);
        server.service.open_gate();

        let expect_call_response = |frame: &Frame, request: u32, name: &str| {
            let Message::CallResponse { in_response_to, response: payload } = &frame.message else {
                panic!("expected a call response, got {frame:?}")
            };
            assert_eq!(*in_response_to, request);
            assert_eq!(microrti_fedpro::frame::decode_call_response(payload), Ok(echo_response(name)));
        };
        expect_call_response(&recv_frame(&mut connection).await, 2, "gate-a");
        // The callback responses in front of a call go to the service in the same hand-over as the
        // call: the callback the second one caused is sent with the callbacks of that call, behind its
        // response. Handed over on their own, it would be sent before the call is even started.
        expect_call_response(&recv_frame(&mut connection).await, 5, "b");
        let pushed = recv_frame(&mut connection).await;
        let Message::CallbackRequest(payload) = &pushed.message else {
            panic!("expected the callback pushed by a callback response, got {pushed:?}")
        };
        assert_eq!(
            microrti_fedpro::frame::decode_callback_request(payload),
            Ok(named_callback("from-answer"))
        );
        expect_call_response(&recv_frame(&mut connection).await, 7, "c");
        wait_until("the last callback response", || server.service.callback_response_count() == 4).await;
        assert_eq!(
            server.service.events(),
            [
                "call:burst:4",
                "call:gate-a",
                "answer:ok",
                "answer:callback:from-answer",
                "call:b",
                "answer:panic",
                "call:c",
                "answer:ok"
            ]
        );
        assert_eq!(server.service.violations(), Vec::<String>::new());

        connection.send(encode(10, id, None, Message::TerminateSession)).await.expect("send");
        assert_eq!(recv_frame(&mut connection).await.message, Message::SessionTerminated);
        expect_closed(&mut connection).await;
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn websocket_carries_a_byte_stream_in_binary_frames() {
    bounded(async {
        let server = TestServer::start(ServerConfig::new(vec![ListenerConfig::ws(loopback())])).await;
        let url = format!("ws://127.0.0.1:{}/any/path", server.addr().port());
        let (mut websocket, handshake) =
            tokio_tungstenite::connect_async(url).await.expect("WebSocket handshake");
        assert!(handshake.headers().get("sec-websocket-protocol").is_none(), "no subprotocol");
        assert!(handshake.headers().get("sec-websocket-extensions").is_none(), "no extension");

        async fn next_message<S>(websocket: &mut S) -> Frame
        where
            S: futures_util::Stream<Item = Result<WsMessage, tokio_tungstenite::tungstenite::Error>> + Unpin,
        {
            let received =
                tokio::time::timeout(Duration::from_secs(5), websocket.next()).await.expect("a frame");
            match received {
                // One protocol message per binary frame.
                Some(Ok(WsMessage::Binary(data))) => {
                    Frame::decode(&data, 1 << 20).expect("exactly one message")
                }
                other => panic!("expected a binary frame, got {other:?}"),
            }
        }

        // One protocol message split over two binary frames.
        let request =
            encode(0, NO_SESSION_ID, None, Message::NewSession { protocol_version: PROTOCOL_VERSION });
        websocket.send(WsMessage::Binary(request.slice(..10))).await.expect("send");
        websocket.send(WsMessage::Binary(request.slice(10..))).await.expect("send");
        let status = next_message(&mut websocket).await;
        assert_eq!(status.message, Message::NewSessionStatus { status: NewSessionStatus::Success });
        let id = status.session_id;

        // Two protocol messages in one binary frame.
        let mut both = BytesMut::new();
        both.extend_from_slice(&encode(1, id, None, Message::Heartbeat));
        both.extend_from_slice(&call(2, id, "over websocket"));
        websocket.send(WsMessage::Binary(both.freeze())).await.expect("send");
        assert_eq!(
            next_message(&mut websocket).await.message,
            Message::HeartbeatResponse { in_response_to: 1 }
        );
        assert!(matches!(
            next_message(&mut websocket).await.message,
            Message::CallResponse { in_response_to: 2, .. }
        ));

        // A text frame is not allowed (12.13.5.2 a): bad message, the session is aborted.
        websocket.send(WsMessage::Text("hello".into())).await.expect("send");
        loop {
            match tokio::time::timeout(Duration::from_secs(5), websocket.next())
                .await
                .expect("the end of the stream")
            {
                Some(Ok(WsMessage::Binary(_) | WsMessage::Text(_))) => panic!("unexpected data frame"),
                Some(Ok(_)) => {}
                Some(Err(_)) | None => break,
            }
        }
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;
        let reason = server.service.close_reasons().remove(0);
        assert!(
            matches!(&reason, CloseReason::Lost(LossCause::BadMessage(detail)) if detail.contains("text")),
            "{reason:?}"
        );
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn federate_side_wire_behaviour() {
    bounded(async {
        let fake = FakeRti::bind().await;
        // Default FED_INT_HEART of 60 s: no heartbeat disturbs the numbering checked here.
        let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));

        // CTRL_NEW_SESSION: sequence number 0, no session, nothing received, protocol version 1.
        let mut connection = fake.accept().await;
        let request = recv_frame(&mut connection).await;
        assert_eq!(request.message, Message::NewSession { protocol_version: 1 });
        assert_eq!(request.sequence_number, Some(seq(0)));
        assert_eq!(request.session_id, NO_SESSION_ID);
        assert_eq!(request.last_received, None);
        let status = Message::NewSessionStatus { status: NewSessionStatus::Success };
        connection.send(encode(0, SESSION, None, status)).await.expect("send");
        let (session, mut callbacks) = connecting.await.expect("task").expect("connect");
        assert_eq!(session.session_id(), SESSION);

        // HLA_CALL_REQUEST: next sequence number, the session id, the encoded service call.
        let pending = session.start_call(&echo_request("a"));
        let request = recv_frame(&mut connection).await;
        let Message::CallRequest(payload) = &request.message else {
            panic!("expected a call, got {request:?}")
        };
        assert_eq!(decode_call_request(payload), Ok(echo_request("a")));
        assert_eq!(request.sequence_number, Some(seq(1)));
        assert_eq!(request.session_id, SESSION);
        assert_eq!(request.last_received, None);
        // A response that answers no pending call is ignored; the real one completes the call.
        let stray = Message::call_response(seq(500), &echo_response("stray"));
        connection.send(encode(1, SESSION, Some(1), stray)).await.expect("send");
        let response = Message::call_response(seq(1), &echo_response("a"));
        connection.send(encode(2, SESSION, Some(1), response)).await.expect("send");
        assert_eq!(pending.wait().await, Ok(echo_response("a")));

        // HLA_CALLBACK_REQUEST is answered with HLA_CALLBACK_RESPONSE naming its sequence number.
        let callback = Message::callback_request(&named_callback("cb"));
        connection.send(encode(3, SESSION, Some(1), callback)).await.expect("send");
        let delivered = callbacks.next().await.expect("callback");
        assert_eq!(callback_name(&delivered.request), "cb");
        assert_eq!(delivered.responder.in_response_to(), seq(3));
        delivered.succeed();
        let response = recv_frame(&mut connection).await;
        let Message::CallbackResponse { in_response_to, response: payload } = &response.message else {
            panic!("expected a callback response, got {response:?}")
        };
        assert_eq!(*in_response_to, 3);
        assert!(callback_succeeded(&decode_callback_response(payload).expect("callback response")));
        assert_eq!(response.sequence_number, Some(seq(2)));
        assert_eq!(response.session_id, SESSION);
        assert_eq!(response.last_received, Some(seq(3)), "the last HLA message of the RTI");

        // Termination: CTRL_TERMINATE_SESSION, and after the confirmation the federate closes.
        let terminating = tokio::spawn({
            let session = session.clone();
            async move { session.terminate().await }
        });
        let request = recv_frame(&mut connection).await;
        assert_eq!(request.message, Message::TerminateSession);
        assert_eq!(request.sequence_number, Some(seq(3)));
        assert_eq!(request.session_id, SESSION);
        connection.send(encode(4, SESSION, Some(2), Message::SessionTerminated)).await.expect("send");
        assert_eq!(terminating.await.expect("task"), Ok(()));
        expect_closed(&mut connection).await;
        assert!(fake.stays_quiet(Duration::from_millis(100)).await, "no reconnection after a termination");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_federate_sends_heartbeats_when_idle() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let mut config = client_config(fake.endpoint());
        config.fed_int_heart = Duration::from_millis(100);
        config.fed_timeout_heart = Duration::from_secs(10);
        let connecting = tokio::spawn(ClientSession::connect(config));
        let idle_since = Instant::now();
        let mut connection = fake.accept_session(SESSION).await;
        let (session, _callbacks) = connecting.await.expect("task").expect("connect");

        // Nothing to send: one heartbeat per FED_INT_HEART, each with the next sequence number.
        for expected in [1, 2, 3] {
            let heartbeat = recv_frame(&mut connection).await;
            assert_eq!(heartbeat.message, Message::Heartbeat);
            assert_eq!(heartbeat.sequence_number, Some(seq(expected)));
            assert_eq!(heartbeat.session_id, SESSION);
            assert_eq!(heartbeat.last_received, None);
            let response = Message::HeartbeatResponse { in_response_to: expected };
            connection.send(encode(expected, SESSION, None, response)).await.expect("send");
        }
        let elapsed = idle_since.elapsed();
        assert!(elapsed >= Duration::from_millis(300), "three heartbeats came too fast: {elapsed:?}");
        assert_eq!(session.state(), SessionState::Connected);

        // The session terminates normally between heartbeats.
        let terminating = tokio::spawn({
            let session = session.clone();
            async move { session.terminate().await }
        });
        let request = loop {
            let frame = recv_frame(&mut connection).await;
            if frame.message != Message::Heartbeat {
                break frame;
            }
        };
        assert_eq!(request.message, Message::TerminateSession);
        connection.send(encode(9, SESSION, None, Message::SessionTerminated)).await.expect("send");
        assert_eq!(terminating.await.expect("task"), Ok(()));
        expect_closed(&mut connection).await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bad_messages_end_the_session_on_the_federate_side() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let callback = Message::callback_request(&named_callback("cb"));
        let repeated = callback.clone();
        let cases: Vec<(&str, Vec<Bytes>, &str)> = vec![
            (
                "wrong session id",
                vec![encode(1, SESSION + 1, None, Message::HeartbeatResponse { in_response_to: 1 })],
                "session id",
            ),
            (
                "invalid sequence number",
                vec![unnumbered(SESSION, Message::call_response(seq(1), &echo_response("x")))],
                "invalid sequence number",
            ),
            (
                "repeated sequence number",
                vec![encode(5, SESSION, None, callback), encode(5, SESSION, None, repeated)],
                "not newer",
            ),
            (
                "call request from the RTI",
                vec![encode(1, SESSION, None, Message::call_request(&echo_request("x")))],
                "HLA_CALL_REQUEST is not allowed",
            ),
            (
                "heartbeat from the RTI",
                vec![encode(1, SESSION, None, Message::Heartbeat)],
                "CTRL_HEARTBEAT is not allowed",
            ),
            (
                "second new session status",
                vec![encode(
                    1,
                    SESSION,
                    None,
                    Message::NewSessionStatus { status: NewSessionStatus::Success },
                )],
                "CTRL_NEW_SESSION_STATUS is not allowed",
            ),
            (
                "resume status without a resume",
                vec![encode(
                    1,
                    SESSION,
                    None,
                    Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: None },
                )],
                "CTRL_RESUME_STATUS is not allowed",
            ),
            (
                "termination confirmation that was not asked for",
                vec![encode(1, SESSION, None, Message::SessionTerminated)],
                "CTRL_SESSION_TERMINATED is not allowed",
            ),
            (
                "garbage",
                vec![Bytes::from_static(b"HTTP/1.1 400 Bad Request\r\nConnection: close\r\n\r\n")],
                "exceeds",
            ),
            ("unknown message type", vec![raw(24, 1, SESSION, 200, &[])], "unknown message type 200"),
            (
                "malformed service response",
                vec![encode(
                    1,
                    SESSION,
                    None,
                    Message::CallResponse { in_response_to: 1, response: Bytes::from_static(&[0xff; 5]) },
                )],
                "invalid HLA_CALL_RESPONSE payload",
            ),
            (
                "malformed callback",
                vec![encode(1, SESSION, None, Message::CallbackRequest(Bytes::from_static(&[0xff; 5])))],
                "invalid HLA_CALLBACK_REQUEST payload",
            ),
        ];
        for (name, messages, expected) in cases {
            let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
            let mut connection = fake.accept_session(SESSION).await;
            let (session, mut callbacks) = connecting.await.expect("task").expect("connect");
            let pending = session.start_call(&echo_request("pending"));
            assert!(matches!(recv_frame(&mut connection).await.message, Message::CallRequest(_)));
            for message in messages {
                connection.send(message).await.expect("send");
            }
            // Fatal: no resume, the pending call fails with the reason, the connection is closed.
            let lost = session.closed().await;
            let SessionState::Lost(reason) = lost else {
                panic!("{name}: expected a lost session, got {lost:?}")
            };
            assert!(
                matches!(&reason, FedProError::Protocol(detail) if detail.contains(expected)),
                "{name}: {reason:?}"
            );
            assert_eq!(pending.wait().await, Err(reason.clone()), "{name}");
            assert_eq!(session.call(echo_request("after")).await, Err(reason), "{name}");
            while let Some(callback) = callbacks.next().await {
                drop(callback);
            }
            drain_until_closed(&mut connection).await;
            assert!(
                fake.stays_quiet(Duration::from_millis(60)).await,
                "{name}: no reconnection after a bad message"
            );
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_startup_failures_on_the_federate_side() {
    bounded(async {
        let fake = FakeRti::bind().await;

        // Table 36 failures are reported with their reason.
        for status in
            [NewSessionStatus::OutOfResources, NewSessionStatus::OtherError, NewSessionStatus::Unassigned(3)]
        {
            let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
            let mut connection = fake.accept().await;
            recv_frame(&mut connection).await;
            connection
                .send(encode(0, NO_SESSION_ID, None, Message::NewSessionStatus { status }))
                .await
                .expect("send");
            assert_eq!(connecting.await.expect("task").err(), Some(FedProError::SessionRefused(status)));
            expect_closed(&mut connection).await;
        }

        // Anything else than a well-formed new session status is a bad message.
        let bad_answers = [
            encode(0, SESSION, None, Message::HeartbeatResponse { in_response_to: 0 }),
            encode(0, NO_SESSION_ID, None, Message::NewSessionStatus { status: NewSessionStatus::Success }),
            Bytes::from_static(b"SSH-2.0-OpenSSH_9.6 this is another protocol"),
        ];
        for answer in bad_answers {
            let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
            let mut connection = fake.accept().await;
            recv_frame(&mut connection).await;
            connection.send(answer).await.expect("send");
            assert!(matches!(connecting.await.expect("task").err(), Some(FedProError::Protocol(_))));
        }
        assert!(fake.stays_quiet(Duration::from_millis(60)).await);

        // INIT-3 wait timed out: the request is sent again on the same connection, a limited number of times.
        let mut config = client_config(fake.endpoint());
        config.new_session_timeout = Duration::from_millis(80);
        config.startup_attempts = 2;
        let connecting = tokio::spawn(ClientSession::connect(config.clone()));
        let mut connection = fake.accept().await;
        for expected in [0, 1] {
            let request = recv_frame(&mut connection).await;
            assert_eq!(request.message, Message::NewSession { protocol_version: 1 });
            assert_eq!(request.sequence_number, Some(seq(expected)));
        }
        assert!(matches!(connecting.await.expect("task").err(), Some(FedProError::Timeout(_))));
        expect_closed(&mut connection).await;

        // INIT-3 connection broken: back to INIT-1, a new connection is opened.
        let mut patient = config;
        patient.new_session_timeout = Duration::from_secs(3);
        let connecting = tokio::spawn(ClientSession::connect(patient));
        let mut connection = fake.accept().await;
        recv_frame(&mut connection).await;
        drop(connection);
        let _connection = fake.accept_session(SESSION).await;
        let (session, _callbacks) =
            connecting.await.expect("task").expect("connect on the second connection");
        assert_eq!(session.session_id(), SESSION);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_on_the_federate_side() {
    bounded(async {
        let fake = FakeRti::bind().await;
        // Default FED_INT_HEART of 60 s: no heartbeat disturbs the numbering checked here.
        let mut config = client_config(fake.endpoint());
        config.fed_timeout_heart = Duration::from_millis(500);
        let connecting = tokio::spawn(ClientSession::connect(config));
        let mut connection = fake.accept_session(SESSION).await;
        let (session, _callbacks) = connecting.await.expect("task").expect("connect");
        let mut events = session.subscribe();

        // Three calls; the RTI answers the first one and then the connection breaks.
        let calls: Vec<_> =
            ["a", "b", "c"].iter().map(|name| session.start_call(&echo_request(name))).collect();
        for expected in [1, 2, 3] {
            assert_eq!(recv_frame(&mut connection).await.sequence_number, Some(seq(expected)));
        }
        let response = Message::call_response(seq(1), &echo_response("a"));
        connection.send(encode(1, SESSION, Some(1), response)).await.expect("send");
        let mut calls = calls.into_iter();
        assert_eq!(calls.next().expect("call a").wait().await, Ok(echo_response("a")));
        let broken_at = Instant::now();
        drop(connection);

        // CTRL_RESUME_REQUEST on a new connection: LRR is the response received, OAF the oldest call the
        // federate still holds (the acknowledged one is kept).
        let mut connection = fake.accept().await;
        assert_eq!(events.next().await, Some(SessionState::Reconnecting));
        let request = recv_frame(&mut connection).await;
        let expected = Message::ResumeRequest {
            last_received_rti: Some(seq(1)),
            oldest_available_federate: Some(seq(1)),
        };
        assert_eq!(request.message, expected);
        assert_eq!(request.session_id, SESSION);
        assert_eq!(request.last_received, Some(seq(1)));
        assert!(request.sequence_number.is_some(), "every message has a sequence number");

        // No answer within FED_TIMEOUT_HEART: the request is repeated on the same connection (RESUME-3
        // back to RESUME-2).
        let repeated = recv_frame(&mut connection).await;
        assert_eq!(repeated.message, request.message);
        assert!(broken_at.elapsed() >= Duration::from_millis(500), "repeated before FED_TIMEOUT_HEART");

        // The RTI received "b" but not "c": only "c" is sent again, with its original sequence number.
        // From the status on, FED_TIMEOUT_HEART runs again at the federate: the RTI answers at once and
        // checks afterwards, so that no step of the test waits for anything but a message.
        let status = Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(2)) };
        connection.send(encode(2, SESSION, Some(2), status)).await.expect("send");
        let resent = recv_frame(&mut connection).await;
        let last_message_at = Instant::now();
        let response = Message::call_response(seq(2), &echo_response("b"));
        connection.send(encode(3, SESSION, Some(3), response)).await.expect("send");
        let response = Message::call_response(seq(3), &echo_response("c"));
        connection.send(encode(4, SESSION, Some(3), response)).await.expect("send");
        let Message::CallRequest(payload) = &resent.message else {
            panic!("expected a call, got {resent:?}")
        };
        assert_eq!(decode_call_request(payload), Ok(echo_request("c")));
        assert_eq!(resent.sequence_number, Some(seq(3)));
        assert_eq!(resent.last_received, Some(seq(1)));
        assert_eq!(events.next().await, Some(SessionState::Resumed));
        assert_eq!(calls.next().expect("call b").wait().await, Ok(echo_response("b")));
        assert_eq!(calls.next().expect("call c").wait().await, Ok(echo_response("c")));

        // The RTI falls silent: after FED_TIMEOUT_HEART the federate closes the connection and resumes.
        // Nothing else is sent again before (`expect_closed` fails on any message).
        expect_closed(&mut connection).await;
        assert!(last_message_at.elapsed() >= Duration::from_millis(500), "closed before FED_TIMEOUT_HEART");
        assert_eq!(events.next().await, Some(SessionState::Reconnecting));
        let mut connection = fake.accept().await;
        let request = recv_frame(&mut connection).await;
        let expected = Message::ResumeRequest {
            last_received_rti: Some(seq(4)),
            oldest_available_federate: Some(seq(3)),
        };
        assert_eq!(request.message, expected);

        // This time the RTI refuses: the session is lost with the status of Table 42.
        let pending = session.start_call(&echo_request("d"));
        let status =
            Message::ResumeStatus { status: ResumeStatus::InvalidSession, last_received_federate: None };
        connection.send(encode(0, SESSION, None, status)).await.expect("send");
        let refused = FedProError::ResumeFailed(ResumeStatus::InvalidSession);
        assert_eq!(events.next().await, Some(SessionState::Lost(refused.clone())));
        assert_eq!(pending.wait().await, Err(refused));
        drain_until_closed(&mut connection).await;
        assert!(fake.stays_quiet(Duration::from_millis(100)).await, "no further attempt after a refusal");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_and_termination_errors_on_the_federate_side() {
    bounded(async {
        let fake = FakeRti::bind().await;

        // Anything but CTRL_RESUME_STATUS in RESUME-3 is a bad message.
        let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
        let connection = fake.accept_session(SESSION).await;
        let (session, _callbacks) = connecting.await.expect("task").expect("connect");
        drop(connection);
        let mut connection = fake.accept().await;
        assert!(matches!(recv_frame(&mut connection).await.message, Message::ResumeRequest { .. }));
        connection
            .send(encode(1, SESSION, None, Message::HeartbeatResponse { in_response_to: 1 }))
            .await
            .expect("send");
        let lost = session.closed().await;
        let SessionState::Lost(FedProError::Protocol(detail)) = &lost else {
            panic!("expected a protocol violation, got {lost:?}")
        };
        assert!(detail.contains("CTRL_RESUME_STATUS"), "{detail}");

        // A resume status that reports a federate message the federate never sent.
        let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
        let connection = fake.accept_session(SESSION).await;
        let (session, _callbacks) = connecting.await.expect("task").expect("connect");
        drop(connection);
        let mut connection = fake.accept().await;
        recv_frame(&mut connection).await;
        let status =
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(40)) };
        connection.send(encode(1, SESSION, None, status)).await.expect("send");
        assert!(matches!(session.closed().await, SessionState::Lost(FedProError::Protocol(_))));

        // The RTI never confirms the termination: time-out, the session is over anyway.
        let mut config = client_config(fake.endpoint());
        config.terminate_timeout = Duration::from_millis(100);
        let connecting = tokio::spawn(ClientSession::connect(config));
        let mut connection = fake.accept_session(SESSION).await;
        let (session, _callbacks) = connecting.await.expect("task").expect("connect");
        let result = session.terminate().await;
        let Err(FedProError::Timeout(text)) = &result else { panic!("expected a time-out, got {result:?}") };
        assert!(text.contains("CTRL_SESSION_TERMINATED"), "{text}");
        assert!(matches!(session.state(), SessionState::Lost(FedProError::Timeout(_))));
        assert_eq!(recv_frame(&mut connection).await.message, Message::TerminateSession);
        expect_closed(&mut connection).await;

        // The connection breaks before the confirmation: an error, and no attempt to resume.
        let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
        let mut connection = fake.accept_session(SESSION).await;
        let (session, _callbacks) = connecting.await.expect("task").expect("connect");
        let terminating = tokio::spawn({
            let session = session.clone();
            async move { session.terminate().await }
        });
        assert_eq!(recv_frame(&mut connection).await.message, Message::TerminateSession);
        drop(connection);
        assert!(matches!(terminating.await.expect("task"), Err(FedProError::Transport(_))));
        assert!(matches!(session.state(), SessionState::Lost(FedProError::Transport(_))));
        assert!(fake.stays_quiet(Duration::from_millis(100)).await);
    })
    .await;
}

// Once it has asked for the termination, the federate delivers no callback any more and waits for
// CTRL_SESSION_TERMINATED (12.13.4.3 e), Figure 29, SHUTDOWN-2). A callback request larger than its limit
// is not a bad message (12.13.4.7): it is ignored like the others instead of ending the session before
// the RTI could confirm, which would leave the session to be purged.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callbacks_that_arrive_during_the_termination_are_ignored_even_oversized() {
    bounded(async {
        let fake = FakeRti::bind().await;
        let mut config = client_config(fake.endpoint());
        config.max_message_size = 64 * 1024;
        let connecting = tokio::spawn(ClientSession::connect(config));
        let mut connection = fake.accept_session(SESSION).await;
        let (session, mut callbacks) = connecting.await.expect("task").expect("connect");
        let terminating = tokio::spawn({
            let session = session.clone();
            async move { session.terminate().await }
        });
        assert_eq!(recv_frame(&mut connection).await.message, Message::TerminateSession);
        let large = Message::callback_request(&named_callback(&"x".repeat(200 * 1024)));
        let small = Message::callback_request(&named_callback("small"));
        connection.send(encode(1, SESSION, None, large)).await.expect("send");
        connection.send(encode(2, SESSION, None, small)).await.expect("send");
        connection.send(encode(3, SESSION, None, Message::SessionTerminated)).await.expect("send");
        assert_eq!(terminating.await.expect("task"), Ok(()));
        assert_eq!(session.state(), SessionState::Terminated);
        assert!(callbacks.next().await.is_none(), "no callback is delivered during the termination");
        // Nothing else came from the federate, callback responses included, before it closed.
        expect_closed(&mut connection).await;
        assert!(fake.stays_quiet(Duration::from_millis(100)).await, "no reconnection after a termination");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn sequence_numbers_wrap_around_on_both_sides() {
    bounded(async {
        const MAX: u32 = 0x7fff_ffff;

        // RTI side: the federate numbers its calls MAX-1, MAX, 0, 1.
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        for number in [MAX - 1, MAX, 0, 1] {
            connection.send(call(number, id, &format!("call-{number}"))).await.expect("send");
            let response = recv_frame(&mut connection).await;
            let Message::CallResponse { in_response_to, .. } = &response.message else {
                panic!("expected a call response, got {response:?}")
            };
            assert_eq!(*in_response_to, number);
            assert_eq!(response.last_received, Some(seq(number)));
        }
        // A number from before the wrap is an old one now.
        connection.send(call(MAX, id, "stale")).await.expect("send");
        drain_until_closed(&mut connection).await;
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;
        let reason = server.service.close_reasons().remove(0);
        let expected = "not newer than the last received 1";
        assert!(
            matches!(&reason, CloseReason::Lost(LossCause::BadMessage(detail)) if detail.contains(expected)),
            "{reason:?}"
        );
        assert_eq!(server.service.calls().len(), 4);
        server.stop().await;

        // Federate side: the RTI numbers its callbacks MAX, 0, 1.
        let fake = FakeRti::bind().await;
        let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
        let mut connection = fake.accept_session(SESSION).await;
        let (session, mut callbacks) = connecting.await.expect("task").expect("connect");
        for (index, number) in [MAX, 0, 1].into_iter().enumerate() {
            let callback = Message::callback_request(&named_callback(&format!("cb-{number}")));
            connection.send(encode(number, SESSION, None, callback)).await.expect("send");
            let delivered = callbacks.next().await.expect("callback");
            assert_eq!(callback_name(&delivered.request), format!("cb-{number}"));
            delivered.succeed();
            let response = recv_frame(&mut connection).await;
            let Message::CallbackResponse { in_response_to, .. } = &response.message else {
                panic!("expected a callback response, got {response:?}")
            };
            assert_eq!(*in_response_to, number);
            assert_eq!(response.last_received, Some(seq(number)));
            assert_eq!(response.sequence_number, Some(seq(index as u32 + 1)));
        }
        let stale = Message::callback_request(&named_callback("stale"));
        connection.send(encode(MAX, SESSION, None, stale)).await.expect("send");
        let lost = session.closed().await;
        let SessionState::Lost(FedProError::Protocol(detail)) = &lost else {
            panic!("expected a protocol violation, got {lost:?}")
        };
        assert!(detail.contains(expected), "{detail}");
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_callback_response_tells_the_service_which_callback_request_it_answers() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;

        connection.send(call(1, id, "burst:4")).await.expect("send");
        let response = recv_frame(&mut connection).await;
        assert!(matches!(response.message, Message::CallResponse { in_response_to: 1, .. }), "{response:?}");
        let mut requests = Vec::new();
        for _ in 0..4 {
            let frame = recv_frame(&mut connection).await;
            assert!(matches!(frame.message, Message::CallbackRequest(_)), "{frame:?}");
            requests.push(frame.sequence_number.expect("sequence number"));
        }
        let answer = |number: u32, to: SequenceNumber, failure: Option<&str>| {
            use microrti_proto::callback_response::CallbackResponse as Outcome;
            let outcome = match failure {
                None => Outcome::CallbackSucceeded(microrti_proto::CallbackSucceeded {}),
                Some(name) => Outcome::CallbackFailed(microrti_proto::ExceptionData {
                    exception_name: name.to_owned(),
                    details: String::new(),
                }),
            };
            let response = microrti_proto::CallbackResponse { callback_response: Some(outcome) };
            encode(number, id, None, Message::callback_response(to, &response))
        };
        // The second request is answered first: the first one is skipped for good, and its late answer
        // is ignored. The position is that of the request, whatever the order of the answers.
        connection.send(answer(2, requests[1], Some("second"))).await.expect("send");
        connection.send(answer(3, requests[0], Some("late"))).await.expect("send");
        connection.send(answer(4, requests[3], Some("fourth"))).await.expect("send");
        wait_until("the callback responses", || server.service.callback_response_count() == 2).await;
        // A heartbeat proves that the session survived and that nothing else is on its way.
        connection.send(encode(5, id, None, Message::Heartbeat)).await.expect("send");
        let alive = recv_frame(&mut connection).await;
        assert_eq!(alive.message, Message::HeartbeatResponse { in_response_to: 5 });
        {
            let recorded = server.service.recorded();
            assert_eq!(recorded.callback_positions, [1, 3]);
            assert_eq!(recorded.events[recorded.events.len() - 2..], ["answer:second", "answer:fourth"]);
        }
        server.stop().await;
    })
    .await;
}
