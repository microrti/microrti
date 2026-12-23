//! Fault tolerance (IEEE 1516.1-2025, 12.13.4.4): session resume after a connection fault, refused
//! resumes, purge of inactive sessions and the reconnection time limit.

use crate::common;

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use common::*;
use microrti_fedpro::frame::{Frame, Message, ResumeStatus, decode_callback_request};
use microrti_fedpro::{ClientSession, CloseReason, FedProError, LossCause, SequenceNumber, SessionState};

fn seq(value: u32) -> SequenceNumber {
    SequenceNumber::new(value).expect("valid sequence number")
}

fn resume_request(
    sequence_number: Option<u32>,
    session_id: u64,
    last_received: Option<u32>,
    oldest: Option<u32>,
) -> bytes::Bytes {
    Frame {
        sequence_number: sequence_number.map(seq),
        session_id,
        last_received: last_received.map(seq),
        message: Message::ResumeRequest {
            last_received_rti: last_received.map(seq),
            oldest_available_federate: oldest.map(seq),
        },
    }
    .encode()
    .expect("encodable")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_after_the_connection_is_killed_in_the_middle_of_traffic() {
    bounded(async {
        const CALLS: usize = 1000;
        const CALLBACKS: usize = 1000;
        let server = TestServer::start(tcp_server_config()).await;
        let proxy = Proxy::start(server.addr()).await;
        let (session, callbacks) =
            ClientSession::connect(client_config(proxy.endpoint())).await.expect("connect");
        let mut events = session.subscribe();
        let (names, _consumer) = answer_callbacks(callbacks);
        wait_until("the session to be opened", || server.service.recorded().opened.len() == 1).await;
        let sender = server.service.only_sender();
        // Each kill comes when both directions have passed a threshold. The traffic may go on, but stops
        // HOLD messages further until that kill is done: the kill cannot come after the end of the
        // traffic, however the threads are scheduled.
        const HOLD: usize = 200;
        let thresholds = [100, 400];
        let (killed, kills) = tokio::sync::watch::channel(0_usize);
        let barrier = move |index: usize| {
            let mut kills = kills.clone();
            async move {
                if let Some(kill) = thresholds.iter().position(|threshold| index == threshold + HOLD) {
                    kills.wait_for(|done| *done > kill).await.expect("the test kills the connection");
                }
            }
        };

        // Federate to RTI: calls, up to 16 in flight, paced so that the traffic lasts a while.
        let caller = {
            let session = session.clone();
            let barrier = barrier.clone();
            tokio::spawn(async move {
                let mut in_flight = VecDeque::new();
                for index in 0..CALLS {
                    barrier(index).await;
                    in_flight.push_back((index, session.start_call(&echo_request(&format!("call-{index}")))));
                    if in_flight.len() >= 16 {
                        let (sent, call) = in_flight.pop_front().expect("in flight");
                        assert_eq!(call.wait().await, Ok(echo_response(&format!("call-{sent}"))));
                    }
                    if index % 2 == 0 {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                }
                for (sent, call) in in_flight {
                    assert_eq!(call.wait().await, Ok(echo_response(&format!("call-{sent}"))));
                }
            })
        };
        // RTI to federate: callbacks pushed at any time.
        let pusher = tokio::spawn(async move {
            for index in 0..CALLBACKS {
                barrier(index).await;
                sender.send(named_callback(&format!("cb-{index}"))).expect("session open");
                if index % 2 == 0 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
        });

        // Kill the connection twice while messages travel in both directions.
        for threshold in thresholds {
            wait_until("traffic in both directions", || {
                server.service.calls().len() >= threshold && names.lock().unwrap().len() >= threshold
            })
            .await;
            assert!(
                server.service.calls().len() < CALLS && names.lock().unwrap().len() < CALLBACKS,
                "killed too late"
            );
            proxy.kill_connections();
            killed.send_modify(|done| *done += 1);
            assert_eq!(events.next().await, Some(SessionState::Reconnecting));
            assert_eq!(events.next().await, Some(SessionState::Resumed));
        }

        caller.await.expect("every call got its own response");
        pusher.await.expect("pusher");
        wait_until("all callbacks", || names.lock().unwrap().len() >= CALLBACKS).await;
        wait_until("all callback responses", || server.service.callback_response_count() >= CALLBACKS).await;

        // No loss, no duplicate, original order, in both directions.
        let expected_callbacks: Vec<String> = (0..CALLBACKS).map(|index| format!("cb-{index}")).collect();
        assert_eq!(*names.lock().unwrap(), expected_callbacks);
        let expected_calls: Vec<String> = (0..CALLS).map(|index| format!("call-{index}")).collect();
        assert_eq!(server.service.calls(), expected_calls);
        {
            let recorded = server.service.recorded();
            assert_eq!(recorded.callback_responses.len(), CALLBACKS);
            assert!(recorded.callback_responses.iter().all(|(_, response)| callback_succeeded(response)));
            assert_eq!(recorded.opened.len(), 1, "one session all along");
            assert!(recorded.closed.is_empty());
            assert_eq!(recorded.violations, Vec::<String>::new());
        }
        assert_eq!(proxy.accepted(), 3, "the first connection and one per resume");
        assert_eq!(session.state(), SessionState::Resumed);
        assert_eq!(session.terminate().await, Ok(()));
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn messages_issued_while_disconnected_are_sent_after_the_resume() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let proxy = Proxy::start(server.addr()).await;
        let (session, callbacks) =
            ClientSession::connect(client_config(proxy.endpoint())).await.expect("connect");
        let (names, _consumer) = answer_callbacks(callbacks);
        assert_eq!(session.call(echo_request("online")).await, Ok(echo_response("online")));
        let sender = server.service.only_sender();

        proxy.block(true);
        proxy.kill_connections();
        wait_until("the connection fault to be noticed", || session.state() == SessionState::Reconnecting)
            .await;
        let pending: Vec<_> =
            (0..5).map(|index| session.start_call(&echo_request(&format!("offline-{index}")))).collect();
        for index in 0..3 {
            sender.send(named_callback(&format!("offline-cb-{index}"))).expect("session open");
        }
        // The federate tries again and again, every FED_INT_RECONNECT, without giving the session up
        // (FED_TIMEOUT_RECONNECT keeps its default here): three refused attempts after the first
        // connection, counted by the proxy, whatever the time they take.
        wait_until("several refused reconnection attempts", || proxy.accepted() >= 4).await;
        assert_eq!(session.state(), SessionState::Reconnecting);
        assert_eq!(server.service.calls(), vec!["online".to_owned()]);
        assert!(names.lock().unwrap().is_empty());

        proxy.block(false);
        for (index, call) in pending.into_iter().enumerate() {
            assert_eq!(call.wait().await, Ok(echo_response(&format!("offline-{index}"))));
        }
        assert_eq!(session.state(), SessionState::Resumed);
        wait_until("the buffered callbacks", || names.lock().unwrap().len() == 3).await;
        assert_eq!(*names.lock().unwrap(), vec!["offline-cb-0", "offline-cb-1", "offline-cb-2"]);
        let calls = server.service.calls();
        assert_eq!(calls, vec!["online", "offline-0", "offline-1", "offline-2", "offline-3", "offline-4"]);
        assert_eq!(session.terminate().await, Ok(()));
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_is_refused_for_an_unknown_session() {
    bounded(async {
        let mut strict = tcp_server_config();
        strict.lenient_resume_sequence_number = false;
        let strict = TestServer::start(strict).await;
        let server = TestServer::start(tcp_server_config()).await;
        let unknown = 0xdead_beef_0000_0001;
        let refusal =
            Message::ResumeStatus { status: ResumeStatus::InvalidSession, last_received_federate: None };

        for sequence_number in [Some(4), None] {
            let mut connection = raw_connect(server.addr()).await;
            connection.send(resume_request(sequence_number, unknown, None, None)).await.expect("send");
            let status = recv_frame(&mut connection).await;
            assert_eq!(status.message, refusal);
            assert_eq!(status.session_id, unknown);
            expect_closed(&mut connection).await;
        }

        // Literal reading of 12.13.4.6 a) 8: a resume request without a valid sequence number is a bad
        // message, the connection is closed without an answer.
        let mut connection = raw_connect(strict.addr()).await;
        connection.send(resume_request(None, unknown, None, None)).await.expect("send");
        expect_closed(&mut connection).await;
        let mut connection = raw_connect(strict.addr()).await;
        connection.send(resume_request(Some(4), unknown, None, None)).await.expect("send");
        assert_eq!(recv_frame(&mut connection).await.message, refusal);

        assert!(server.service.recorded().opened.is_empty());
        server.stop().await;
        strict.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_purged_session_cannot_be_resumed() {
    bounded(async {
        let mut config = tcp_server_config();
        config.rti_timeout_purge = Duration::from_millis(150);
        let server = TestServer::start(config).await;
        let proxy = Proxy::start(server.addr()).await;
        let (session, mut callbacks) =
            ClientSession::connect(client_config(proxy.endpoint())).await.expect("connect");
        assert_eq!(session.call(echo_request("before")).await, Ok(echo_response("before")));

        proxy.block(true);
        proxy.kill_connections();
        let pending = session.start_call(&echo_request("never executed"));
        wait_until("the purge", || !server.service.closed().is_empty()).await;
        assert_eq!(server.service.close_reasons(), vec![CloseReason::Lost(LossCause::Purged)]);
        assert_eq!(server.handle.session_count(), 0);

        proxy.block(false);
        let expected = FedProError::ResumeFailed(ResumeStatus::InvalidSession);
        assert_eq!(session.closed().await, SessionState::Lost(expected.clone()));
        assert_eq!(pending.wait().await, Err(expected.clone()));
        assert_eq!(session.call(echo_request("after")).await, Err(expected));
        assert!(callbacks.next().await.is_none());
        assert_eq!(server.service.calls(), vec!["before".to_owned()]);
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_is_refused_when_the_rti_history_is_insufficient() {
    bounded(async {
        let mut config = tcp_server_config();
        config.history_limit = 4;
        let server = TestServer::start(config).await;
        let proxy = Proxy::start(server.addr()).await;
        let (session, callbacks) =
            ClientSession::connect(client_config(proxy.endpoint())).await.expect("connect");
        let (names, _consumer) = answer_callbacks(callbacks);
        assert_eq!(session.call(echo_request("before")).await, Ok(echo_response("before")));
        let sender = server.service.only_sender();

        // The federate loses its connection while the RTI still sees it connected.
        proxy.block(true);
        proxy.cut_federate_side();
        wait_until("the connection fault to be noticed", || session.state() == SessionState::Reconnecting)
            .await;
        // Ten callbacks while the federate is away: the history of four messages overflows. The resume
        // is only allowed once all ten have left the RTI, which proves that the session numbered them.
        let mut lost_bytes = 0;
        for index in 0..10 {
            let callback = named_callback(&format!("lost-{index}"));
            lost_bytes += encode(0, session.session_id(), None, Message::callback_request(&callback)).len();
            sender.send(callback).expect("session open");
        }
        wait_until("the ten callbacks to leave the RTI", || proxy.discarded() >= lost_bytes).await;
        assert_eq!(proxy.discarded(), lost_bytes, "the RTI sent nothing but the ten callbacks");
        proxy.kill_connections();
        proxy.block(false);

        let expected = FedProError::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages);
        assert_eq!(session.closed().await, SessionState::Lost(expected));
        wait_until("the session to be closed", || !server.service.closed().is_empty()).await;
        let reason = CloseReason::Lost(LossCause::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages));
        assert_eq!(server.service.close_reasons(), vec![reason]);
        assert_eq!(server.handle.session_count(), 0);
        assert!(names.lock().unwrap().is_empty(), "nothing is delivered out of a broken sequence");
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_is_refused_when_the_federate_history_is_insufficient() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let proxy = Proxy::start(server.addr()).await;
        let mut config = client_config(proxy.endpoint());
        config.history_limit = 3;
        let expected = FedProError::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages);

        // The RTI received a call before the fault: it sees that the federate's oldest available
        // message is too recent and refuses (Table 42, status 2).
        let (session, _callbacks) = ClientSession::connect(config.clone()).await.expect("connect");
        assert_eq!(session.call(echo_request("before")).await, Ok(echo_response("before")));
        proxy.block(true);
        proxy.kill_connections();
        wait_until("the connection fault to be noticed", || session.state() == SessionState::Reconnecting)
            .await;
        let pending: Vec<_> =
            (0..8).map(|index| session.start_call(&echo_request(&format!("offline-{index}")))).collect();
        // The federate says what it still holds when it asks to resume. On a loaded machine it could ask
        // before it has taken the calls: the RTI would accept, and the federate find out by itself, as in
        // the second part. Three more refused attempts leave it the time to take them.
        let attempts = proxy.accepted() + 3;
        wait_until("three more reconnection attempts", || proxy.accepted() >= attempts).await;
        proxy.block(false);
        assert_eq!(session.closed().await, SessionState::Lost(expected.clone()));
        for call in pending {
            assert_eq!(call.wait().await, Err(expected.clone()));
        }
        wait_until("the session to be closed", || !server.service.closed().is_empty()).await;
        let reason = CloseReason::Lost(LossCause::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages));
        assert_eq!(server.service.close_reasons(), vec![reason]);
        assert_eq!(
            server.service.calls(),
            vec!["before".to_owned()],
            "no call of a broken sequence is executed"
        );

        // The RTI received nothing before the fault and cannot tell: it accepts, and the federate itself
        // finds that it cannot send everything again.
        let (session, _callbacks) = ClientSession::connect(config).await.expect("connect");
        proxy.block(true);
        proxy.kill_connections();
        wait_until("the connection fault to be noticed", || session.state() == SessionState::Reconnecting)
            .await;
        let pending: Vec<_> =
            (0..8).map(|index| session.start_call(&echo_request(&format!("offline-{index}")))).collect();
        proxy.block(false);
        assert_eq!(session.closed().await, SessionState::Lost(expected.clone()));
        for call in pending {
            assert_eq!(call.wait().await, Err(expected.clone()));
        }
        assert_eq!(server.service.calls(), vec!["before".to_owned()]);
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn raw_resume_checks_of_the_rti() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let call = |sequence_number: u32, session_id: u64, name: &str| {
            encode(sequence_number, session_id, None, Message::call_request(&echo_request(name)))
        };

        // The federate's oldest available message is the successor of the last one received: accepted.
        let (mut connection, id) = raw_session(server.addr()).await;
        connection.send(call(1, id, "one")).await.expect("send");
        let response = recv_frame(&mut connection).await;
        let last = response.sequence_number.expect("sequence number").get();
        drop(connection);
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(Some(2), id, Some(last), Some(2))).await.expect("send");
        let status = recv_frame(&mut connection).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(1)) }
        );
        assert_eq!(status.session_id, id);
        connection.send(call(3, id, "three")).await.expect("send");
        assert!(matches!(
            recv_frame(&mut connection).await.message,
            Message::CallResponse { in_response_to: 3, .. }
        ));
        drop(connection);

        // Later than that, messages are missing (status 2) and the session is deleted.
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(Some(4), id, None, Some(6))).await.expect("send");
        let status = recv_frame(&mut connection).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus {
                status: ResumeStatus::NotEnoughBufferedMessages,
                last_received_federate: Some(seq(3))
            }
        );
        expect_closed(&mut connection).await;
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;
        let not_enough = CloseReason::Lost(LossCause::ResumeFailed(ResumeStatus::NotEnoughBufferedMessages));
        assert_eq!(server.service.close_reasons(), vec![not_enough.clone()]);
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(Some(5), id, None, None)).await.expect("send");
        let status = recv_frame(&mut connection).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::InvalidSession, last_received_federate: None }
        );

        // A federate that claims to have received a message the RTI never sent: other error (99).
        let (connection, id) = raw_session(server.addr()).await;
        drop(connection);
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(Some(1), id, Some(1000), None)).await.expect("send");
        let status = recv_frame(&mut connection).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::OtherError, last_received_federate: None }
        );
        expect_closed(&mut connection).await;
        wait_until("the second session to be closed", || server.service.closed().len() == 2).await;
        let other = CloseReason::Lost(LossCause::ResumeFailed(ResumeStatus::OtherError));
        assert_eq!(server.service.close_reasons(), vec![not_enough, other]);
        assert_eq!(server.handle.session_count(), 0);
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resume_replays_lost_messages_with_their_original_sequence_numbers() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut connection, id) = raw_session(server.addr()).await;
        connection
            .send(encode(1, id, None, Message::call_request(&echo_request("one"))))
            .await
            .expect("send");
        let response = recv_frame(&mut connection).await;
        assert!(matches!(response.message, Message::CallResponse { in_response_to: 1, .. }));
        assert_eq!(response.last_received, Some(seq(1)));
        let first = response.sequence_number.expect("sequence number").get();
        // The RTI numbered its CTRL_NEW_SESSION_STATUS 1, so this first HLA message is 2.
        assert_eq!(first, 2);
        let sender = server.service.only_sender();
        sender.send(named_callback("received")).expect("session open");
        let received = recv_frame(&mut connection).await;
        assert_eq!(received.sequence_number, Some(seq(first + 1)));

        // Three more callbacks leave the RTI, then the connection breaks. Reading them here proves that
        // the session numbered them before the resume request (pushed later they would simply be new
        // messages after the resume); for the RTI they are lost all the same, as the federate reports.
        for (index, name) in ["lost-0", "lost-1", "lost-2"].into_iter().enumerate() {
            sender.send(named_callback(name)).expect("session open");
            let sent = recv_frame(&mut connection).await;
            assert_eq!(sent.sequence_number, Some(seq(first + 2 + index as u32)));
        }
        drop(connection);
        // The federate reports the call response as its last received message: the four callbacks count
        // as lost. Its request carries no valid sequence number, as some federate libraries send it.
        let mut connection = raw_connect(server.addr()).await;
        connection.send(resume_request(None, id, Some(first), Some(1))).await.expect("send");
        let status = recv_frame(&mut connection).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(1)) }
        );
        let mut replayed = Vec::new();
        for _ in 0..4 {
            let frame = recv_frame(&mut connection).await;
            assert_eq!(frame.session_id, id);
            assert_eq!(frame.last_received, Some(seq(1)));
            let Message::CallbackRequest(payload) = &frame.message else {
                panic!("expected a callback, got {frame:?}")
            };
            let name = callback_name(&decode_callback_request(payload).expect("callback"));
            replayed.push((frame.sequence_number.expect("sequence number").get(), name));
        }
        let expected: Vec<(u32, String)> = ["received", "lost-0", "lost-1", "lost-2"]
            .iter()
            .enumerate()
            .map(|(index, name)| (first + 1 + index as u32, (*name).to_owned()))
            .collect();
        assert_eq!(replayed, expected);

        // New messages follow with new numbers: the heartbeat response comes after the resume status.
        connection.send(encode(3, id, Some(first + 4), Message::Heartbeat)).await.expect("send");
        let heartbeat_response = recv_frame(&mut connection).await;
        assert_eq!(heartbeat_response.message, Message::HeartbeatResponse { in_response_to: 3 });
        let status_number = status.sequence_number.expect("sequence number");
        assert!(status_number.is_newer_than(seq(first + 4)));
        assert_eq!(heartbeat_response.sequence_number, Some(status_number.next()));

        // The federate answers the four callbacks; the service receives the answers in order.
        for (index, (number, _)) in replayed.iter().enumerate() {
            let answer = microrti_proto::CallbackResponse {
                callback_response: Some(
                    microrti_proto::callback_response::CallbackResponse::CallbackSucceeded(
                        microrti_proto::CallbackSucceeded {},
                    ),
                ),
            };
            let message = Message::callback_response(seq(*number), &answer);
            connection.send(encode(4 + index as u32, id, Some(*number), message)).await.expect("send");
        }
        wait_until("the callback responses", || server.service.callback_response_count() == 4).await;
        // The positions of the callback requests survive the resume like their sequence numbers.
        assert_eq!(server.service.recorded().callback_positions, [0, 1, 2, 3]);
        assert!(server.service.closed().is_empty());
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_connection_takes_over_a_session_the_rti_still_sees_connected() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (mut old, id) = raw_session(server.addr()).await;
        old.send(encode(1, id, None, Message::call_request(&echo_request("old")))).await.expect("send");
        let response = recv_frame(&mut old).await;
        let last = response.sequence_number.expect("sequence number").get();

        let mut new = raw_connect(server.addr()).await;
        new.send(resume_request(Some(2), id, Some(last), Some(1))).await.expect("send");
        let status = recv_frame(&mut new).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: Some(seq(1)) }
        );
        // One connection per session (12.13.5): the old one is closed by the RTI.
        expect_closed(&mut old).await;
        new.send(encode(3, id, Some(last), Message::call_request(&echo_request("new")))).await.expect("send");
        assert!(matches!(
            recv_frame(&mut new).await.message,
            Message::CallResponse { in_response_to: 3, .. }
        ));
        assert_eq!(server.service.calls(), vec!["old".to_owned(), "new".to_owned()]);
        assert_eq!(server.handle.session_count(), 1);
        assert!(server.service.closed().is_empty());
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn inactive_sessions_are_purged_after_rti_timeout_purge() {
    bounded(async {
        let mut config = tcp_server_config();
        config.rti_timeout_heart = Duration::from_millis(100);
        config.rti_timeout_purge = Duration::from_millis(600);
        let server = TestServer::start(config).await;

        // A session whose connection breaks.
        let connected_at = Instant::now();
        let (connection, broken) = raw_session(server.addr()).await;
        wait_until("the session to be opened", || server.service.recorded().opened.len() == 1).await;
        let sender = server.service.only_sender();
        let dropped_at = Instant::now();
        drop(connection);
        // The session cannot be inactive before the connection is dropped, unless the test was so slow
        // that RTI_TIMEOUT_HEART ran out first.
        let inactive_from = dropped_at.min(connected_at + Duration::from_millis(100));
        tokio::time::sleep(Duration::from_millis(150)).await;
        let sessions = server.handle.session_count();
        let closed = server.service.closed();
        let buffered = sender.send(named_callback("buffered for a resume"));
        // What was just observed is only required before the purge is due: checked unless the sleep
        // overran RTI_TIMEOUT_PURGE.
        if inactive_from.elapsed() < Duration::from_millis(600) {
            assert_eq!(sessions, 1, "inactive, not yet purged");
            assert!(closed.is_empty());
            assert_eq!(buffered, Ok(()));
        }
        wait_until("the purge", || server.service.closed().len() == 1).await;
        assert!(inactive_from.elapsed() >= Duration::from_millis(600), "purged before RTI_TIMEOUT_PURGE");
        let (closed, reason) = server.service.closed().remove(0);
        assert_eq!(closed.get(), broken);
        assert_eq!(reason, CloseReason::Lost(LossCause::Purged));
        assert_eq!(server.handle.session_count(), 0);
        wait_until("the callback sender to be closed", || sender.is_closed()).await;

        // A session whose federate stays connected but silent: after RTI_TIMEOUT_HEART the connection is
        // closed and the session is inactive; RTI_TIMEOUT_PURGE later it is purged.
        let connected_at = Instant::now();
        let (mut connection, silent) = raw_session(server.addr()).await;
        expect_closed(&mut connection).await;
        assert!(connected_at.elapsed() >= Duration::from_millis(100), "closed before RTI_TIMEOUT_HEART");
        let sessions = server.handle.session_count();
        // Required until the purge is due, RTI_TIMEOUT_PURGE after the earliest possible close.
        if connected_at.elapsed() < Duration::from_millis(700) {
            assert_eq!(sessions, 1, "inactive, not yet purged");
        }
        wait_until("the second purge", || server.service.closed().len() == 2).await;
        assert!(connected_at.elapsed() >= Duration::from_millis(700));
        assert_eq!(server.service.closed()[1].0.get(), silent);
        assert_eq!(server.service.closed()[1].1, CloseReason::Lost(LossCause::Purged));

        // Neither can be resumed any more.
        for id in [broken, silent] {
            let mut connection = raw_connect(server.addr()).await;
            connection.send(resume_request(Some(1), id, None, None)).await.expect("send");
            let status = recv_frame(&mut connection).await;
            assert_eq!(
                status.message,
                Message::ResumeStatus { status: ResumeStatus::InvalidSession, last_received_federate: None }
            );
        }
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_session_is_lost_after_fed_timeout_reconnect() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let proxy = Proxy::start(server.addr()).await;
        let mut config = client_config(proxy.endpoint());
        config.fed_timeout_reconnect = Duration::from_millis(300);
        let (session, mut callbacks) = ClientSession::connect(config).await.expect("connect");
        let mut events = session.subscribe();
        assert_eq!(session.call(echo_request("before")).await, Ok(echo_response("before")));

        proxy.block(true);
        // Taken before the fault: the federate cannot notice it earlier.
        let lost_at = Instant::now();
        proxy.kill_connections();
        let pending = session.start_call(&echo_request("pending"));
        let lost = session.closed().await;
        assert!(lost_at.elapsed() >= Duration::from_millis(300), "gave up before FED_TIMEOUT_RECONNECT");
        let SessionState::Lost(reason) = lost.clone() else {
            panic!("expected a lost session, got {lost:?}")
        };
        assert!(
            matches!(&reason, FedProError::Timeout(text) if text.contains("FED_TIMEOUT_RECONNECT")),
            "{reason:?}"
        );
        assert_eq!(pending.wait().await, Err(reason.clone()));
        assert_eq!(session.call(echo_request("after")).await, Err(reason));
        assert!(callbacks.next().await.is_none());
        assert_eq!(events.next().await, Some(SessionState::Reconnecting));
        assert_eq!(events.next().await, Some(lost));
        assert_eq!(events.next().await, None, "no further state change");
        // How many attempts fit in FED_TIMEOUT_RECONNECT depends on how the threads are scheduled: the
        // repeated attempts are counted in `messages_issued_while_disconnected_are_sent_after_the_resume`,
        // where nothing ends them but the test.
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn terminating_while_disconnected_ends_the_session_locally() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let proxy = Proxy::start(server.addr()).await;
        let (session, _callbacks) =
            ClientSession::connect(client_config(proxy.endpoint())).await.expect("connect");
        proxy.block(true);
        proxy.kill_connections();
        wait_until("the connection fault to be noticed", || session.state() == SessionState::Reconnecting)
            .await;
        let pending = session.start_call(&echo_request("pending"));
        assert!(matches!(session.terminate().await, Err(FedProError::Transport(_))));
        assert_eq!(session.state(), SessionState::Terminated);
        assert_eq!(pending.wait().await, Err(FedProError::Closed));
        server.stop().await;
    })
    .await;
}
