//! What the RTI side tells its operator through `ServerHandle`: the statistics of each session, the
//! configuration given at Connect, the termination of a session by the operator, and the events of the
//! session layer (inactive and resumed sessions, failed TLS handshakes, protocol errors, refusals).

use crate::common;

use std::time::{Duration, SystemTime};

use bytes::Bytes;
use common::*;
use microrti_fedpro::frame::{
    Frame, Message, NO_SESSION_ID, NewSessionStatus, PROTOCOL_VERSION, ResumeStatus,
};
use microrti_fedpro::{
    ClientSession, CloseReason, Endpoint, FedProError, InactiveCause, ListenerConfig, LossCause, Refusal,
    SequenceNumber, ServerConfig, SessionEvent, SessionEventKind, SessionId, SessionInfo, SessionPhase,
    SessionState, TransportKind,
};
use microrti_proto::{
    CallRequest, CallbackResponse, CallbackSucceeded, ConnectRequest,
    ConnectWithConfigurationAndCredentialsRequest, Credentials, RtiConfiguration, call_request,
    callback_response,
};
use tokio::sync::broadcast;

fn seq(value: u32) -> SequenceNumber {
    SequenceNumber::new(value).expect("valid sequence number")
}

/// What the only session of the server looks like now.
fn only_info(server: &TestServer) -> SessionInfo {
    let infos = server.handle.session_infos();
    assert_eq!(infos.len(), 1, "exactly one session expected, got {infos:?}");
    infos.into_iter().next().expect("one session")
}

/// Waits until the only session of the server satisfies `condition`, and returns it.
async fn wait_for_info(
    server: &TestServer,
    what: &str,
    condition: impl Fn(&SessionInfo) -> bool,
) -> SessionInfo {
    wait_until(what, || server.handle.session_infos().first().is_some_and(&condition)).await;
    only_info(server)
}

/// The next session event; panics when none arrives within ten seconds.
async fn next_event(events: &mut broadcast::Receiver<SessionEvent>) -> SessionEvent {
    match tokio::time::timeout(Duration::from_secs(10), events.recv()).await {
        Ok(Ok(event)) => event,
        other => panic!("expected a session event, got {other:?}"),
    }
}

fn succeeded() -> CallbackResponse {
    CallbackResponse {
        callback_response: Some(callback_response::CallbackResponse::CallbackSucceeded(CallbackSucceeded {})),
    }
}

fn resume_request(session_id: u64, last_received_rti: Option<u32>, oldest_available: Option<u32>) -> Bytes {
    let message = Message::ResumeRequest {
        last_received_rti: last_received_rti.map(seq),
        oldest_available_federate: oldest_available.map(seq),
    };
    Frame::new(seq(1), session_id, last_received_rti.map(seq), message).encode().expect("encodable")
}

