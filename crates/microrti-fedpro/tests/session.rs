//! Complete sessions between the federate side and the RTI side over the four transports, heartbeats,
//! TLS modes, session limits, shutdown and the blocking facade.

use crate::common;

use std::sync::Arc;
use std::time::Duration;

use common::*;
use microrti_fedpro::frame::{
    HEADER_SIZE, Header, Message, MessageType, NO_SESSION_ID, NewSessionStatus, ResumeStatus,
};
use microrti_fedpro::transport::MessageStream;
use microrti_fedpro::{
    ClientSession, CloseReason, Endpoint, FedProError, ListenerConfig, LossCause, SequenceNumber,
    ServerConfig, SessionState, TlsMode, TransportKind, TrustAnchors, blocking,
};
use microrti_proto::{CallRequest, CallResponse, callback_response};

/// Runs a whole session over one transport: calls, concurrent calls, callbacks with both kinds of
/// response, a burst of callbacks, a large message and the termination.
async fn exercise_session(listener: ListenerConfig, endpoint: impl FnOnce(u16) -> Endpoint) {
    let kind = listener.kind;
    let server = TestServer::start(ServerConfig::new(vec![listener])).await;
    let endpoint = endpoint(server.addr().port());
    assert_eq!(endpoint.kind, kind);
    let (session, mut callbacks) = ClientSession::connect(client_config(endpoint)).await.expect("connect");
    assert_eq!(session.state(), SessionState::Connected);
    assert_ne!(session.session_id(), NO_SESSION_ID);
    let sessions: Vec<u64> = server.handle.sessions().iter().map(|id| id.get()).collect();
    assert_eq!(sessions, vec![session.session_id()]);

    // One call and its response.
    assert_eq!(session.call(echo_request("first")).await, Ok(echo_response("first")));

    // Many calls in flight at the same time: each gets its own response.
    let mut tasks = Vec::new();
    for index in 0..64 {
        let session = session.clone();
        tasks.push(tokio::spawn(async move {
            let name = format!("slow-{index}");
            let response = session.call(echo_request(&name)).await.expect("response");
            (name, echoed(&response))
        }));
    }
    for task in tasks {
        let (name, answer) = task.await.expect("task");
        assert_eq!(name, answer);
    }

    // Calls sent without waiting are executed in the order they were sent.
    let pending: Vec<_> =
        (0..10).map(|index| session.start_call(&echo_request(&format!("pipelined-{index}")))).collect();
    for (index, call) in pending.into_iter().enumerate() {
        assert_eq!(echoed(&call.wait().await.expect("response")), format!("pipelined-{index}"));
    }
    let pipelined: Vec<String> =
        server.service.calls().into_iter().filter(|name| name.starts_with("pipelined-")).collect();
    assert_eq!(pipelined, (0..10).map(|index| format!("pipelined-{index}")).collect::<Vec<_>>());

    // A callback answered with success.
    session.call(reserve_request("alpha")).await.expect("response");
    let callback = callbacks.next().await.expect("callback");
    assert_eq!(callback_name(&callback.request), "alpha");
    callback.succeed();
    wait_until("the first callback response", || server.service.callback_response_count() == 1).await;
    assert!(callback_succeeded(&server.service.recorded().callback_responses[0].1));

    // A callback answered with a failure.
    session.call(reserve_request("beta")).await.expect("response");
    let callback = callbacks.next().await.expect("callback");
    assert_eq!(callback_name(&callback.request), "beta");
    callback.fail("FederateInternalError", "beta refused");
    wait_until("the second callback response", || server.service.callback_response_count() == 2).await;
    match &server.service.recorded().callback_responses[1].1.callback_response {
        Some(callback_response::CallbackResponse::CallbackFailed(exception)) => {
            assert_eq!(exception.exception_name, "FederateInternalError");
            assert_eq!(exception.details, "beta refused");
        }
        other => panic!("expected a failure, got {other:?}"),
    }

    // A burst of callbacks arrives in order, and one at a time: the next one is only delivered after
    // the previous one was answered.
    assert_eq!(session.call(echo_request("burst:20")).await, Ok(echo_response("burst:20")));
    let first = callbacks.next().await.expect("callback");
    assert_eq!(callback_name(&first.request), "burst-0");
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert!(callbacks.try_next().is_none(), "second callback delivered before the first was answered");
    let (request, responder) = first.into_parts();
    assert_eq!(callback_name(&request), "burst-0");
    responder.succeed();
    for index in 1..20 {
        let callback = callbacks.next().await.expect("callback");
        assert_eq!(callback_name(&callback.request), format!("burst-{index}"));
        callback.succeed();
    }
    wait_until("the burst responses", || server.service.callback_response_count() == 22).await;

    // A callback dropped without an answer is reported to the RTI as failed.
    session.call(reserve_request("dropped")).await.expect("response");
    drop(callbacks.next().await.expect("callback"));
    wait_until("the response to the dropped callback", || server.service.callback_response_count() == 23)
        .await;
    assert!(!callback_succeeded(&server.service.recorded().callback_responses[22].1));
    // Every answer names its callback request: the position in the order the service pushed them.
    assert_eq!(server.service.recorded().callback_positions, (0..23).collect::<Vec<u64>>());

    // A large message in both directions (far beyond one read and one TLS record).
    let large = "0123456789abcdef".repeat(200_000);
    let response = session.call(echo_request(&large)).await.expect("response");
    assert!(echoed(&response) == large, "the large message was altered");

    // An empty request is carried as well.
    let response = session.call(CallRequest::default()).await.expect("response");
    assert_eq!(exception_of(&response).expect("exception").exception_name, "RTIinternalError");

    // Termination.
    let mut events = session.subscribe();
    assert_eq!(session.terminate().await, Ok(()));
    assert_eq!(events.next().await, Some(SessionState::Terminated));
    assert_eq!(session.state(), SessionState::Terminated);
    assert_eq!(session.closed().await, SessionState::Terminated);
    assert!(callbacks.next().await.is_none(), "the callback stream ends with the session");
    assert_eq!(session.call(echo_request("late")).await, Err(FedProError::Closed));
    assert_eq!(session.terminate().await, Ok(()), "terminating twice is harmless");
    wait_until("the session to be closed", || server.service.closed().len() == 1).await;
    assert_eq!(server.service.close_reasons(), vec![CloseReason::Terminated]);
    assert_eq!(server.handle.session_count(), 0);
    assert_eq!(server.service.violations(), Vec::<String>::new());
    assert!(!server.service.calls().contains(&"late".to_owned()));
    server.stop().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_session_over_tcp() {
    bounded(exercise_session(ListenerConfig::tcp(loopback()), |port| Endpoint::tcp("127.0.0.1", port))).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_session_over_tls() {
    let certificate = TestCertificate::generate();
    let listener = ListenerConfig::tls(loopback(), certificate.server_tls());
    bounded(exercise_session(listener, |port| Endpoint::tls("127.0.0.1", port, certificate.trusted()))).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_session_over_websocket() {
    let endpoint = |port| Endpoint::ws("127.0.0.1", port).with_path("/hla/fedpro");
    bounded(exercise_session(ListenerConfig::ws(loopback()), endpoint)).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn full_session_over_secure_websocket() {
    let certificate = TestCertificate::generate();
    let listener = ListenerConfig::wss(loopback(), certificate.server_tls());
    bounded(exercise_session(listener, |port| Endpoint::wss("127.0.0.1", port, certificate.trusted()))).await;
}

#[tokio::test]
async fn full_session_on_a_single_threaded_runtime_from_a_parsed_endpoint() {
    bounded(exercise_session(ListenerConfig::tcp(loopback()), |port| {
        format!("tcp://127.0.0.1:{port}").parse().expect("endpoint")
    }))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_server_serves_several_transports_and_sessions() {
    bounded(async {
        let certificate = TestCertificate::generate();
        let listeners = vec![
            ListenerConfig::tcp(loopback()),
            ListenerConfig::tls(loopback(), certificate.server_tls()),
            ListenerConfig::ws(loopback()),
            ListenerConfig::wss(loopback(), certificate.server_tls()),
        ];
        let server = TestServer::start(ServerConfig::new(listeners)).await;
        let ports: Vec<u16> = server.addrs.iter().map(|addr| addr.port()).collect();
        assert!(ports.iter().all(|port| *port != 0));
        let endpoints = [
            Endpoint::tcp("127.0.0.1", ports[0]),
            Endpoint::tls("127.0.0.1", ports[1], TlsMode::EncryptionOnly),
            Endpoint::ws("127.0.0.1", ports[2]),
            Endpoint::wss("127.0.0.1", ports[3], certificate.trusted()),
        ];
        let mut sessions = Vec::new();
        for endpoint in endpoints {
            sessions.push(ClientSession::connect(client_config(endpoint)).await.expect("connect"));
        }
        assert_eq!(server.handle.session_count(), 4);
        let mut ids: Vec<u64> = sessions.iter().map(|(session, _)| session.session_id()).collect();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 4, "session identifiers are unique");
        for (index, (session, _)) in sessions.iter().enumerate() {
            let name = format!("transport-{index}");
            assert_eq!(echoed(&session.call(echo_request(&name)).await.expect("response")), name);
        }
        // Each session gets the callbacks of its own calls only.
        for (index, (session, callbacks)) in sessions.iter_mut().enumerate() {
            let name = format!("own-{index}");
            session.call(reserve_request(&name)).await.expect("response");
            let callback = callbacks.next().await.expect("callback");
            assert_eq!(callback_name(&callback.request), name);
            callback.succeed();
        }
        for (session, _) in &sessions {
            assert_eq!(session.terminate().await, Ok(()));
        }
        wait_until("all sessions to be closed", || server.service.closed().len() == 4).await;
        assert!(server.service.close_reasons().iter().all(|reason| *reason == CloseReason::Terminated));
        assert_eq!(server.service.violations(), Vec::<String>::new());
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn heartbeats_keep_an_idle_session_alive() {
    bounded(async {
        let mut config = tcp_server_config();
        config.rti_timeout_heart = Duration::from_millis(600);
        let server = TestServer::start(config).await;
        let mut client = client_config(server.endpoint());
        client.fed_int_heart = Duration::from_millis(50);
        client.fed_timeout_heart = Duration::from_millis(600);
        let stalls = StallWatch::start();
        let (session, _callbacks) = ClientSession::connect(client).await.expect("connect");
        let mut events = session.subscribe();
        // Idle for more than twice both silence timeouts: only heartbeats travel.
        tokio::time::sleep(Duration::from_millis(1500)).await;
        // A heartbeat every 50 ms keeps both 600 ms silence timeouts unless the whole runtime stopped
        // for most of a timeout (a loaded machine): then the session may have been resumed, and the
        // state is not required. Without heartbeats the session is resumed with no stall at all.
        let held = stalls.longest() < Duration::from_millis(500);
        if held {
            assert_eq!(session.state(), SessionState::Connected);
        }
        assert_eq!(
            session.call(echo_request("after the idle period")).await,
            Ok(echo_response("after the idle period"))
        );
        if held {
            assert!(
                tokio::time::timeout(Duration::from_millis(50), events.next()).await.is_err(),
                "the session never left the connected state (longest stall {:?})",
                stalls.longest()
            );
        }
        assert!(server.service.closed().is_empty(), "the session was not ended");
        assert_eq!(session.terminate().await, Ok(()));
        server.stop().await;
    })
    .await;
}

/// Every call ends, also one issued at the moment the session ends: with the reason of the end. Threads
/// issue calls without pause while the RTI makes the session fail (a message not allowed in MAIN,
/// 12.13.4.7), until the session refuses a call at once, which it does only once it has let go of its
/// commands. A call whose command was entering the channel of the session at that very moment stayed
/// there without an answer, and waiting for it never returned. The moment is short: the 100 rounds of
/// the test caught it in about half of the executions before the correction;
/// `MICRORTI_STRESS_ROUNDS=<n>` plays more rounds.
/// The time limit is that of one round: where the threads that issue calls keep the processors for long (a
/// time slice of Windows is enough for 400 000 calls), a hundred rounds together may exceed it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calls_issued_while_the_session_fails_all_end() {
    use futures_util::FutureExt;
    type Wait = std::pin::Pin<Box<dyn Future<Output = Result<CallResponse, FedProError>> + Send>>;
    const SESSION: u64 = 0x5e55_1011;
    const THREADS: usize = 4;
    let rounds = std::env::var("MICRORTI_STRESS_ROUNDS").ok().and_then(|n| n.parse().ok()).unwrap_or(100);
    let fake = FakeRti::bind().await;
    for round in 0..rounds {
        bounded(async {
            let connecting = tokio::spawn(ClientSession::connect(client_config(fake.endpoint())));
            let mut connection = fake.accept_session(SESSION).await;
            let (session, _callbacks) = connecting.await.expect("task").expect("connect");
            let started = Arc::new(std::sync::Barrier::new(THREADS + 1));
            let callers: Vec<_> = (0..THREADS)
                .map(|_| {
                    let (session, started) = (session.clone(), started.clone());
                    std::thread::spawn(move || {
                        let mut waits: Vec<Wait> = Vec::new();
                        started.wait();
                        let mut answered_at_once = None;
                        while answered_at_once.is_none() {
                            let mut wait: Wait = Box::pin(session.start_call(&echo_request("busy")).wait());
                            if session.state().is_active() {
                                waits.push(wait);
                            } else if let Some(result) = (&mut wait).now_or_never() {
                                answered_at_once = Some(result);
                            } else {
                                waits.push(wait);
                            }
                        }
                        // A call answered at once may also have been answered by the session while it
                        // was still taking calls: a few more make sure to cross the moment it stops.
                        for _ in 0..1000 {
                            waits.push(Box::pin(session.start_call(&echo_request("late")).wait()));
                        }
                        (waits, answered_at_once.expect("a call answered at once"))
                    })
                })
                .collect();
            started.wait();
            let status = Message::ResumeStatus { status: ResumeStatus::Ok, last_received_federate: None };
            connection.send(encode(1, SESSION, None, status)).await.expect("send");
            let lost = session.closed().await;
            let SessionState::Lost(reason) = lost else { panic!("expected a lost session, got {lost:?}") };
            assert!(matches!(reason, FedProError::Protocol(_)), "{reason:?}");
            for caller in callers {
                let (waits, last) =
                    tokio::task::spawn_blocking(move || caller.join().expect("caller")).await.expect("join");
                assert_eq!(last, Err(reason.clone()), "round {round}");
                for wait in waits {
                    let result = tokio::time::timeout(Duration::from_secs(5), wait).await;
                    let result = result.unwrap_or_else(|_| panic!("round {round}: a call never ended"));
                    assert_eq!(result, Err(reason.clone()), "round {round}");
                }
            }
        })
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_silent_federate_becomes_inactive_and_resumes() {
    bounded(async {
        let mut config = tcp_server_config();
        config.rti_timeout_heart = Duration::from_millis(150);
        let server = TestServer::start(config).await;
        // Default FED_INT_HEART of 60 s: no heartbeat is sent during the test.
        let (session, _callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        let mut events = session.subscribe();
        // The RTI closes the silent connection after RTI_TIMEOUT_HEART but keeps the session. The federate
        // stays silent after a resume, so this repeats: when the first fault came before the subscription
        // (a test slower than RTI_TIMEOUT_HEART), the events start with the end of that first cycle.
        let mut event = events.next().await;
        if event == Some(SessionState::Resumed) {
            event = events.next().await;
        }
        assert_eq!(event, Some(SessionState::Reconnecting));
        assert_eq!(events.next().await, Some(SessionState::Resumed));
        assert_eq!(server.handle.session_count(), 1);
        assert!(server.service.closed().is_empty(), "the session was not ended");
        assert_eq!(session.call(echo_request("resumed")).await, Ok(echo_response("resumed")));
        assert_eq!(server.service.recorded().opened.len(), 1, "still the same session");
        drop(session);
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tls_modes() {
    bounded(async {
        let certificate = TestCertificate::generate();
        let other = TestCertificate::generate();
        let listener = ListenerConfig::tls(loopback(), certificate.server_tls());
        let server = TestServer::start(ServerConfig::new(vec![listener])).await;
        let port = server.addr().port();
        let connect = |endpoint: Endpoint| async move {
            let (session, _callbacks) = ClientSession::connect(client_config(endpoint)).await?;
            let answer = echoed(&session.call(echo_request("over TLS")).await?);
            session.terminate().await?;
            Ok::<String, FedProError>(answer)
        };

        // 12.13.5.1 b): validation against a trusted certificate held in memory.
        assert_eq!(
            connect(Endpoint::tls("127.0.0.1", port, certificate.trusted())).await,
            Ok("over TLS".to_owned())
        );

        // Trust anchors read from a PEM file, certificate matched against an explicit server name.
        let path =
            std::env::temp_dir().join(format!("microrti-fedpro-test-{}-{port}.pem", std::process::id()));
        std::fs::write(&path, &certificate.certificate_pem).expect("write trust anchors");
        let from_file =
            Endpoint::tls("127.0.0.1", port, TlsMode::ServerAuth(TrustAnchors::PemFile(path.clone())))
                .with_server_name("localhost");
        assert_eq!(connect(from_file).await, Ok("over TLS".to_owned()));
        std::fs::remove_file(&path).expect("remove trust anchors");

        // An untrusted certificate is rejected.
        let untrusted = connect(Endpoint::tls("127.0.0.1", port, other.trusted())).await;
        assert!(
            matches!(&untrusted, Err(FedProError::Transport(text)) if text.contains("TLS")),
            "{untrusted:?}"
        );

        // A trusted certificate for another name is rejected.
        let wrong_name =
            Endpoint::tls("127.0.0.1", port, certificate.trusted()).with_server_name("rti.invalid");
        let rejected = connect(wrong_name).await;
        assert!(
            matches!(&rejected, Err(FedProError::Transport(text)) if text.contains("TLS")),
            "{rejected:?}"
        );

        // 12.13.5.1 a): encryption only accepts any certificate.
        assert_eq!(
            connect(Endpoint::tls("127.0.0.1", port, TlsMode::EncryptionOnly)).await,
            Ok("over TLS".to_owned())
        );
        let parsed: Endpoint = format!("tls://127.0.0.1:{port}").parse().expect("endpoint");
        assert_eq!(parsed.tls, TlsMode::EncryptionOnly);
        assert_eq!(connect(parsed).await, Ok("over TLS".to_owned()));

        // Unusable trust anchors are a configuration error.
        let missing = Endpoint::tls("127.0.0.1", port, TlsMode::ServerAuth(TrustAnchors::PemFile(path)));
        assert!(matches!(connect(missing).await, Err(FedProError::Config(_))));
        let empty =
            Endpoint::tls("127.0.0.1", port, TlsMode::ServerAuth(TrustAnchors::Pem(b"no pem here".to_vec())));
        assert!(matches!(connect(empty).await, Err(FedProError::Config(_))));

        // A plain TCP federate cannot open a session on the TLS port.
        assert!(connect(Endpoint::tcp("127.0.0.1", port)).await.is_err());

        wait_until("the four sessions to be closed", || server.service.closed().len() == 4).await;
        assert!(server.service.close_reasons().iter().all(|reason| *reason == CloseReason::Terminated));
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tls_older_than_1_3_is_refused() {
    bounded(async {
        let certificate = TestCertificate::generate();
        let listener = ListenerConfig::tls(loopback(), certificate.server_tls());
        let server = TestServer::start(ServerConfig::new(vec![listener])).await;

        let mut roots = rustls::RootCertStore::empty();
        for parsed in rustls_pemfile::certs(&mut certificate.certificate_pem.as_bytes()) {
            roots.add(parsed.expect("certificate")).expect("trust anchor");
        }
        let provider = Arc::new(ring_provider());
        let connector = |versions: &[&'static rustls::SupportedProtocolVersion]| {
            let config = rustls::ClientConfig::builder_with_provider(provider.clone())
                .with_protocol_versions(versions)
                .expect("protocol versions")
                .with_root_certificates(roots.clone())
                .with_no_client_auth();
            tokio_rustls::TlsConnector::from(Arc::new(config))
        };
        let name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");

        let tcp = tokio::net::TcpStream::connect(server.addr()).await.expect("tcp");
        let refused = connector(&[&rustls::version::TLS12]).connect(name.clone(), tcp).await;
        assert!(refused.is_err(), "a TLS 1.2 handshake must fail");

        let tcp = tokio::net::TcpStream::connect(server.addr()).await.expect("tcp");
        let accepted =
            connector(&[&rustls::version::TLS13]).connect(name, tcp).await.expect("TLS 1.3 handshake");
        let (_, connection) = accepted.get_ref();
        assert_eq!(connection.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
        server.stop().await;
    })
    .await;
}

/// The key exchange of the TLS listeners: X25519, in one round trip, for a client with the groups of this
/// crate and for one that offers X25519 first and also P-384 (as browsers, OpenSSL and Java do). Built
/// with rustls 0.23.49, a listener that left the choice of the group to rustls would give both P-384 after
/// a HelloRetryRequest, one more round trip. (What the client of this crate offers:
/// `a_federate_offers_x25519_first_with_its_key_share`.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tls_listener_settles_on_x25519_in_one_round_trip() {
    use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
    bounded(async {
        let certificate = TestCertificate::generate();
        let listener = ListenerConfig::tls(loopback(), certificate.server_tls());
        let server = TestServer::start(ServerConfig::new(vec![listener])).await;
        let mut roots = rustls::RootCertStore::empty();
        for parsed in rustls_pemfile::certs(&mut certificate.certificate_pem.as_bytes()) {
            roots.add(parsed.expect("certificate")).expect("trust anchor");
        }
        let x25519_first = rustls::crypto::CryptoProvider {
            kx_groups: vec![X25519, SECP384R1, SECP256R1],
            ..ring_provider()
        };
        for (client, provider) in [("this crate", ring_provider()), ("X25519 first", x25519_first)] {
            let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
                .with_protocol_versions(&[&rustls::version::TLS13])
                .expect("protocol versions")
                .with_root_certificates(roots.clone())
                .with_no_client_auth();
            let name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");
            let tcp = tokio::net::TcpStream::connect(server.addr()).await.expect("tcp");
            let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
                .connect(name, tcp)
                .await
                .expect("TLS 1.3 handshake");
            let (_, connection) = stream.get_ref();
            let group = connection.negotiated_key_exchange_group().map(|group| group.name());
            assert_eq!(group, Some(rustls::NamedGroup::X25519), "{client}");
            assert_eq!(connection.handshake_kind(), Some(rustls::HandshakeKind::Full), "{client}");
        }
        server.stop().await;
    })
    .await;
}

/// The group a TLS 1.3 handshake with `addr` settles on, and the kind of handshake, for a client that lists
/// `groups` in that order and sends a key share for the first one.
async fn key_exchange(
    addr: std::net::SocketAddr,
    certificate: &TestCertificate,
    groups: &[&'static dyn rustls::crypto::SupportedKxGroup],
) -> (Option<rustls::NamedGroup>, Option<rustls::HandshakeKind>) {
    let mut roots = rustls::RootCertStore::empty();
    for parsed in rustls_pemfile::certs(&mut certificate.certificate_pem.as_bytes()) {
        roots.add(parsed.expect("certificate")).expect("trust anchor");
    }
    let provider = rustls::crypto::CryptoProvider { kx_groups: groups.to_vec(), ..ring_provider() };
    let config = rustls::ClientConfig::builder_with_provider(Arc::new(provider))
        .with_protocol_versions(&[&rustls::version::TLS13])
        .expect("protocol versions")
        .with_root_certificates(roots)
        .with_no_client_auth();
    let name = rustls::pki_types::ServerName::try_from("localhost").expect("server name");
    let tcp = tokio::net::TcpStream::connect(addr).await.expect("tcp");
    let stream = tokio_rustls::TlsConnector::from(Arc::new(config))
        .connect(name, tcp)
        .await
        .expect("TLS 1.3 handshake");
    let (_, connection) = stream.get_ref();
    (connection.negotiated_key_exchange_group().map(|group| group.name()), connection.handshake_kind())
}

/// The `tls` and `wss` listeners take the first group the client lists among X25519, P-256 and P-384, in one
/// round trip, whatever the version of rustls: P-256 and P-384 alone are accepted, and a client that puts
/// one of them first gets it. Built with rustls 0.23.49, a listener that left the choice to rustls would
/// give P-384 to every client that lists it: `P-256, X25519, P-384` would get P-384 after a
/// HelloRetryRequest. A listener that preferred its own order would answer `P-384, X25519, P-256` with
/// X25519 after a HelloRetryRequest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_tls_listeners_take_the_first_group_the_client_lists() {
    use rustls::NamedGroup::{X25519 as X, secp256r1, secp384r1};
    use rustls::crypto::ring::kx_group::{SECP256R1, SECP384R1, X25519};
    bounded(async {
        let certificate = TestCertificate::generate();
        let listeners = vec![
            ListenerConfig::tls(loopback(), certificate.server_tls()),
            ListenerConfig::wss(loopback(), certificate.server_tls()),
        ];
        let server = TestServer::start(ServerConfig::new(listeners)).await;
        let cases: [(&[&'static dyn rustls::crypto::SupportedKxGroup], rustls::NamedGroup); 7] = [
            (&OUR_GROUPS, X),
            (&[X25519, SECP384R1, SECP256R1], X),
            (&[SECP384R1, X25519, SECP256R1], secp384r1),
            (&[SECP256R1, X25519, SECP384R1], secp256r1),
            (&[SECP256R1, SECP384R1], secp256r1),
            (&[SECP384R1], secp384r1),
            (&[SECP256R1], secp256r1),
        ];
        for (&addr, kind) in server.addrs.iter().zip(["tls", "wss"]) {
            for (groups, expected) in cases {
                let names: Vec<_> = groups.iter().map(|group| group.name()).collect();
                assert_eq!(
                    key_exchange(addr, &certificate, groups).await,
                    (Some(expected), Some(rustls::HandshakeKind::Full)),
                    "{kind} listener, client listing {names:?}"
                );
            }
        }
        server.stop().await;
    })
    .await;
}

/// A federate lists X25519, P-256 and P-384, in that order, and sends a key share for X25519, whatever the
/// version of rustls (from 0.23.48 the *ring* provider of rustls puts P-384 first), in both TLS modes
/// (12.13.5.1). The server has X25519 only: a federate that sent another key share would get a
/// HelloRetryRequest.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_federate_offers_x25519_first_with_its_key_share() {
    bounded(async {
        let certificate = TestCertificate::generate();
        for mode in [TlsMode::EncryptionOnly, certificate.trusted()] {
            let server = X25519OnlyServer::start(&certificate);
            let endpoint = Endpoint::tls("127.0.0.1", server.addr.port(), mode.clone());
            let stream = MessageStream::connect(&endpoint, 1 << 20).await;
            assert!(stream.is_ok(), "{mode:?}: {:?}", stream.err());
            let offer = tokio::task::spawn_blocking(move || server.offer()).await.expect("the offer");
            assert_eq!(offer, KeyExchangeOffer::ours(), "{mode:?}");
        }
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn session_limit_is_reported_as_out_of_resources() {
    bounded(async {
        let mut config = tcp_server_config();
        config.max_sessions = 1;
        let server = TestServer::start(config).await;
        let (first, _callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        let second = ClientSession::connect(client_config(server.endpoint())).await;
        assert_eq!(second.err(), Some(FedProError::SessionRefused(NewSessionStatus::OutOfResources)));
        assert_eq!(server.handle.session_count(), 1);
        // The slot is free again once the first session is terminated.
        assert_eq!(first.terminate().await, Ok(()));
        wait_until("the first session to be closed", || server.handle.session_count() == 0).await;
        let (third, _callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        assert_eq!(third.call(echo_request("third")).await, Ok(echo_response("third")));
        assert_eq!(third.terminate().await, Ok(()));
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connection_refused_is_reported() {
    bounded(async {
        // Nothing listens on the port of the client side of a connection, and no other test is given it.
        let listener = tokio::net::TcpListener::bind(loopback()).await.expect("bind");
        let address = listener.local_addr().expect("address");
        let client = tokio::net::TcpStream::connect(address).await.expect("connect");
        let _server = listener.accept().await.expect("accept");
        drop(listener);
        let port = client.local_addr().expect("address").port();
        let result = ClientSession::connect(client_config(Endpoint::tcp("127.0.0.1", port))).await;
        assert!(
            matches!(result.err(), Some(FedProError::Transport(text)) if text.contains("cannot connect"))
        );
        let mut invalid = client_config(Endpoint::tcp("127.0.0.1", port));
        invalid.fed_timeout_heart = Duration::ZERO;
        assert!(matches!(ClientSession::connect(invalid).await.err(), Some(FedProError::Config(_))));
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failing_service_call_is_answered_with_an_internal_error() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (session, _callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        let response = session.call(echo_request("panic")).await.expect("response");
        assert_eq!(exception_of(&response).expect("exception").exception_name, "RTIinternalError");
        // The session keeps working.
        assert_eq!(session.call(echo_request("still alive")).await, Ok(echo_response("still alive")));
        assert_eq!(session.terminate().await, Ok(()));
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn dropping_the_last_handle_terminates_the_session() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (session, callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        let clone = session.clone();
        drop(session);
        assert_eq!(clone.call(echo_request("clone")).await, Ok(echo_response("clone")));
        drop(clone);
        drop(callbacks);
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;
        assert_eq!(server.service.close_reasons(), vec![CloseReason::Terminated]);
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn calls_received_before_the_termination_are_answered() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let (session, _callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        let pending: Vec<_> =
            (0..20).map(|index| session.start_call(&echo_request(&format!("slow-{index}")))).collect();
        assert_eq!(session.terminate().await, Ok(()));
        for (index, call) in pending.into_iter().enumerate() {
            assert_eq!(call.wait().await, Ok(echo_response(&format!("slow-{index}"))));
        }
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;
        assert_eq!(server.service.calls().len(), 20);
        assert_eq!(server.service.violations(), Vec::<String>::new());
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn server_shutdown_ends_the_sessions() {
    bounded(async {
        let server = TestServer::start(tcp_server_config()).await;
        let proxy = Proxy::start(server.addr()).await;
        let mut client = client_config(proxy.endpoint());
        client.fed_timeout_reconnect = Duration::from_millis(300);
        let (session, mut callbacks) = ClientSession::connect(client).await.expect("connect");
        assert_eq!(session.call(echo_request("before")).await, Ok(echo_response("before")));
        let sender = server.service.only_sender();
        assert!(!sender.is_closed());
        // Keep the client endpoint bound and refuse new connections so a resumed connection cannot
        // reach another test server that acquires the freed RTI port.
        proxy.block(true);
        let service = server.stop().await;
        assert_eq!(service.close_reasons(), vec![CloseReason::Lost(LossCause::Shutdown)]);
        assert!(sender.is_closed());
        assert_eq!(sender.send(named_callback("too late")), Err(FedProError::Closed));
        // The federate tries to resume until FED_TIMEOUT_RECONNECT, then gives the session up.
        let lost = session.closed().await;
        let SessionState::Lost(reason) = lost else { panic!("expected a lost session, got {lost:?}") };
        let FedProError::Timeout(text) = &reason else { panic!("expected a time-out, got {reason:?}") };
        assert!(text.contains("FED_TIMEOUT_RECONNECT"), "{text}");
        assert_eq!(session.call(echo_request("after")).await, Err(reason.clone()));
        assert_eq!(session.terminate().await, Err(reason));
        assert!(callbacks.next().await.is_none());
    })
    .await;
}

/// Size of the `HLA_CALL_REQUEST` carrying `request`, header included.
fn call_request_size(request: &CallRequest) -> usize {
    HEADER_SIZE + Message::call_request(request).payload_len()
}

/// A server whose only listener speaks `kind`, accepting messages of at most `max_message_size` bytes.
async fn server_with_limit(kind: TransportKind, max_message_size: usize) -> (TestServer, Endpoint) {
    let listener = match kind {
        TransportKind::WebSocket => ListenerConfig::ws(loopback()),
        _ => ListenerConfig::tcp(loopback()),
    };
    let mut config = ServerConfig::new(vec![listener]);
    config.handshake_timeout = Duration::from_secs(3);
    config.max_message_size = max_message_size;
    let server = TestServer::start(config).await;
    let endpoint = Endpoint::new(kind, "127.0.0.1", server.addr().port());
    (server, endpoint)
}

// The standard sets no message size limit (12.13.4.5) and does not count a large message as a bad one
// (12.13.4.7), while every call request gets a response (12.13.4.6 b) 3): the RTI refuses the oversized
// call alone. Over WebSocket this holds up to 1 MiB above the limit (the WebSocket layer holds a whole
// frame in memory).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oversized_call_is_refused_alone_and_the_session_goes_on() {
    bounded(async {
        let large = echo_request(&"x".repeat(200 * 1024));
        let size = call_request_size(&large);
        for kind in [TransportKind::Tcp, TransportKind::WebSocket] {
            let (server, endpoint) = server_with_limit(kind, 64 * 1024).await;
            let (session, _callbacks) =
                ClientSession::connect(client_config(endpoint)).await.expect("connect");
            // Pipelined around the oversized call: the messages after it are read in step.
            let before = session.start_call(&echo_request("before"));
            let refused = session.start_call(&large);
            let after = session.start_call(&echo_request("after"));
            assert_eq!(before.wait().await, Ok(echo_response("before")), "{kind}");
            let response = refused.wait().await.expect("a response, the session goes on");
            let exception = exception_of(&response).expect("an exception");
            assert_eq!(exception.exception_name, "RTIinternalError", "{kind}");
            for expected in [format!("{size} bytes"), "65536 bytes".to_owned(), "max_message_size".to_owned()]
            {
                assert!(exception.details.contains(&expected), "{kind}: {}", exception.details);
            }
            assert_eq!(after.wait().await, Ok(echo_response("after")), "{kind}");
            assert_eq!(session.state(), SessionState::Connected, "{kind}");
            // The service never saw the refused call, and the session was not closed.
            assert_eq!(server.service.calls(), vec!["before".to_owned(), "after".to_owned()], "{kind}");
            assert_eq!(server.service.closed(), Vec::new(), "{kind}");
            assert_eq!(session.terminate().await, Ok(()), "{kind}");
            wait_until("the termination", || server.service.closed().len() == 1).await;
            assert_eq!(server.service.close_reasons(), vec![CloseReason::Terminated], "{kind}");
            server.stop().await;
        }
    })
    .await;
}

// Beyond 1 MiB above the limit, the WebSocket layer refuses the message before reading it and the stream
// cannot be followed any further: the side that receives it treats it as a bad message (12.13.4.7), which
// ends the session for good. On the RTI side the session is deleted, so the federate cannot resume it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn over_websocket_a_call_far_above_the_limit_ends_the_session() {
    bounded(async {
        const MAX: usize = 64 * 1024;
        let (server, endpoint) = server_with_limit(TransportKind::WebSocket, MAX).await;
        let (session, _callbacks) = ClientSession::connect(client_config(endpoint)).await.expect("connect");
        // Just below: refused alone, the session goes on.
        let below = echo_request(&"x".repeat(MAX + 1024 * 1024 - 4096));
        let response = session.call(below).await.expect("a response");
        assert_eq!(exception_of(&response).map(|e| e.exception_name), Some("RTIinternalError".to_owned()));
        assert_eq!(session.state(), SessionState::Connected);
        // Above: the RTI ends the session, the resume is refused, the call fails.
        let above = echo_request(&"x".repeat(MAX + 1024 * 1024 + 4096));
        assert_eq!(session.call(above).await, Err(FedProError::ResumeFailed(ResumeStatus::InvalidSession)));
        assert_eq!(
            session.closed().await,
            SessionState::Lost(FedProError::ResumeFailed(ResumeStatus::InvalidSession))
        );
        wait_until("the session to end", || server.service.closed().len() == 1).await;
        let reasons = server.service.close_reasons();
        let [CloseReason::Lost(LossCause::BadMessage(detail))] = reasons.as_slice() else {
            panic!("expected a bad message, got {reasons:?}")
        };
        assert!(detail.contains("WebSocket message too large"), "{detail}");
        assert!(server.service.calls().is_empty(), "no call reached the service");
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn over_websocket_a_response_far_above_the_limit_of_the_federate_ends_the_session() {
    bounded(async {
        const MAX: usize = 64 * 1024;
        let (server, endpoint) = server_with_limit(TransportKind::WebSocket, 4 * 1024 * 1024).await;
        let mut config = client_config(endpoint);
        config.max_message_size = MAX;
        let (session, _callbacks) = ClientSession::connect(config).await.expect("connect");
        let name = "x".repeat(MAX + 1024 * 1024 + 4096);
        let Err(FedProError::Protocol(detail)) = session.call(echo_request(&name)).await else {
            panic!("expected a bad message")
        };
        assert!(detail.contains("WebSocket message too large"), "{detail}");
        assert!(matches!(session.closed().await, SessionState::Lost(FedProError::Protocol(_))));
        assert_eq!(server.service.calls(), vec![name], "the call itself was executed");
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oversized_callback_response_counts_as_a_failure_and_the_session_goes_on() {
    bounded(async {
        let (server, endpoint) = server_with_limit(TransportKind::Tcp, 64 * 1024).await;
        let (session, mut callbacks) =
            ClientSession::connect(client_config(endpoint)).await.expect("connect");
        assert_eq!(session.call(reserve_request("big")).await.map(|_| ()), Ok(()));
        let callback = callbacks.next().await.expect("a callback");
        assert_eq!(callback_name(&callback.request), "big");
        callback.fail("FederateInternalError", "y".repeat(200 * 1024));
        wait_until("the answer to reach the service", || server.service.callback_response_count() == 1).await;
        // A later callback is answered and read normally: the stream is still in step.
        assert_eq!(session.call(reserve_request("small")).await.map(|_| ()), Ok(()));
        let callback = callbacks.next().await.expect("a callback");
        assert_eq!(callback_name(&callback.request), "small");
        callback.succeed();
        wait_until("the second answer", || server.service.callback_response_count() == 2).await;
        let responses = server.service.recorded().callback_responses.clone();
        let Some(callback_response::CallbackResponse::CallbackFailed(failure)) =
            &responses[0].1.callback_response
        else {
            panic!("expected a failure, got {:?}", responses[0].1);
        };
        assert_eq!(failure.exception_name, "RTIinternalError");
        assert!(
            failure.details.contains("HLA_CALLBACK_RESPONSE") && failure.details.contains("65536"),
            "{failure:?}"
        );
        assert!(callback_succeeded(&responses[1].1));
        assert_eq!(server.service.recorded().callback_positions, vec![0, 1]);
        assert_eq!(session.state(), SessionState::Connected);
        assert_eq!(server.service.closed(), Vec::new());
        assert_eq!(session.terminate().await, Ok(()));
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_response_larger_than_the_federate_accepts_fails_the_call_alone() {
    bounded(async {
        let name = "x".repeat(200 * 1024);
        let server = TestServer::start(tcp_server_config()).await;
        let mut config = client_config(server.endpoint());
        config.max_message_size = 64 * 1024;
        let (session, _callbacks) = ClientSession::connect(config).await.expect("connect");
        let size =
            HEADER_SIZE + Message::call_response(SequenceNumber::ZERO, &echo_response(&name)).payload_len();
        let expected = FedProError::MessageTooLarge {
            message_type: MessageType::CallResponse,
            size: size as u64,
            max: 64 * 1024,
        };
        assert_eq!(session.call(echo_request(&name)).await, Err(expected));
        assert_eq!(session.state(), SessionState::Connected);
        assert_eq!(session.call(echo_request("after")).await, Ok(echo_response("after")));
        assert_eq!(server.service.calls(), vec![name, "after".to_owned()], "the call itself was executed");
        assert_eq!(session.terminate().await, Ok(()));
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_callback_larger_than_the_federate_accepts_ends_the_session() {
    bounded(async {
        let name = "x".repeat(200 * 1024);
        let server = TestServer::start(tcp_server_config()).await;
        let mut config = client_config(server.endpoint());
        config.max_message_size = 64 * 1024;
        let (session, mut callbacks) = ClientSession::connect(config).await.expect("connect");
        // The response comes first and is small; the callback that follows cannot be delivered.
        assert_eq!(session.call(reserve_request(&name)).await.map(|_| ()), Ok(()));
        let size = HEADER_SIZE + Message::callback_request(&named_callback(&name)).payload_len();
        let expected = FedProError::MessageTooLarge {
            message_type: MessageType::CallbackRequest,
            size: size as u64,
            max: 64 * 1024,
        };
        assert_eq!(session.closed().await, SessionState::Lost(expected.clone()));
        assert!(callbacks.next().await.is_none());
        assert_eq!(session.call(echo_request("after")).await, Err(expected));
        server.stop().await;
    })
    .await;
}

// An oversized control message is a bad message (12.13.4.7): fatal, and recovery fails (12.13.4.4).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_oversized_control_message_is_fatal_and_recovery_fails() {
    bounded(async {
        let (server, _endpoint) = server_with_limit(TransportKind::Tcp, 1024).await;
        let (mut stream, session_id) = raw_session(server.addr()).await;
        let header = Header {
            packet_size: 2048,
            sequence_number: SequenceNumber::new(1),
            session_id,
            last_received: None,
            message_type: MessageType::Heartbeat,
        };
        let mut message = header.encode().to_vec();
        message.resize(2048, 0);
        stream.send(message.into()).await.expect("send");
        expect_closed(&mut stream).await;
        wait_until("the session to be closed", || server.service.closed().len() == 1).await;
        let reason = server.service.close_reasons().remove(0);
        assert!(
            matches!(&reason, CloseReason::Lost(LossCause::BadMessage(detail)) if detail.contains("exceeds")),
            "{reason:?}"
        );
        let mut stream = raw_connect(server.addr()).await;
        let request = Message::ResumeRequest { last_received_rti: None, oldest_available_federate: None };
        stream.send(encode(2, session_id, None, request)).await.expect("send");
        let status = recv_frame(&mut stream).await;
        assert_eq!(
            status.message,
            Message::ResumeStatus { status: ResumeStatus::InvalidSession, last_received_federate: None }
        );
        server.stop().await;
    })
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_flood_of_pipelined_calls_is_served_in_order() {
    bounded(async {
        const CALLS: usize = 3000;
        let server = TestServer::start(tcp_server_config()).await;
        let (session, _callbacks) =
            ClientSession::connect(client_config(server.endpoint())).await.expect("connect");
        // Far more calls than the RTI side queues for the service: it stops reading until it caught up.
        let pending: Vec<_> =
            (0..CALLS).map(|index| session.start_call(&echo_request(&format!("flood-{index}")))).collect();
        for (index, call) in pending.into_iter().enumerate() {
            assert_eq!(echoed(&call.wait().await.expect("response")), format!("flood-{index}"));
        }
        let expected: Vec<String> = (0..CALLS).map(|index| format!("flood-{index}")).collect();
        assert_eq!(server.service.calls(), expected);
        assert_eq!(server.service.violations(), Vec::<String>::new());
        assert_eq!(session.terminate().await, Ok(()));
        server.stop().await;
    })
    .await;
}

#[test]
fn blocking_facade() {
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let server = runtime.block_on(TestServer::start(tcp_server_config()));
    let session = blocking::ClientSession::connect(client_config(server.endpoint())).expect("connect");
    assert_eq!(session.state(), SessionState::Connected);
    assert_ne!(session.session_id(), NO_SESSION_ID);
    assert_eq!(session.call(echo_request("blocking")), Ok(echo_response("blocking")));

    // Calls from several threads at once.
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let session = &session;
            scope.spawn(move || {
                for index in 0..10 {
                    let name = format!("thread-{thread}-{index}");
                    assert_eq!(session.call(echo_request(&name)), Ok(echo_response(&name)));
                }
            });
        }
    });
    let pending = session.start_call(&echo_request("pending"));
    assert_eq!(pending.wait_blocking(), Ok(echo_response("pending")));

    // Callbacks are pulled with a timeout.
    assert!(matches!(session.next_callback(Duration::from_millis(30)), Ok(None)));
    session.call(reserve_request("pulled")).expect("response");
    let callback = session.next_callback(Duration::from_secs(5)).expect("session alive").expect("callback");
    assert_eq!(callback_name(&callback.request), "pulled");
    callback.succeed();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while server.service.callback_response_count() != 1 {
        assert!(std::time::Instant::now() < deadline, "no callback response");
        std::thread::sleep(Duration::from_millis(5));
    }

    // State observation and termination.
    assert_eq!(session.wait_for_state(Duration::from_millis(20), |state| !state.is_active()), None);
    let mut watcher = session.subscribe().expect("watcher");
    assert_eq!(watcher.next(Duration::from_millis(20)), None);
    assert_eq!(session.terminate(), Ok(()));
    assert_eq!(watcher.next(Duration::from_secs(5)), Some(SessionState::Terminated));
    assert_eq!(session.state(), SessionState::Terminated);
    assert_eq!(
        session.wait_for_state(Duration::from_secs(5), |state| !state.is_active()),
        Some(SessionState::Terminated)
    );
    assert_eq!(session.call(echo_request("late")), Err(FedProError::Closed));
    assert!(matches!(session.next_callback(Duration::from_millis(30)), Err(FedProError::Closed)));
    drop(session);

    let service = runtime.block_on(server.stop());
    assert_eq!(service.close_reasons(), vec![CloseReason::Terminated]);
    assert_eq!(service.violations(), Vec::<String>::new());
}

/// A session kept in a thread-local variable ends with its thread, once the runtime has lost its own data of
/// that thread, all or the last made: dropped as it is, or used once more and terminated by what owns it.
#[test]
fn a_blocking_session_ends_with_the_thread_that_keeps_it() {
    struct Owner {
        session: blocking::ClientSession,
        last_acts: Option<std::sync::mpsc::Sender<LastActs>>,
    }
    #[derive(Debug, PartialEq)]
    struct LastActs {
        call: Result<CallResponse, FedProError>,
        in_time: Result<Option<CallResponse>, FedProError>,
        too_late: Result<Option<CallResponse>, FedProError>,
        terminated: Result<(), FedProError>,
    }
    impl Drop for Owner {
        fn drop(&mut self) {
            let Some(last_acts) = &self.last_acts else { return };
            let _ = last_acts.send(LastActs {
                call: self.session.call(echo_request("call")),
                in_time: self.session.call_timeout(echo_request("in time"), Duration::from_secs(20)),
                too_late: self.session.call_timeout(echo_request("later:never"), Duration::from_millis(20)),
                terminated: self.session.terminate(),
            });
        }
    }
    thread_local! {
        static KEPT: std::cell::RefCell<Option<Owner>> = const { std::cell::RefCell::new(None) };
    }
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    for (runtime_first, used) in [(false, false), (true, false), (false, true), (true, true)] {
        let server = runtime.block_on(TestServer::start(tcp_server_config()));
        let config = client_config(server.endpoint());
        let (sender, last_acts) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // What the runtime knows of this thread: made before the variable, and destroyed after it, unlike what
            // the runtime waits with. So it is on the threads of `spawn_blocking`.
            if runtime_first {
                assert!(tokio::runtime::Handle::try_current().is_err());
            }
            // Used before the session is made: destroyed after what the runtime makes for it on this thread.
            KEPT.with(|kept| assert!(kept.borrow().is_none()));
            let session = blocking::ClientSession::connect(config).expect("connect");
            assert_eq!(session.call(echo_request("kept")), Ok(echo_response("kept")));
            KEPT.with(|kept| *kept.borrow_mut() = Some(Owner { session, last_acts: used.then_some(sender) }));
        })
        .join()
        .expect("the thread");
        let expected = LastActs {
            call: Ok(echo_response("call")),
            in_time: Ok(Some(echo_response("in time"))),
            too_late: Ok(None),
            terminated: Ok(()),
        };
        assert_eq!(last_acts.recv().ok(), used.then_some(expected), "the runtime first: {runtime_first}");
        let service = runtime.block_on(server.stop());
        assert_eq!(service.close_reasons(), vec![CloseReason::Terminated]);
        assert_eq!(service.violations(), Vec::<String>::new());
    }
}

/// The documentation rules it out, and it works all the same while the runtime of the task has nothing to do with
/// the RTI: the calls of a task block its thread, more of them than a task may make without giving it back.
#[test]
fn a_blocking_session_used_inside_a_task_goes_on() {
    const LONG: Duration = Duration::from_secs(20);
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let server = runtime.block_on(TestServer::start(tcp_server_config()));
    let session = blocking::ClientSession::connect(client_config(server.endpoint())).expect("connect");
    let of_the_task = tokio::runtime::Builder::new_current_thread().build().expect("runtime");
    let task = of_the_task.spawn(async move {
        for index in 0..300 {
            let name = format!("in-task-{index}");
            assert_eq!(session.call_timeout(echo_request(&name), LONG), Ok(Some(echo_response(&name))));
            session.call(reserve_request(&name)).expect("response");
            let callback = session.next_callback(LONG).expect("session alive").expect("callback");
            assert_eq!(callback_name(&callback.request), name);
            callback.succeed();
        }
        session.terminate()
    });
    assert_eq!(of_the_task.block_on(task).expect("the task"), Ok(()));
    let service = runtime.block_on(server.stop());
    assert_eq!(service.close_reasons(), vec![CloseReason::Terminated]);
    assert_eq!(service.violations(), Vec::<String>::new());
}

#[test]
fn blocking_facade_reports_a_lost_session() {
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let server = runtime.block_on(TestServer::start(tcp_server_config()));
    let mut config = client_config(server.endpoint());
    config.fed_timeout_reconnect = Duration::from_millis(200);
    let session = blocking::ClientSession::connect(config).expect("connect");
    assert_eq!(session.call(echo_request("alive")), Ok(echo_response("alive")));
    runtime.block_on(server.stop());
    let lost =
        session.wait_for_state(Duration::from_secs(10), |state| !state.is_active()).expect("final state");
    let SessionState::Lost(reason) = lost else { panic!("expected a lost session, got {lost:?}") };
    assert!(matches!(reason, FedProError::Timeout(_)));
    assert_eq!(session.call(echo_request("dead")), Err(reason.clone()));
    assert_eq!(session.next_callback(Duration::from_millis(30)).err(), Some(reason.clone()));
    assert_eq!(session.terminate(), Err(reason));
    // Dropping a lost session does not block.
    let started = std::time::Instant::now();
    drop(session);
    assert!(started.elapsed() < Duration::from_secs(2));
}

/// A blocking call with a timeout against the recording service: in time, given up, without end, after
/// the end of the session. The call given up is executed all the same and the next call gets its own
/// response, although the late one reaches the federate first.
#[test]
fn blocking_calls_with_a_timeout() {
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let server = runtime.block_on(TestServer::start(tcp_server_config()));
    let session = blocking::ClientSession::connect(client_config(server.endpoint())).expect("connect");
    let long = Duration::from_secs(20);
    assert_eq!(session.call_timeout(echo_request("quick"), long), Ok(Some(echo_response("quick"))));
    // The service holds the call until its gate opens, which happens once the federate gave up.
    assert_eq!(session.call_timeout(echo_request("gate-late"), Duration::from_millis(20)), Ok(None));
    server.service.open_gate();
    assert_eq!(session.call_timeout(echo_request("next"), long), Ok(Some(echo_response("next"))));
    // Zero gives up at the first tick of the timer, before or after the response: the call is sent and
    // executed all the same, and the next call gets its own response either way.
    let zero = session.call_timeout(echo_request("zero"), Duration::ZERO);
    assert!(matches!(&zero, Ok(None)) || zero == Ok(Some(echo_response("zero"))), "{zero:?}");
    assert_eq!(session.call(echo_request("after-zero")), Ok(echo_response("after-zero")));
    assert_eq!(server.service.calls(), ["quick", "gate-late", "next", "zero", "after-zero"]);
    // A timeout too long to be added to the current instant waits without end.
    assert_eq!(
        session.call_timeout(echo_request("endless"), Duration::MAX),
        Ok(Some(echo_response("endless")))
    );

    assert_eq!(session.terminate(), Ok(()));
    assert_eq!(session.call_timeout(echo_request("late"), long), Err(FedProError::Closed));
    drop(session);
    let service = runtime.block_on(server.stop());
    assert_eq!(service.violations(), Vec::<String>::new());
}

/// The RTI may answer the calls of a session in any order (12.8): a response that arrives after its
/// call was given up, between the responses of two other calls in flight, goes to no other call. Each
/// call gets the response that names its request by sequence number (12.13.4).
#[test]
fn a_late_response_is_never_taken_for_the_response_of_another_call() {
    const SESSION: u64 = 0x1a7e_0001;
    let runtime =
        tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().expect("runtime");
    let fake = runtime.block_on(FakeRti::bind());
    let endpoint = fake.endpoint();
    let connecting = std::thread::spawn(move || blocking::ClientSession::connect(client_config(endpoint)));
    let mut connection = runtime.block_on(fake.accept_session(SESSION));
    let session = connecting.join().expect("thread").expect("connect");
    let name_of = |frame: &microrti_fedpro::frame::Frame| {
        let Message::CallRequest(payload) = &frame.message else { panic!("expected a call, got {frame:?}") };
        let request = microrti_fedpro::frame::decode_call_request(payload).expect("decodable");
        let Some(microrti_proto::call_request::CallRequest::GetObjectClassHandleRequest(request)) =
            request.call_request
        else {
            panic!("not an echo request: {request:?}")
        };
        (request.object_class_name, frame.sequence_number.expect("numbered"))
    };

    // Given up while the RTI holds the response.
    assert_eq!(session.call_timeout(echo_request("given-up"), Duration::from_millis(20)), Ok(None));
    let (name, given_up) = name_of(&runtime.block_on(recv_frame(&mut connection)));
    assert_eq!(name, "given-up");

    std::thread::scope(|scope| {
        let second = scope.spawn(|| session.call_timeout(echo_request("second"), Duration::from_secs(20)));
        let third = scope.spawn(|| session.call(echo_request("third")));
        // Both requests have left the federate: both calls wait for a response.
        let mut sent = std::collections::BTreeMap::new();
        for _ in 0..2 {
            let (name, number) = name_of(&runtime.block_on(recv_frame(&mut connection)));
            sent.insert(name, number);
        }
        let last = sent.values().map(|number| number.get()).max();
        let respond = |number: u32, to: SequenceNumber, name: &str| {
            let message = Message::call_response(to, &echo_response(name));
            encode(number, SESSION, last, message)
        };
        runtime.block_on(async {
            // The third call first, then the late response, then the second call.
            connection.send(respond(1, sent["third"], "third")).await.expect("send");
            connection.send(respond(2, given_up, "given-up")).await.expect("send");
            connection.send(respond(3, sent["second"], "second")).await.expect("send");
        });
        assert_eq!(third.join().expect("thread"), Ok(echo_response("third")));
        assert_eq!(second.join().expect("thread"), Ok(Some(echo_response("second"))));
    });
    // The session goes on.
    let next = session.start_call(&echo_request("next"));
    let (name, number) = name_of(&runtime.block_on(recv_frame(&mut connection)));
    assert_eq!(name, "next");
    let response =
        encode(4, SESSION, Some(number.get()), Message::call_response(number, &echo_response("next")));
    runtime.block_on(connection.send(response)).expect("send");
    assert_eq!(next.wait_blocking(), Ok(echo_response("next")));
    assert!(session.state().is_active());
}

#[test]
fn transport_kinds_have_the_standard_default_ports() {
    assert_eq!(TransportKind::Tcp.default_port(), 15164);
    assert_eq!(TransportKind::Tls.default_port(), 15165);
    assert_eq!(TransportKind::WebSocket.default_port(), 80);
    assert_eq!(TransportKind::WebSocketSecure.default_port(), 443);
    let message = Message::NewSessionStatus { status: NewSessionStatus::Success };
    assert_eq!(message.payload_len(), 4);
}