/// Sends a message on a raw connection and returns its size.
async fn send(stream: &mut microrti_fedpro::transport::MessageStream, message: Bytes) -> u64 {
    let size = message.len() as u64;
    stream.send(message).await.expect("send");
    size
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn counters_match_a_known_exchange_exactly() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let mut stream = raw_connect(server.addr()).await;
        let new_session =
            encode(0, NO_SESSION_ID, None, Message::NewSession { protocol_version: PROTOCOL_VERSION });
        let mut from_federate = send(&mut stream, new_session).await;
        let status = recv_frame(&mut stream).await;
        assert_eq!(status.message, Message::NewSessionStatus { status: NewSessionStatus::Success });
        let mut from_rti = status.encoded_len() as u64;
        let id = status.session_id;

        let opened = only_info(&server);
        assert_eq!(opened.id, SessionId::new(id).expect("non-zero"));
        assert_eq!(opened.transport, TransportKind::Tcp);
        assert_eq!(opened.local, Some(server.addr()));
        assert_eq!(opened.peer, stream.local_addr());
        assert_eq!(opened.phase, SessionPhase::Active);
        assert_eq!(opened.configuration, None);
        assert!(opened.opened_at <= SystemTime::now());

        // A call and its response.
        from_federate +=
            send(&mut stream, encode(1, id, None, Message::call_request(&echo_request("one")))).await;
        let response = recv_frame(&mut stream).await;
        assert!(matches!(response.message, Message::CallResponse { .. }), "{response:?}");
        from_rti += response.encoded_len() as u64;

        // A heartbeat and its response.
        from_federate += send(&mut stream, encode(2, id, None, Message::Heartbeat)).await;
        let answer = recv_frame(&mut stream).await;
        assert_eq!(answer.message, Message::HeartbeatResponse { in_response_to: 2 });
        from_rti += answer.encoded_len() as u64;

        // A call that issues a callback: its response, then the callback request.
        from_federate +=
            send(&mut stream, encode(3, id, None, Message::call_request(&reserve_request("X")))).await;
        let response = recv_frame(&mut stream).await;
        assert!(matches!(response.message, Message::CallResponse { .. }), "{response:?}");
        from_rti += response.encoded_len() as u64;
        let callback = recv_frame(&mut stream).await;
        assert!(matches!(callback.message, Message::CallbackRequest(_)), "{callback:?}");
        from_rti += callback.encoded_len() as u64;
        let pending = wait_for_info(&server, "the callback to await its response", |info| {
            info.queue.callbacks_awaiting_response == 1
        })
        .await;
        assert_eq!(pending.counters.callbacks, 1);
        assert_eq!(pending.callback_response_time.count, 0);

        // Its response.
        let number = callback.sequence_number.expect("numbered");
        let reply = encode(4, id, None, Message::callback_response(number, &succeeded()));
        from_federate += send(&mut stream, reply).await;
        let info = wait_for_info(&server, "the whole exchange to be counted", |info| {
            info.counters.callback_responses == 1 && info.counters.messages_sent == 5
        })
        .await;

        let counters = info.counters;
        assert_eq!(counters.messages_received, 5, "new session, two calls, heartbeat, callback response");
        assert_eq!(counters.bytes_received, from_federate);
        assert_eq!(counters.messages_sent, 5, "status, two responses, heartbeat response, callback");
        assert_eq!(counters.bytes_sent, from_rti);
        assert_eq!(counters.heartbeats_received, 1);
        assert_eq!(counters.heartbeat_responses_sent, 1);
        assert_eq!(counters.resumes, 0);
        assert_eq!(counters.calls, 2);
        assert_eq!(counters.callbacks, 1);
        assert_eq!(counters.callback_responses, 1);
        assert_eq!(info.queue.callbacks_waiting, 0);
        assert_eq!(info.queue.messages_unwritten, 0);
        assert_eq!(info.queue.bytes_unwritten, 0);
        assert_eq!(info.queue.callbacks_awaiting_response, 0);
        assert_eq!(info.callback_response_time.count, 1);
        assert_eq!(info.queue_time.count, 1);
        assert!(info.last_activity_at > info.opened_at);
        assert!(info.last_activity_at <= SystemTime::now());
        assert_eq!(info.phase, SessionPhase::Active);
        wait_until("the service to get the callback response", || {
            server.service.callback_response_count() == 1
        })
        .await;
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_configuration_of_the_last_connect_call_is_kept_without_the_credential_data() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (session, _callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        assert_eq!(only_info(&server).configuration, None);

        let call = ConnectWithConfigurationAndCredentialsRequest {
            rti_configuration: Some(RtiConfiguration {
                configuration_name: "lab".to_owned(),
                rti_address: "tcp://rti.example:15164".to_owned(),
                additional_settings: "FED_INT_HEART=5\nCOLOUR=blue".to_owned(),
            }),
            credentials: Some(Credentials {
                r#type: "HLAplainTextPassword".to_owned(),
                data: Bytes::from_static(b"open sesame"),
            }),
        };
        let request = CallRequest {
            call_request: Some(call_request::CallRequest::ConnectWithConfigurationAndCredentialsRequest(
                call,
            )),
        };
        // The test service refuses the call: the configuration is kept whatever the outcome.
        let response = session.call(request).await.expect("answered");
        assert!(exception_of(&response).is_some());
        let configuration = only_info(&server).configuration.expect("kept");
        assert_eq!(configuration.configuration_name, "lab");
        assert_eq!(configuration.rti_address, "tcp://rti.example:15164");
        assert_eq!(configuration.additional_settings, "FED_INT_HEART=5\nCOLOUR=blue");
        assert_eq!(configuration.credentials_type.as_deref(), Some("HLAplainTextPassword"));
        assert!(!format!("{:?}", only_info(&server)).contains("open sesame"));

        // Another call leaves it; the next Connect replaces it.
        session.call(echo_request("other")).await.expect("answered");
        assert_eq!(only_info(&server).configuration.as_ref(), Some(&configuration));
        let plain =
            CallRequest { call_request: Some(call_request::CallRequest::ConnectRequest(ConnectRequest {})) };
        session.call(plain).await.expect("answered");
        let replaced = only_info(&server).configuration.expect("kept");
        assert_eq!(replaced.configuration_name, "");
        assert_eq!(replaced.rti_address, "");
        assert_eq!(replaced.additional_settings, "");
        assert_eq!(replaced.credentials_type, None);

        session.terminate().await.expect("terminate");
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn callback_response_and_queue_times_are_measured() {
    bounded(async {
        // Lower bounds only: a loaded machine makes the durations longer, never shorter.
        const DELAY: Duration = Duration::from_millis(50);
        let server = TestServer::start(tcp_server_config()).await;
        let (session, mut callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        let answering = tokio::spawn(async move {
            while let Some(callback) = callbacks.next().await {
                tokio::time::sleep(DELAY).await;
                callback.succeed();
            }
        });

        // A callback pushed while a call of the session executes waits for the response of the call.
        let held = tokio::spawn({
            let session = session.clone();
            async move { session.call(echo_request("gate")).await }
        });
        wait_until("the held call to reach the service", || server.service.calls() == ["gate"]).await;
        server.service.only_sender().send(named_callback("waited")).expect("session open");
        let waiting = only_info(&server);
        assert_eq!(waiting.queue.callbacks_waiting, 1);
        assert_eq!(waiting.counters.callbacks, 0);
        tokio::time::sleep(DELAY).await;
        server.service.open_gate();
        assert_eq!(held.await.expect("task"), Ok(echo_response("gate")));

        let info = wait_for_info(&server, "the callback to be answered", |info| {
            info.counters.callback_responses == 1 && info.queue_time.count == 1
        })
        .await;
        assert!(info.queue_time.max >= DELAY, "queue time {:?}", info.queue_time);
        assert_eq!(info.queue_time.total, info.queue_time.max);
        assert_eq!(info.callback_response_time.count, 1);
        assert!(info.callback_response_time.max >= DELAY, "response time {:?}", info.callback_response_time);
        assert_eq!(info.callback_response_time.mean(), Some(info.callback_response_time.max));
        assert_eq!(info.queue.callbacks_waiting, 0);
        assert_eq!(info.queue.callbacks_awaiting_response, 0);

        // The peaks since the previous reading, then nothing new.
        let peaks = server.handle.take_peaks();
        assert_eq!(peaks.len(), 1);
        assert_eq!(peaks[0].session, info.id);
        assert_eq!(peaks[0].callback_response_time, info.callback_response_time.max);
        assert_eq!(peaks[0].queue_time, info.queue_time.max);
        let again = server.handle.take_peaks();
        assert_eq!((again[0].callback_response_time, again[0].queue_time), (Duration::ZERO, Duration::ZERO));
        assert_eq!(only_info(&server).callback_response_time.max, info.callback_response_time.max);

        session.terminate().await.expect("terminate");
        answering.abort();
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_outbound_queue_of_a_federate_that_does_not_read_is_measured() {
    bounded(async {
        // More than the socket buffers of both sides hold on the systems the tests run on.
        const SIZE: usize = 512 * 1024;
        const COUNT: u64 = 64;
        let server = TestServer::start(tcp_server_config()).await;
        let (mut stream, _) = raw_session(server.addr()).await;
        wait_until("the service to know the session", || server.service.recorded().opened.len() == 1).await;
        let sender = server.service.only_sender();
        let name = "x".repeat(SIZE);
        let frame_size =
            Frame::new(seq(1), 1, None, Message::callback_request(&named_callback(&name))).encoded_len();
        for _ in 0..COUNT {
            sender.send(named_callback(&name)).expect("session open");
        }

        // The federate reads nothing: the writer of the connection stops, the rest waits in its queue.
        let stuck = wait_for_info(&server, "the writer to stop with callbacks in its queue", |info| {
            let queue = &info.queue;
            info.counters.callbacks == COUNT
                && queue.messages_unwritten > 0
                && queue.callbacks_waiting == queue.messages_unwritten
                && queue.bytes_unwritten == queue.messages_unwritten * frame_size as u64
        })
        .await;
        assert!(stuck.queue.messages_unwritten < COUNT + 1);
        assert_eq!(stuck.queue.callbacks_awaiting_response, COUNT);

        // Once the federate reads, the queue empties.
        for _ in 0..COUNT {
            let frame = recv_frame(&mut stream).await;
            assert!(matches!(frame.message, Message::CallbackRequest(_)), "{:?}", frame.message_type());
        }
        let drained =
            wait_for_info(&server, "the queue to empty", |info| info.queue_time.count == COUNT).await;
        assert_eq!(drained.queue.messages_unwritten, 0);
        assert_eq!(drained.queue.bytes_unwritten, 0);
        assert_eq!(drained.queue.callbacks_waiting, 0);
        assert_eq!(drained.counters.messages_sent, COUNT + 1, "the callbacks after the session status");
        assert!(drained.counters.bytes_sent > COUNT * frame_size as u64);
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminate_ends_a_connected_session_as_a_purge_would() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (session, _callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        assert_eq!(session.call(echo_request("before")).await, Ok(echo_response("before")));
        let id = only_info(&server).id;
        assert!(
            server.handle.terminate(SessionId::new(id.get() ^ 1).expect("non-zero")).is_none(),
            "unknown"
        );

        let ended = server.handle.terminate(id).expect("the session exists");
        tokio::time::timeout(Duration::from_secs(10), ended).await.expect("the session to end");
        assert_eq!(server.service.closed(), vec![(id, CloseReason::Lost(LossCause::ClosedByRti))]);
        assert!(server.handle.session_infos().is_empty());
        assert_eq!(server.handle.session_info(id), None);
        assert_eq!(server.handle.session_count(), 0);
        assert!(server.handle.terminate(id).is_none(), "gone");

        // The federate learns it when it tries to resume.
        let expected = FedProError::ResumeFailed(ResumeStatus::InvalidSession);
        assert_eq!(session.closed().await, SessionState::Lost(expected.clone()));
        assert_eq!(session.call(echo_request("after")).await, Err(expected));
        assert!(server.service.violations().is_empty(), "{:?}", server.service.violations());
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminate_lets_the_call_being_executed_end_before_the_service_is_told() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (session, _callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        let held = tokio::spawn({
            let session = session.clone();
            async move { session.call(echo_request("gate")).await }
        });
        wait_until("the held call to reach the service", || server.service.calls() == ["gate"]).await;
        let id = only_info(&server).id;
        let ended = server.handle.terminate(id).expect("the session exists");

        // The session has ended, but the service still executes its call: it is closing.
        let closing =
            wait_for_info(&server, "the session to close", |info| info.phase == SessionPhase::Closing).await;
        assert_eq!(closing.id, id);
        assert_eq!(server.handle.session_count(), 0);
        assert!(server.handle.sessions().is_empty());
        assert!(server.handle.terminate(id).is_none(), "already ended");
        assert!(server.service.closed().is_empty(), "told after the call");

        server.service.open_gate();
        tokio::time::timeout(Duration::from_secs(10), ended).await.expect("the session to end");
        assert_eq!(server.service.closed(), vec![(id, CloseReason::Lost(LossCause::ClosedByRti))]);
        assert!(server.service.violations().is_empty(), "{:?}", server.service.violations());
        assert!(server.handle.session_infos().is_empty());
        assert!(held.await.expect("task").is_err(), "the response is not sent");
        server.stop().await;
    })
    .await;
}

/// A federate that resumes on a new connection while the RTI still holds the previous one had given that one
/// up: the events report the session inactive, on the previous connection, before the resume on the new one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_resume_while_the_previous_connection_looks_alive_reports_the_session_inactive_first() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let mut events = server.handle.subscribe_events();
        let (first, id) = raw_session(server.addr()).await;
        let mut second = raw_connect(server.addr()).await;
        second.send(resume_request(id, None, None)).await.expect("send");

        let event = next_event(&mut events).await;
        assert_eq!(event.session, SessionId::new(id));
        assert_eq!(event.peer, first.local_addr(), "the previous connection");
        assert!(
            matches!(&event.kind, SessionEventKind::Inactive { cause: InactiveCause::Replaced, .. }),
            "{event:?}"
        );
        assert!(event.to_string().contains("new connection"), "{event}");
        let event = next_event(&mut events).await;
        assert_eq!(event.session, SessionId::new(id));
        assert_eq!(event.peer, second.local_addr(), "the new connection");
        assert!(matches!(event.kind, SessionEventKind::Resumed { .. }), "{event:?}");
        let resumed =
            wait_for_info(&server, "the resume to be counted", |info| info.counters.resumes == 1).await;
        assert_eq!(resumed.phase, SessionPhase::Active);

        // The previous connection, closed now, reports nothing more.
        drop(first);
        drop(second);
        let event = next_event(&mut events).await;
        assert!(
            matches!(
                &event.kind,
                SessionEventKind::Inactive { cause: InactiveCause::ConnectionClosed(_), .. }
            ),
            "only the new connection closing is reported: {event:?}"
        );
        assert_eq!(event.peer, resumed.peer, "{event:?}");
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_session_that_becomes_inactive_and_resumes_is_reported_and_can_be_terminated() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let mut events = server.handle.subscribe_events();
        let proxy = Proxy::start(server.addr()).await;
        let (session, _callbacks) =
            ClientSession::connect(client_config(proxy.endpoint())).await.expect("connect");
        assert_eq!(session.call(echo_request("before")).await, Ok(echo_response("before")));
        let id = only_info(&server).id;

        // The connection breaks and the federate cannot reconnect yet.
        proxy.block(true);
        proxy.kill_connections();
        let event = next_event(&mut events).await;
        assert_eq!(event.session, Some(id));
        assert_eq!(event.transport, TransportKind::Tcp);
        assert!(event.peer.is_some());
        assert!(
            matches!(
                &event.kind,
                SessionEventKind::Inactive { cause: InactiveCause::ConnectionClosed(_), .. }
            ),
            "{event:?}"
        );
        let inactive = only_info(&server);
        assert_eq!(inactive.phase, SessionPhase::Inactive);
        assert_eq!(inactive.queue.messages_unwritten, 0);

        // It resumes.
        proxy.block(false);
        let event = next_event(&mut events).await;
        assert_eq!(event.session, Some(id));
        assert!(matches!(event.kind, SessionEventKind::Resumed { .. }), "{event:?}");
        assert!(event.to_string().contains("resumed"), "{event}");
        let resumed =
            wait_for_info(&server, "the resume to be counted", |info| info.counters.resumes == 1).await;
        assert_eq!(resumed.phase, SessionPhase::Active);
        assert_eq!(session.call(echo_request("after")).await, Ok(echo_response("after")));

        // Inactive again, then terminated without a connection.
        proxy.block(true);
        proxy.kill_connections();
        let event = next_event(&mut events).await;
        assert!(matches!(event.kind, SessionEventKind::Inactive { .. }), "{event:?}");
        let ended = server.handle.terminate(id).expect("the session exists");
        tokio::time::timeout(Duration::from_secs(10), ended).await.expect("the session to end");
        assert_eq!(server.service.closed(), vec![(id, CloseReason::Lost(LossCause::ClosedByRti))]);
        assert!(events.try_recv().is_err(), "no other event: {:?}", events.try_recv());
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_session_is_reported_inactive_after_the_heartbeat_timeout() {
    bounded(async {
        let mut config = tcp_server_config();
        config.rti_timeout_heart = Duration::from_millis(300);
        let server = TestServer::start(config).await;
        let mut events = server.handle.subscribe_events();
        let (stream, id) = raw_session(server.addr()).await;

        let event = next_event(&mut events).await;
        assert_eq!(event.session, SessionId::new(id));
        assert_eq!(event.peer, stream.local_addr());
        match event.kind {
            SessionEventKind::Inactive { silent, cause: InactiveCause::HeartbeatTimeout } => {
                assert!(silent >= Duration::from_millis(300), "silent for {silent:?}");
            }
            other => panic!("expected a heartbeat timeout, got {other:?}"),
        }
        assert_eq!(only_info(&server).phase, SessionPhase::Inactive);
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_tls_handshake_is_reported() {
    bounded(async {
        let certificate = TestCertificate::generate();
        let mut config = ServerConfig::new(vec![ListenerConfig::tls(loopback(), certificate.server_tls())]);
        config.handshake_timeout = Duration::from_secs(3);
        let server = TestServer::start(config).await;
        let mut events = server.handle.subscribe_events();

        // A federate that speaks plain TCP to the TLS listener.
        let mut stream = raw_connect(server.addr()).await;
        let new_session =
            encode(0, NO_SESSION_ID, None, Message::NewSession { protocol_version: PROTOCOL_VERSION });
        stream.send(new_session).await.expect("send");
        let event = next_event(&mut events).await;
        assert_eq!(event.session, None);
        assert_eq!(event.peer, stream.local_addr());
        assert_eq!(event.transport, TransportKind::Tls);
        assert!(
            matches!(&event.kind, SessionEventKind::TlsHandshakeFailed { error } if !error.is_empty()),
            "{event:?}"
        );
        assert!(server.handle.session_infos().is_empty());
        server.stop().await;
    })
    .await;
}

/// Connections that stall in their TLS handshake never make a federate wait, even one of the same address:
/// beyond the bound of the address the oldest are dropped, the operator is told once, and the sessions
/// already open do not count.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stalled_tls_connections_push_out_one_another_and_no_federate_waits() {
    const LIMIT: usize = 8;
    const STALLED: usize = 100;
    bounded(async {
        let certificate = TestCertificate::generate();
        let tls = certificate.server_tls();
        let mut config =
            ServerConfig::new(vec![ListenerConfig::tls(loopback(), tls.clone()), ListenerConfig::wss(loopback(), tls)]);
        // Longer than the test: nothing goes for want of time.
        config.handshake_timeout = Duration::from_secs(600);
        config.tls_handshakes_per_address = LIMIT;
        let server = TestServer::start(config).await;
        let mut events = server.handle.subscribe_events();
        let (tls_port, wss_port) = (server.addrs[0].port(), server.addrs[1].port());
        let connect = |secure_websocket: bool| {
            let trusted = certificate.trusted();
            let endpoint = if secure_websocket {
                Endpoint::wss("127.0.0.1", wss_port, trusted)
            } else {
                Endpoint::tls("127.0.0.1", tls_port, trusted)
            };
            async move { ClientSession::connect(client_config(endpoint)).await.expect("a federate is served") }
        };
        // More sessions than the bound: they are past their handshakes.
        let mut sessions = Vec::new();
        for number in 0..LIMIT + 2 {
            sessions.push(connect(number % 2 == 0).await);
        }

        let mut stalled = Vec::new();
        for number in 0..STALLED {
            let addr = server.addrs[number % 2];
            stalled.push(tokio::net::TcpStream::connect(addr).await.expect("connect"));
            if number % 20 == 19 {
                sessions.push(connect(number % 40 == 19).await);
            }
        }
        // The connections of the bound are left, or fewer: a federate took places for its handshake.
        let mut closed = 0;
        while closed < STALLED - LIMIT {
            closed = 0;
            for stream in &stalled {
                let end = stream.try_read(&mut [0; 16]);
                closed += usize::from(!matches!(end, Err(ref error) if error.kind() == std::io::ErrorKind::WouldBlock));
            }
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        assert!(closed < STALLED, "the newest connections are left alone");

        let event = next_event(&mut events).await;
        assert!(
            matches!(&event.kind, SessionEventKind::TlsHandshakeFailed { error } if error.contains("more than 8 connections")),
            "{event:?}"
        );
        for (session, _callbacks) in &sessions {
            let answer = session.call(echo_request("still there")).await.expect("the session goes on");
            assert_eq!(echoed(&answer), "still there");
        }
        assert!(events.try_recv().is_err(), "told once a minute for one address");
        drop(sessions);
        server.stop().await;
    })
    .await;
}

/// A ClientHello followed, in the same segment, by a record rustls refuses is a failed handshake, reported
/// at once: the RTI does not wait for more bytes until the time limit of the handshake.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bad_record_after_the_client_hello_is_reported_at_once() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    bounded(async {
        let certificate = TestCertificate::generate();
        let mut config = ServerConfig::new(vec![ListenerConfig::tls(loopback(), certificate.server_tls())]);
        // Longer than the wait for the event, and than the bound of the test.
        config.handshake_timeout = Duration::from_secs(60);
        let server = TestServer::start(config).await;
        let mut events = server.handle.subscribe_events();

        let client = rustls::ClientConfig::builder_with_provider(std::sync::Arc::new(ring_provider()))
            .with_protocol_versions(&[&rustls::version::TLS13])
            .expect("protocol versions")
            .with_root_certificates(rustls::RootCertStore::empty())
            .with_no_client_auth();
        let name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");
        let mut hello = Vec::new();
        rustls::ClientConnection::new(std::sync::Arc::new(client), name)
            .expect("client")
            .write_tls(&mut hello)
            .expect("ClientHello");
        // A record of a content type that does not exist.
        hello.extend_from_slice(&[0xff, 3, 3, 0, 1, 0]);
        let mut stream = tokio::net::TcpStream::connect(server.addr()).await.expect("connect");
        stream.write_all(&hello).await.expect("send");

        let event = next_event(&mut events).await;
        assert_eq!(event.peer, stream.local_addr().ok());
        assert!(
            matches!(&event.kind, SessionEventKind::TlsHandshakeFailed { error } if !error.is_empty()),
            "{event:?}"
        );
        let closed = tokio::time::timeout(Duration::from_secs(10), stream.read_to_end(&mut Vec::new())).await;
        assert!(closed.is_ok(), "the RTI still holds the connection");
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn protocol_errors_are_reported_with_and_without_a_session() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let mut events = server.handle.subscribe_events();

        // Before a session: a message that cannot open one, then bytes that are no message at all.
        let mut stream = raw_connect(server.addr()).await;
        stream.send(encode(0, NO_SESSION_ID, None, Message::Heartbeat)).await.expect("send");
        let event = next_event(&mut events).await;
        assert_eq!((event.session, event.peer), (None, stream.local_addr()));
        assert!(
            matches!(&event.kind, SessionEventKind::ProtocolError { error } if error.contains("CTRL_HEARTBEAT")),
            "{event:?}"
        );
        let mut stream = raw_connect(server.addr()).await;
        stream.send(Bytes::from_static(&[0; 24])).await.expect("send");
        let event = next_event(&mut events).await;
        assert_eq!(event.session, None);
        assert!(matches!(event.kind, SessionEventKind::ProtocolError { .. }), "{event:?}");

        // In a session: a bad message (12.13.4.7) ends it.
        let (mut stream, id) = raw_session(server.addr()).await;
        stream.send(encode(1, id ^ 1, None, Message::Heartbeat)).await.expect("send");
        let event = next_event(&mut events).await;
        assert_eq!(event.session, SessionId::new(id));
        assert!(
            matches!(&event.kind, SessionEventKind::ProtocolError { error } if error.contains("session id")),
            "{event:?}"
        );
        wait_until("the service to be told", || server.service.closed().len() == 1).await;
        assert!(matches!(&server.service.close_reasons()[0], CloseReason::Lost(LossCause::BadMessage(_))));
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn refused_requests_are_reported() {
    bounded(async {
        let mut config = tcp_server_config();
        config.max_sessions = 1;
        let server = TestServer::start(config).await;
        let mut events = server.handle.subscribe_events();
        let refused = |event: &SessionEvent| match event.kind {
            SessionEventKind::Refused(refusal) => refusal,
            ref other => panic!("expected a refusal, got {other:?}"),
        };

        // An unsupported protocol version.
        let mut stream = raw_connect(server.addr()).await;
        stream
            .send(encode(0, NO_SESSION_ID, None, Message::NewSession { protocol_version: 2 }))
            .await
            .expect("send");
        let event = next_event(&mut events).await;
        assert_eq!(event.session, None);
        let expected =
            Refusal::NewSession { status: NewSessionStatus::UnsupportedProtocolVersion, protocol_version: 2 };
        assert_eq!(refused(&event), expected);
        assert!(event.to_string().contains("protocol version 2"), "{event}");

        // A second session beyond the limit.
        let (mut first, id) = raw_session(server.addr()).await;
        let mut stream = raw_connect(server.addr()).await;
        let new_session =
            encode(0, NO_SESSION_ID, None, Message::NewSession { protocol_version: PROTOCOL_VERSION });
        stream.send(new_session).await.expect("send");
        let event = next_event(&mut events).await;
        let expected = Refusal::NewSession {
            status: NewSessionStatus::OutOfResources,
            protocol_version: PROTOCOL_VERSION,
        };
        assert_eq!(refused(&event), expected);

        // A resume of a session that does not exist.
        let unknown = id ^ 1;
        let mut stream = raw_connect(server.addr()).await;
        stream.send(resume_request(unknown, None, None)).await.expect("send");
        let event = next_event(&mut events).await;
        assert_eq!(event.session, SessionId::new(unknown));
        assert_eq!(refused(&event), Refusal::Resume { status: ResumeStatus::InvalidSession });

        // A resume the session cannot honour: the federate no longer holds what the RTI has not received.
        for number in 1..=2 {
            let call = encode(number, id, None, Message::call_request(&echo_request("call")));
            first.send(call).await.expect("send");
            recv_frame(&mut first).await;
        }
        drop(first);
        let event = next_event(&mut events).await;
        assert!(matches!(event.kind, SessionEventKind::Inactive { .. }), "{event:?}");
        let mut stream = raw_connect(server.addr()).await;
        stream.send(resume_request(id, None, Some(10))).await.expect("send");
        let event = next_event(&mut events).await;
        assert_eq!(event.session, SessionId::new(id));
        assert_eq!(event.peer, stream.local_addr());
        assert_eq!(refused(&event), Refusal::Resume { status: ResumeStatus::NotEnoughBufferedMessages });
        wait_until("the service to be told", || server.service.closed().len() == 1).await;
        let reason = CloseReason::Lost(LossCause::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages));
        assert_eq!(server.service.close_reasons(), vec![reason]);
        server.stop().await;
    })
    .await;
}
